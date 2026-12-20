// Extension data management for sessions
// Provides a simple way to store extension-specific data with versioned keys

use crate::config::base::Config;
use crate::config::extensions::{configured_extension_keys, is_extension_available};
use crate::config::ExtensionConfig;
use crate::session::SessionManager;
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use utoipa::ToSchema;

/// Extension data containing all extension states
/// Keys are in format "extension_name.version" (e.g., "todo.v0")
#[derive(Debug, Clone, Deserialize, Default, ToSchema)]
pub struct ExtensionData {
    #[serde(flatten)]
    pub extension_states: HashMap<String, Value>,
}

impl Serialize for ExtensionData {
    /// Keys in sorted order: the map's own iteration order differs from
    /// process to process, which made stored rows and exports of an
    /// unchanged session differ byte for byte.
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(
            self.extension_states
                .iter()
                .collect::<std::collections::BTreeMap<_, _>>(),
        )
    }
}

impl ExtensionData {
    /// Create a new empty ExtensionData
    pub fn new() -> Self {
        Self {
            extension_states: HashMap::new(),
        }
    }

    /// Get extension state for a specific extension and version
    pub fn get_extension_state(&self, extension_name: &str, version: &str) -> Option<&Value> {
        let key = format!("{}.{}", extension_name, version);
        self.extension_states.get(&key)
    }

    /// Set extension state for a specific extension and version
    pub fn set_extension_state(&mut self, extension_name: &str, version: &str, state: Value) {
        let key = format!("{}.{}", extension_name, version);
        self.extension_states.insert(key, state);
    }

    pub fn remove_extension_state(&mut self, extension_name: &str, version: &str) -> Option<Value> {
        let key = format!("{}.{}", extension_name, version);
        self.extension_states.remove(&key)
    }
}

/// Helper trait for extension-specific state management
pub trait ExtensionState: Sized + Serialize + for<'de> Deserialize<'de> {
    /// The name of the extension
    const EXTENSION_NAME: &'static str;

    /// The version of the extension state format
    const VERSION: &'static str;

    /// Convert from JSON value
    fn from_value(value: &Value) -> Result<Self> {
        serde_json::from_value(value.clone()).map_err(|e| {
            anyhow::anyhow!(
                "Failed to deserialize {} state: {}",
                Self::EXTENSION_NAME,
                e
            )
        })
    }

    /// Convert to JSON value
    fn to_value(&self) -> Result<Value> {
        serde_json::to_value(self).map_err(|e| {
            anyhow::anyhow!("Failed to serialize {} state: {}", Self::EXTENSION_NAME, e)
        })
    }

    /// Get state from extension data
    fn from_extension_data(extension_data: &ExtensionData) -> Option<Self> {
        extension_data
            .get_extension_state(Self::EXTENSION_NAME, Self::VERSION)
            .and_then(|v| Self::from_value(v).ok())
    }

    /// Save state to extension data
    fn to_extension_data(&self, extension_data: &mut ExtensionData) -> Result<()> {
        let value = self.to_value()?;
        extension_data.set_extension_state(Self::EXTENSION_NAME, Self::VERSION, value);
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShellSkillSelectionState {
    pub skill_ids: Vec<String>,
}

impl ExtensionState for ShellSkillSelectionState {
    const EXTENSION_NAME: &'static str = "shell_skill_selection";
    const VERSION: &'static str = "v0";
}

/// The durable outcome of the latest ACP prompt for a session.
///
/// An in-progress record survives an unexpected process loss. Consumers can then distinguish a
/// known terminal turn from one whose effects may have completed without a response reaching them.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AcpPromptRunState {
    InProgress,
    Completed,
    Cancelled,
    Failed,
    /// The run stopped without reaching an outcome (its process or client went away) and the
    /// session has since been reopened, which closed the turn in history. Nothing is running any
    /// more, but its effects are as unknown as an in-progress record's.
    Interrupted,
}

impl AcpPromptRunState {
    pub fn has_terminal_outcome(&self) -> bool {
        !matches!(self, Self::InProgress | Self::Interrupted)
    }
}

impl ExtensionState for AcpPromptRunState {
    const EXTENSION_NAME: &'static str = "acp_prompt_run";
    const VERSION: &'static str = "v1";
}

/// Only the child created by Summon may continue this assignment. The
/// authority snapshots include both session IDs and exclude conversation
/// history so subsequent turns remain eligible.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct DelegateCheckpoint {
    pub parent_id: String,
    pub parent_authority: String,
    pub child_authority: String,
    pub source: Option<String>,
    pub context: Option<String>,
    pub instructions_hash: String,
    pub max_turns: usize,
}

impl ExtensionState for DelegateCheckpoint {
    const EXTENSION_NAME: &'static str = "summon_delegate";
    const VERSION: &'static str = "v1";
}

impl DelegateCheckpoint {
    pub(crate) fn authority(session: &super::Session) -> Result<String> {
        Ok(super::handoff::source_authority(session)?
            .to_hex()
            .to_string())
    }

    pub(crate) fn matches(&self, parent: &super::Session, child: &super::Session) -> Result<bool> {
        Ok(self.parent_id == parent.id
            && self.parent_authority == Self::authority(parent)?
            && self.child_authority == Self::authority(child)?
            && child.session_type == super::SessionType::SubAgent
            && child
                .extension_data
                .get_extension_state("output_agent", "v1")
                .and_then(|state| state.get("parentSessionId"))
                .and_then(Value::as_str)
                == Some(&parent.id))
    }

    pub(crate) fn strip(data: &mut ExtensionData) {
        data.remove_extension_state(Self::EXTENSION_NAME, Self::VERSION);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeepResearchState {
    pub library_path: String,
    pub output_paths: Vec<String>,
}

impl ExtensionState for DeepResearchState {
    const EXTENSION_NAME: &'static str = "deep_research";
    const VERSION: &'static str = "v1";
}

/// Client-appended system prompt instructions, keyed like
/// `PromptManager::add_system_prompt_extra`. They live only in the in-memory
/// agent otherwise, so a session that is evicted or reloaded after a restart
/// would silently lose them (the Deep Research library contract, for one).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SystemPromptExtrasState {
    pub extras: Vec<SystemPromptExtra>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SystemPromptExtra {
    pub key: String,
    pub text: String,
}

impl SystemPromptExtrasState {
    pub fn upsert(&mut self, key: &str, text: String) {
        match self.extras.iter_mut().find(|extra| extra.key == key) {
            Some(extra) => extra.text = text,
            None => self.extras.push(SystemPromptExtra {
                key: key.to_string(),
                text,
            }),
        }
    }

    pub fn remove(&mut self, key: &str) {
        self.extras.retain(|extra| extra.key != key);
    }

    pub fn state_key() -> String {
        format!("{}.{}", Self::EXTENSION_NAME, Self::VERSION)
    }
}

impl ExtensionState for SystemPromptExtrasState {
    const EXTENSION_NAME: &'static str = "system_prompt_extras";
    const VERSION: &'static str = "v1";
}

/// State persisted by the built-in todo extension.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TodoState {
    pub content: String,
}

impl ExtensionState for TodoState {
    const EXTENSION_NAME: &'static str = "todo";
    const VERSION: &'static str = "v0";
}

impl TodoState {
    pub fn new(content: String) -> Self {
        Self { content }
    }
}

/// Enabled extensions state implementation for storing which extensions are active
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnabledExtensionsState {
    pub extensions: Vec<ExtensionConfig>,
    #[serde(default)]
    pub platform_catalog_revision: u32,
    /// Keys of the extensions taken from the user's config, as opposed to ones
    /// added for this session alone (ACP `mcpServers` and `_meta` extensions,
    /// `--with-extension`, recipes, subagents, plugin MCP servers). Resuming
    /// drops these once their config entry is disabled or gone. Sessions saved before this
    /// field existed have none, so everything they saved is restored.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub config_keys: Vec<String>,
}

/// A session's saved extensions as they apply to a resume under the current config.
#[derive(Debug, Clone, PartialEq)]
pub struct ResumedExtensions {
    pub extensions: Vec<ExtensionConfig>,
    pub config_keys: Vec<String>,
    /// Names of config extensions left out because their config entry is gone.
    pub removed_from_config: Vec<String>,
}

pub fn removed_from_config_message(name: &str) -> String {
    format!(
        "Extension '{name}' was removed from your configuration and was not loaded for this session."
    )
}

const PLATFORM_CATALOG_REVISION: u32 = 1;

impl ExtensionState for EnabledExtensionsState {
    const EXTENSION_NAME: &'static str = "enabled_extensions";
    const VERSION: &'static str = "v0";
}

impl EnabledExtensionsState {
    pub fn new(extensions: Vec<ExtensionConfig>) -> Self {
        Self {
            extensions,
            platform_catalog_revision: PLATFORM_CATALOG_REVISION,
            config_keys: Vec::new(),
        }
    }

    pub fn with_config_keys(mut self, config_keys: Vec<String>) -> Self {
        self.config_keys = config_keys;
        self
    }

    pub(crate) fn drop_disabled_config_extensions(&mut self, config: &Config) -> bool {
        if self.config_keys.is_empty() {
            return false;
        }
        let mut disabled = crate::config::extensions::disabled_extension_keys(config);
        disabled.retain(|key| self.config_keys.contains(key));
        if disabled.is_empty() {
            return false;
        }
        self.config_keys.retain(|key| !disabled.contains(key));
        self.extensions.retain(|ext| !disabled.contains(&ext.key()));
        true
    }

    fn drop_removed_config_extensions(&mut self, config: &Config) -> Vec<String> {
        if self.config_keys.is_empty() {
            return Vec::new();
        }
        let Some(configured) = configured_extension_keys(config) else {
            return Vec::new();
        };
        let (kept, removed): (Vec<String>, Vec<String>) = self
            .config_keys
            .drain(..)
            .partition(|key| configured.contains(key));
        self.config_keys = kept;
        let mut removed_names = Vec::new();
        self.extensions.retain(|extension| {
            let is_removed = removed.contains(&extension.key());
            if is_removed {
                removed_names.push(extension.name());
            }
            !is_removed
        });
        removed_names
    }

    pub fn from_extension_data(extension_data: &ExtensionData) -> Option<Self> {
        let mut state = <Self as ExtensionState>::from_extension_data(extension_data)?;
        state.extensions.retain(is_extension_available);
        Some(state)
    }

    pub fn upgrade_platform_catalog(
        mut self,
        configured_extensions: &[ExtensionConfig],
    ) -> (Self, bool) {
        if self.platform_catalog_revision >= PLATFORM_CATALOG_REVISION {
            return (self, false);
        }

        if let Some(session_history) = configured_extensions
            .iter()
            .find(|extension| extension.name() == "session_history")
        {
            let already_present = self
                .extensions
                .iter()
                .any(|extension| extension.name() == "session_history");
            if !already_present {
                self.extensions.push(session_history.clone());
            }
        }

        self.platform_catalog_revision = PLATFORM_CATALOG_REVISION;
        (self, true)
    }

    pub fn resume(extension_data: Option<&ExtensionData>, config: &Config) -> ResumedExtensions {
        let configured = crate::config::extensions::get_enabled_extensions_with_config(config);
        match extension_data.and_then(Self::from_extension_data) {
            Some(state) => {
                let (mut state, _) = state.upgrade_platform_catalog(&configured);
                state.drop_disabled_config_extensions(config);
                let removed_from_config = state.drop_removed_config_extensions(config);
                ResumedExtensions {
                    extensions: state.extensions,
                    config_keys: state.config_keys,
                    removed_from_config,
                }
            }
            None => ResumedExtensions {
                config_keys: configured.iter().map(ExtensionConfig::key).collect(),
                extensions: configured,
                removed_from_config: Vec::new(),
            },
        }
    }

    pub fn extensions_or_default(
        extension_data: Option<&ExtensionData>,
        config: &Config,
    ) -> Vec<ExtensionConfig> {
        Self::resume(extension_data, config).extensions
    }

    pub async fn for_session(
        session_manager: &SessionManager,
        session_id: &str,
        config: &Config,
    ) -> ResumedExtensions {
        let session = session_manager.get_session(session_id, false).await.ok();
        Self::resume(session.as_ref().map(|s| &s.extension_data), config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_data_serializes_the_same_whatever_the_insertion_order() {
        let keys = [
            "todo.v0",
            "enabled_extensions.v0",
            "import_provenance.v1",
            "a.v1",
        ];
        let serialized = |order: &[&str]| {
            let mut data = ExtensionData::new();
            for key in order {
                data.extension_states
                    .insert(key.to_string(), serde_json::json!({ "key": key }));
            }
            serde_json::to_string(&data).unwrap()
        };

        let forward = serialized(&keys);
        let reversed: Vec<&str> = keys.iter().rev().copied().collect();
        assert_eq!(forward, serialized(&reversed));
        assert!(forward.starts_with(r#"{"a.v1":"#));
        let round_trip: ExtensionData = serde_json::from_str(&forward).unwrap();
        assert_eq!(round_trip.extension_states.len(), keys.len());
    }
    use serde_json::json;
    use tempfile::NamedTempFile;
    use test_case::test_case;

    #[test]
    fn system_prompt_extras_round_trip_preserves_order_and_replaces_by_key() {
        let mut state = SystemPromptExtrasState::default();
        state.upsert("research-library", "library v1".into());
        state.upsert("research-team", "team".into());
        state.upsert("research-library", "library v2".into());
        state.remove("missing");

        let mut extension_data = ExtensionData::new();
        state.to_extension_data(&mut extension_data).unwrap();
        let restored = SystemPromptExtrasState::from_extension_data(&extension_data).unwrap();

        assert_eq!(restored, state);
        assert_eq!(
            restored
                .extras
                .iter()
                .map(|extra| (extra.key.as_str(), extra.text.as_str()))
                .collect::<Vec<_>>(),
            vec![
                ("research-library", "library v2"),
                ("research-team", "team")
            ]
        );
        assert_eq!(
            SystemPromptExtrasState::state_key(),
            "system_prompt_extras.v1"
        );
    }

    fn test_config() -> Config {
        let config_file = NamedTempFile::new().unwrap();
        let secrets_file = NamedTempFile::new().unwrap();
        Config::new_with_file_secrets(config_file.path(), secrets_file.path()).unwrap()
    }

    fn test_extension() -> ExtensionConfig {
        ExtensionConfig::Builtin {
            name: "developer".into(),
            description: "dev".into(),
            display_name: None,
            timeout: None,
            bundled: None,
            available_tools: vec![],
        }
    }

    fn extension_data_with(extensions: Vec<ExtensionConfig>) -> ExtensionData {
        let mut data = ExtensionData::new();
        EnabledExtensionsState::new(extensions)
            .to_extension_data(&mut data)
            .unwrap();
        data
    }

    #[test_case(
        Some(extension_data_with(vec![test_extension()])),
        Some(vec![test_extension()])
        ; "prefers_session_data"
    )]
    #[test_case(None, None ; "no_session_falls_back_to_config")]
    #[test_case(Some(ExtensionData::default()), None ; "empty_session_data_falls_back_to_config")]
    fn test_extensions_or_default(
        extension_data: Option<ExtensionData>,
        expected: Option<Vec<ExtensionConfig>>,
    ) {
        let config = test_config();
        let expected = expected.unwrap_or_else(|| {
            crate::config::extensions::get_enabled_extensions_with_config(&config)
        });
        assert_eq!(
            EnabledExtensionsState::extensions_or_default(extension_data.as_ref(), &config),
            expected,
        );
    }

    fn config_with_extensions(extensions_yaml: &str) -> (Config, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.yaml");
        std::fs::write(&config_path, extensions_yaml).unwrap();
        let config =
            Config::new_with_file_secrets(&config_path, dir.path().join("secrets.yaml")).unwrap();
        (config, dir)
    }

    fn http_extension(name: &str) -> ExtensionConfig {
        ExtensionConfig::streamable_http(name, &format!("http://127.0.0.1:9/{name}"), "", 30u64)
    }

    const KEPT_AND_DISABLED_CONFIG: &str = "extensions:\n  kept:\n    enabled: true\n    type: streamable_http\n    name: kept\n    uri: http://127.0.0.1:9/kept\n  switched_off:\n    enabled: false\n    type: streamable_http\n    name: switched_off\n    uri: http://127.0.0.1:9/switched_off\n";

    fn saved_state(state: EnabledExtensionsState) -> ExtensionData {
        let mut data = ExtensionData::new();
        state.to_extension_data(&mut data).unwrap();
        data
    }

    // GSL-PT-20260927-C03
    #[test]
    fn resume_skips_disabled_config_extensions_and_reports_only_removed_entries() {
        let (config, _dir) = config_with_extensions(KEPT_AND_DISABLED_CONFIG);
        let data = saved_state(
            EnabledExtensionsState::new(vec![
                http_extension("gone"),
                http_extension("kept"),
                http_extension("switched_off"),
                http_extension("client-server"),
            ])
            .with_config_keys(vec![
                "gone".into(),
                "kept".into(),
                "switched_off".into(),
            ]),
        );

        let resumed = EnabledExtensionsState::resume(Some(&data), &config);

        assert_eq!(
            resumed.extensions,
            vec![http_extension("kept"), http_extension("client-server")]
        );
        assert_eq!(resumed.config_keys, vec!["kept"]);
        assert_eq!(resumed.removed_from_config, vec!["gone"]);
        assert_eq!(
            removed_from_config_message("gone"),
            "Extension 'gone' was removed from your configuration and was not loaded for this session."
        );
        assert_eq!(
            EnabledExtensionsState::extensions_or_default(Some(&data), &config),
            resumed.extensions
        );
    }

    #[test]
    fn resume_keeps_session_scoped_extensions_named_like_a_removed_config_entry() {
        let (config, _dir) = config_with_extensions(KEPT_AND_DISABLED_CONFIG);
        let data = saved_state(
            EnabledExtensionsState::new(vec![http_extension("gone"), http_extension("kept")])
                .with_config_keys(vec!["kept".into()]),
        );

        let resumed = EnabledExtensionsState::resume(Some(&data), &config);

        assert_eq!(
            resumed.extensions,
            vec![http_extension("gone"), http_extension("kept")]
        );
        assert!(resumed.removed_from_config.is_empty());
    }

    #[test]
    fn resume_restores_everything_a_session_saved_before_config_keys_existed() {
        let (config, _dir) = config_with_extensions(KEPT_AND_DISABLED_CONFIG);
        let mut data = ExtensionData::new();
        data.set_extension_state(
            EnabledExtensionsState::EXTENSION_NAME,
            EnabledExtensionsState::VERSION,
            json!({
                "extensions": [http_extension("gone"), http_extension("kept")],
                "platform_catalog_revision": PLATFORM_CATALOG_REVISION,
            }),
        );

        let resumed = EnabledExtensionsState::resume(Some(&data), &config);

        assert_eq!(
            resumed.extensions,
            vec![http_extension("gone"), http_extension("kept")]
        );
        assert!(resumed.config_keys.is_empty());
        assert!(resumed.removed_from_config.is_empty());
        let stored =
            serde_json::to_value(EnabledExtensionsState::from_extension_data(&data).unwrap())
                .unwrap();
        assert!(stored.get("config_keys").is_none());
    }

    #[test]
    fn legacy_session_extension_state_inherits_session_history() {
        let config = test_config();
        let mut extension_data = ExtensionData::new();
        extension_data.set_extension_state(
            EnabledExtensionsState::EXTENSION_NAME,
            EnabledExtensionsState::VERSION,
            json!({"extensions": [test_extension()]}),
        );

        let extensions =
            EnabledExtensionsState::extensions_or_default(Some(&extension_data), &config);
        let names = extensions
            .iter()
            .map(|extension| extension.name())
            .collect::<Vec<_>>();

        assert!(names.iter().any(|name| name == "developer"));
        assert!(names.iter().any(|name| name == "session_history"));
    }

    #[test]
    fn test_extension_data_basic_operations() {
        let mut extension_data = ExtensionData::new();

        // Test setting and getting extension state
        let todo_state = json!({"content": "- Task 1\n- Task 2"});
        extension_data.set_extension_state("todo", "v0", todo_state.clone());

        assert_eq!(
            extension_data.get_extension_state("todo", "v0"),
            Some(&todo_state)
        );
        assert_eq!(extension_data.get_extension_state("todo", "v1"), None);
    }

    #[test]
    fn acp_prompt_run_state_keeps_incomplete_runs_distinct_from_terminal_outcomes() {
        let mut extension_data = ExtensionData::new();
        AcpPromptRunState::InProgress
            .to_extension_data(&mut extension_data)
            .unwrap();
        let in_progress = AcpPromptRunState::from_extension_data(&extension_data).unwrap();
        assert!(!in_progress.has_terminal_outcome());

        AcpPromptRunState::Completed
            .to_extension_data(&mut extension_data)
            .unwrap();
        let completed = AcpPromptRunState::from_extension_data(&extension_data).unwrap();
        assert!(completed.has_terminal_outcome());

        AcpPromptRunState::Interrupted
            .to_extension_data(&mut extension_data)
            .unwrap();
        assert_eq!(
            extension_data.get_extension_state("acp_prompt_run", "v1"),
            Some(&json!("interrupted"))
        );
        let interrupted = AcpPromptRunState::from_extension_data(&extension_data).unwrap();
        assert!(!interrupted.has_terminal_outcome());
    }

    #[test]
    fn deep_research_state_round_trips_through_extension_data() {
        let state = DeepResearchState {
            library_path: "/tmp/research-library".into(),
            output_paths: vec!["/tmp/project/Outputs".into()],
        };
        let mut extension_data = ExtensionData::new();

        state.to_extension_data(&mut extension_data).unwrap();

        assert_eq!(
            DeepResearchState::from_extension_data(&extension_data),
            Some(state)
        );
    }

    #[test]
    fn test_multiple_extension_states() {
        let mut extension_data = ExtensionData::new();

        // Add multiple extension states
        extension_data.set_extension_state("todo", "v0", json!("TODO content"));
        extension_data.set_extension_state("notes", "v1", json!({"items": ["item1", "item2"]}));
        extension_data.set_extension_state("config", "v2", json!({"setting": true}));

        // Check all states exist
        assert_eq!(extension_data.extension_states.len(), 3);
        assert!(extension_data.get_extension_state("todo", "v0").is_some());
        assert!(extension_data.get_extension_state("notes", "v1").is_some());
        assert!(extension_data.get_extension_state("config", "v2").is_some());
    }

    #[test]
    fn test_todo_state_trait() {
        let mut extension_data = ExtensionData::new();

        let todo = TodoState::new("- Task 1\n- Task 2".to_string());
        todo.to_extension_data(&mut extension_data).unwrap();

        let retrieved = TodoState::from_extension_data(&extension_data);
        assert!(retrieved.is_some());
        assert_eq!(retrieved.unwrap().content, "- Task 1\n- Task 2");
    }

    #[test]
    fn test_extension_data_serialization() {
        let mut extension_data = ExtensionData::new();
        extension_data.set_extension_state("todo", "v0", json!("TODO content"));
        extension_data.set_extension_state("notes", "v1", json!({"key": "value"}));

        // Serialize to JSON
        let json = serde_json::to_value(&extension_data).unwrap();

        // Check the structure
        assert!(json.is_object());
        assert_eq!(json.get("todo.v0"), Some(&json!("TODO content")));
        assert_eq!(json.get("notes.v1"), Some(&json!({"key": "value"})));

        // Deserialize back
        let deserialized: ExtensionData = serde_json::from_value(json).unwrap();
        assert_eq!(
            deserialized.get_extension_state("todo", "v0"),
            Some(&json!("TODO content"))
        );
        assert_eq!(
            deserialized.get_extension_state("notes", "v1"),
            Some(&json!({"key": "value"}))
        );
    }

    #[test]
    fn test_enabled_extensions_state_filters_unavailable_platform() {
        let mut extension_data = ExtensionData::new();
        let state = EnabledExtensionsState::new(vec![
            ExtensionConfig::Platform {
                name: "definitely_not_real_platform_extension".to_string(),
                description: "unknown".to_string(),
                display_name: None,
                bundled: None,
                available_tools: Vec::new(),
            },
            ExtensionConfig::Builtin {
                name: "developer".to_string(),
                description: "".to_string(),
                display_name: Some("Developer".to_string()),
                timeout: None,
                bundled: None,
                available_tools: Vec::new(),
            },
        ]);

        state.to_extension_data(&mut extension_data).unwrap();

        let loaded =
            EnabledExtensionsState::from_extension_data(&extension_data).expect("state present");
        let names: Vec<String> = loaded.extensions.iter().map(|ext| ext.name()).collect();

        assert!(names.iter().any(|name| name == "developer"));
        assert!(!names
            .iter()
            .any(|name| name == "definitely_not_real_platform_extension"));
    }
}
