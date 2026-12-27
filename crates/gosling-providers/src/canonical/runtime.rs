//! Local model identifiers and limits. Never accept endpoints, prices or capabilities.
use super::name_builder::strip_version_suffix;
use super::{CanonicalModel, CanonicalModelRegistry};
use anyhow::{ensure, Result};
use serde::Deserialize;
use std::collections::HashSet;
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, Mutex};

type Snapshot = Arc<CanonicalModelRegistry>;
const MAX: u64 = 262144;

#[derive(Deserialize)]
struct List {
    schema: u8,
    models: Vec<Row>,
}

#[derive(Deserialize)]
struct Row {
    id: String,
    adapter: String,
    context: usize,
    window: usize,
    output: Option<usize>,
}

fn additions(bytes: &[u8]) -> Result<Vec<CanonicalModel>> {
    let data: List = serde_json::from_slice(bytes)?;
    ensure!(data.schema == 1 && (1..=1024).contains(&data.models.len()));
    let mut seen = HashSet::new();
    let mut result = vec![];
    for row in data.models {
        let (provider, prefix) = match row.adapter.as_str() {
            "claude" => ("anthropic", "claude-"),
            "codex" => ("openai", "gpt-"),
            "grok" => ("x-ai", "grok-"),
            "agy" => ("google", "gemini-"),
            _ => anyhow::bail!("unknown runtime adapter"),
        };
        ensure!(row.id.len() <= 96 && row.id.starts_with(prefix) && seen.insert(row.id.clone()));
        ensure!(row
            .id
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'-')));
        ensure!(row.context <= 100_000_000 && (1..=row.context).contains(&row.window));
        ensure!(row.output.is_none_or(|n| (1..=row.context).contains(&n)));
        // Register under the name a lookup reduces the ID to.
        let mut name = strip_version_suffix(&row.id);
        if let Some((base, "low" | "medium" | "high" | "xhigh")) =
            name.rsplit_once('-').filter(|_| provider == "google")
        {
            name = base.to_string();
        }
        result.push(serde_json::from_value(serde_json::json!({
            "id": format!("{provider}/{name}"), "name": name,
            "limit": {"context": row.context, "output": row.output}
        }))?);
    }
    Ok(result)
}

struct Cached {
    source: Snapshot,
    data: Vec<u8>,
    merged: Snapshot,
}

static LAST: Mutex<Option<Cached>> = Mutex::new(None);

fn read(path: &Path, source: &Snapshot) -> Result<Snapshot> {
    let meta = std::fs::symlink_metadata(path)?;
    ensure!(meta.is_file() && meta.len() <= MAX);
    let mut data = vec![];
    std::fs::File::open(path)?
        .take(MAX + 1)
        .read_to_end(&mut data)?;
    ensure!(data.len() as u64 <= MAX);
    let mut cache = LAST
        .lock()
        .map_err(|_| anyhow::anyhow!("catalog lock poisoned"))?;
    if let Some(prior) = cache
        .as_ref()
        .filter(|prior| Arc::ptr_eq(&prior.source, source) && prior.data == data)
    {
        return Ok(prior.merged.clone());
    }
    let mut merged = source.clone();
    for model in additions(&data)? {
        if let Some((provider, name)) = model
            .id
            .split_once('/')
            .filter(|(provider, name)| merged.get(provider, name).is_none())
        {
            let (provider, name) = (provider.to_owned(), name.to_owned());
            Arc::make_mut(&mut merged).register(&provider, &name, model);
        }
    }
    *cache = Some(Cached {
        source: source.clone(),
        data,
        merged: merged.clone(),
    });
    Ok(merged)
}

pub(super) fn supplement(base: Snapshot) -> Snapshot {
    let path = match std::env::var_os("CONTROL_HOOKS_MODEL_FILE") {
        Some(value) => std::path::PathBuf::from(value),
        None => match std::env::home_dir() {
            Some(home) => home.join(".control-hooks/models-v1.json"),
            None => return base,
        },
    };
    if !path.is_absolute() {
        return base;
    }
    read(&path, &base).unwrap_or(base)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn listed_ids_resolve_to_their_own_entry() {
        for (adapter, provider, id) in [
            ("claude", "anthropic", "claude-novel-9-1-20270101"),
            ("claude", "anthropic", "claude-novel-9-20270101"),
            ("claude", "anthropic", "claude-novel-9-1"),
            ("codex", "openai", "gpt-9.9-codex"),
            ("grok", "xai", "grok-9.9"),
            ("agy", "google", "gemini-9.9-pro"),
        ] {
            let data = serde_json::json!({"schema": 1, "models": [
                {"id": id, "adapter": adapter, "context": 800, "window": 400, "output": 80}
            ]});
            let mut registry = CanonicalModelRegistry::new();
            for model in additions(data.to_string().as_bytes()).unwrap() {
                let (owner, name) = model.id.split_once('/').unwrap();
                let (owner, name) = (owner.to_owned(), name.to_owned());
                registry.register(&owner, &name, model);
            }
            assert!(
                crate::canonical::map_to_canonical_model(provider, id, &registry).is_some(),
                "{id} is listed but cannot be looked up"
            );
        }
    }

    #[test]
    fn reload_preserves_the_native_snapshot() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let base = Arc::new(CanonicalModelRegistry::new());
        let data = r#"{"schema":1,"models":[{"id":"claude-test-9-1","adapter":"claude","context":800,"window":400,"output":80}]}"#;
        std::fs::write(file.path(), data).unwrap();
        let first = read(file.path(), &base).unwrap();
        assert_eq!(
            first
                .get("anthropic", "claude-test-9.1")
                .unwrap()
                .limit
                .context,
            800
        );
        std::fs::write(file.path(), data.replace("800", "900")).unwrap();
        let next = read(file.path(), &base).unwrap();
        assert_eq!(
            next.get("anthropic", "claude-test-9.1")
                .unwrap()
                .limit
                .context,
            900
        );
        assert_eq!(
            read(file.path(), &first)
                .unwrap()
                .get("anthropic", "claude-test-9.1")
                .unwrap()
                .limit
                .context,
            800
        );
        assert_eq!(base.count(), 0);
        std::fs::write(file.path(), data.replace("800", "0")).unwrap();
        assert!(read(file.path(), &base).is_err());
    }
}
