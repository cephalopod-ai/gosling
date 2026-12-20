use super::base::DEFAULT_PROVIDER_TIMEOUT_SECS;
use crate::config::paths::Paths;
use crate::utils::bytes_to_hex;
use anyhow::Result;
use axum::{extract::Query, response::Html, routing::get, Router};
use base64::Engine;
use chrono::{DateTime, Utc};
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::Digest;
use std::{collections::HashMap, fs, net::SocketAddr, path::PathBuf, sync::Arc};
use tokio::sync::{oneshot, Mutex as TokioMutex};
use url::Url;

static OAUTH_MUTEX: Lazy<TokioMutex<()>> = Lazy::new(|| TokioMutex::new(()));
const UNKNOWN_TOKEN_EXPIRY_SECS: i64 = 300;

tokio::task_local! {
    static BROWSER_SIGN_IN_BLOCKED: ();
}

/// Runs `lookup` so that a token request inside it uses only the cached sign-in
/// (refreshing it when needed) and fails instead of opening the browser. Model
/// listing uses this: the Desktop lists models in the background, so only real
/// requests may start a sign-in.
pub(crate) async fn without_browser_sign_in<F: std::future::Future>(lookup: F) -> F::Output {
    BROWSER_SIGN_IN_BLOCKED.scope((), lookup).await
}

/// Builds the HTTP client used for OIDC discovery and token exchange/refresh
/// below. Without a timeout, a stalled OAuth/OIDC endpoint hangs the calling
/// turn indefinitely (unlike the provider's own API client, which already
/// sets `DEFAULT_PROVIDER_TIMEOUT_SECS`).
fn oauth_http_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(
            DEFAULT_PROVIDER_TIMEOUT_SECS,
        ))
        .build()
        .map_err(|e| anyhow::anyhow!("Failed to build OAuth HTTP client: {}", e))
}

#[derive(Debug, Clone)]
struct OidcEndpoints {
    authorization_endpoint: String,
    token_endpoint: String,
}

#[derive(Serialize, Deserialize)]
struct TokenData {
    /// The access token used to authenticate API requests
    access_token: String,

    /// Optional refresh token that can be used to obtain a new access token
    /// when the current one expires, enabling offline access without user interaction
    refresh_token: Option<String>,

    /// When the access token expires (if known)
    /// Used to determine when a token needs to be refreshed
    expires_at: Option<DateTime<Utc>>,
}

struct TokenCache {
    cache_path: PathBuf,
}

fn get_base_path() -> PathBuf {
    Paths::in_config_dir("databricks/oauth")
}

pub fn cleanup_oauth_cache() -> Result<()> {
    let base_path = get_base_path();
    match fs::remove_dir_all(&base_path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

impl TokenCache {
    fn new(host: &str, client_id: &str, scopes: &[String]) -> Self {
        let mut hasher = sha2::Sha256::new();
        hasher.update(host.as_bytes());
        hasher.update(client_id.as_bytes());
        hasher.update(scopes.join(",").as_bytes());
        let hash = bytes_to_hex(hasher.finalize());

        // No eager create_dir_all here: it ran (and could panic) on every
        // token-cache construction on the request path. `save_token` creates
        // the directory when it actually writes, and `load_token` tolerates a
        // missing file.
        let cache_path = get_base_path().join(format!("{}.json", hash));

        Self { cache_path }
    }

    fn load_token(&self) -> Option<TokenData> {
        if let Ok(contents) = fs::read_to_string(&self.cache_path) {
            if let Ok(token_data) = serde_json::from_str::<TokenData>(&contents) {
                // Only return tokens that have a refresh token
                if token_data.refresh_token.is_some() {
                    // If token is not expired, return it for immediate use
                    if let Some(expires_at) = token_data.expires_at {
                        if expires_at > Utc::now() {
                            return Some(token_data);
                        }
                        // If token is expired but has refresh token, return it so we can refresh
                        return Some(token_data);
                    }
                    // No expiration time but has refresh token, return it
                    return Some(token_data);
                }
                // Token doesn't have a refresh token, ignore it to force a new OAuth flow
            }
        }
        None
    }

    fn save_token(&self, token_data: &TokenData) -> Result<()> {
        if let Some(parent) = self.cache_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let contents = serde_json::to_string(token_data)?;
        crate::config::base::write_secrets_file(&self.cache_path, &contents)?;
        Ok(())
    }
}

async fn get_workspace_endpoints(host: &str) -> Result<OidcEndpoints> {
    let base_url = Url::parse(host)
        .map_err(|error| anyhow::anyhow!("Invalid Databricks host URL {host:?}: {error}"))?;
    let oidc_url = base_url
        .join("oidc/.well-known/oauth-authorization-server")
        .map_err(|error| anyhow::anyhow!("Invalid Databricks OIDC URL for {host:?}: {error}"))?;

    let client = oauth_http_client()?;
    let resp = client.get(oidc_url.clone()).send().await?;

    if !resp.status().is_success() {
        return Err(anyhow::anyhow!(
            "Failed to get OIDC configuration from {}",
            oidc_url
        ));
    }

    let oidc_config: Value = resp.json().await?;

    let authorization_endpoint = oidc_config
        .get("authorization_endpoint")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("authorization_endpoint not found in OIDC configuration"))?
        .to_string();

    let token_endpoint = oidc_config
        .get("token_endpoint")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("token_endpoint not found in OIDC configuration"))?
        .to_string();

    Ok(OidcEndpoints {
        authorization_endpoint,
        token_endpoint,
    })
}

struct OAuthFlow {
    endpoints: OidcEndpoints,
    client_id: String,
    redirect_url: String,
    scopes: Vec<String>,
    state: String,
    verifier: String,
}

impl OAuthFlow {
    fn new(
        endpoints: OidcEndpoints,
        client_id: String,
        redirect_url: String,
        scopes: Vec<String>,
    ) -> Self {
        Self {
            endpoints,
            client_id,
            redirect_url,
            scopes,
            state: nanoid::nanoid!(16),
            verifier: nanoid::nanoid!(64),
        }
    }

    /// Extracts token data from an OAuth 2.0 token response.
    ///
    /// This helper method consolidates the common logic for processing token responses
    /// from both initial token requests and refresh token requests.
    ///
    /// # Parameters
    /// * `token_response` - The JSON response from the OAuth server's token endpoint
    /// * `old_refresh_token` - Optional previous refresh token to use as fallback if the
    ///   response doesn't contain a new refresh token. This handles token rotation where
    ///   some providers don't return a new refresh token with every refresh operation.
    ///
    /// # Returns
    /// A Result containing the TokenData with access_token, refresh_token (if available)
    ///
    /// # Error
    /// Returns an error if the required access_token is missing from the response.
    fn extract_token_data(
        &self,
        token_response: &Value,
        old_refresh_token: Option<&str>,
    ) -> Result<TokenData> {
        // Extract access token (required)
        let access_token = token_response
            .get("access_token")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("access_token not found in token response"))?
            .to_string();

        // Extract refresh token if available
        let refresh_token = token_response
            .get("refresh_token")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .or_else(|| old_refresh_token.map(|s| s.to_string()));

        // Handle token expiration
        let expires_at =
            if let Some(expires_in) = token_response.get("expires_in").and_then(|v| v.as_u64()) {
                // Traditional OAuth flow with expires_in seconds
                Some(Utc::now() + chrono::Duration::seconds(expires_in as i64))
            } else {
                // Treat an unbounded lifetime as short-lived. This avoids a cached token being
                // used indefinitely when a provider omits expires_in.
                tracing::debug!(
                    "No expiration information provided by server; using conservative expiration."
                );
                Some(Utc::now() + chrono::Duration::seconds(UNKNOWN_TOKEN_EXPIRY_SECS))
            };

        Ok(TokenData {
            access_token,
            refresh_token,
            expires_at,
        })
    }

    fn get_authorization_url_with_redirect(&self, redirect_url: &str) -> String {
        let challenge = {
            let digest = sha2::Sha256::digest(self.verifier.as_bytes());
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest)
        };

        let params = [
            ("response_type", "code"),
            ("client_id", &self.client_id),
            ("redirect_uri", redirect_url),
            ("scope", &self.scopes.join(" ")),
            ("state", &self.state),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ];

        format!(
            "{}?{}",
            self.endpoints.authorization_endpoint,
            serde_urlencoded::to_string(params).unwrap()
        )
    }

    async fn exchange_code_for_token_with_redirect(
        &self,
        code: &str,
        redirect_url: &str,
    ) -> Result<TokenData> {
        let params = [
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect_url),
            ("code_verifier", &self.verifier),
            ("client_id", &self.client_id),
        ];

        let client = oauth_http_client()?;
        let resp = client
            .post(&self.endpoints.token_endpoint)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .form(&params)
            .send()
            .await?;

        if !resp.status().is_success() {
            let err_text = resp.text().await?;
            return Err(anyhow::anyhow!(
                "Failed to exchange code for token: {}",
                err_text
            ));
        }

        let token_response: Value = resp.json().await?;
        self.extract_token_data(&token_response, None)
    }

    async fn refresh_token(&self, refresh_token: &str) -> Result<TokenData> {
        let params = [
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
            ("client_id", &self.client_id),
        ];

        tracing::debug!("Refreshing token using refresh_token");

        let client = oauth_http_client()?;
        let resp = client
            .post(&self.endpoints.token_endpoint)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .form(&params)
            .send()
            .await?;

        if !resp.status().is_success() {
            let err_text = resp.text().await?;
            return Err(anyhow::anyhow!("Failed to refresh token: {}", err_text));
        }

        let token_response: Value = resp.json().await?;
        self.extract_token_data(&token_response, Some(refresh_token))
    }

    async fn execute(&self) -> Result<TokenData> {
        // Create a channel that will send the auth code from the app process
        let (tx, rx) = oneshot::channel();
        let state = self.state.clone();
        // Axum can theoretically spawn multiple threads, so we need this to be in an Arc even
        // though it will ultimately only get used once
        let tx = Arc::new(tokio::sync::Mutex::new(Some(tx)));

        // Set up a server that will receive the redirect, capture the code, and display success/failure
        let app = Router::new().route(
            "/",
            get(move |Query(params): Query<HashMap<String, String>>| {
                let tx = Arc::clone(&tx);
                let state = state.clone();
                async move {
                    let code = params.get("code").cloned();
                    let received_state = params.get("state").cloned();

                    if let (Some(code), Some(received_state)) = (code, received_state) {
                        if received_state == state {
                            if let Some(sender) = tx.lock().await.take() {
                                if sender.send(code).is_ok() {
                                    // Use the improved HTML response
                                    return Html(
                                        "<h2>Login Success</h2><p>You can close this window</p>",
                                    );
                                }
                            }
                            Html("<h2>Error</h2><p>Authentication already completed.</p>")
                        } else {
                            Html("<h2>Error</h2><p>State mismatch.</p>")
                        }
                    } else {
                        Html("<h2>Error</h2><p>Authentication failed.</p>")
                    }
                }
            }),
        );

        // Start the server to accept the oauth code
        let redirect_url_parsed = Url::parse(&self.redirect_url)?;
        let requested_port = redirect_url_parsed.port();

        // If no port is specified (or port is explicitly 0), let the OS assign one
        // Otherwise, use the requested port
        let env_port: Option<u16> = std::env::var("GOSLING_OAUTH_CALLBACK_PORT")
            .ok()
            .and_then(|p| p.parse().ok());
        let bind_port = requested_port.or(env_port).unwrap_or(0);
        let addr = SocketAddr::from(([127, 0, 0, 1], bind_port));
        let listener = tokio::net::TcpListener::bind(addr).await?;

        let actual_port = listener.local_addr()?.port();

        let actual_redirect_url = format!("http://localhost:{}", actual_port);

        let authorization_url = self.get_authorization_url_with_redirect(&actual_redirect_url);
        // Text-mode browsers can block until exit. Keep polling the callback
        // while the launcher runs, including on single-threaded runtimes.
        let mut callback = std::pin::pin!(wait_for_callback(
            listener,
            app,
            rx,
            std::time::Duration::from_secs(60)
        ));
        let launch_url = authorization_url.clone();
        let browser =
            tokio_util::task::AbortOnDropHandle::new(tokio::task::spawn_blocking(move || {
                webbrowser::open(&launch_url)
            }));
        let code = tokio::select! {
            result = &mut callback => result?,
            opened = browser => {
                if !matches!(opened, Ok(Ok(()))) {
                    println!("Please open this URL in your browser:\n{}", authorization_url);
                }
                callback.await?
            }
        };

        // Exchange the code for a token using the actual redirect URL
        self.exchange_code_for_token_with_redirect(&code, &actual_redirect_url)
            .await
    }
}

async fn wait_for_callback(
    listener: tokio::net::TcpListener,
    app: Router,
    rx: oneshot::Receiver<String>,
    timeout: std::time::Duration,
) -> Result<String> {
    // Poll the listener in the caller so cancelling authentication also releases its port.
    tokio::select! {
        result = axum::serve(listener, app) => {
            result?;
            anyhow::bail!("OAuth callback server stopped before authentication")
        }
        result = tokio::time::timeout(timeout, rx) => {
            Ok(result.map_err(|_| anyhow::anyhow!("Authentication timed out"))??)
        }
    }
}

pub(crate) async fn get_oauth_token_async(
    host: &str,
    client_id: &str,
    redirect_url: &str,
    scopes: &[String],
) -> Result<String> {
    // Acquire the global mutex to ensure only one OAuth flow runs at a time
    let _guard = OAUTH_MUTEX.lock().await;

    let token_cache = TokenCache::new(host, client_id, scopes);

    // Try cache first
    if let Some(token) = token_cache.load_token() {
        // If token has an expiration time, check if it's expired.
        if let Some(expires_at) = token.expires_at {
            if expires_at > Utc::now() {
                return Ok(token.access_token);
            }
            // Token is expired, will try to refresh below
            tracing::debug!("Token is expired, attempting to refresh");
        } else {
            // A legacy cache entry without an expiry must be refreshed instead
            // of being reused indefinitely.
            tracing::debug!("Token has no expiration time, attempting to refresh");
        }

        // Token is expired or has no expiration, try to refresh if we have a refresh token.
        if let Some(refresh_token) = token.refresh_token {
            // Get endpoints for token refresh
            match get_workspace_endpoints(host).await {
                Ok(endpoints) => {
                    let flow = OAuthFlow::new(
                        endpoints,
                        client_id.to_string(),
                        redirect_url.to_string(),
                        scopes.to_vec(),
                    );

                    // Try to refresh the token
                    match flow.refresh_token(&refresh_token).await {
                        Ok(new_token) => {
                            // NOTE: Per OAuth 2.0 RFC 6749, the authorization server MAY issue
                            // a new refresh_token. We save the entire token response so that we
                            // capture all updated token data, even if no new refresh_token is returned.
                            if let Err(e) = token_cache.save_token(&new_token) {
                                tracing::warn!("Failed to save refreshed token: {}", e);
                            }
                            tracing::info!("Successfully refreshed token");
                            return Ok(new_token.access_token);
                        }
                        Err(e) => {
                            tracing::warn!(
                                "Failed to refresh token, will try new auth flow: {}",
                                e
                            );
                            // Continue to new auth flow
                        }
                    }
                }
                Err(e) => {
                    tracing::warn!("Failed to get endpoints for token refresh: {}", e);
                    // Continue to new auth flow
                }
            }
        }
    }

    if BROWSER_SIGN_IN_BLOCKED.try_with(|_| ()).is_ok() {
        anyhow::bail!(
            "Databricks sign-in required to list its models: set DATABRICKS_TOKEN with `gosling configure`, or send a message to sign in through the browser"
        );
    }

    // Get endpoints and execute flow for a new token
    let endpoints = get_workspace_endpoints(host).await?;
    let flow = OAuthFlow::new(
        endpoints,
        client_id.to_string(),
        redirect_url.to_string(),
        scopes.to_vec(),
    );

    // Execute the OAuth flow and get token
    let token = flow.execute().await?;

    // Cache and return
    token_cache.save_token(&token)?;
    Ok(token.access_token)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::{
        matchers::{method, path},
        Mock, MockServer, ResponseTemplate,
    };

    #[tokio::test]
    async fn callback_listener_drops_on_timeout_cancellation_and_success() -> Result<()> {
        use std::time::Duration;
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let (_sender, rx) = oneshot::channel();
        let error = wait_for_callback(listener, Router::new(), rx, Duration::ZERO)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("timed out"));

        let listener = TcpListener::bind(addr).await?;
        let (_sender, rx) = oneshot::channel();
        let mut callback = Box::pin(wait_for_callback(
            listener,
            Router::new(),
            rx,
            Duration::from_secs(60),
        ));
        assert!(futures::poll!(callback.as_mut()).is_pending());
        drop(callback);

        let listener = TcpListener::bind(addr).await?;
        let (sender, rx) = oneshot::channel();
        sender.send("code".to_owned()).unwrap();
        assert_eq!(
            wait_for_callback(listener, Router::new(), rx, Duration::from_secs(60)).await?,
            "code"
        );
        drop(TcpListener::bind(addr).await?);
        Ok(())
    }

    #[tokio::test]
    async fn test_get_workspace_endpoints() -> Result<()> {
        let mock_server = MockServer::start().await;

        let mock_response = serde_json::json!({
            "authorization_endpoint": "https://example.com/oauth2/authorize",
            "token_endpoint": "https://example.com/oauth2/token"
        });

        Mock::given(method("GET"))
            .and(path("/oidc/.well-known/oauth-authorization-server"))
            .respond_with(ResponseTemplate::new(200).set_body_json(&mock_response))
            .mount(&mock_server)
            .await;

        let endpoints = get_workspace_endpoints(&mock_server.uri()).await?;

        assert_eq!(
            endpoints.authorization_endpoint,
            "https://example.com/oauth2/authorize"
        );
        assert_eq!(endpoints.token_endpoint, "https://example.com/oauth2/token");

        Ok(())
    }

    const TEST_CLIENT_ID: &str = "test-client";
    const TEST_REDIRECT_URL: &str = "http://localhost";

    // OIDC discovery comes right before the browser is opened; answering 500
    // keeps an attempted sign-in from getting that far.
    async fn mount_failing_discovery(server: &MockServer, expected_calls: u64) {
        Mock::given(method("GET"))
            .and(path("/oidc/.well-known/oauth-authorization-server"))
            .respond_with(ResponseTemplate::new(500))
            .expect(expected_calls)
            .mount(server)
            .await;
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn a_lookup_without_browser_sign_in_reports_that_a_sign_in_is_required() {
        let root = tempfile::tempdir().unwrap();
        let root_path = root.path().to_string_lossy().to_string();
        let _guard = env_lock::lock_env([("GOSLING_PATH_ROOT", Some(root_path.as_str()))]);
        let server = MockServer::start().await;
        mount_failing_discovery(&server, 0).await;
        let scopes = vec!["all-apis".to_string()];

        let error = without_browser_sign_in(get_oauth_token_async(
            &server.uri(),
            TEST_CLIENT_ID,
            TEST_REDIRECT_URL,
            &scopes,
        ))
        .await
        .unwrap_err()
        .to_string();

        assert!(error.contains("Databricks sign-in required"), "{error}");
        server.verify().await;
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn a_lookup_without_browser_sign_in_still_uses_the_cached_sign_in() {
        let root = tempfile::tempdir().unwrap();
        let root_path = root.path().to_string_lossy().to_string();
        let _guard = env_lock::lock_env([("GOSLING_PATH_ROOT", Some(root_path.as_str()))]);
        let server = MockServer::start().await;
        mount_failing_discovery(&server, 0).await;
        let scopes = vec!["all-apis".to_string()];
        TokenCache::new(&server.uri(), TEST_CLIENT_ID, &scopes)
            .save_token(&TokenData {
                access_token: "cached-access".to_string(),
                refresh_token: Some("cached-refresh".to_string()),
                expires_at: Some(Utc::now() + chrono::Duration::hours(1)),
            })
            .unwrap();

        let token = without_browser_sign_in(get_oauth_token_async(
            &server.uri(),
            TEST_CLIENT_ID,
            TEST_REDIRECT_URL,
            &scopes,
        ))
        .await
        .unwrap();

        assert_eq!(token, "cached-access");
        server.verify().await;
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn a_lookup_for_a_request_still_starts_the_sign_in() {
        let root = tempfile::tempdir().unwrap();
        let root_path = root.path().to_string_lossy().to_string();
        let _guard = env_lock::lock_env([("GOSLING_PATH_ROOT", Some(root_path.as_str()))]);
        let server = MockServer::start().await;
        mount_failing_discovery(&server, 1).await;
        let scopes = vec!["all-apis".to_string()];

        let error =
            get_oauth_token_async(&server.uri(), TEST_CLIENT_ID, TEST_REDIRECT_URL, &scopes)
                .await
                .unwrap_err()
                .to_string();

        assert!(
            error.contains("Failed to get OIDC configuration"),
            "{error}"
        );
        server.verify().await;
    }

    #[tokio::test]
    async fn invalid_workspace_host_returns_error() {
        let error = get_workspace_endpoints("not a valid URL")
            .await
            .expect_err("invalid host should return a configuration error");

        assert!(error.to_string().contains("Invalid Databricks host URL"));
    }

    #[test]
    fn test_token_cache() -> Result<()> {
        let temp_root = tempfile::tempdir()?;
        let temp_root = temp_root.path().to_string_lossy().to_string();
        let _guard = env_lock::lock_env([("GOSLING_PATH_ROOT", Some(temp_root.as_str()))]);

        let cache = TokenCache::new(
            "https://example.com",
            "test-client",
            &["scope1".to_string()],
        );

        // Test with expiration time
        let token_data = TokenData {
            access_token: "test-token".to_string(),
            refresh_token: Some("test-refresh-token".to_string()),
            expires_at: Some(Utc::now() + chrono::Duration::hours(1)),
        };

        cache.save_token(&token_data)?;

        let loaded_token = cache.load_token().unwrap();
        assert_eq!(loaded_token.access_token, token_data.access_token);
        assert_eq!(loaded_token.refresh_token, token_data.refresh_token);
        assert!(loaded_token.expires_at.is_some());

        // Test without expiration time
        let token_data_no_expiry = TokenData {
            access_token: "test-token-2".to_string(),
            refresh_token: Some("test-refresh-token-2".to_string()),
            expires_at: None,
        };

        cache.save_token(&token_data_no_expiry)?;

        let loaded_token = cache.load_token().unwrap();
        assert_eq!(loaded_token.access_token, token_data_no_expiry.access_token);
        assert_eq!(
            loaded_token.refresh_token,
            token_data_no_expiry.refresh_token
        );
        assert!(loaded_token.expires_at.is_none());

        Ok(())
    }

    #[test]
    fn test_extract_token_data() -> Result<()> {
        let endpoints = OidcEndpoints {
            authorization_endpoint: "https://example.com/oauth2/authorize".to_string(),
            token_endpoint: "https://example.com/oauth2/token".to_string(),
        };

        let flow = OAuthFlow::new(
            endpoints,
            "test-client".to_string(),
            "http://localhost".to_string(),
            vec!["all-apis".to_string()],
        );

        // Test with expires_in (traditional OAuth)
        let token_response = serde_json::json!({
            "access_token": "test-access-token",
            "refresh_token": "test-refresh-token",
            "expires_in": 3600
        });

        let token_data = flow.extract_token_data(&token_response, None)?;
        assert_eq!(token_data.access_token, "test-access-token");
        assert_eq!(
            token_data.refresh_token,
            Some("test-refresh-token".to_string())
        );
        assert!(token_data.expires_at.is_some());

        // Test with invalid expires_at format
        let token_response = serde_json::json!({
            "access_token": "invalid-format-token",
            "refresh_token": "invalid-format-refresh",
            "expires_at": "invalid-date-format"
        });

        let token_data = flow.extract_token_data(&token_response, None)?;
        assert_eq!(token_data.access_token, "invalid-format-token");
        assert_eq!(
            token_data.refresh_token,
            Some("invalid-format-refresh".to_string())
        );
        assert!(token_data.expires_at.is_some());

        Ok(())
    }
}
