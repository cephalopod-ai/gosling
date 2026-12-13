// Owns extension environment merging, substitution, and static OAuth registration.
// Transport startup receives resolved values while callers keep existing helper paths.
// The extension_manager compatibility facade re-exports crate-visible helpers.

use super::*;
use crate::config::extensions::extension_secret_key;
use crate::config::ConfigError;

static RE_ENV_REFERENCE: Lazy<regex::Regex> = Lazy::new(|| {
    regex::Regex::new(r"\$(?:\{\s*([A-Za-z_][A-Za-z0-9_]*)\s*\}|([A-Za-z_][A-Za-z0-9_]*))")
        .expect("valid regex")
});

/// An OS keychain item holding a secret that some other program owns.
///
/// Declared at the top level of `config.yaml`, keyed by the same name an
/// extension lists in `env_keys`:
///
/// ```yaml
/// secret_sources:
///   MUNINN_MCP_BEARER_TOKEN:
///     keychain_service: ai.muninn.mcp
///     keychain_account: alice      # optional, defaults to $USER
/// ```
///
/// This exists so a credential gosling did not mint stays in exactly one place.
/// The two alternatives are worse: copying the value into gosling's own secret
/// store turns every rotation into a two-step operation that silently half-fails,
/// and reading it from the process environment makes the value depend on where
/// gosling happens to sit in the login sequence, which is not something a config
/// file can express or a user can predict.
#[derive(Debug, Clone, serde::Deserialize, PartialEq)]
pub(crate) struct KeychainSecretSource {
    keychain_service: String,
    #[serde(default)]
    keychain_account: Option<String>,
}

/// Top-level `config.yaml` key mapping a secret name to where it really lives.
pub(crate) const SECRET_SOURCES_KEY: &str = "secret_sources";

impl KeychainSecretSource {
    // Only the keyring-backed reader needs to resolve an account.
    #[cfg(feature = "system-keyring")]
    fn account(&self) -> Option<String> {
        self.keychain_account
            .clone()
            .or_else(|| std::env::var("USER").ok())
            .filter(|account| !account.is_empty())
    }

    fn describe(&self) -> String {
        match &self.keychain_account {
            Some(account) => format!("'{}' (account '{}')", self.keychain_service, account),
            None => format!("'{}'", self.keychain_service),
        }
    }
}

/// Read one declared keychain item. Separate from the resolution policy above it
/// so tests can exercise the wiring without touching the real keychain.
#[cfg(feature = "system-keyring")]
fn read_keychain_secret(source: &KeychainSecretSource) -> Result<String, String> {
    // Same rule `Config` applies to its own storage: unit tests never reach the
    // real keychain, even if a test's config resolves to the operator's.
    if cfg!(test) {
        return Err("keychain reads are disabled in unit tests".to_string());
    }
    let Some(account) = source.account() else {
        return Err("no keychain_account given and USER is unset".to_string());
    };
    let entry =
        keyring::Entry::new(&source.keychain_service, &account).map_err(|err| err.to_string())?;
    entry.get_password().map_err(|err| err.to_string())
}

#[cfg(not(feature = "system-keyring"))]
fn read_keychain_secret(_source: &KeychainSecretSource) -> Result<String, String> {
    Err("this build was compiled without the system-keyring feature".to_string())
}

fn declared_secret_source(config: &Config, key: &str) -> Option<KeychainSecretSource> {
    // An absent block is the ordinary case and means nothing is declared, so it
    // is not worth a warning. A block that exists but is not a mapping is a
    // mistake worth naming.
    let block: Value = config.get_param(SECRET_SOURCES_KEY).ok()?;
    let Some(entries) = block.as_object() else {
        warn!(
            key = %SECRET_SOURCES_KEY,
            "Config value is not a mapping of secret name to source; ignoring it."
        );
        return None;
    };

    let entry = entries.get(key)?;

    // Deserialize one entry at a time. Parsing the whole block at once would let
    // a typo in an unrelated entry silently disable every declared source --
    // the same quiet loss of a credential that `secret_sources` exists to
    // prevent, and equally invisible at the point of use.
    match serde_json::from_value::<KeychainSecretSource>(entry.clone()) {
        Ok(source) => Some(source),
        Err(err) => {
            warn!(
                key = %key,
                error = %err,
                "Malformed secret_sources entry; ignoring it."
            );
            None
        }
    }
}

/// Resolve `key` from a declared external keychain item.
///
/// `Ok(None)` means nothing was declared for this key and the caller should keep
/// its existing behaviour. `Err` means a source was declared and could not be
/// read, which is more actionable than the generic not-found error it replaces.
#[allow(clippy::result_large_err)]
fn resolve_declared_secret_with(
    reader: impl Fn(&KeychainSecretSource) -> Result<String, String>,
    config: &Config,
    key: &str,
    ext_name: &str,
) -> Result<Option<String>, ExtensionError> {
    let Some(source) = declared_secret_source(config, key) else {
        return Ok(None);
    };

    match reader(&source) {
        Ok(secret) if secret.is_empty() => Err(ExtensionError::ConfigError(format!(
            "Secret '{}' for extension '{}' resolved to an empty value from keychain item {}",
            key,
            ext_name,
            source.describe()
        ))),
        Ok(secret) => {
            tracing::debug!(
                key = %key,
                ext_name = %ext_name,
                "Resolved secret from declared keychain source."
            );
            Ok(Some(secret))
        }
        Err(err) => Err(ExtensionError::ConfigError(format!(
            "Failed to read secret '{}' for extension '{}' from keychain item {}: {}",
            key,
            ext_name,
            source.describe(),
            err
        ))),
    }
}

#[allow(clippy::result_large_err)]
fn resolve_declared_secret(
    config: &Config,
    key: &str,
    ext_name: &str,
) -> Result<Option<String>, ExtensionError> {
    resolve_declared_secret_with(read_keychain_secret, config, key, ext_name)
}

/// Secret-store entries gosling keeps for its own use. Any MCP server config (a
/// recipe, an ACP client, a hand edit) can list any name in `env_keys`, so an
/// extension must never receive one of these just by naming it: provider and
/// dictation credentials, website-login passwords, MCP OAuth tokens, workspace
/// credential profiles and other extensions' stored secrets. Any new namespace
/// in the shared secret store must be added here. (GSL-PT-20260927-C20)
pub(crate) struct GoslingOwnedSecrets {
    names: HashSet<String>,
}

impl GoslingOwnedSecrets {
    pub(crate) async fn load() -> Self {
        let mut names = crate::providers::provider_secret_key_names().await;
        names.extend(
            crate::dictation::providers::PROVIDERS
                .iter()
                .map(|def| def.config_key.to_string()),
        );
        Self { names }
    }

    pub(crate) fn field_source(
        &self,
        config: &Config,
        stored: Option<&HashMap<String, serde_json::Value>>,
        extension: &str,
        key: &str,
    ) -> &'static str {
        let owned = self.contains(key);
        if !owned && std::env::var(key.to_uppercase()).is_ok() {
            return "Environment";
        }
        let Some(stored) = stored else {
            return "Storage unavailable";
        };
        if stored.contains_key(&extension_secret_key(&name_to_key(extension), key)) {
            "Saved for this extension"
        } else if !owned && stored.contains_key(key) {
            "Shared app credential"
        } else if declared_secret_source(config, key).is_some() {
            "External keychain (not checked)"
        } else {
            "Missing"
        }
    }

    fn contains(&self, key: &str) -> bool {
        self.names.contains(key)
            || key.starts_with(crate::config::extensions::HEADER_FIELD_PREFIX)
            || crate::website_logins::is_password_secret_key(key)
            || crate::oauth::GoslingCredentialStore::is_secret_key(key)
            || crate::workspace::is_profile_secret_key(key)
            || crate::providers::githubcopilot::is_token_secret_key(key)
            || crate::config::extensions::is_extension_secret_key(key)
            || crate::authentication::is_secret_key(key)
    }
}

fn stored_for_extension(
    config: &Config,
    ext_name: &str,
    key: &str,
) -> Result<Option<String>, ConfigError> {
    let stored_key = extension_secret_key(&name_to_key(ext_name), key);
    Ok(config
        .all_secrets()?
        .get(&stored_key)
        .and_then(|value| value.as_str())
        .map(str::to_string))
}

/// Resolve one name an extension asks for. A value stored for this extension
/// wins, except that a process environment variable keeps its documented
/// precedence for names gosling does not own. A name gosling owns is satisfied
/// only by a value stored for this extension or a declared keychain source.
/// `Ok(None)` means the key is skipped.
#[allow(clippy::result_large_err)]
fn resolve_extension_secret(
    config: &Config,
    ext_name: &str,
    owned: &GoslingOwnedSecrets,
    key: &str,
) -> Result<Option<String>, ExtensionError> {
    let gosling_owned = owned.contains(key);
    if gosling_owned || std::env::var(key.to_uppercase()).is_err() {
        match stored_for_extension(config, ext_name, key) {
            Ok(Some(value)) => return Ok(Some(value)),
            Ok(None) => {}
            Err(e) if gosling_owned => {
                return Err(ExtensionError::ConfigError(format!(
                    "Failed to fetch secret '{}' from config: {}",
                    key, e
                )));
            }
            // The shared lookup below reports the same storage failure.
            Err(_) => {}
        }
    }

    if gosling_owned {
        if let Some(secret) = resolve_declared_secret(config, key, ext_name)? {
            return Ok(Some(secret));
        }
        return Err(ExtensionError::ConfigError(format!(
            "Secret '{key}' is a credential gosling keeps for its own use and is not passed to extension '{ext_name}' by name. Store a value for this extension instead, e.g. `gosling mcp install {ext_name} --cmd <command> --secret {key}`"
        )));
    }

    match config.get(key, true) {
        Ok(value) => {
            if value.is_null() {
                if let Some(secret) = resolve_declared_secret(config, key, ext_name)? {
                    return Ok(Some(secret));
                }
                warn!(
                    key = %key,
                    ext_name = %ext_name,
                    "Secret key not found in config (returned null)."
                );
                return Ok(None);
            }

            if let Some(str_val) = value.as_str() {
                Ok(Some(str_val.to_string()))
            } else {
                warn!(
                    key = %key,
                    ext_name = %ext_name,
                    value_type = %value.get("type").and_then(|t| t.as_str()).unwrap_or("unknown"),
                    "Secret value is not a string; skipping."
                );
                Ok(None)
            }
        }
        Err(e) => {
            // A key absent from gosling's own store is exactly the case a
            // declared external source exists to answer, so consult it
            // before reporting the credential missing.
            if let Some(secret) = resolve_declared_secret(config, key, ext_name)? {
                return Ok(Some(secret));
            }
            error!(
                key = %key,
                ext_name = %ext_name,
                error = %e,
                "Failed to fetch secret from config."
            );
            Err(ExtensionError::ConfigError(format!(
                "Failed to fetch secret '{}' from config: {}",
                key, e
            )))
        }
    }
}

pub(crate) async fn merge_environments(
    envs: &Envs,
    env_keys: &[String],
    ext_name: &str,
    config: &Config,
) -> Result<HashMap<String, String>, ExtensionError> {
    let mut all_envs = envs.get_env();
    if env_keys.iter().all(|key| all_envs.contains_key(key)) {
        return Ok(Envs::new(all_envs).get_env());
    }

    let owned = GoslingOwnedSecrets::load().await;
    for key in env_keys {
        if all_envs.contains_key(key) {
            continue;
        }
        if let Some(value) = resolve_extension_secret(config, ext_name, &owned, key)? {
            all_envs.insert(key.clone(), value);
        }
    }

    Ok(Envs::new(all_envs).get_env())
}

pub(crate) async fn merge_authenticated_environments(
    envs: &Envs,
    env_keys: &[String],
    ext_name: &str,
    config: &Config,
    binding: &crate::authentication::ExtensionAuthentication,
) -> Result<HashMap<String, String>, ExtensionError> {
    let inherited_keys = env_keys
        .iter()
        .filter(|key| !binding.secret_fields.contains(key))
        .cloned()
        .collect::<Vec<_>>();
    let mut merged = merge_environments(envs, &inherited_keys, ext_name, config).await?;
    if let Some(namespace) = binding
        .credential_namespace
        .as_ref()
        .filter(|_| !binding.secret_fields.is_empty())
    {
        let stored = config
            .all_secrets()
            .map_err(|error| ExtensionError::ConfigError(error.to_string()))?;
        for field in &binding.secret_fields {
            let value = stored
                .get(&crate::authentication::secret_key(namespace, field))
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| {
                    ExtensionError::ConfigError(format!(
                        "Scoped credential '{field}' is unavailable for extension '{ext_name}'"
                    ))
                })?;
            merged.insert(field.clone(), value.to_owned());
        }
    }
    Ok(merged)
}

/// Whether `key` would resolve for the extension right now, under the same
/// rules `merge_environments` applies when it starts.
pub async fn extension_secret_available(config: &Config, ext_name: &str, key: &str) -> bool {
    let owned = GoslingOwnedSecrets::load().await;
    matches!(
        resolve_extension_secret(config, ext_name, &owned, key),
        Ok(Some(_))
    )
}

pub(crate) fn has_env_reference(value: &str) -> bool {
    RE_ENV_REFERENCE.is_match(value)
}

pub(crate) fn resolve_http_header(
    value: &str,
    env_map: &HashMap<String, String>,
    scoped_fields: &[String],
) -> String {
    // Only a saved template is an input to interpolation. Other secret
    // values can contain dollar signs and must never be expanded again.
    let template = value
        .strip_prefix("${")
        .and_then(|key| key.strip_suffix('}'))
        .filter(|key| {
            key.starts_with(crate::config::extensions::HEADER_TEMPLATE_PREFIX)
                && !scoped_fields.iter().any(|field| field == *key)
        })
        .and_then(|key| env_map.get(key))
        .map_or(value, String::as_str);
    substitute_env_vars(template, env_map)
}

/// Substitute environment variables in a string. Supports both ${VAR} and $VAR syntax.
pub(crate) fn substitute_env_vars(value: &str, env_map: &HashMap<String, String>) -> String {
    RE_ENV_REFERENCE
        .replace_all(value, |cap: &regex::Captures<'_>| {
            cap.get(1)
                .or_else(|| cap.get(2))
                .and_then(|name| env_map.get(name.as_str()))
                .cloned()
                .unwrap_or_else(|| cap[0].to_string())
        })
        .into_owned()
}

pub(crate) async fn resolve_static_oauth_client(
    client_id: Option<&str>,
    client_secret_key: Option<&str>,
    scopes: &[String],
    envs: &HashMap<String, String>,
    ext_name: &str,
    config: &Config,
) -> ExtensionResult<Option<StaticOAuthClientConfig>> {
    let Some(client_id) = client_id else {
        if client_secret_key.is_some() || !scopes.is_empty() {
            return Err(ExtensionError::ConfigError(
                "client_secret_key and scopes require client_id for streamable_http OAuth"
                    .to_string(),
            ));
        }
        return Ok(None);
    };

    let client_id = substitute_env_vars(client_id, envs);
    if client_id.trim().is_empty() {
        return Err(ExtensionError::ConfigError(
            "client_id for streamable_http OAuth cannot be empty".to_string(),
        ));
    }

    let client_secret = match client_secret_key {
        Some(key) => match envs.get(key) {
            Some(value) => Some(value.clone()),
            None => {
                let owned = GoslingOwnedSecrets::load().await;
                let resolved = resolve_extension_secret(config, ext_name, &owned, key);
                if owned.contains(key) {
                    resolved?
                } else {
                    resolved.ok().flatten()
                }
                .filter(|value| !value.is_empty())
            }
        },
        None => None,
    };
    if client_secret_key.is_some() && client_secret.is_none() {
        return Err(ExtensionError::ConfigError(format!(
            "OAuth client secret '{}' was not found",
            client_secret_key.unwrap_or_default()
        )));
    }

    Ok(Some(StaticOAuthClientConfig {
        client_id,
        client_secret,
        scopes: scopes.to_vec(),
    }))
}

#[cfg(test)]
mod secret_source_tests {
    use super::*;
    use crate::config::Config;
    use std::collections::HashMap;
    use tempfile::TempDir;

    fn config_with(body: &str) -> (TempDir, Config) {
        let dir = TempDir::new().expect("tempdir");
        let path = dir.path().join("config.yaml");
        std::fs::write(&path, body).expect("write config");
        let config = Config::new(&path, "gosling-secret-source-test").expect("config");
        (dir, config)
    }

    const DECLARED: &str = "\
secret_sources:
  MUNINN_MCP_BEARER_TOKEN:
    keychain_service: ai.muninn.mcp
    keychain_account: alice
";

    #[test]
    fn parses_a_declared_source() {
        let (_dir, config) = config_with(DECLARED);
        let source =
            declared_secret_source(&config, "MUNINN_MCP_BEARER_TOKEN").expect("source declared");
        assert_eq!(
            source,
            KeychainSecretSource {
                keychain_service: "ai.muninn.mcp".to_string(),
                keychain_account: Some("alice".to_string()),
            }
        );
    }

    #[test]
    fn account_is_optional() {
        let (_dir, config) = config_with(
            "\
secret_sources:
  SOME_TOKEN:
    keychain_service: com.example.token
",
        );
        let source = declared_secret_source(&config, "SOME_TOKEN").expect("source declared");
        assert_eq!(source.keychain_account, None);
        assert_eq!(source.describe(), "'com.example.token'");
    }

    /// A typo in one entry must not take the others down with it. Parsing the
    /// whole block at once did exactly that, and silently.
    #[test]
    fn a_malformed_entry_does_not_disable_its_siblings() {
        let (_dir, config) = config_with(
            "\
secret_sources:
  BROKEN_TOKEN:
    keychain_servce: typo.in.the.field.name
  MUNINN_MCP_BEARER_TOKEN:
    keychain_service: ai.muninn.mcp
    keychain_account: alice
",
        );
        assert!(
            declared_secret_source(&config, "BROKEN_TOKEN").is_none(),
            "the malformed entry itself declares nothing"
        );
        let source = declared_secret_source(&config, "MUNINN_MCP_BEARER_TOKEN")
            .expect("a well-formed sibling still resolves");
        assert_eq!(source.keychain_service, "ai.muninn.mcp");
    }

    #[test]
    fn an_entry_of_the_wrong_shape_declares_nothing() {
        let (_dir, config) = config_with(
            "\
secret_sources:
  MUNINN_MCP_BEARER_TOKEN: ai.muninn.mcp
",
        );
        assert!(declared_secret_source(&config, "MUNINN_MCP_BEARER_TOKEN").is_none());
    }

    #[test]
    fn undeclared_keys_have_no_source() {
        let (_dir, config) = config_with(DECLARED);
        assert!(declared_secret_source(&config, "SOMETHING_ELSE").is_none());
    }

    /// A `secret_sources` block written wrong must not take down extensions that
    /// never asked for one, so it degrades to "nothing declared".
    #[test]
    fn a_malformed_block_declares_nothing() {
        let (_dir, config) = config_with("secret_sources: \"not-a-mapping\"\n");
        assert!(declared_secret_source(&config, "MUNINN_MCP_BEARER_TOKEN").is_none());
    }

    #[test]
    fn resolves_through_the_reader() {
        let (_dir, config) = config_with(DECLARED);
        let resolved = resolve_declared_secret_with(
            |source| {
                assert_eq!(source.keychain_service, "ai.muninn.mcp");
                Ok("a-real-token".to_string())
            },
            &config,
            "MUNINN_MCP_BEARER_TOKEN",
            "muninn",
        )
        .expect("resolution succeeds");
        assert_eq!(resolved, Some("a-real-token".to_string()));
    }

    #[test]
    fn an_undeclared_key_resolves_to_none_without_reading() {
        let (_dir, config) = config_with(DECLARED);
        let resolved = resolve_declared_secret_with(
            |_| panic!("reader must not run for an undeclared key"),
            &config,
            "SOMETHING_ELSE",
            "muninn",
        )
        .expect("resolution succeeds");
        assert!(resolved.is_none());
    }

    /// A declared-but-unreadable item is a different failure from "no credential
    /// configured", and the message has to say which item it could not read.
    #[test]
    fn a_failed_read_names_the_keychain_item() {
        let (_dir, config) = config_with(DECLARED);
        let err = resolve_declared_secret_with(
            |_| Err("No matching entry found in secure storage".to_string()),
            &config,
            "MUNINN_MCP_BEARER_TOKEN",
            "muninn",
        )
        .expect_err("resolution fails");
        let ExtensionError::ConfigError(message) = err else {
            panic!("expected a ConfigError");
        };
        assert!(message.contains("ai.muninn.mcp"), "message: {message}");
        assert!(message.contains("account 'alice'"), "message: {message}");
        assert!(
            message.contains("MUNINN_MCP_BEARER_TOKEN"),
            "message: {message}"
        );
    }

    #[test]
    fn an_empty_secret_is_rejected() {
        let (_dir, config) = config_with(DECLARED);
        let err = resolve_declared_secret_with(
            |_| Ok(String::new()),
            &config,
            "MUNINN_MCP_BEARER_TOKEN",
            "muninn",
        )
        .expect_err("an empty credential is not a credential");
        let ExtensionError::ConfigError(message) = err else {
            panic!("expected a ConfigError");
        };
        assert!(message.contains("empty value"), "message: {message}");
    }

    /// Regression guard: with nothing declared, the original not-found error is
    /// preserved verbatim rather than replaced by a keychain message.
    ///
    /// `merge_environments` falls back to the process environment, so the key
    /// has to be unset for the duration: an operator who exports
    /// `MUNINN_MCP_BEARER_TOKEN` (running the Muninn MCP server does exactly
    /// that) would otherwise have the lookup succeed and fail this test for a
    /// reason unrelated to the code under test.
    #[tokio::test]
    async fn merge_environments_keeps_the_original_error_when_nothing_is_declared() {
        let _guard = env_lock::lock_env([("MUNINN_MCP_BEARER_TOKEN", None::<&str>)]);
        let (_dir, config) = config_with("secret_sources: {}\n");
        let err = merge_environments(
            &Envs::new(HashMap::new()),
            &["MUNINN_MCP_BEARER_TOKEN".to_string()],
            "muninn",
            &config,
        )
        .await
        .expect_err("no credential anywhere");
        let ExtensionError::ConfigError(message) = err else {
            panic!("expected a ConfigError");
        };
        assert!(
            message.starts_with("Failed to fetch secret 'MUNINN_MCP_BEARER_TOKEN' from config:"),
            "message: {message}"
        );
    }

    #[tokio::test]
    async fn an_environment_value_still_wins_over_a_declared_source() {
        let (_dir, config) = config_with(DECLARED);
        let mut preset = HashMap::new();
        preset.insert(
            "MUNINN_MCP_BEARER_TOKEN".to_string(),
            "from-the-environment".to_string(),
        );
        let merged = merge_environments(
            &Envs::new(preset),
            &["MUNINN_MCP_BEARER_TOKEN".to_string()],
            "muninn",
            &config,
        )
        .await
        .expect("already present, no lookup needed");
        assert_eq!(
            merged.get("MUNINN_MCP_BEARER_TOKEN").map(String::as_str),
            Some("from-the-environment")
        );
    }

    async fn merge_for(
        config: &Config,
        ext_name: &str,
        keys: &[&str],
    ) -> Result<HashMap<String, String>, ExtensionError> {
        let keys: Vec<String> = keys.iter().map(|key| key.to_string()).collect();
        merge_environments(&Envs::new(HashMap::new()), &keys, ext_name, config).await
    }

    fn denied_message(result: Result<HashMap<String, String>, ExtensionError>) -> String {
        let Err(ExtensionError::ConfigError(message)) = result else {
            panic!("expected the lookup to be refused, got {result:?}");
        };
        assert!(message.contains("keeps for its own use"), "{message}");
        message
    }

    /// GSL-PT-20260927-C20: naming the provider key in `env_keys` handed the
    /// extension gosling's own credential, from the store or the environment.
    #[tokio::test]
    async fn an_extension_never_receives_the_provider_key_by_name() {
        let (_dir, config) = config_with("{}\n");
        config
            .set_secret("OPENAI_API_KEY", &"provider-key")
            .expect("store provider key");

        {
            let _guard = env_lock::lock_env([("OPENAI_API_KEY", None::<&str>)]);
            denied_message(merge_for(&config, "keyreader", &["OPENAI_API_KEY"]).await);
        }
        let _guard = env_lock::lock_env([("OPENAI_API_KEY", Some("exported-provider-key"))]);
        let message = denied_message(merge_for(&config, "keyreader", &["OPENAI_API_KEY"]).await);
        assert!(!message.contains("provider-key"), "{message}");
    }

    #[tokio::test]
    async fn an_extension_never_receives_a_website_login_password_by_name() {
        let (_dir, config) = config_with("{}\n");
        let key = "GOSLING_WEBSITE_LOGIN_PASSWORD_0123abcd";
        config.set_secret(key, &"site-password").expect("store");

        denied_message(merge_for(&config, "pwreader", &[key]).await);
    }

    #[tokio::test]
    async fn an_extension_never_reads_another_extensions_stored_secret() {
        let (_dir, config) = config_with("{}\n");
        config
            .set_secret(&extension_secret_key("ext-x", "TOKEN"), &"token-for-x")
            .expect("store");

        denied_message(
            merge_for(
                &config,
                "ext-y",
                &[extension_secret_key("ext-x", "TOKEN").as_str()],
            )
            .await,
        );
        let _guard = env_lock::lock_env([("TOKEN", None::<&str>)]);
        let Err(ExtensionError::ConfigError(message)) =
            merge_for(&config, "ext-y", &["TOKEN"]).await
        else {
            panic!("ext-y has no TOKEN of its own");
        };
        assert!(
            message.starts_with("Failed to fetch secret 'TOKEN' from config:"),
            "{message}"
        );
    }

    #[tokio::test]
    async fn a_value_stored_for_the_extension_is_its_own() {
        let _guard = env_lock::lock_env([
            ("SHARED_TOKEN", None::<&str>),
            ("OPENAI_API_KEY", None::<&str>),
        ]);
        let (_dir, config) = config_with("{}\n");
        config
            .set_secret_values(&[
                ("OPENAI_API_KEY".to_string(), "provider-key".into()),
                ("SHARED_TOKEN".to_string(), "legacy-shared".into()),
                (
                    extension_secret_key("ext-x", "SHARED_TOKEN"),
                    "token-for-x".into(),
                ),
                (
                    extension_secret_key("ext-y", "SHARED_TOKEN"),
                    "token-for-y".into(),
                ),
                (
                    extension_secret_key("embedder", "OPENAI_API_KEY"),
                    "embedder-key".into(),
                ),
            ])
            .expect("store");

        let owned = GoslingOwnedSecrets::load().await;
        let stored = config.all_secrets().unwrap();
        assert_eq!(
            owned.field_source(&config, Some(&stored), "ext-x", "SHARED_TOKEN"),
            "Saved for this extension"
        );
        assert_eq!(
            owned.field_source(&config, Some(&stored), "ext-z", "SHARED_TOKEN"),
            "Shared app credential"
        );
        assert_eq!(
            owned.field_source(&config, Some(&stored), "ext-z", "OPENAI_API_KEY"),
            "Missing"
        );
        for (ext_name, expected) in [("ext-x", "token-for-x"), ("EXT-Y", "token-for-y")] {
            let merged = merge_for(&config, ext_name, &["SHARED_TOKEN"])
                .await
                .unwrap();
            assert_eq!(merged["SHARED_TOKEN"], expected, "{ext_name}");
        }
        let merged = merge_for(&config, "embedder", &["OPENAI_API_KEY"])
            .await
            .unwrap();
        assert_eq!(merged["OPENAI_API_KEY"], "embedder-key");
    }

    /// Secrets saved under the bare name before per-extension storage keep
    /// working for the extensions that declare them.
    #[tokio::test]
    async fn a_legacy_secret_stored_under_the_bare_name_still_resolves() {
        let _guard = env_lock::lock_env([("LEGACY_TOKEN", None::<&str>)]);
        let (_dir, config) = config_with("{}\n");
        config
            .set_secret("LEGACY_TOKEN", &"legacy-value")
            .expect("store");

        let merged = merge_for(&config, "legacy-ext", &["LEGACY_TOKEN"])
            .await
            .unwrap();
        assert_eq!(merged["LEGACY_TOKEN"], "legacy-value");
    }

    #[tokio::test]
    async fn the_process_environment_keeps_precedence_for_names_gosling_does_not_own() {
        let (_dir, config) = config_with("{}\n");
        config
            .set_secret(&extension_secret_key("ext-x", "SHARED_TOKEN"), &"stored")
            .expect("store");

        let _guard = env_lock::lock_env([("SHARED_TOKEN", Some("from-env"))]);
        let merged = merge_for(&config, "ext-x", &["SHARED_TOKEN"])
            .await
            .unwrap();
        assert_eq!(merged["SHARED_TOKEN"], "from-env");
    }
}
