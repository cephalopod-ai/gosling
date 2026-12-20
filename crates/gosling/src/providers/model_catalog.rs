//! Public metadata is independent of provider authentication and endpoint discovery.
//! Reads are offline. Only model discovery can request an updated snapshot.
use crate::config::{base::write_secrets_file, paths::Paths};
use anyhow::{ensure, Result};
use gosling_providers::canonical::CanonicalModelRegistry;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, OnceCell};

const URL: &str = "https://models.dev/api.json";
const FRESH_FOR: Duration = Duration::from_secs(24 * 60 * 60);
const FAILURE_BACKOFF: Duration = Duration::from_secs(15 * 60);
const MAX_BYTES: usize = CanonicalModelRegistry::MAX_MODELS_DEV_BYTES;

type Snapshot = Arc<CanonicalModelRegistry>;

#[derive(Default)]
struct Catalog {
    loaded: OnceCell<()>,
    snapshot: RwLock<Option<Snapshot>>,
    next_refresh: Mutex<Option<Instant>>,
}

static CATALOGS: LazyLock<RwLock<HashMap<PathBuf, Arc<Catalog>>>> = LazyLock::new(Default::default);

fn current() -> Option<Snapshot> {
    let catalogs = CATALOGS.read().ok()?;
    let catalog = catalogs.get(&Paths::state_dir())?;
    let snapshot = catalog.snapshot.read().ok()?;
    snapshot.clone()
}

fn read_cache(path: &Path) -> Result<(Snapshot, Duration)> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file() && metadata.len() <= MAX_BYTES as u64,
        "Invalid model catalog cache"
    );
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    let registry = CanonicalModelRegistry::from_models_dev(&bytes)?;
    let age = metadata.modified()?.elapsed().unwrap_or(FRESH_FOR);
    Ok((Arc::new(registry), FRESH_FOR.saturating_sub(age)))
}

async fn load(root: &Path) -> Arc<Catalog> {
    CanonicalModelRegistry::set_catalog_resolver(current);
    let catalog = {
        let mut all = CATALOGS.write().unwrap_or_else(|e| e.into_inner());
        all.entry(root.to_owned()).or_default().clone()
    };
    catalog
        .loaded
        .get_or_init(|| async {
            let path = root.join("models-dev-v1.json");
            if let Ok(Ok((snapshot, remaining))) =
                tokio::task::spawn_blocking(move || read_cache(&path)).await
            {
                *catalog.snapshot.write().unwrap_or_else(|e| e.into_inner()) = Some(snapshot);
                *catalog.next_refresh.lock().await = Some(Instant::now() + remaining);
            }
        })
        .await;
    catalog
}

pub(super) async fn restore() {
    load(&Paths::state_dir()).await;
}

async fn fetch(url: &str, path: PathBuf) -> Result<Snapshot> {
    let mut response = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(3))
        .timeout(Duration::from_secs(8))
        .build()?
        .get(url)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await?;
    ensure!(
        response.status() == reqwest::StatusCode::OK,
        "Unexpected model catalog status"
    );
    ensure!(
        response
            .content_length()
            .is_none_or(|size| size <= MAX_BYTES as u64),
        "Model catalog too large"
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            bytes.len().saturating_add(chunk.len()) <= MAX_BYTES,
            "Model catalog too large"
        );
        bytes.extend_from_slice(&chunk);
    }
    tokio::task::spawn_blocking(move || {
        let snapshot = CanonicalModelRegistry::from_models_dev(&bytes)?;
        // A read-only filesystem need not prevent use of a validated snapshot.
        if let Err(error) = write_secrets_file(&path, std::str::from_utf8(&bytes)?) {
            tracing::warn!(%error, "Could not cache public model metadata");
        }
        Ok(Arc::new(snapshot))
    })
    .await?
}

async fn refresh_from(root: &Path, url: &str) -> Result<()> {
    let catalog = load(root).await;
    let mut next_refresh = catalog.next_refresh.lock().await;
    if next_refresh.is_some_and(|deadline| deadline > Instant::now()) {
        return Ok(());
    }
    *next_refresh = Some(Instant::now() + FAILURE_BACKOFF);
    let snapshot = fetch(url, root.join("models-dev-v1.json")).await?;
    *catalog.snapshot.write().unwrap_or_else(|e| e.into_inner()) = Some(snapshot);
    *next_refresh = Some(Instant::now() + FRESH_FOR);
    Ok(())
}

/// Model discovery tolerates offline and stale catalogs. No provider-specific
/// client, authentication, deployment path or model selection is sent here.
pub async fn refresh_model_catalog() {
    if cfg!(test) || std::env::var_os("GOSLING_MODELS_DEV_OFFLINE").is_some() {
        restore().await;
        return;
    }
    if refresh_from(&Paths::state_dir(), URL).await.is_err() {
        tracing::warn!("Could not refresh models.dev, retaining cached or bundled model metadata");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::paths::RuntimePaths;
    use gosling_providers::{base::model_info_for_provider_model, model::ModelConfig};
    use serde_json::json;
    use wiremock::{
        matchers::{method, path},
        Mock, MockServer, ResponseTemplate,
    };

    fn fixture() -> serde_json::Value {
        json!({"openai":{"api":"https://untrusted.invalid","models":{"fresh-vision":{
            "name":"Fresh Vision","limit":{"context":131072,"output":16384},
            "modalities":{"input":["text","image"],"output":["text"]},
            "tool_call":true,"reasoning":true,"cost":{"input":2.0,"output":5.0}
        }}}})
    }

    #[tokio::test]
    async fn refresh_is_scoped_coalesced_credential_free_and_resumable() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api.json"))
            .respond_with(ResponseTemplate::new(200).set_body_json(fixture()))
            .expect(1)
            .mount(&server)
            .await;
        let root = tempfile::tempdir().unwrap();
        let state = root.path().join("state");
        let paths = RuntimePaths::new(
            root.path().join("config"),
            root.path().join("data"),
            state.clone(),
        );
        Paths::scope(paths, async {
            let existing = ModelConfig::new("fresh-vision");
            let url = format!("{}/api.json", server.uri());
            let (first, second) =
                tokio::join!(refresh_from(&state, &url), refresh_from(&state, &url));
            first.unwrap();
            second.unwrap();
            assert_eq!(existing.context_limit_for_provider("openai"), 131072);
            let info = model_info_for_provider_model("openai", "fresh-vision");
            assert_eq!(info.context_limit, 131072);
            assert_eq!(info.input_token_cost, Some(0.000002));
            assert!(info.reasoning);
            let config = ModelConfig::new("fresh-vision").with_canonical_limits("openai");
            assert_eq!(config.context_limit(), 131072);
            assert_eq!(config.max_tokens, Some(16384));
            CATALOGS.write().unwrap().remove(&state);
            refresh_from(&state, &url).await.unwrap();
            assert_eq!(
                model_info_for_provider_model("openai", "fresh-vision").context_limit,
                131072
            );
            let requests = server.received_requests().await.unwrap();
            assert_eq!(requests.len(), 1);
            assert!(!requests[0].headers.contains_key("authorization"));
            assert!(!requests[0].headers.contains_key("cookie"));
            assert!(requests[0].url.query().is_none());
        })
        .await;
        assert_eq!(
            model_info_for_provider_model("openai", "fresh-vision").context_limit,
            0
        );
    }

    #[tokio::test]
    async fn oversized_download_and_unusable_cache_are_ignored() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![b' '; MAX_BYTES + 1]))
            .expect(1)
            .mount(&server)
            .await;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("models-dev-v1.json");
        std::fs::write(&path, b"broken").unwrap();
        let error = refresh_from(root.path(), &server.uri()).await.unwrap_err();
        assert!(error.to_string().contains("too large"));
        assert!(load(root.path()).await.snapshot.read().unwrap().is_none());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "broken");
        std::fs::File::create(&path)
            .unwrap()
            .set_len(MAX_BYTES as u64 + 1)
            .unwrap();
        assert!(read_cache(&path).is_err());
    }

    #[tokio::test]
    async fn invalid_refresh_preserves_a_stale_snapshot_and_redirects_are_refused() {
        let server = MockServer::start().await;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("models-dev-v1.json");
        let previous = fixture().to_string();
        std::fs::write(&path, &previous).unwrap();
        std::fs::File::open(&path)
            .unwrap()
            .set_modified(std::time::SystemTime::UNIX_EPOCH)
            .unwrap();
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .expect(1)
            .mount(&server)
            .await;
        assert!(refresh_from(root.path(), &server.uri()).await.is_err());
        refresh_from(root.path(), &server.uri()).await.unwrap();
        let catalog = load(root.path()).await;
        assert!(catalog
            .snapshot
            .read()
            .unwrap()
            .as_ref()
            .unwrap()
            .get("openai", "fresh-vision")
            .is_some());
        let redirect = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(302).insert_header("location", server.uri().as_str()),
            )
            .expect(1)
            .mount(&redirect)
            .await;
        assert!(fetch(&redirect.uri(), path.clone()).await.is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), previous);
    }
}
