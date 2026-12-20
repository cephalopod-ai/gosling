use super::base::{Config, ConfigError};
use crate::agents::extension::PLATFORM_EXTENSIONS;
use crate::agents::ExtensionConfig;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_yaml::Mapping;
use std::collections::HashSet;
use std::path::Path;
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use tracing::{info, warn};
use utoipa::ToSchema;

pub const DEFAULT_EXTENSION: &str = "developer";
pub const DEFAULT_EXTENSION_TIMEOUT: u64 = 300;
pub const DEFAULT_EXTENSION_STARTUP_TIMEOUT: u64 = 30;
pub const DEFAULT_EXTENSION_DESCRIPTION: &str = "";
pub const DEFAULT_DISPLAY_NAME: &str = "Developer";
const EXTENSIONS_CONFIG_KEY: &str = "extensions";
/// Secrets supplied for one extension live under that extension's key in the
/// shared secret store. Stored under the bare variable name, installing a second
/// extension (or one naming `OPENAI_API_KEY`) silently replaced another
/// extension's or the provider's credential. (GSL-PT-20260927-C20)
const EXTENSION_SECRET_KEY_PREFIX: &str = "extension-secret::";
static EXTENSION_MUTATION_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

pub fn extension_secret_key(extension_key: &str, env_key: &str) -> String {
    format!("{EXTENSION_SECRET_KEY_PREFIX}{extension_key}::{env_key}")
}

pub fn is_extension_secret_key(key: &str) -> bool {
    key.starts_with(EXTENSION_SECRET_KEY_PREFIX)
}

fn delete_extension_secrets(config: &Config, extension_key: &str) -> Result<(), ConfigError> {
    let prefix = extension_secret_key(extension_key, "");
    let owned: Vec<String> = config
        .all_secrets()?
        .into_keys()
        .filter(|key| key.starts_with(&prefix))
        .collect();
    config.delete_secret_values(&owned)
}

fn lock_extension_mutations() -> MutexGuard<'static, ()> {
    EXTENSION_MUTATION_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Deserialize, Serialize, Clone, ToSchema)]
pub struct ExtensionEntry {
    pub enabled: bool,
    /// Absolute directory paths this extension is scoped to.
    ///
    /// `None` or an empty list (the default, and what every config predating
    /// this field deserializes to) means the extension is available in every
    /// session regardless of working directory - unchanged from historical
    /// behavior. When non-empty, the extension is only made available to a
    /// session whose working directory is equal to, or a descendant of, one
    /// of these paths. See [`ExtensionEntry::is_active_for_cwd`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activation_paths: Option<Vec<String>>,
    #[serde(flatten)]
    pub config: ExtensionConfig,
}

impl ExtensionEntry {
    /// Returns true when this extension entry should be considered for a
    /// session whose working directory is `cwd`. See the `activation_paths`
    /// field docs for the exact matching semantics.
    pub fn is_active_for_cwd(&self, cwd: &Path) -> bool {
        extension_active_for_cwd(self.activation_paths.as_deref(), cwd)
    }
}

/// Core matcher behind [`ExtensionEntry::is_active_for_cwd`], split out as a
/// free function so it can be unit tested against raw path lists without
/// constructing a full `ExtensionEntry`.
///
/// `None`/empty `activation_paths` always match (backward compatible default).
/// Otherwise `cwd` must equal, or descend from, one of the listed paths. Both
/// sides are canonicalized before comparing so symlinks (e.g. macOS `/tmp` vs
/// `/private/tmp`) and trailing slashes don't cause false negatives; if a path
/// can't be canonicalized (e.g. it doesn't exist on this machine) the raw path
/// is used as a best-effort fallback instead of unconditionally failing the match.
pub(crate) fn extension_active_for_cwd(activation_paths: Option<&[String]>, cwd: &Path) -> bool {
    let Some(paths) = activation_paths else {
        return true;
    };
    if paths.is_empty() {
        return true;
    }

    let canonical_cwd = cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf());

    paths.iter().any(|raw_path| {
        let candidate = Path::new(raw_path.as_str());
        let canonical_candidate = candidate
            .canonicalize()
            .unwrap_or_else(|_| candidate.to_path_buf());
        canonical_cwd.starts_with(&canonical_candidate)
    })
}

pub fn name_to_key(name: &str) -> String {
    let mut result = String::with_capacity(name.len());
    for c in name.chars() {
        result.push(match c {
            c if c.is_ascii_alphanumeric() || c == '_' || c == '-' => c,
            c if c.is_whitespace() => continue,
            _ => '_',
        });
    }
    result.to_lowercase()
}

/// The host loads the planning extension itself and refuses any configured
/// copy, so a saved `planning` entry can only be listed, toggled, and then fail
/// to start on every session.
pub(crate) fn is_extension_available(config: &ExtensionConfig) -> bool {
    match config {
        ExtensionConfig::Platform { name, .. } => {
            let key = name_to_key(name);
            key != crate::agents::interaction_policy::PLANNING_EXTENSION_NAME
                && PLATFORM_EXTENSIONS.contains_key(key.as_str())
        }
        _ => true,
    }
}

fn parse_extensions_map(raw: &Mapping) -> IndexMap<String, ExtensionEntry> {
    let mut extensions_map = IndexMap::with_capacity(raw.len());
    for (k, v) in raw {
        let Some(key) = k.as_str() else {
            warn!(key = ?k, "Skipping malformed extension config entry");
            continue;
        };

        match serde_yaml::from_value::<ExtensionEntry>(v.clone()) {
            Ok(entry) => {
                if !is_extension_available(&entry.config) {
                    continue;
                }
                extensions_map.insert(key.to_string(), entry);
            }
            Err(err) => {
                info!(
                    key = %key,
                    error = %err,
                    "Skipping malformed extension config entry"
                );
            }
        }
    }

    extensions_map
}

fn get_extensions_map_with_config(config: &Config) -> IndexMap<String, ExtensionEntry> {
    let raw: Mapping = config
        .get_param(EXTENSIONS_CONFIG_KEY)
        .unwrap_or_else(|err| {
            warn!(
                "Failed to load {}: {err}. Falling back to empty object.",
                EXTENSIONS_CONFIG_KEY
            );
            Default::default()
        });

    parse_extensions_map(&raw)
}

fn get_extensions_map() -> IndexMap<String, ExtensionEntry> {
    get_extensions_map_with_config(Config::global())
}

enum ExtensionMutation {
    Upsert(String, Box<ExtensionEntry>),
    Remove(String),
    Noop,
}

fn with_raw_extensions_mapping<F>(config: &Config, mutate: F) -> Result<(), ConfigError>
where
    F: FnOnce(&mut IndexMap<String, ExtensionEntry>) -> ExtensionMutation,
{
    let mut serialize_error = None;
    let result = config.update_param::<Mapping, Mapping, _>(EXTENSIONS_CONFIG_KEY, |mut raw| {
        let mut extensions = parse_extensions_map(&raw);

        match mutate(&mut extensions) {
            ExtensionMutation::Upsert(key, entry) => match serde_yaml::to_value(entry) {
                Ok(value) => {
                    raw.insert(serde_yaml::Value::String(key), value);
                }
                Err(err) => {
                    serialize_error = Some(err);
                }
            },
            ExtensionMutation::Remove(key) => {
                raw.shift_remove(key.as_str());
            }
            ExtensionMutation::Noop => {}
        }

        raw
    });

    if let Some(error) = serialize_error {
        Err(error.into())
    } else {
        result
    }
}

pub fn get_extension_by_name(name: &str) -> Option<ExtensionConfig> {
    get_extension_by_name_with_config(Config::global(), name)
}

fn get_extension_by_name_with_config(config: &Config, name: &str) -> Option<ExtensionConfig> {
    let extensions = get_extensions_map_with_config(config);
    let key = name_to_key(name);

    if let Some(entry) = extensions
        .values()
        .find(|entry| entry.config.name() == name)
        .or_else(|| extensions.get(&key))
    {
        return Some(entry.config.clone());
    }

    get_available_extensions()
        .into_iter()
        .find(|config| config.name() == name || config.key() == key)
}

pub fn set_extension(entry: ExtensionEntry) -> anyhow::Result<()> {
    let _guard = lock_extension_mutations();
    let _file_guard = Config::global().lock_extension_transaction()?;
    revoke_grants_if_definition_changed(Config::global(), &entry)?;
    Ok(set_extension_with_config(Config::global(), entry)?)
}

pub(crate) const HEADER_FIELD_PREFIX: &str = "GOSLING_HTTP_HEADER_";
pub(crate) const HEADER_TEMPLATE_PREFIX: &str = "GOSLING_HTTP_HEADER_TEMPLATE_";

fn protect_http_headers(
    headers: &mut std::collections::HashMap<String, String>,
    env_keys: &mut Vec<String>,
    updates: &mut Vec<(String, Value)>,
) -> anyhow::Result<()> {
    let mut seen = HashSet::new();
    for (name, value) in headers {
        reqwest::header::HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| anyhow::anyhow!("Invalid HTTP header name"))?;
        reqwest::header::HeaderValue::from_bytes(value.as_bytes())
            .map_err(|_| anyhow::anyhow!("Invalid HTTP header value"))?;
        let normalized = name.to_ascii_lowercase();
        anyhow::ensure!(seen.insert(normalized.clone()), "Duplicate HTTP header");
        if matches!(
            normalized.as_str(),
            "accept" | "content-type" | "user-agent" | "accept-language"
        ) || env_keys.iter().any(|key| {
            let token = value
                .strip_prefix("Bearer ")
                .or_else(|| value.strip_prefix("Basic "))
                .unwrap_or(value);
            token == format!("${key}") || token == format!("${{{key}}}")
        }) {
            continue;
        }
        // Protect any literal parts of a template, but resolve its references
        // at connection time so rotated or session-scoped values still work.
        let prefix = if crate::agents::extension_manager::has_env_reference(value) {
            HEADER_TEMPLATE_PREFIX
        } else {
            HEADER_FIELD_PREFIX
        };
        let digest = blake3::hash(normalized.as_bytes()).to_hex();
        let key = format!("{prefix}{:.20}", digest.as_str()).to_ascii_uppercase();
        anyhow::ensure!(
            !updates.iter().any(|(field, _)| field == &key),
            "Replace the header or its saved value, not both"
        );
        if !env_keys.contains(&key) {
            env_keys.push(key.clone());
        }
        let literal = std::mem::replace(value, format!("${{{key}}}"));
        updates.push((key, Value::String(literal)));
    }
    Ok(())
}

pub fn set_extension_with_secrets(
    entry: ExtensionEntry,
    secret_updates: &[(String, Value)],
) -> anyhow::Result<()> {
    let _guard = lock_extension_mutations();
    let _file_guard = Config::global().lock_extension_transaction()?;
    save_extension_locked(entry, secret_updates)
}

pub(crate) fn set_extension_from_acp(
    mut entry: ExtensionEntry,
    secret_updates: &[(String, Value)],
) -> anyhow::Result<()> {
    let _guard = lock_extension_mutations();
    let _file_guard = Config::global().lock_extension_transaction()?;
    if let Some(previous) = get_extensions_map().shift_remove(&entry.config.key()) {
        preserve_acp_settings(&mut entry, previous, secret_updates)?;
    }
    save_extension_locked(entry, secret_updates)
}

/// Prepare the same headers and saved fields as an ACP edit without publishing
/// them. A new destination cannot borrow a previous server's stored secrets.
pub(crate) fn prepare_extension_test(
    config: ExtensionConfig,
    updates: &mut Vec<(String, Value)>,
) -> anyhow::Result<ExtensionConfig> {
    let mut entry = ExtensionEntry {
        enabled: true,
        activation_paths: None,
        config,
    };
    let same_destination = match get_extensions_map().shift_remove(&entry.config.key()) {
        Some(previous) => preserve_acp_settings(&mut entry, previous, updates)?,
        None => false,
    };
    let (fields, client_key) = match &mut entry.config {
        ExtensionConfig::StreamableHttp {
            headers,
            env_keys,
            client_secret_key,
            ..
        } => {
            protect_http_headers(headers, env_keys, updates)?;
            (env_keys, client_secret_key.as_ref())
        }
        ExtensionConfig::Stdio { env_keys, .. } => (env_keys, None),
        _ => anyhow::bail!("Only MCP servers can be tested"),
    };
    anyhow::ensure!(
        same_destination
            || fields
                .iter()
                .chain(client_key)
                .all(|key| { updates.iter().any(|(updated, _)| updated == key) }),
        "Enter new credentials for this destination"
    );
    Ok(entry.config)
}

// ACP omits folder restrictions, stdio cwd and inline values. An editor
// round trip must neither erase them nor forward them to a different server.
// Returns true only when the draft retains the saved MCP destination.
fn preserve_acp_settings(
    entry: &mut ExtensionEntry,
    previous: ExtensionEntry,
    updates: &[(String, Value)],
) -> anyhow::Result<bool> {
    entry.activation_paths = previous.activation_paths;
    let (envs, saved) = match (&mut entry.config, previous.config) {
        (
            ExtensionConfig::Stdio {
                cmd,
                args,
                cwd,
                envs,
                ..
            },
            ExtensionConfig::Stdio {
                cmd: old_cmd,
                args: old_args,
                cwd: old_cwd,
                envs: saved,
                ..
            },
        ) if *cmd == old_cmd && *args == old_args => {
            *cwd = old_cwd;
            (envs, saved)
        }
        (
            ExtensionConfig::StreamableHttp {
                uri,
                socket,
                client_id,
                envs,
                ..
            },
            ExtensionConfig::StreamableHttp {
                uri: old_uri,
                socket: old_socket,
                client_id: old_client,
                envs: saved,
                ..
            },
        ) if *uri == old_uri && *socket == old_socket && *client_id == old_client => (envs, saved),
        (_, ExtensionConfig::Stdio { envs, .. } | ExtensionConfig::StreamableHttp { envs, .. }) => {
            anyhow::ensure!(
                envs.get_env().is_empty(),
                "Remove inline variables before changing the extension destination"
            );
            return Ok(false);
        }
        _ => return Ok(false),
    };
    let mut values = saved.get_env();
    for (key, _) in updates {
        values.remove(key);
    }
    *envs = crate::agents::extension::Envs::new(values);
    Ok(true)
}

fn save_extension_locked(
    mut entry: ExtensionEntry,
    secret_updates: &[(String, Value)],
) -> anyhow::Result<()> {
    let mut updates = secret_updates.to_vec();
    if let ExtensionConfig::StreamableHttp {
        headers, env_keys, ..
    } = &mut entry.config
    {
        protect_http_headers(headers, env_keys, &mut updates)?;
    }
    revoke_grants_if_definition_changed(Config::global(), &entry)?;
    set_extension_with_secrets_and_config(Config::global(), entry, &updates)
}

/// An Always Allow grant was given to the server configured when the user chose it,
/// so a different server definition under the same name has to earn it again.
fn revoke_grants_if_definition_changed(
    config: &Config,
    entry: &ExtensionEntry,
) -> anyhow::Result<()> {
    let key = entry.config.key();
    match get_extensions_map_with_config(config).get(&key) {
        Some(previous) if previous.config != entry.config => {
            crate::config::PermissionManager::instance().revoke_extension_grants(&key)
        }
        _ => Ok(()),
    }
}

fn set_extension_with_secrets_and_config(
    config: &Config,
    entry: ExtensionEntry,
    secret_updates: &[(String, Value)],
) -> anyhow::Result<()> {
    let key = entry.config.key();
    let previous = get_extensions_map_with_config(config).shift_remove(&key);
    let secret_updates = secret_updates
        .iter()
        .map(|(env_key, value)| (extension_secret_key(&key, env_key), value.clone()))
        .collect::<Vec<_>>();
    let secret_snapshot = if secret_updates.is_empty() {
        IndexMap::new()
    } else {
        let stored_secrets = config.all_secrets()?;
        let snapshot = secret_updates
            .iter()
            .map(|(key, _)| (key.clone(), stored_secrets.get(key).cloned()))
            .collect::<IndexMap<_, _>>();
        config.set_secret_values(&secret_updates)?;
        snapshot
    };
    if let Err(config_error) = set_extension_with_config(config, entry.clone()) {
        return match restore_secret_snapshot(config, &secret_snapshot) {
            Ok(()) => Err(config_error.into()),
            Err(rollback_error) => anyhow::bail!(
                "failed to persist extension config: {config_error}; failed to restore secrets: {rollback_error}"
            ),
        };
    }

    let persisted = get_extensions_map_with_config(config)
        .get(&key)
        .is_some_and(|saved| {
            saved.enabled == entry.enabled
                && saved.activation_paths == entry.activation_paths
                && saved.config == entry.config
        });
    if persisted {
        return Ok(());
    }

    let config_rollback = match previous {
        Some(previous) => set_extension_with_config(config, previous),
        None => remove_extension_with_config(config, &key).map(|_| ()),
    };
    let secret_rollback = restore_secret_snapshot(config, &secret_snapshot);
    match (config_rollback, secret_rollback) {
        (Ok(()), Ok(())) => anyhow::bail!("extension '{key}' could not be read back after persistence"),
        (config_result, secret_result) => anyhow::bail!(
            "extension '{key}' could not be read back after persistence; config rollback: {}; secret rollback: {}",
            rollback_status(config_result),
            rollback_status(secret_result)
        ),
    }
}

fn restore_secret_snapshot(
    config: &Config,
    snapshot: &IndexMap<String, Option<Value>>,
) -> Result<(), ConfigError> {
    let mut updates = Vec::new();
    let mut deletions = Vec::new();
    for (key, value) in snapshot {
        match value {
            Some(value) => updates.push((key.clone(), value.clone())),
            None => deletions.push(key.clone()),
        }
    }
    config.update_secret_values(&updates, &deletions)
}

fn rollback_status<E: std::fmt::Display>(result: Result<(), E>) -> String {
    match result {
        Ok(()) => "ok".to_string(),
        Err(error) => error.to_string(),
    }
}

fn set_extension_with_config(config: &Config, entry: ExtensionEntry) -> Result<(), ConfigError> {
    let key = entry.config.key();
    set_extension_at_key_with_config(config, key, entry)
}

fn set_extension_at_key_with_config(
    config: &Config,
    key: String,
    entry: ExtensionEntry,
) -> Result<(), ConfigError> {
    with_raw_extensions_mapping(config, |_| ExtensionMutation::Upsert(key, Box::new(entry)))
}

pub fn remove_extension(key: &str) -> Result<bool, ConfigError> {
    let _guard = lock_extension_mutations();
    let _file_guard = Config::global().lock_extension_transaction()?;
    remove_extension_with_config(Config::global(), key)
}

fn remove_extension_with_config(config: &Config, key: &str) -> Result<bool, ConfigError> {
    let mut removed = false;
    with_raw_extensions_mapping(config, |extensions| {
        removed = extensions.contains_key(key);
        if removed {
            ExtensionMutation::Remove(key.to_string())
        } else {
            ExtensionMutation::Noop
        }
    })?;
    Ok(removed)
}

pub fn remove_extension_and_permissions(key: &str) -> anyhow::Result<bool> {
    let _guard = lock_extension_mutations();
    let _file_guard = Config::global().lock_extension_transaction()?;
    let Some(previous) = get_extensions_map().shift_remove(key) else {
        return Ok(false);
    };

    if !remove_extension_with_config(Config::global(), key)? {
        return Ok(false);
    }
    if let Err(permission_error) =
        crate::config::PermissionManager::instance().remove_extension(key)
    {
        return match set_extension_at_key_with_config(Config::global(), key.to_string(), previous) {
            Ok(()) => Err(permission_error),
            Err(config_error) => anyhow::bail!(
                "failed to remove extension permissions: {permission_error}; failed to restore extension config: {config_error}"
            ),
        };
    }
    let may_hold_secrets = matches!(
        previous.config,
        ExtensionConfig::Stdio { .. } | ExtensionConfig::StreamableHttp { .. }
    );
    if may_hold_secrets {
        if let Err(secret_error) = delete_extension_secrets(Config::global(), key) {
            match set_extension_at_key_with_config(Config::global(), key.to_string(), previous) {
                Ok(()) => anyhow::bail!("failed to delete extension secrets: {secret_error}"),
                Err(config_error) => anyhow::bail!(
                    "failed to delete extension secrets: {secret_error}; failed to restore extension config: {config_error}"
                ),
            }
        }
    }
    Ok(true)
}

/// Returns true when an existing extension was updated, false when the key was missing.
pub fn set_extension_enabled(key: &str, enabled: bool) -> Result<bool, ConfigError> {
    let _guard = lock_extension_mutations();
    let _file_guard = Config::global().lock_extension_transaction()?;
    set_extension_enabled_with_config(Config::global(), key, enabled)
}

fn set_extension_enabled_with_config(
    config: &Config,
    key: &str,
    enabled: bool,
) -> Result<bool, ConfigError> {
    let mut updated = false;
    with_raw_extensions_mapping(config, |extensions| {
        let Some(entry) = extensions.get_mut(key) else {
            return ExtensionMutation::Noop;
        };

        entry.enabled = enabled;
        updated = true;
        ExtensionMutation::Upsert(key.to_string(), Box::new(entry.clone()))
    })?;

    Ok(updated)
}

pub fn get_all_extensions() -> Vec<ExtensionEntry> {
    let extensions = get_extensions_map();
    extensions.into_values().collect()
}

pub fn get_all_extension_names() -> Vec<String> {
    let extensions = get_extensions_map();
    extensions.keys().cloned().collect()
}

/// Keys of every entry in the config's `extensions` map, enabled or not, or
/// `None` when the map cannot be read: a config that fails to parse must not
/// look like one whose extensions were all removed.
pub fn configured_extension_keys(config: &Config) -> Option<HashSet<String>> {
    let raw: Mapping = match config.get_param(EXTENSIONS_CONFIG_KEY) {
        Ok(raw) => raw,
        Err(ConfigError::NotFound(_)) => Mapping::default(),
        Err(_) => return None,
    };
    let mut keys = HashSet::new();
    for (key, value) in &raw {
        let Some(key) = key.as_str() else {
            continue;
        };
        keys.insert(key.to_string());
        keys.insert(name_to_key(key));
        if let Ok(entry) = serde_yaml::from_value::<ExtensionEntry>(value.clone()) {
            keys.insert(entry.config.key());
        }
    }
    Some(keys)
}

pub fn is_extension_enabled(key: &str) -> bool {
    let extensions = get_extensions_map();
    extensions.get(key).map(|e| e.enabled).unwrap_or(false)
}

/// Returns the configured enabled state for an extension, or `None` when the
/// extension has no entry in the config at all.
///
/// This lets callers distinguish "not configured" (e.g. a fresh install where a
/// bundled builtin should still load by default) from "explicitly turned off".
pub fn configured_enabled_state(config: &Config, name: &str) -> Option<bool> {
    let extensions = get_extensions_map_with_config(config);
    let key = name_to_key(name);
    extensions
        .values()
        .find(|entry| entry.config.name() == name)
        .or_else(|| extensions.get(&key))
        .map(|entry| entry.enabled)
}

/// Returns true when a builtin the platform wants to load has been turned off
/// by the user.
///
/// A builtin is considered user-disabled only when its config entry is
/// `enabled: false` *and* it would otherwise be on by default. This matters
/// because `run_read_migrations` synthesizes a config entry for every platform
/// extension using its `default_enabled` value, so a default-off extension
/// (e.g. code_execution) looks identical to one a user turned off. Gating on
/// the default lets an explicit builtins request still load default-off
/// extensions while honoring a user disabling a default-on one (e.g. developer).
pub fn is_builtin_disabled_by_user(config: &Config, name: &str) -> bool {
    if configured_enabled_state(config, name) != Some(false) {
        return false;
    }

    match PLATFORM_EXTENSIONS.get(name_to_key(name).as_str()) {
        Some(def) => def.default_enabled,
        None => true,
    }
}

pub fn get_enabled_extensions() -> Vec<ExtensionConfig> {
    get_all_extensions()
        .into_iter()
        .filter(|ext| ext.enabled)
        .map(|ext| ext.config)
        .collect()
}

pub fn get_enabled_extensions_with_config(config: &Config) -> Vec<ExtensionConfig> {
    get_extensions_map_with_config(config)
        .into_values()
        .filter(|ext| ext.enabled)
        .map(|ext| ext.config)
        .collect()
}

pub(crate) fn disabled_extension_keys(config: &Config) -> HashSet<String> {
    get_extensions_map_with_config(config)
        .into_values()
        .filter(|entry| !entry.enabled)
        .map(|entry| entry.config.key())
        .collect()
}

/// Like [`get_enabled_extensions_with_config`], but additionally filters out
/// extensions whose `activation_paths` don't cover `cwd`.
///
/// Use this at session-start call sites where the session's working directory
/// is known, so extensions locked to an unrelated project (e.g. a codebase
/// memory server hard-coded to a different repo) don't get loaded into every
/// session. Callers with no session/cwd concept (config editing commands,
/// `gosling mcp list`, analytics) should keep using the cwd-agnostic version.
pub fn get_enabled_extensions_with_config_for_cwd(
    config: &Config,
    cwd: &Path,
) -> Vec<ExtensionConfig> {
    get_extensions_map_with_config(config)
        .into_values()
        .filter(|ext| ext.enabled)
        .filter(|ext| ext.is_active_for_cwd(cwd))
        .map(|ext| ext.config)
        .collect()
}

/// [`get_enabled_extensions_with_config_for_cwd`] against the global config.
pub fn get_enabled_extensions_for_cwd(cwd: &Path) -> Vec<ExtensionConfig> {
    get_enabled_extensions_with_config_for_cwd(Config::global(), cwd)
}

pub fn get_available_extensions() -> Vec<ExtensionConfig> {
    let mut builtin_names = crate::builtin_extension::get_builtin_extension_names();
    builtin_names.sort_unstable();

    let mut platform_definitions = PLATFORM_EXTENSIONS
        .values()
        .filter(|definition| !definition.hidden)
        .collect::<Vec<_>>();
    platform_definitions.sort_unstable_by_key(|definition| definition.name);

    builtin_names
        .into_iter()
        .map(|name| ExtensionConfig::Builtin {
            name: name.to_string(),
            description: String::new(),
            display_name: Some(name.to_string()),
            timeout: None,
            bundled: Some(true),
            available_tools: Vec::new(),
        })
        .chain(
            platform_definitions
                .into_iter()
                .map(|definition| ExtensionConfig::Platform {
                    name: definition.name.to_string(),
                    description: definition.description.to_string(),
                    display_name: Some(definition.display_name.to_string()),
                    bundled: Some(true),
                    available_tools: Vec::new(),
                }),
        )
        .collect()
}

pub fn get_warnings() -> Vec<String> {
    let raw: Mapping = Config::global()
        .get_param(EXTENSIONS_CONFIG_KEY)
        .unwrap_or_default();

    let mut warnings = Vec::new();
    for (k, v) in raw {
        if let (serde_yaml::Value::String(key), Ok(entry)) =
            (k, serde_yaml::from_value::<ExtensionEntry>(v))
        {
            if matches!(entry.config, ExtensionConfig::Sse { .. }) {
                warnings.push(format!(
                    "'{}': SSE is unsupported, migrate to streamable_http",
                    key
                ));
            }
        }
    }
    warnings
}

pub fn resolve_extensions_for_new_session(
    override_extensions: Option<Vec<ExtensionConfig>>,
) -> Vec<ExtensionConfig> {
    resolve_extensions_for_new_session_inner(override_extensions, None)
}

/// Like [`resolve_extensions_for_new_session`], but scopes the extension set
/// to the new session's working directory via `activation_paths`. Prefer this
/// at any session-creation call site that knows the session's cwd up front.
pub fn resolve_extensions_for_new_session_for_cwd(
    override_extensions: Option<Vec<ExtensionConfig>>,
    cwd: &Path,
) -> Vec<ExtensionConfig> {
    resolve_extensions_for_new_session_inner(override_extensions, Some(cwd))
}

fn resolve_extensions_for_new_session_inner(
    override_extensions: Option<Vec<ExtensionConfig>>,
    cwd: Option<&Path>,
) -> Vec<ExtensionConfig> {
    let extensions = match (override_extensions, cwd) {
        (Some(exts), _) => exts,
        (None, Some(cwd)) => get_enabled_extensions_for_cwd(cwd),
        (None, None) => get_enabled_extensions(),
    };

    extensions
        .into_iter()
        .filter(is_extension_available)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt;
    use std::sync::{Arc, Mutex};
    use tempfile::{NamedTempFile, TempDir};
    use tracing::{Event, Level, Subscriber};
    use tracing_subscriber::layer::SubscriberExt;

    fn test_config(content: &str) -> (Config, NamedTempFile, NamedTempFile) {
        let config_file = NamedTempFile::new().unwrap();
        let secrets_file = NamedTempFile::new().unwrap();
        std::fs::write(config_file.path(), content).unwrap();
        std::fs::write(secrets_file.path(), "{}\n").unwrap();
        let config =
            Config::new_with_file_secrets(config_file.path(), secrets_file.path()).unwrap();
        (config, config_file, secrets_file)
    }

    fn read_extensions(config: &Config) -> Mapping {
        let content = std::fs::read_to_string(config.path()).unwrap();
        let values: Mapping = serde_yaml::from_str(&content).unwrap();
        values
            .get(EXTENSIONS_CONFIG_KEY)
            .unwrap()
            .as_mapping()
            .unwrap()
            .clone()
    }

    fn builtin_entry(name: &str, enabled: bool) -> ExtensionEntry {
        builtin_entry_with_activation_paths(name, enabled, None)
    }

    fn builtin_entry_with_activation_paths(
        name: &str,
        enabled: bool,
        activation_paths: Option<Vec<String>>,
    ) -> ExtensionEntry {
        ExtensionEntry {
            enabled,
            activation_paths,
            config: ExtensionConfig::Builtin {
                name: name.to_string(),
                description: format!("{name} description"),
                display_name: Some(name.to_string()),
                timeout: None,
                bundled: None,
                available_tools: Vec::new(),
            },
        }
    }

    #[test]
    fn test_is_extension_available_filters_unknown_platform() {
        let unknown_platform = ExtensionConfig::Platform {
            name: "definitely_not_real_platform_extension".to_string(),
            description: "unknown".to_string(),
            display_name: None,
            bundled: None,
            available_tools: Vec::new(),
        };

        let builtin = ExtensionConfig::Builtin {
            name: "developer".to_string(),
            description: "".to_string(),
            display_name: Some("Developer".to_string()),
            timeout: None,
            bundled: None,
            available_tools: Vec::new(),
        };

        assert!(!is_extension_available(&unknown_platform));
        assert!(is_extension_available(&builtin));
    }

    #[test]
    fn test_set_extension_enabled_preserves_clean_siblings() {
        let (config, _config_file, _secrets_file) = test_config(
            r#"
extensions:
  first:
    enabled: true
    type: builtin
    name: first
    description: first description
    display_name: First
  second:
    enabled: true
    type: builtin
    name: second
    description: second description
    display_name: Second
    extra_field: preserved
"#,
        );
        let before = read_extensions(&config);
        let second_before = before.get("second").unwrap().clone();

        set_extension_enabled_with_config(&config, "first", false).unwrap();

        let extensions = read_extensions(&config);
        assert_eq!(
            extensions
                .get("first")
                .unwrap()
                .as_mapping()
                .unwrap()
                .get("enabled")
                .unwrap()
                .as_bool(),
            Some(false)
        );
        assert_eq!(extensions.get("second").unwrap(), &second_before);
    }

    #[test]
    fn test_set_extension_enabled_preserves_unparseable_sibling() {
        let (config, _config_file, _secrets_file) = test_config(
            r#"
extensions:
  valid:
    enabled: true
    type: builtin
    name: valid
    description: valid description
    display_name: Valid
  broken:
    enabled: true
    type: stdio
    name: Broken
    description: missing cmd
    args: []
"#,
        );
        let before = read_extensions(&config);
        let broken_before = before.get("broken").unwrap().clone();

        set_extension_enabled_with_config(&config, "valid", false).unwrap();

        let extensions = read_extensions(&config);
        assert!(extensions.contains_key("valid"));
        assert_eq!(extensions.get("broken").unwrap(), &broken_before);
        assert_eq!(
            extensions
                .get("valid")
                .unwrap()
                .as_mapping()
                .unwrap()
                .get("enabled")
                .unwrap()
                .as_bool(),
            Some(false)
        );
    }

    #[test]
    fn test_set_extension_adds_entry_without_dropping_unparseable_entries() {
        let (config, _config_file, _secrets_file) = test_config(
            r#"
extensions:
  broken:
    enabled: true
    type: stdio
    name: Broken
    description: missing cmd
    args: []
"#,
        );
        let before = read_extensions(&config);
        let broken_before = before.get("broken").unwrap().clone();

        set_extension_with_config(&config, builtin_entry("new extension", true)).unwrap();

        let extensions = read_extensions(&config);
        assert_eq!(extensions.get("broken").unwrap(), &broken_before);
        assert!(extensions.contains_key("newextension"));
    }

    #[test]
    fn test_set_extension_propagates_write_failure() {
        let temp_dir = TempDir::new().unwrap();
        let config_path = temp_dir.path().join("config.yaml");
        let secrets_path = temp_dir.path().join("secrets.yaml");
        let config = Config::new_with_file_secrets(&config_path, &secrets_path).unwrap();
        std::fs::create_dir(config_path.with_extension("save.lock")).unwrap();

        let error = set_extension_with_config(&config, builtin_entry("new extension", true))
            .expect_err("config write must fail when the save lock path is a directory");

        assert!(matches!(error, ConfigError::FileError(_)));
        assert!(!config_path.exists());
    }

    #[test]
    fn invalid_headers_are_rejected_without_echoing_values() {
        for (name, value) in [
            ("Invalid name", "fixture-private"),
            ("Authorization", "fixture-private\r\n"),
        ] {
            let mut headers =
                std::collections::HashMap::from([(name.to_string(), value.to_string())]);
            let error =
                protect_http_headers(&mut headers, &mut Vec::new(), &mut Vec::new()).unwrap_err();
            assert!(!error.to_string().contains("fixture-private"));
        }
    }

    #[test]
    fn literal_headers_become_extension_secrets_and_references_round_trip() {
        let mut headers = std::collections::HashMap::from([
            ("Authorization".into(), "Bearer fixture-private".into()),
            ("X-Key".into(), "${TOKEN}".into()),
            ("Accept".into(), "application/json".into()),
        ]);
        let mut keys = vec!["TOKEN".into()];
        let mut updates = Vec::new();
        protect_http_headers(&mut headers, &mut keys, &mut updates).unwrap();
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].0, "GOSLING_HTTP_HEADER_36072E4B746EA9B3295B");
        assert_eq!(updates[0].1, "Bearer fixture-private");
        assert!(!serde_json::to_string(&headers)
            .unwrap()
            .contains("fixture-private"));
        assert_eq!(headers["X-Key"], "${TOKEN}");
        updates.clear();
        protect_http_headers(&mut headers, &mut keys, &mut updates).unwrap();
        assert!(updates.is_empty());
    }

    #[test]
    fn test_set_extension_with_secrets_restores_values_after_config_failure() {
        let temp_dir = TempDir::new().unwrap();
        let config_path = temp_dir.path().join("config.yaml");
        let secrets_path = temp_dir.path().join("secrets.yaml");
        let config = Config::new_with_file_secrets(&config_path, &secrets_path).unwrap();
        let stored_key = extension_secret_key("newextension", "TOKEN");
        config.set_secret(&stored_key, &"old-value").unwrap();
        std::fs::create_dir(config_path.with_extension("save.lock")).unwrap();

        let error = set_extension_with_secrets_and_config(
            &config,
            builtin_entry("new extension", true),
            &[("TOKEN".to_string(), Value::String("new-value".to_string()))],
        )
        .expect_err("config failure must roll back the secret update");

        assert!(error.to_string().contains("Failed to read config file"));
        assert_eq!(
            config.get_secret::<String>(&stored_key).unwrap(),
            "old-value"
        );
        assert!(!config_path.exists());
    }

    fn stdio_entry(name: &str, env_keys: &[&str]) -> ExtensionEntry {
        ExtensionEntry {
            enabled: true,
            activation_paths: None,
            config: ExtensionConfig::Stdio {
                name: name.to_string(),
                description: String::new(),
                cmd: "server".to_string(),
                args: Vec::new(),
                envs: Default::default(),
                env_keys: env_keys.iter().map(|key| key.to_string()).collect(),
                timeout: None,
                cwd: None,
                bundled: None,
                available_tools: Vec::new(),
            },
        }
    }

    #[test]
    fn credential_edit_keeps_settings_absent_from_the_acp_form() {
        let (config, _config_file, _secrets_file) = test_config("extensions: {}\n");
        let mut original = stdio_entry("project", &["TOKEN"]);
        original.activation_paths = Some(vec!["/project".into()]);
        let ExtensionConfig::Stdio { cwd, envs, .. } = &mut original.config else {
            unreachable!()
        };
        *cwd = Some("/project/subdir".into());
        *envs = crate::agents::extension::Envs::new(std::collections::HashMap::from([
            ("MODE".into(), "local".into()),
            ("TOKEN".into(), "old".into()),
        ]));
        set_extension_with_config(&config, original).unwrap();
        let mut edit = stdio_entry("project", &["TOKEN"]);
        let updates = [("TOKEN".to_string(), Value::String("new".into()))];
        let previous = get_extensions_map_with_config(&config)
            .shift_remove("project")
            .unwrap();
        let mut moved = edit.clone();
        moved.config = moved.config.with_args(["--different"]);
        assert!(preserve_acp_settings(&mut moved, previous.clone(), &updates).is_err());
        preserve_acp_settings(&mut edit, previous, &updates).unwrap();
        set_extension_with_secrets_and_config(&config, edit, &updates).unwrap();
        let saved = get_extensions_map_with_config(&config)
            .shift_remove("project")
            .unwrap();
        assert!(!saved.is_active_for_cwd(Path::new("/elsewhere")));
        let ExtensionConfig::Stdio { cwd, envs, .. } = saved.config else {
            unreachable!()
        };
        assert_eq!(cwd.as_deref(), Some("/project/subdir"));
        assert_eq!(envs.get_env()["MODE"], "local");
        assert!(!envs.get_env().contains_key("TOKEN"));
        assert_eq!(
            config.all_secrets().unwrap()[&extension_secret_key("project", "TOKEN")],
            "new"
        );
    }

    #[tokio::test]
    async fn protected_header_templates_resolve_declared_fields_once() {
        let (config, _config_file, _secrets_file) = test_config("extensions: {}\n");
        let mut http =
            ExtensionConfig::streamable_http("example", "https://example.test", "", 5u64);
        let ExtensionConfig::StreamableHttp {
            headers, env_keys, ..
        } = &mut http
        else {
            unreachable!()
        };
        headers.insert(
            "Authorization".into(),
            "Bearer ${ TEST_HEADER_TOKEN }".into(),
        );
        headers.insert(
            "X-Key".into(),
            "private-prefix $TEST_HEADER_PART:${TEST_HEADER_TOKEN}".into(),
        );
        env_keys.extend(["TEST_HEADER_TOKEN".into(), "TEST_HEADER_PART".into()]);
        let mut updates = vec![
            (
                "TEST_HEADER_TOKEN".to_string(),
                Value::String("value$TEST_HEADER_PART".into()),
            ),
            ("TEST_HEADER_PART".to_string(), Value::String("one".into())),
        ];
        protect_http_headers(headers, env_keys, &mut updates).unwrap();
        assert!(!serde_json::to_string(headers)
            .unwrap()
            .contains("private-prefix"));
        let entry = ExtensionEntry {
            enabled: true,
            activation_paths: None,
            config: http,
        };
        set_extension_with_secrets_and_config(&config, entry, &updates).unwrap();
        for other in ["one", "two"] {
            config
                .set_secret(&extension_secret_key("example", "TEST_HEADER_PART"), &other)
                .unwrap();
            let saved = get_extensions_map_with_config(&config)
                .shift_remove("example")
                .unwrap();
            let ExtensionConfig::StreamableHttp { headers, .. } =
                saved.config.resolve(&config).await.unwrap()
            else {
                unreachable!()
            };
            assert_eq!(headers["Authorization"], "Bearer value$TEST_HEADER_PART");
            assert_eq!(
                headers["X-Key"],
                format!("private-prefix {other}:value$TEST_HEADER_PART")
            );
        }
    }

    #[test]
    fn test_extension_secrets_never_replace_another_owners_value() {
        let (config, _config_file, _secrets_file) = test_config("extensions: {}\n");
        config
            .set_secret("OPENAI_API_KEY", &"provider-key")
            .unwrap();
        config.set_secret("SHARED_TOKEN", &"legacy-value").unwrap();

        for (name, value) in [("ext-x", "token-for-x"), ("ext-y", "token-for-y")] {
            set_extension_with_secrets_and_config(
                &config,
                stdio_entry(name, &["SHARED_TOKEN", "OPENAI_API_KEY"]),
                &[
                    ("SHARED_TOKEN".to_string(), Value::String(value.to_string())),
                    (
                        "OPENAI_API_KEY".to_string(),
                        Value::String(format!("{name}-openai")),
                    ),
                ],
            )
            .unwrap();
        }

        let secrets = config.all_secrets().unwrap();
        assert_eq!(secrets["OPENAI_API_KEY"], "provider-key");
        assert_eq!(secrets["SHARED_TOKEN"], "legacy-value");
        assert_eq!(
            secrets[&extension_secret_key("ext-x", "SHARED_TOKEN")],
            "token-for-x"
        );
        assert_eq!(
            secrets[&extension_secret_key("ext-y", "SHARED_TOKEN")],
            "token-for-y"
        );
        assert_eq!(
            secrets[&extension_secret_key("ext-x", "OPENAI_API_KEY")],
            "ext-x-openai"
        );
    }

    #[test]
    fn test_delete_extension_secrets_removes_only_that_extensions_values() {
        let (config, _config_file, _secrets_file) = test_config("extensions: {}\n");
        config
            .set_secret_values(&[
                (
                    extension_secret_key("ext-x", "TOKEN"),
                    Value::String("x".to_string()),
                ),
                (
                    extension_secret_key("ext-x", "OTHER"),
                    Value::String("x2".to_string()),
                ),
                (
                    extension_secret_key("ext-xy", "TOKEN"),
                    Value::String("xy".to_string()),
                ),
                ("TOKEN".to_string(), Value::String("legacy".to_string())),
            ])
            .unwrap();

        delete_extension_secrets(&config, "ext-x").unwrap();

        let mut remaining: Vec<String> = config.all_secrets().unwrap().into_keys().collect();
        remaining.sort();
        assert_eq!(
            remaining,
            vec!["TOKEN".to_string(), extension_secret_key("ext-xy", "TOKEN")]
        );
    }

    #[test]
    fn test_config_only_extension_does_not_read_secret_storage() {
        let temp_dir = TempDir::new().unwrap();
        let config_path = temp_dir.path().join("config.yaml");
        let secrets_path = temp_dir.path().join("secrets.yaml");
        std::fs::create_dir(&secrets_path).unwrap();
        let config = Config::new_with_file_secrets(&config_path, &secrets_path).unwrap();

        set_extension_with_secrets_and_config(&config, builtin_entry("new extension", true), &[])
            .unwrap();

        assert!(read_extensions(&config).contains_key("newextension"));
    }

    #[test]
    fn test_get_extension_by_name_falls_back_to_available_builtin() {
        fn spawn_builtin(_: tokio::io::DuplexStream, _: tokio::io::DuplexStream) {}
        crate::builtin_extension::register_builtin_extension("autovisualiser", spawn_builtin);

        let extension = get_extension_by_name("autovisualiser").unwrap();

        assert!(matches!(
            extension,
            ExtensionConfig::Builtin { ref name, .. } if name == "autovisualiser"
        ));
    }

    #[test]
    fn test_get_extension_by_name_resolves_saved_entry_by_key() {
        let saved = ExtensionEntry {
            enabled: true,
            activation_paths: None,
            config: ExtensionConfig::Stdio {
                name: "My Tool".to_string(),
                description: "saved description".to_string(),
                cmd: "my-tool".to_string(),
                args: Vec::new(),
                envs: Default::default(),
                env_keys: Vec::new(),
                timeout: Some(120),
                cwd: None,
                bundled: None,
                available_tools: vec!["run".to_string()],
            },
        };
        let key = saved.config.key();
        assert_ne!(key, saved.config.name());

        let (config, _config_file, _secrets_file) = test_config("");
        set_extension_with_config(&config, saved).unwrap();

        let resolved = get_extension_by_name_with_config(&config, &key).unwrap();

        match resolved {
            ExtensionConfig::Stdio {
                timeout,
                available_tools,
                ..
            } => {
                assert_eq!(timeout, Some(120));
                assert_eq!(available_tools, vec!["run".to_string()]);
            }
            other => panic!("expected stdio, got {other:?}"),
        }
    }

    #[test]
    fn test_remove_extension_preserves_unparseable_sibling() {
        let (config, _config_file, _secrets_file) = test_config(
            r#"
extensions:
  valid:
    enabled: true
    type: builtin
    name: valid
    description: valid description
    display_name: Valid
  broken:
    enabled: true
    type: stdio
    name: Broken
    description: missing cmd
    args: []
"#,
        );
        let before = read_extensions(&config);
        let broken_before = before.get("broken").unwrap().clone();

        assert!(remove_extension_with_config(&config, "valid").unwrap());

        let extensions = read_extensions(&config);
        assert!(!extensions.contains_key("valid"));
        assert_eq!(extensions.get("broken").unwrap(), &broken_before);
    }

    #[test]
    fn test_remove_missing_extension_reports_no_change() {
        let (config, _config_file, _secrets_file) = test_config("");

        assert!(!remove_extension_with_config(&config, "missing").unwrap());
    }

    #[derive(Clone, Default)]
    struct CapturedLogs {
        events: Arc<Mutex<Vec<CapturedEvent>>>,
    }

    #[derive(Debug)]
    struct CapturedEvent {
        level: Level,
        message: String,
        key: Option<String>,
    }

    impl<S> tracing_subscriber::Layer<S> for CapturedLogs
    where
        S: Subscriber,
    {
        fn on_event(&self, event: &Event<'_>, _ctx: tracing_subscriber::layer::Context<'_, S>) {
            let mut visitor = EventVisitor::default();
            event.record(&mut visitor);
            self.events.lock().unwrap().push(CapturedEvent {
                level: *event.metadata().level(),
                message: visitor.message,
                key: visitor.key,
            });
        }
    }

    #[derive(Default)]
    struct EventVisitor {
        message: String,
        key: Option<String>,
    }

    impl tracing::field::Visit for EventVisitor {
        fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
            match field.name() {
                "message" => self.message = value.to_string(),
                "key" => self.key = Some(value.to_string()),
                _ => {}
            }
        }

        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn fmt::Debug) {
            match field.name() {
                "message" => self.message = format!("{value:?}").trim_matches('"').to_string(),
                "key" => {
                    self.key = Some(format!("{value:?}").trim_matches('"').to_string());
                }
                _ => {}
            }
        }
    }

    #[test]
    fn test_deserialization_failure_logs_offending_key() {
        let (config, _config_file, _secrets_file) = test_config(
            r#"
extensions:
  valid:
    enabled: true
    type: builtin
    name: valid
    description: valid description
    display_name: Valid
  broken:
    enabled: true
    type: stdio
    name: Broken
    description: missing cmd
    args: []
"#,
        );
        let logs = CapturedLogs::default();
        let subscriber = tracing_subscriber::registry().with(logs.clone());

        tracing::subscriber::with_default(subscriber, || {
            let extensions = get_enabled_extensions_with_config(&config);
            // Bundled platform extensions are auto-injected; filter to user-declared entries
            // (Builtin or anything with the test YAML's names) for the invariant check.
            let user_names: Vec<&str> = extensions
                .iter()
                .filter_map(|ext| match ext {
                    ExtensionConfig::Builtin { name, .. } => Some(name.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(
                user_names,
                vec!["valid"],
                "expected only the parseable user extension to be enabled, got {:?}",
                user_names
            );
        });

        let matching_events: Vec<_> = logs
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|event| {
                event.level == Level::INFO
                    && event
                        .message
                        .contains("Skipping malformed extension config entry")
            })
            .map(|event| event.key.clone())
            .collect();

        let broken_logs: Vec<_> = matching_events
            .iter()
            .filter(|k| k.as_deref() == Some("broken"))
            .collect();
        assert!(
            !broken_logs.is_empty(),
            "expected at least one log naming the broken extension key, got {:?}",
            matching_events
        );
        let other_keys: Vec<_> = matching_events
            .iter()
            .filter(|k| k.as_deref() != Some("broken"))
            .collect();
        assert!(
            other_keys.is_empty(),
            "expected no logs for other extension keys, got {:?}",
            other_keys
        );
    }

    #[test]
    fn test_configured_enabled_state_unknown_extension_is_none() {
        let (config, _config_file, _secrets_file) = test_config("");

        assert_eq!(
            configured_enabled_state(&config, "not_a_real_extension"),
            None
        );
    }

    #[test]
    fn test_default_on_extension_not_disabled_when_config_empty() {
        let (config, _config_file, _secrets_file) = test_config("");

        assert_eq!(configured_enabled_state(&config, "developer"), Some(true));
        assert!(!is_builtin_disabled_by_user(&config, "developer"));
    }

    #[test]
    fn test_default_on_extension_disabled_by_user() {
        let (config, _config_file, _secrets_file) = test_config("");
        set_extension_with_config(&config, builtin_entry("developer", false)).unwrap();

        assert_eq!(configured_enabled_state(&config, "developer"), Some(false));
        assert!(is_builtin_disabled_by_user(&config, "developer"));

        set_extension_enabled_with_config(&config, "developer", true).unwrap();
        assert!(!is_builtin_disabled_by_user(&config, "developer"));
    }

    #[test]
    fn test_default_off_extension_not_treated_as_user_disabled() {
        // summarize is default_enabled: false, so read-migration synthesizes
        // `enabled: false`. That must NOT count as the user disabling it, otherwise
        // an explicit builtins request (e.g. code mode's code_execution) would be
        // skipped even though it is default-off.
        let (config, _config_file, _secrets_file) = test_config("");

        assert_eq!(configured_enabled_state(&config, "summarize"), Some(false));
        assert!(!is_builtin_disabled_by_user(&config, "summarize"));
    }

    #[test]
    fn test_host_policy_planning_extension_is_not_listed_or_toggleable() {
        let (config, _config_file, _secrets_file) = test_config("");

        let listed = get_extensions_map_with_config(&config);
        assert!(!listed.contains_key(crate::agents::interaction_policy::PLANNING_EXTENSION_NAME));
        assert!(listed.contains_key("summarize"));

        assert!(!set_extension_enabled_with_config(
            &config,
            crate::agents::interaction_policy::PLANNING_EXTENSION_NAME,
            true
        )
        .unwrap());
        assert!(set_extension_enabled_with_config(&config, "summarize", true).unwrap());
        assert_eq!(configured_enabled_state(&config, "summarize"), Some(true));
    }

    #[test]
    fn test_previously_enabled_planning_entry_is_not_started_for_new_sessions() {
        let (config, _config_file, _secrets_file) = test_config(
            r#"
extensions:
  planning:
    enabled: true
    type: platform
    name: planning
    description: Bounded workspace inspection and persisted plan lifecycle tools
    display_name: Planning
    bundled: true
    available_tools: []
  summarize:
    enabled: true
    type: platform
    name: summarize
    description: Load files/directories and get an LLM summary in a single call
    display_name: Summarize
    bundled: true
    available_tools: []
"#,
        );

        let enabled_keys = get_enabled_extensions_with_config(&config)
            .into_iter()
            .filter(is_extension_available)
            .map(|extension| extension.key())
            .collect::<Vec<_>>();
        assert!(!enabled_keys
            .iter()
            .any(|key| key == crate::agents::interaction_policy::PLANNING_EXTENSION_NAME));
        assert!(enabled_keys.iter().any(|key| key == "summarize"));

        let on_disk = read_extensions(&config);
        assert!(on_disk.contains_key(crate::agents::interaction_policy::PLANNING_EXTENSION_NAME));
    }

    #[test]
    fn test_unknown_builtin_disabled_when_explicitly_off() {
        let (config, _config_file, _secrets_file) = test_config("");
        set_extension_with_config(&config, builtin_entry("some_custom_builtin", false)).unwrap();

        assert!(is_builtin_disabled_by_user(&config, "some_custom_builtin"));
    }

    mod activation_paths {
        use super::*;

        #[test]
        fn test_no_activation_paths_always_active() {
            let cwd = TempDir::new().unwrap();

            assert!(extension_active_for_cwd(None, cwd.path()));
        }

        #[test]
        fn test_empty_activation_paths_always_active() {
            let cwd = TempDir::new().unwrap();

            assert!(extension_active_for_cwd(Some(&[]), cwd.path()));
        }

        #[test]
        fn test_cwd_equal_to_activation_path_is_active() {
            let root = TempDir::new().unwrap();
            let paths = vec![root.path().to_string_lossy().to_string()];

            assert!(extension_active_for_cwd(Some(&paths), root.path()));
        }

        #[test]
        fn test_cwd_outside_activation_path_is_inactive() {
            let root = TempDir::new().unwrap();
            let unrelated = TempDir::new().unwrap();
            let paths = vec![root.path().to_string_lossy().to_string()];

            assert!(!extension_active_for_cwd(Some(&paths), unrelated.path()));
        }

        #[test]
        fn test_cwd_descendant_of_activation_path_is_active() {
            let root = TempDir::new().unwrap();
            let nested = root.path().join("nested").join("deeper");
            std::fs::create_dir_all(&nested).unwrap();
            let paths = vec![root.path().to_string_lossy().to_string()];

            assert!(extension_active_for_cwd(Some(&paths), &nested));
        }

        #[test]
        fn test_sibling_directory_with_shared_prefix_is_inactive() {
            // Regression guard for naive string-prefix matching: "/tmp/foo-bar"
            // must not match an activation path of "/tmp/foo" even though the
            // string "/tmp/foo" is a textual prefix of "/tmp/foo-bar".
            let root = TempDir::new().unwrap();
            let scoped = root.path().join("foo");
            let sibling = root.path().join("foo-bar");
            std::fs::create_dir_all(&scoped).unwrap();
            std::fs::create_dir_all(&sibling).unwrap();
            let paths = vec![scoped.to_string_lossy().to_string()];

            assert!(!extension_active_for_cwd(Some(&paths), &sibling));
        }

        #[test]
        fn test_trailing_slash_on_activation_path_is_normalized() {
            let root = TempDir::new().unwrap();
            let mut with_slash = root.path().to_string_lossy().to_string();
            with_slash.push(std::path::MAIN_SEPARATOR);
            let paths = vec![with_slash];

            assert!(extension_active_for_cwd(Some(&paths), root.path()));
        }

        #[cfg(unix)]
        #[test]
        fn test_symlinked_cwd_resolves_to_activation_path() {
            let real_root = TempDir::new().unwrap();
            let outer = TempDir::new().unwrap();
            let symlink_path = outer.path().join("link-to-real-root");
            std::os::unix::fs::symlink(real_root.path(), &symlink_path).unwrap();
            let paths = vec![real_root.path().to_string_lossy().to_string()];

            // cwd is reached through a symlink; only canonicalizing both sides
            // reveals that it actually resolves inside the activation path.
            assert!(extension_active_for_cwd(Some(&paths), &symlink_path));
        }

        #[test]
        fn test_extension_entry_is_active_for_cwd_matches_free_function() {
            let root = TempDir::new().unwrap();
            let entry = builtin_entry_with_activation_paths(
                "scoped",
                true,
                Some(vec![root.path().to_string_lossy().to_string()]),
            );

            assert!(entry.is_active_for_cwd(root.path()));

            let unrelated = TempDir::new().unwrap();
            assert!(!entry.is_active_for_cwd(unrelated.path()));
        }

        #[test]
        fn test_get_enabled_extensions_with_config_for_cwd_filters_scoped_extension() {
            let (config, _config_file, _secrets_file) = test_config("");
            let scoped_root = TempDir::new().unwrap();
            let unrelated = TempDir::new().unwrap();

            set_extension_with_config(&config, builtin_entry("global", true)).unwrap();
            set_extension_with_config(
                &config,
                builtin_entry_with_activation_paths(
                    "scoped",
                    true,
                    Some(vec![scoped_root.path().to_string_lossy().to_string()]),
                ),
            )
            .unwrap();

            let names_for = |cwd: &std::path::Path| -> Vec<String> {
                get_enabled_extensions_with_config_for_cwd(&config, cwd)
                    .into_iter()
                    .filter_map(|ext| match ext {
                        ExtensionConfig::Builtin { name, .. } => Some(name),
                        _ => None,
                    })
                    .collect()
            };

            let in_scope = names_for(scoped_root.path());
            assert!(in_scope.contains(&"global".to_string()));
            assert!(in_scope.contains(&"scoped".to_string()));

            let out_of_scope = names_for(unrelated.path());
            assert!(out_of_scope.contains(&"global".to_string()));
            assert!(!out_of_scope.contains(&"scoped".to_string()));
        }
    }
}
