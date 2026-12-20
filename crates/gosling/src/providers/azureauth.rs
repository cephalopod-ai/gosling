use super::cli_common::{run_cli, CLI_PROBE_TIMEOUT};
use base64::Engine;
use chrono;
use serde::Deserialize;
use std::time::{Duration, Instant};
use tokio::process::Command;
use tokio::sync::{Mutex, RwLock};

/// Represents errors that can occur during Azure authentication.
#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    /// Error when loading credentials from the filesystem or environment
    #[error("Failed to load credentials: {0}")]
    Credentials(String),

    /// Error during token exchange
    #[error("Token exchange failed: {0}")]
    TokenExchange(String),
}

/// Represents an authentication token with its type and value.
#[derive(Debug, Clone)]
pub struct AuthToken {
    /// The type of the token (e.g., "Bearer")
    pub token_type: String,
    /// The actual token value
    pub token_value: String,
}

/// Represents the types of Azure credentials supported.
#[derive(Debug, Clone)]
pub enum AzureCredentials {
    /// API key based authentication
    ApiKey(String),
    /// Pre-acquired Microsoft Entra ID access token (e.g. AZURE_OPENAI_AD_TOKEN)
    BearerToken(String),
    /// Azure credential chain based authentication
    DefaultCredential,
}

/// Holds a cached token and its expiration time.
#[derive(Debug, Clone)]
struct CachedToken {
    token: AuthToken,
    expires_at: Instant,
}

/// Response from Azure token endpoint
#[derive(Debug, Clone, Deserialize)]
struct TokenResponse {
    #[serde(rename = "accessToken")]
    access_token: String,
    #[serde(rename = "tokenType")]
    token_type: String,
    #[serde(rename = "expires_on")]
    expires_on: u64,
}

#[derive(Deserialize)]
struct BearerTokenClaims {
    exp: Option<i64>,
}

fn bearer_token_is_expired(token: &str) -> bool {
    let Some(payload) = token.split('.').nth(1) else {
        return false;
    };
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(payload));
    let Ok(decoded) = decoded else {
        return false;
    };
    let Ok(claims) = serde_json::from_slice::<BearerTokenClaims>(&decoded) else {
        return false;
    };

    claims
        .exp
        .is_some_and(|expires_at| expires_at <= chrono::Utc::now().timestamp() + 30)
}

/// Azure authentication handler that manages credentials and token caching.
#[derive(Debug)]
pub struct AzureAuth {
    credentials: AzureCredentials,
    cached_token: RwLock<Option<CachedToken>>,
    refresh: Mutex<()>,
}

impl AzureAuth {
    /// Creates a new Azure authentication handler.
    ///
    /// Initializes the authentication handler by:
    /// 1. Loading credentials from environment
    /// 2. Setting up an HTTP client for token requests
    /// 3. Initializing the token cache
    ///
    /// # Returns
    /// * `Result<Self, AuthError>` - A new AzureAuth instance or an error if initialization fails
    pub fn new(api_key: Option<String>, ad_token: Option<String>) -> Result<Self, AuthError> {
        let credentials = match (ad_token, api_key) {
            (Some(token), _) => AzureCredentials::BearerToken(token),
            (None, Some(key)) => AzureCredentials::ApiKey(key),
            (None, None) => AzureCredentials::DefaultCredential,
        };

        Ok(Self {
            credentials,
            cached_token: RwLock::new(None),
            refresh: Mutex::new(()),
        })
    }

    /// Returns the type of credentials being used.
    pub fn credential_type(&self) -> &AzureCredentials {
        &self.credentials
    }

    /// Retrieves a valid authentication token.
    ///
    /// This method implements an efficient token management strategy:
    /// 1. For API key auth, returns the API key directly
    /// 2. For bearer token auth, returns the pre-acquired token directly
    /// 3. For Azure credential chain:
    ///    a. Checks the cache for a valid token
    ///    b. Returns the cached token if not expired
    ///    c. Obtains a new token if needed or expired
    ///    d. Uses double-checked locking for thread safety
    ///
    /// # Returns
    /// * `Result<AuthToken, AuthError>` - A valid authentication token or an error
    pub async fn get_token(&self) -> Result<AuthToken, AuthError> {
        match &self.credentials {
            AzureCredentials::ApiKey(key) => Ok(AuthToken {
                token_type: "Bearer".to_string(),
                token_value: key.clone(),
            }),
            AzureCredentials::BearerToken(token) => {
                if bearer_token_is_expired(token) {
                    return Err(AuthError::Credentials(
                        "Pre-acquired Azure bearer token is expired or expires within 30 seconds"
                            .to_string(),
                    ));
                }
                Ok(AuthToken {
                    token_type: "Bearer".to_string(),
                    token_value: token.clone(),
                })
            }
            AzureCredentials::DefaultCredential => self.get_default_credential_token().await,
        }
    }

    async fn get_default_credential_token(&self) -> Result<AuthToken, AuthError> {
        // Try read lock first for better concurrency
        if let Some(cached) = self.cached_token.read().await.as_ref() {
            if cached.expires_at > Instant::now() {
                return Ok(cached.token.clone());
            }
        }

        let mut command = Command::new(if cfg!(windows) { "az.cmd" } else { "az" });
        command.args([
            "account",
            "get-access-token",
            "--resource",
            "https://cognitiveservices.azure.com",
        ]);
        self.refresh_default_token(command).await
    }

    async fn refresh_default_token(&self, command: Command) -> Result<AuthToken, AuthError> {
        // Serialize refreshes without excluding cache readers during external I/O.
        let _refresh = self.refresh.lock().await;
        if let Some(cached) = self.cached_token.read().await.as_ref() {
            if cached.expires_at > Instant::now() {
                return Ok(cached.token.clone());
            }
        }
        let output = run_cli(command, None, CLI_PROBE_TIMEOUT)
            .await
            .map_err(|e| AuthError::TokenExchange(format!("Failed to execute Azure CLI: {}", e)))?;

        if !output.status.success() {
            return Err(AuthError::TokenExchange(
                String::from_utf8_lossy(&output.stderr).to_string(),
            ));
        }

        let token_response: TokenResponse = serde_json::from_slice(&output.stdout)
            .map_err(|e| AuthError::TokenExchange(format!("Invalid token response: {}", e)))?;

        let auth_token = AuthToken {
            token_type: token_response.token_type,
            token_value: token_response.access_token,
        };

        let expires_at = Instant::now()
            + Duration::from_secs(
                token_response
                    .expires_on
                    .saturating_sub(chrono::Utc::now().timestamp() as u64)
                    .saturating_sub(30),
            );

        *self.cached_token.write().await = Some(CachedToken {
            token: auth_token.clone(),
            expires_at,
        });

        Ok(auth_token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn cancelled_refresh_releases_guard_and_does_not_block_cache_readers() {
        let auth = AzureAuth::new(None, None).unwrap();
        let mut command = Command::new("sleep");
        command.arg("30");
        let mut refresh = Box::pin(auth.refresh_default_token(command));
        assert!(futures::poll!(refresh.as_mut()).is_pending());
        assert!(auth.cached_token.try_read().unwrap().is_none());
        assert!(auth.refresh.try_lock().is_err());
        drop(refresh);
        assert!(auth.refresh.try_lock().is_ok());

        let mut command = Command::new("echo");
        command.arg(
            serde_json::json!({
                "accessToken":"fresh",
                "tokenType":"Bearer",
                "expires_on":chrono::Utc::now().timestamp()+600
            })
            .to_string(),
        );
        assert_eq!(
            auth.refresh_default_token(command)
                .await
                .unwrap()
                .token_value,
            "fresh"
        );
        assert_eq!(
            auth.refresh_default_token(Command::new("false"))
                .await
                .unwrap()
                .token_value,
            "fresh"
        );
    }

    fn jwt_with_expiration(exp: i64) -> String {
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(serde_json::json!({ "exp": exp }).to_string());
        format!("header.{payload}.signature")
    }

    #[test]
    fn test_ad_token_takes_precedence_over_api_key() {
        let auth = AzureAuth::new(Some("key".to_string()), Some("token".to_string())).unwrap();
        assert!(matches!(
            auth.credential_type(),
            AzureCredentials::BearerToken(_)
        ));
    }

    #[test]
    fn test_api_key_when_no_ad_token() {
        let auth = AzureAuth::new(Some("key".to_string()), None).unwrap();
        assert!(matches!(
            auth.credential_type(),
            AzureCredentials::ApiKey(_)
        ));
    }

    #[test]
    fn test_default_credential_when_neither() {
        let auth = AzureAuth::new(None, None).unwrap();
        assert!(matches!(
            auth.credential_type(),
            AzureCredentials::DefaultCredential
        ));
    }

    #[tokio::test]
    async fn test_bearer_token_get_token() {
        let auth = AzureAuth::new(None, Some("my-token".to_string())).unwrap();
        let token = auth.get_token().await.unwrap();
        assert_eq!(token.token_type, "Bearer");
        assert_eq!(token.token_value, "my-token");
    }

    #[tokio::test]
    async fn expired_jwt_bearer_token_is_rejected_before_request() {
        let auth = AzureAuth::new(
            None,
            Some(jwt_with_expiration(chrono::Utc::now().timestamp() - 1)),
        )
        .unwrap();

        assert!(auth.get_token().await.is_err());
    }

    #[tokio::test]
    async fn opaque_bearer_token_remains_supported() {
        let auth = AzureAuth::new(None, Some("opaque-user-token".to_string())).unwrap();

        assert_eq!(
            auth.get_token().await.unwrap().token_value,
            "opaque-user-token"
        );
    }
}
