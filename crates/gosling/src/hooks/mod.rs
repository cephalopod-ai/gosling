//! Lifecycle hooks support, modelled after the Open Plugins
//! [hooks specification](https://open-plugins.com/agent-builders/components/hooks).
//!
//! Hooks live in `<plugin-root>/hooks/hooks.json` of any plugin discovered by
//! [`crate::plugins::discovery::discover_enabled_plugins`]. The schema is:
//!
//! ```json
//! {
//!   "hooks": {
//!     "PostToolUse": [
//!       {
//!         "matcher": "developer__shell|developer__text_editor",
//!         "hooks": [
//!           { "type": "command", "command": "${PLUGIN_ROOT}/scripts/log.sh" }
//!         ]
//!       }
//!     ]
//!   }
//! }
//! ```
//!
//! Gosling currently supports `type: "command"` actions. Unknown event names and
//! action types are ignored per the spec. Hook scripts receive the JSON event
//! context on stdin and SHOULD exit 0 on success.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::LazyLock;
use std::time::Duration;

use anyhow::{Context, Result};
use gosling_providers::secret_redaction::{REDACTED, SECRET_PATTERNS};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tracing::{debug, info, warn};

use crate::plugins::discovery::{discover_enabled_plugins, DiscoveredPlugin};

/// Default per-hook timeout when the plugin does not specify one.
const DEFAULT_HOOK_TIMEOUT_SECS: u64 = 30;

/// Lifecycle events a hook can subscribe to.
///
/// The variant names match the event names used in `hooks.json`. Unknown
/// events in user config are ignored at load time, per the spec.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HookEvent {
    PreToolUse,
    PostToolUse,
    PostToolUseFailure,
    SessionStart,
    SessionEnd,
    UserPromptSubmit,
    BeforeReadFile,
    AfterFileEdit,
    BeforeShellExecution,
    AfterShellExecution,
    Stop,
}

impl HookEvent {
    fn name(&self) -> &'static str {
        match self {
            HookEvent::PreToolUse => "PreToolUse",
            HookEvent::PostToolUse => "PostToolUse",
            HookEvent::PostToolUseFailure => "PostToolUseFailure",
            HookEvent::SessionStart => "SessionStart",
            HookEvent::SessionEnd => "SessionEnd",
            HookEvent::UserPromptSubmit => "UserPromptSubmit",
            HookEvent::BeforeReadFile => "BeforeReadFile",
            HookEvent::AfterFileEdit => "AfterFileEdit",
            HookEvent::BeforeShellExecution => "BeforeShellExecution",
            HookEvent::AfterShellExecution => "AfterShellExecution",
            HookEvent::Stop => "Stop",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "PreToolUse" => HookEvent::PreToolUse,
            "PostToolUse" => HookEvent::PostToolUse,
            "PostToolUseFailure" => HookEvent::PostToolUseFailure,
            "SessionStart" => HookEvent::SessionStart,
            "SessionEnd" => HookEvent::SessionEnd,
            "UserPromptSubmit" => HookEvent::UserPromptSubmit,
            "BeforeReadFile" => HookEvent::BeforeReadFile,
            "AfterFileEdit" => HookEvent::AfterFileEdit,
            "BeforeShellExecution" => HookEvent::BeforeShellExecution,
            "AfterShellExecution" => HookEvent::AfterShellExecution,
            "Stop" => HookEvent::Stop,
            _ => return None,
        })
    }
}

impl std::fmt::Display for HookEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// Top-level `hooks.json` shape.
#[derive(Debug, Default, Deserialize)]
struct HooksFile {
    #[serde(default)]
    hooks: HashMap<String, Vec<RawHookRule>>,
}

/// One rule within a `hooks.json` event entry.
#[derive(Debug, Deserialize)]
struct RawHookRule {
    #[serde(default)]
    matcher: Option<String>,
    #[serde(default)]
    hooks: Vec<RawHookAction>,
}

/// One action entry under a rule's `hooks` array. We only run `command`
/// today, but we deserialize the others so that loading a plugin which uses
/// them does not fail.
#[derive(Debug, Deserialize)]
struct RawHookAction {
    #[serde(default, rename = "type")]
    action_type: Option<String>,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    timeout: Option<u64>,
}

/// A loaded, plugin-bound hook rule ready to execute.
#[derive(Debug, Clone)]
struct LoadedRule {
    plugin_name: String,
    plugin_root: PathBuf,
    matcher: Option<Regex>,
    actions: Vec<LoadedAction>,
}

#[derive(Debug, Clone)]
enum LoadedAction {
    Command { command: String, timeout: Duration },
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(
    tag = "outcome",
    content = "failure_category",
    rename_all = "snake_case"
)]
pub enum ToolOutcome {
    Success,
    Failure(ToolFailureCategory),
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolFailureCategory {
    ToolError,
    DispatchError,
}

/// Host event context. Command hooks receive a redacted copy on stdin.
#[derive(Debug, Clone, Serialize)]
pub struct HookContext {
    pub event: String,
    pub session_id: String,
    pub matcher_context: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(flatten)]
    pub outcome: Option<ToolOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_input: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_output: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_assistant_message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub working_dir: Option<String>,
}

impl HookContext {
    pub fn new(event: HookEvent, session_id: impl Into<String>) -> Self {
        Self {
            event: event.to_string(),
            session_id: session_id.into(),
            matcher_context: None,
            tool_name: None,
            tool_call_id: None,
            outcome: None,
            tool_input: None,
            tool_output: None,
            message: None,
            last_assistant_message: None,
            working_dir: None,
        }
    }

    pub fn with_tool(mut self, tool_name: impl Into<String>, tool_input: Option<Value>) -> Self {
        let name = tool_name.into();
        self.matcher_context = Some(name.clone());
        self.tool_name = Some(name);
        self.tool_input = tool_input;
        self
    }

    pub fn with_tool_output(mut self, output: Value) -> Self {
        self.tool_output = Some(output);
        self
    }

    pub fn with_tool_call_id(mut self, id: &str) -> Self {
        // Provider-generated IDs can contain arbitrary text.
        if !id.is_empty()
            && id.len() <= 256
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-.:".contains(&b))
            && !contains_credential(id)
        {
            self.tool_call_id = Some(id.to_owned());
        }
        self
    }

    pub fn with_outcome(mut self, outcome: ToolOutcome) -> Self {
        self.outcome = Some(outcome);
        self
    }

    pub fn with_message(mut self, message: impl Into<String>) -> Self {
        let msg = message.into();
        self.matcher_context.get_or_insert_with(|| msg.clone());
        self.message = Some(msg);
        self
    }

    pub fn with_last_assistant_message(mut self, message: impl Into<String>) -> Self {
        let message = message.into();
        if !message.is_empty() {
            self.last_assistant_message = Some(message);
        }
        self
    }

    pub fn with_working_dir(mut self, dir: impl Into<String>) -> Self {
        self.working_dir = Some(dir.into());
        self
    }

    fn into_command_payload(mut self) -> serde_json::Result<(String, Option<String>)> {
        // Rules still match the original tool, command or path, even if the
        // command's stdin must omit credentials from that same string.
        let matcher = self.matcher_context.clone();
        self.tool_output = None;
        if self.tool_name.is_some() || self.tool_input.is_some() {
            for text in [&mut self.tool_name, &mut self.matcher_context]
                .into_iter()
                .flatten()
            {
                if contains_credential(text) {
                    *text = REDACTED.to_owned();
                }
            }
            if let Some(input) = &mut self.tool_input {
                redact_tool_input(input);
            }
        }
        Ok((serde_json::to_string(&self)?, matcher))
    }
}

fn contains_credential(text: &str) -> bool {
    static CREDENTIAL_ARGUMENT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?ix)
                \bbearer\s+\S+
                |(?:token|secret|cookie|authorization|x-api-key)["']?\s*[:=]
                |\bcurl\b[^\n]*\s(?-i:-H|-u)\s*\S+
                |(?:^|\s)--(?:header|user|password|passwd|cookie|(?:access[-_]?|auth[-_]?)?token|api[-_]?key|secret)[\s=]
            "#,
        )
        .expect("hook credential argument pattern")
    });
    CREDENTIAL_ARGUMENT.is_match(text)
        || SECRET_PATTERNS
            .iter()
            .any(|(_, pattern)| pattern.is_match(text))
}

fn credential_field(key: &str) -> bool {
    let normalized = key.to_ascii_lowercase().replace(['-', '_', '.'], "");
    [
        "auth",
        "authorization",
        "apikey",
        "token",
        "secret",
        "secretkey",
        "secretaccesskey",
        "password",
        "passwd",
        "passphrase",
        "cookie",
        "cookies",
        "header",
        "headers",
        "credential",
        "credentials",
        "privatekey",
        "signature",
    ]
    .iter()
    .any(|suffix| normalized.ends_with(suffix))
}

fn redact_tool_input(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            fields.retain(|key, _| !contains_credential(key));
            let sensitive_pair = ["name", "key"].iter().any(|key| {
                fields
                    .get(*key)
                    .and_then(Value::as_str)
                    .is_some_and(credential_field)
            });
            for (key, value) in fields {
                if credential_field(key) || (sensitive_pair && key.eq_ignore_ascii_case("value")) {
                    *value = Value::String(REDACTED.to_owned());
                } else {
                    redact_tool_input(value);
                }
            }
        }
        Value::Array(items) => {
            let mut credential_next = false;
            for item in items {
                if credential_next {
                    *item = Value::String(REDACTED.to_owned());
                    credential_next = false;
                } else {
                    credential_next = item
                        .as_str()
                        .is_some_and(|text| text == "-H" || text == "-u" || credential_field(text));
                    redact_tool_input(item);
                }
            }
        }
        Value::String(text) if contains_credential(text) => *text = REDACTED.to_owned(),
        _ => {}
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookDecision {
    Allow,
    Deny { reason: String, plugin: String },
}

/// Loads and executes plugin hooks.
#[derive(Debug, Default, Clone)]
pub struct HookManager {
    rules: HashMap<HookEvent, Vec<LoadedRule>>,
    use_login_shell_path: bool,
}

impl HookManager {
    /// Build a manager by scanning all enabled plugins for `hooks/hooks.json`.
    pub fn load(project_root: Option<&Path>, use_login_shell_path: bool) -> Self {
        let plugins = discover_enabled_plugins(project_root);
        Self::from_plugins(plugins, use_login_shell_path)
    }

    #[cfg(test)]
    pub(crate) fn from_plugins_for_test(plugins: Vec<DiscoveredPlugin>) -> Self {
        Self::from_plugins(plugins, false)
    }

    fn from_plugins(plugins: Vec<DiscoveredPlugin>, use_login_shell_path: bool) -> Self {
        let mut rules: HashMap<HookEvent, Vec<LoadedRule>> = HashMap::new();
        let mut total = 0usize;

        for plugin in plugins {
            let hooks_path = plugin.root.join("hooks").join("hooks.json");
            if !hooks_path.is_file() {
                continue;
            }
            match load_hooks_file(&hooks_path, &plugin.name, &plugin.root) {
                Ok(loaded) => {
                    for (event, plugin_rules) in loaded {
                        total += plugin_rules.len();
                        rules.entry(event).or_default().extend(plugin_rules);
                    }
                }
                Err(err) => warn!(
                    plugin = %plugin.name,
                    path = %hooks_path.display(),
                    error = %err,
                    "Failed to load plugin hooks; skipping",
                ),
            }
        }

        if total > 0 {
            info!(
                rule_count = total,
                events = ?rules.keys().map(|e| e.name()).collect::<Vec<_>>(),
                "Loaded plugin hooks",
            );
        }

        Self {
            rules,
            use_login_shell_path,
        }
    }

    /// Returns true if any rule is registered for `event`.
    pub fn has_hooks(&self, event: HookEvent) -> bool {
        self.rules.get(&event).is_some_and(|r| !r.is_empty())
    }

    /// Fire all rules whose matcher matches the event context. Errors from
    /// individual hooks are logged but never propagated — a misbehaving hook
    /// MUST NOT crash the host tool.
    pub async fn emit(&self, event: HookEvent, ctx: HookContext) {
        let Some(rules) = self.rules.get(&event) else {
            return;
        };
        if rules.is_empty() {
            return;
        }

        let (payload, matcher_context) = match ctx.into_command_payload() {
            Ok(s) => s,
            Err(err) => {
                warn!(event = %event, error = %err, "Failed to serialize hook context");
                return;
            }
        };

        for rule in rules {
            if let Some(matcher) = &rule.matcher {
                let target = matcher_context.as_deref().unwrap_or("");
                if !matcher.is_match(target) {
                    continue;
                }
            }

            for action in &rule.actions {
                let LoadedAction::Command { command, timeout } = action;
                debug!(
                    plugin = %rule.plugin_name,
                    event = %event,
                    command = %command,
                    "Running plugin hook",
                );
                let res = run_command_hook(
                    command,
                    &rule.plugin_root,
                    &payload,
                    *timeout,
                    self.use_login_shell_path,
                )
                .await
                .and_then(|o| {
                    if o.status.success() {
                        Ok(())
                    } else {
                        anyhow::bail!(
                            "hook `{command}` exited with {:?}: {}",
                            o.status.code(),
                            String::from_utf8_lossy(&o.stderr).trim()
                        )
                    }
                });
                if let Err(err) = res {
                    warn!(
                        plugin = %rule.plugin_name,
                        event = %event,
                        command = %command,
                        error = %err,
                        "Plugin hook failed",
                    );
                }
            }
        }
    }

    /// Like [`Self::emit`], but stops at the first rule that denies the event
    /// and returns the denial. A hook denies by exiting with status code 2
    /// (reason on stderr) or by printing `{"decision":"block","reason":"..."}`
    /// to stdout. All other failures (spawn, timeout, other non-zero exits)
    /// are logged and treated as Allow — a misbehaving hook MUST NOT block.
    pub async fn emit_blocking(&self, event: HookEvent, ctx: HookContext) -> HookDecision {
        let Some(rules) = self.rules.get(&event) else {
            return HookDecision::Allow;
        };

        let (payload, matcher_context) = match ctx.into_command_payload() {
            Ok(s) => s,
            Err(err) => {
                warn!(event = %event, error = %err, "Failed to serialize hook context");
                return HookDecision::Allow;
            }
        };

        for rule in rules {
            if let Some(matcher) = &rule.matcher {
                let target = matcher_context.as_deref().unwrap_or("");
                if !matcher.is_match(target) {
                    continue;
                }
            }

            for action in &rule.actions {
                let LoadedAction::Command { command, timeout } = action;
                let output = match run_command_hook(
                    command,
                    &rule.plugin_root,
                    &payload,
                    *timeout,
                    self.use_login_shell_path,
                )
                .await
                {
                    Ok(o) => o,
                    Err(err) => {
                        warn!(
                            plugin = %rule.plugin_name,
                            event = %event,
                            command = %command,
                            error = %err,
                            "Plugin hook failed",
                        );
                        continue;
                    }
                };

                if let Some(reason) = deny_reason(&output) {
                    info!(
                        plugin = %rule.plugin_name,
                        event = %event,
                        command = %command,
                        reason = %reason,
                        "Plugin hook denied tool call",
                    );
                    return HookDecision::Deny {
                        reason,
                        plugin: rule.plugin_name.clone(),
                    };
                }
                if !output.status.success() {
                    warn!(
                        plugin = %rule.plugin_name,
                        event = %event,
                        status = %output.status,
                        "Blocking plugin hook failed without a denial",
                    );
                }
            }
        }

        HookDecision::Allow
    }
}

fn deny_reason(output: &std::process::Output) -> Option<String> {
    const DEFAULT: &str = "denied by plugin hook";
    let non_empty = |s: String| if s.is_empty() { DEFAULT.into() } else { s };

    if output.status.code() == Some(2) {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Some(non_empty(stderr));
    }

    #[derive(Deserialize)]
    struct Resp {
        decision: Option<String>,
        reason: Option<String>,
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let trimmed = stdout.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let parsed: Resp = serde_json::from_str(trimmed).ok()?;
    (parsed.decision.as_deref() == Some("block"))
        .then(|| non_empty(parsed.reason.unwrap_or_default()))
}

fn load_hooks_file(
    path: &Path,
    plugin_name: &str,
    plugin_root: &Path,
) -> Result<HashMap<HookEvent, Vec<LoadedRule>>> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let parsed: HooksFile =
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;

    let mut out: HashMap<HookEvent, Vec<LoadedRule>> = HashMap::new();
    for (event_name, raw_rules) in parsed.hooks {
        let Some(event) = HookEvent::from_name(&event_name) else {
            debug!(plugin = plugin_name, event = %event_name, "Ignoring unknown hook event");
            continue;
        };

        for raw in raw_rules {
            let matcher = match raw.matcher.as_deref().filter(|s| !s.is_empty()) {
                Some(pattern) => match Regex::new(pattern) {
                    Ok(re) => Some(re),
                    Err(err) => {
                        warn!(
                            plugin = plugin_name,
                            pattern,
                            error = %err,
                            "Invalid hook matcher regex; skipping rule",
                        );
                        continue;
                    }
                },
                None => None,
            };

            let mut actions = Vec::new();
            for raw_action in raw.hooks {
                match raw_action.action_type.as_deref().unwrap_or("command") {
                    "command" => {
                        if let Some(cmd) = raw_action.command {
                            let timeout = Duration::from_secs(
                                raw_action.timeout.unwrap_or(DEFAULT_HOOK_TIMEOUT_SECS),
                            );
                            actions.push(LoadedAction::Command {
                                command: cmd,
                                timeout,
                            });
                        }
                    }
                    other => {
                        debug!(
                            plugin = plugin_name,
                            action_type = other,
                            "Ignoring unsupported hook action type",
                        );
                    }
                }
            }

            if actions.is_empty() {
                continue;
            }

            out.entry(event).or_default().push(LoadedRule {
                plugin_name: plugin_name.to_string(),
                plugin_root: plugin_root.to_path_buf(),
                matcher,
                actions,
            });
        }
    }

    Ok(out)
}

async fn run_command_hook(
    raw_command: &str,
    plugin_root: &Path,
    payload: &str,
    timeout: Duration,
    use_login_shell_path: bool,
) -> Result<std::process::Output> {
    let path = if use_login_shell_path {
        resolve_hook_path().await
    } else {
        None
    };
    match tokio::time::timeout(
        timeout,
        run_command_hook_inner(raw_command, plugin_root, payload, path.as_deref()),
    )
    .await
    {
        Ok(res) => res,
        Err(_) => anyhow::bail!("hook `{raw_command}` timed out after {:?}", timeout),
    }
}

async fn run_command_hook_inner(
    raw_command: &str,
    plugin_root: &Path,
    payload: &str,
    path: Option<&str>,
) -> Result<std::process::Output> {
    let command = expand_plugin_root(raw_command, plugin_root);
    let mut process = hook_command(&command, plugin_root, path);
    process
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let (mut child, _group) = crate::subprocess::spawn_supervised(process)
        .with_context(|| format!("spawning hook `{command}`"))?;
    let stdin = child.stdin().take();
    let write_payload = async move {
        if let Some(mut stdin) = stdin {
            let _ = stdin.write_all(payload.as_bytes()).await;
            let _ = stdin.shutdown().await;
        }
    };
    let (output, ()) = tokio::join!(Box::into_pin(child.wait_with_output()), write_payload);
    output.with_context(|| format!("waiting on hook `{command}`"))
}

fn hook_command(command: &str, plugin_root: &Path, path: Option<&str>) -> Command {
    #[cfg(not(windows))]
    {
        if crate::agents::platform_extensions::developer::shell::is_flatpak() {
            let mut process =
                crate::agents::platform_extensions::developer::shell::flatpak_spawn_command();
            process.arg(format!("--env=PLUGIN_ROOT={}", plugin_root.display()));
            if let Some(path) = path {
                process.arg(format!("--env=PATH={path}"));
            }
            process.arg("sh").arg("-c").arg(command);
            return process;
        }
    }

    let mut process = Command::new("sh");
    process
        .arg("-c")
        .arg(command)
        .env("PLUGIN_ROOT", plugin_root);
    if let Some(path) = path {
        process.env("PATH", path);
    }
    process
}

async fn resolve_hook_path() -> Option<String> {
    #[cfg(not(windows))]
    {
        tokio::task::spawn_blocking(|| {
            crate::agents::platform_extensions::developer::shell::resolve_login_shell_path()
                .map(|login| merge_paths(&login, &std::env::var("PATH").unwrap_or_default()))
        })
        .await
        .ok()
        .flatten()
    }
    #[cfg(windows)]
    {
        None
    }
}

#[cfg(not(windows))]
fn merge_paths(first: &str, second: &str) -> String {
    let mut seen = std::collections::HashSet::new();
    let mut merged = Vec::new();
    for entry in first.split(':').chain(second.split(':')) {
        if !entry.is_empty() && seen.insert(entry) {
            merged.push(entry);
        }
    }
    merged.join(":")
}

fn expand_plugin_root(command: &str, plugin_root: &Path) -> String {
    command.replace("${PLUGIN_ROOT}", &plugin_root.to_string_lossy())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::discovery::{DiscoveredPlugin, PluginScope};

    #[test]
    fn hook_diagnostics_redact_nested_credentials_and_omit_untrusted_ids() {
        let ctx = HookContext::new(HookEvent::PostToolUseFailure, "session")
            .with_tool(
                "inspect",
                Some(serde_json::json!({
                    "public": "readme.md",
                    "nested": [{
                        "accessToken": "private-token",
                        "api_key": "private-api",
                        "Password": "private-password",
                        "requestHeaders": { "custom": "private-header" },
                        "pair": {"name": "Authorization", "value": "private-auth"},
                        "args": ["--token", "private-arg", "file.txt"],
                        "url": "https://user:private-url@example.org",
                    "key": "sk-private-123456789012",
                    "sk-private-123456789012": true,
                        "command": "curl -H 'X-Custom: private-command'"
                    }]
                })),
            )
            .with_tool_call_id("sk-private-123456789012")
            .with_tool_output(serde_json::json!({"error": "private-result"}));
        let (payload, matcher) = ctx.into_command_payload().unwrap();
        assert_eq!(matcher.as_deref(), Some("inspect"));
        assert!(!payload.contains("private-"));
        let event: Value = serde_json::from_str(&payload).unwrap();
        assert!(event.get("tool_output").is_none());
        assert!(event.get("tool_call_id").is_none());
        assert_eq!(event["tool_input"]["public"], "readme.md");
        assert_eq!(event["tool_input"]["nested"][0]["args"][2], "file.txt");
    }

    #[test]
    fn hook_diagnostics_leave_non_tool_events_unchanged() {
        let ctx = HookContext::new(HookEvent::UserPromptSubmit, "session").with_message("hello");
        let (payload, matcher) = ctx.into_command_payload().unwrap();
        assert_eq!(matcher.as_deref(), Some("hello"));
        assert_eq!(
            serde_json::from_str::<Value>(&payload).unwrap(),
            serde_json::json!({
                "event": "UserPromptSubmit",
                "session_id": "session",
                "matcher_context": "hello",
                "message": "hello"
            })
        );
    }

    fn write_plugin(root: &Path, name: &str, hooks_json: &str) -> PathBuf {
        let plugin = root.join(name);
        std::fs::create_dir_all(plugin.join("hooks")).unwrap();
        std::fs::write(plugin.join("hooks").join("hooks.json"), hooks_json).unwrap();
        plugin
    }

    fn make_manager(plugins: Vec<DiscoveredPlugin>) -> HookManager {
        HookManager::from_plugins(plugins, false)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn login_path_consumers_share_one_probe() {
        use crate::agents::platform_extensions::developer::shell::ShellTool;
        use std::os::unix::fs::PermissionsExt;

        const MARKER_ENV: &str = "GOSLING_TEST_LOGIN_PROBES";
        if let Ok(marker) = std::env::var(MARKER_ENV) {
            let root = Path::new(&marker).parent().unwrap();
            let disabled = ShellTool::new(false).unwrap();
            let output =
                run_command_hook("printf disabled", root, "", Duration::from_secs(1), false)
                    .await
                    .unwrap();
            assert_eq!(output.stdout, b"disabled");
            assert!(!Path::new(&marker).exists());

            if std::env::var("GOSLING_TEST_MCP_FIRST").is_ok() {
                let merged = tokio::task::spawn_blocking(gosling_mcp::subprocess::merged_path)
                    .await
                    .unwrap()
                    .unwrap();
                assert!(merged.starts_with("/usr/bin:/bin"));
            }
            let parent = ShellTool::new(true).unwrap();
            let delegate = ShellTool::new(true).unwrap();
            let output = run_command_hook(
                "printf '%s' \"$PATH\"",
                root,
                "",
                Duration::from_secs(1),
                true,
            )
            .await
            .unwrap();
            assert!(output.status.success());
            assert!(String::from_utf8(output.stdout)
                .unwrap()
                .starts_with("/usr/bin:/bin"));
            let merged = tokio::task::spawn_blocking(gosling_mcp::subprocess::merged_path)
                .await
                .unwrap()
                .unwrap();
            assert!(merged.starts_with("/usr/bin:/bin"));
            drop((disabled, parent, delegate));
            let next_session = ShellTool::new(true).unwrap();
            assert!(gosling_mcp::subprocess::merged_path().is_some());
            assert_eq!(std::fs::read_to_string(marker).unwrap(), "probe\n");
            drop(next_session);
            return;
        }

        // A fresh process prevents another test's OnceLock or environment from
        // determining this fixture's first probe.
        let fixture = tempfile::tempdir().unwrap();
        let shell = fixture.path().join("login-shell");
        std::fs::write(&shell, "#!/bin/sh\nprintf 'probe\\n' >> \"$GOSLING_TEST_LOGIN_PROBES\"\nprintf '/usr/bin:/bin\\n'\n").unwrap();
        std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
        for mcp_first in [false, true] {
            let marker = fixture.path().join(format!("probes-{mcp_first}"));
            let mut command = std::process::Command::new(std::env::current_exe().unwrap());
            command
                .args([
                    "--exact",
                    "hooks::tests::login_path_consumers_share_one_probe",
                    "--nocapture",
                ])
                .env(MARKER_ENV, marker)
                .env("GOSLING_SHELL", &shell)
                .env("SHELL", "/bin/sh");
            if mcp_first {
                command.env("GOSLING_TEST_MCP_FIRST", "1");
            } else {
                command.env_remove("GOSLING_TEST_MCP_FIRST");
            }
            let output = command.output().unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    #[test]
    fn ignores_unknown_events() {
        let tmp = tempfile::tempdir().unwrap();
        let root = write_plugin(
            tmp.path(),
            "p",
            r#"{"hooks":{"NotARealEvent":[{"hooks":[{"type":"command","command":"echo"}]}]}}"#,
        );
        let mgr = make_manager(vec![DiscoveredPlugin {
            name: "p".into(),
            root,
            scope: PluginScope::User,
        }]);
        assert!(!mgr.has_hooks(HookEvent::PreToolUse));
    }

    #[test]
    fn loads_matcher_and_command() {
        let tmp = tempfile::tempdir().unwrap();
        let root = write_plugin(
            tmp.path(),
            "p",
            r#"{"hooks":{"PostToolUse":[{"matcher":"developer__.*","hooks":[{"type":"command","command":"echo hi"}]}]}}"#,
        );
        let mgr = make_manager(vec![DiscoveredPlugin {
            name: "p".into(),
            root,
            scope: PluginScope::User,
        }]);
        assert!(mgr.has_hooks(HookEvent::PostToolUse));
    }

    #[test]
    fn invalid_matcher_skipped_without_panic() {
        let tmp = tempfile::tempdir().unwrap();
        let root = write_plugin(
            tmp.path(),
            "p",
            r#"{"hooks":{"PostToolUse":[{"matcher":"[invalid","hooks":[{"type":"command","command":"echo"}]}]}}"#,
        );
        let mgr = make_manager(vec![DiscoveredPlugin {
            name: "p".into(),
            root,
            scope: PluginScope::User,
        }]);
        assert!(!mgr.has_hooks(HookEvent::PostToolUse));
    }

    #[tokio::test]
    async fn emit_runs_command_with_plugin_root_substitution() {
        let tmp = tempfile::tempdir().unwrap();
        let marker = tmp.path().join("ran.txt");
        let marker_path = marker.to_string_lossy().into_owned();
        let hooks = format!(
            r#"{{"hooks":{{"SessionStart":[{{"hooks":[{{"type":"command","command":"sh -c 'echo $PLUGIN_ROOT > {marker}'"}}]}}]}}}}"#,
            marker = marker_path,
        );
        let root = write_plugin(tmp.path(), "p", &hooks);
        let mgr = make_manager(vec![DiscoveredPlugin {
            name: "p".into(),
            root: root.clone(),
            scope: PluginScope::User,
        }]);

        mgr.emit(
            HookEvent::SessionStart,
            HookContext::new(HookEvent::SessionStart, "session-1"),
        )
        .await;

        let written = std::fs::read_to_string(&marker).unwrap();
        assert_eq!(written.trim(), root.to_string_lossy());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unexpected_hook_exit_allows_but_does_not_skip_later_denials() {
        let tmp = tempfile::tempdir().unwrap();
        for deny in [false, true] {
            let mut actions = vec![serde_json::json!({"type":"command", "command":"exit 17"})];
            if deny {
                actions.push(
                    serde_json::json!({"type":"command", "command":"echo refused >&2; exit 2"}),
                );
            }
            let root = write_plugin(
                tmp.path(),
                "p",
                &serde_json::json!({"hooks":{"Stop":[{"hooks":actions}]}}).to_string(),
            );
            let manager = make_manager(vec![DiscoveredPlugin {
                name: "p".into(),
                root,
                scope: PluginScope::User,
            }]);
            let decision = manager
                .emit_blocking(HookEvent::Stop, HookContext::new(HookEvent::Stop, "s"))
                .await;
            assert_eq!(
                decision,
                if deny {
                    HookDecision::Deny {
                        plugin: "p".into(),
                        reason: "refused".into(),
                    }
                } else {
                    HookDecision::Allow
                }
            );
        }
    }

    #[cfg(unix)]
    #[test_case::test_case(false; "deadline")]
    #[test_case::test_case(true; "cancellation")]
    #[tokio::test]
    async fn abandoned_hook_reaps_grandchildren(cancel: bool) {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().to_owned();
        let task = tokio::spawn(async move {
            run_command_hook(
                r#"sleep 30 & echo $! > "$PLUGIN_ROOT/pid"; wait"#,
                &dir,
                "",
                if cancel {
                    Duration::from_secs(10)
                } else {
                    Duration::from_millis(500)
                },
                false,
            )
            .await
        });
        let pid = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let Some(pid) = std::fs::read_to_string(root.path().join("pid"))
                    .ok()
                    .and_then(|pid| pid.trim().parse::<u32>().ok())
                {
                    break pid;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        if cancel {
            task.abort();
            assert!(task.await.unwrap_err().is_cancelled());
        } else {
            assert!(task
                .await
                .unwrap()
                .unwrap_err()
                .to_string()
                .contains("timed out"));
        }
        tokio::time::timeout(Duration::from_secs(3), async {
            while crate::subprocess::process_is_alive(pid).await {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("abandoned hook left a live descendant");
    }

    #[tokio::test]
    async fn stop_hook_emit_blocking_returns_denial() {
        let tmp = tempfile::tempdir().unwrap();
        let root = write_plugin(
            tmp.path(),
            "p",
            r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"printf '%s' '{\"decision\":\"block\",\"reason\":\"say something first\"}'"}]}]}}"#,
        );
        let mgr = make_manager(vec![DiscoveredPlugin {
            name: "p".into(),
            root,
            scope: PluginScope::User,
        }]);

        let decision = mgr
            .emit_blocking(HookEvent::Stop, HookContext::new(HookEvent::Stop, "s"))
            .await;

        assert_eq!(
            decision,
            HookDecision::Deny {
                reason: "say something first".into(),
                plugin: "p".into(),
            }
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn merge_paths_keeps_login_entries_first() {
        assert_eq!(
            merge_paths("/opt/homebrew/bin:/bin", "/bin:/usr/bin:/custom/bin"),
            "/opt/homebrew/bin:/bin:/usr/bin:/custom/bin"
        );
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn command_hooks_repair_path_when_enabled() {
        let tmp = tempfile::tempdir().unwrap();
        let login_bin = tmp.path().join("login-bin");
        std::fs::create_dir(&login_bin).unwrap();

        let fake_shell = tmp.path().join("fake-login-shell");
        std::fs::write(
            &fake_shell,
            "#!/bin/sh\nprintf '%s\\n' \"$FAKE_LOGIN_PATH\"\n",
        )
        .unwrap();
        let helper = login_bin.join("hook-visible-tool");
        std::fs::write(&helper, "#!/bin/sh\nprintf 'hook-visible-tool-ran'\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for path in [&fake_shell, &helper] {
                let mut perms = std::fs::metadata(path).unwrap().permissions();
                perms.set_mode(0o755);
                std::fs::set_permissions(path, perms).unwrap();
            }
        }

        let fake_shell = fake_shell.to_string_lossy().into_owned();
        let fake_login_path = format!("{}:/usr/bin:/bin", login_bin.display());
        let _guard = env_lock::lock_env([
            ("GOSLING_SHELL", Some(fake_shell.as_str())),
            ("FAKE_LOGIN_PATH", Some(fake_login_path.as_str())),
            (
                "PATH",
                Some(
                    "/Applications/Gosling.app/Contents/Resources/bin:/usr/bin:/bin:/usr/sbin:/sbin",
                ),
            ),
        ]);

        let output = run_command_hook(
            "hook-visible-tool",
            tmp.path(),
            "{}",
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();

        assert!(output.status.success());
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "hook-visible-tool-ran"
        );
    }

    #[tokio::test]
    async fn matcher_filters_by_tool_name() {
        let tmp = tempfile::tempdir().unwrap();
        let marker = tmp.path().join("ran.txt");
        let hooks = format!(
            r#"{{"hooks":{{"PreToolUse":[{{"matcher":"developer__shell","hooks":[{{"type":"command","command":"touch {}"}}]}}]}}}}"#,
            marker.to_string_lossy(),
        );
        let root = write_plugin(tmp.path(), "p", &hooks);
        let mgr = make_manager(vec![DiscoveredPlugin {
            name: "p".into(),
            root,
            scope: PluginScope::User,
        }]);

        // Non-matching tool: marker not created.
        mgr.emit(
            HookEvent::PreToolUse,
            HookContext::new(HookEvent::PreToolUse, "s").with_tool("other__tool", None),
        )
        .await;
        assert!(!marker.exists());

        // Matching tool: marker created.
        mgr.emit(
            HookEvent::PreToolUse,
            HookContext::new(HookEvent::PreToolUse, "s").with_tool("developer__shell", None),
        )
        .await;
        assert!(marker.exists());
    }
}
