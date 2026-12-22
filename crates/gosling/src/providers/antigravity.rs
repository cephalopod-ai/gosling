use anyhow::Result;
use async_stream::try_stream;
use async_trait::async_trait;
use futures::future::BoxFuture;
use gosling_providers::conversation::token_usage::{ProviderUsage, Usage};
use gosling_providers::errors::ProviderError;
use gosling_providers::model::ModelConfig;
use process_wrap::tokio::ChildWrapper;
use rmcp::model::{Role, Tool};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::time::{timeout, timeout_at, Instant};

use super::base::{
    stream_from_single_message, ConfigKey, MessageStream, ModelInfo, Provider,
    ProviderCapabilities, ProviderDef, ProviderMetadata, DEFAULT_PROVIDER_TIMEOUT_SECS,
};
use super::cli_common::{
    generate_simple_session_description, is_session_description_request, reject_hosted_tools,
    spawn_cli,
};
use super::utils::filter_extensions_from_system_prompt;
use crate::config::search_path::SearchPaths;
use crate::config::{Config, ExtensionConfig, GoslingMode};
use crate::conversation::message::{Message, MessageContent};
use crate::subprocess::{configure_subprocess, ProcessGroup};

const ANTIGRAVITY_PROVIDER_NAME: &str = "antigravity";
pub const ANTIGRAVITY_DEFAULT_MODEL: &str = "gemini-4-neon-high";
pub const ANTIGRAVITY_FAST_MODEL: &str = "gemini-4-carbon-low";
pub const ANTIGRAVITY_DOC_URL: &str = "https://antigravity.google/docs/cli/reference";

/// Fallback list used when `agy models` cannot be reached; the CLI serves the
/// authoritative list per account, so `fetch_supported_models` prefers it.
///
/// Antigravity fronts models from several vendors under its own ids, which the
/// canonical registry does not carry, so each limit is stated here from the
/// serving vendor's published window rather than left to the 128k default.
pub const ANTIGRAVITY_KNOWN_MODELS: &[(&str, usize)] = &[
    ("gemini-4-neon-xhigh", 1_048_576),
    ("gemini-4-neon-high", 1_048_576),
    ("gemini-4-neon-medium", 1_048_576),
    ("gemini-4-neon-low", 1_048_576),
    ("gemini-helium-xhigh", 1_048_576),
    ("gemini-helium-high", 1_048_576),
    ("gemini-helium-medium", 1_048_576),
    ("gemini-helium-low", 1_048_576),
    ("gemini-4-hydrogen-xhigh", 1_048_576),
    ("gemini-4-hydrogen-high", 1_048_576),
    ("gemini-4-hydrogen-medium", 1_048_576),
    ("gemini-4-hydrogen-low", 1_048_576),
    ("gemini-4-carbon-high", 1_048_576),
    ("gemini-4-carbon-medium", 1_048_576),
    ("gemini-4-carbon-low", 1_048_576),
    ("claude-opus-5-5-high", 1_000_000),
    ("claude-opus-5-5-medium", 1_000_000),
    ("claude-opus-5-5-low", 1_000_000),
    ("claude-sonnet-5-5-high", 1_000_000),
    ("claude-sonnet-5-5-medium", 1_000_000),
    ("claude-sonnet-5-5-low", 1_000_000),
];

/// Keep the CLI's own cutoff outside the host deadlines.
const PRINT_TIMEOUT: &str = "24h";
const STALL_TIMEOUT: Duration = Duration::from_secs(DEFAULT_PROVIDER_TIMEOUT_SECS);
const MAX_TURN_DURATION: Duration = Duration::from_secs(30 * 60);

const MAX_STDERR_CAPTURE: usize = 64 * 1024;

/// How many prior messages to replay when a turn starts against a freshly
/// spawned child that cannot know about history Gosling already has. Matches
/// `DEFAULT_SESSION_TAIL_LIMIT`, the window shown on a compacted session
/// reload, so the backfill matches what is visibly on screen.
const RESTART_BACKFILL_MESSAGES: usize = 50;

/// The NDJSON turn protocol behind `agy --print= --input-format stream-json
/// --output-format stream-json`: one `{"event":"user",...}` line per turn on
/// stdin, and an `init`/`step_update`*/`result` sequence per turn on stdout.
struct AntigravityProcess {
    child: Box<dyn ChildWrapper>,
    _process_group: ProcessGroup,
    stdin: Box<dyn AsyncWrite + Unpin + Send>,
    reader: BufReader<Box<dyn AsyncRead + Unpin + Send>>,
    stderr_handle: tokio::task::JoinHandle<String>,
    model: String,
}

enum TurnOutput {
    Delta(String),
    Success {
        response: Option<String>,
        usage: Usage,
    },
}

impl AntigravityProcess {
    async fn send_prompt(&mut self, prompt: &str) -> Result<(), ProviderError> {
        let line = user_event_line(prompt);
        timeout(STALL_TIMEOUT, async {
            self.stdin.write_all(line.as_bytes()).await.map_err(|e| {
                ProviderError::RequestFailed(format!("Failed to write to Antigravity CLI: {e}"))
            })?;
            self.stdin.flush().await.map_err(|e| {
                ProviderError::RequestFailed(format!("Failed to flush to Antigravity CLI: {e}"))
            })
        })
        .await
        .map_err(|_| {
            ProviderError::ExecutionError("Antigravity CLI prompt write timed out".into())
        })?
    }

    async fn next_output(&mut self, turn_deadline: Instant) -> Result<TurnOutput, ProviderError> {
        // A stream of status lines must not keep a stalled turn alive.
        let deadline = turn_deadline.min(Instant::now() + STALL_TIMEOUT);
        let timed_out =
            || ProviderError::ExecutionError("Antigravity CLI response timed out".into());
        let mut line = String::new();
        loop {
            if Instant::now() >= deadline {
                return Err(timed_out());
            }
            line.clear();
            let bytes = timeout_at(deadline, self.reader.read_line(&mut line))
                .await
                .map_err(|_| timed_out())?
                .map_err(|e| {
                    ProviderError::RequestFailed(format!(
                        "Failed to read from Antigravity CLI: {e}"
                    ))
                })?;
            if bytes == 0 {
                return Err(ProviderError::RequestFailed(
                    "Antigravity CLI process terminated unexpectedly".into(),
                ));
            }
            let Ok(parsed) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            match parsed.get("event").and_then(Value::as_str) {
                Some("step_update") => {
                    let Some(step) = parsed.get("step_update") else {
                        continue;
                    };
                    if step.get("step_type").and_then(Value::as_str) != Some("agent_response") {
                        continue;
                    }
                    if let Some(text) = step
                        .get("text_delta")
                        .and_then(Value::as_str)
                        .filter(|t| !t.is_empty())
                    {
                        return Ok(TurnOutput::Delta(text.to_owned()));
                    }
                }
                Some("result") => {
                    let Some(result) = parsed.get("result").filter(|v| v.is_object()) else {
                        return Err(ProviderError::ExecutionError(
                            "Antigravity CLI result body is missing or invalid".into(),
                        ));
                    };
                    if result.get("status").and_then(Value::as_str) != Some("SUCCESS") {
                        return Err(error_from_result(result));
                    }
                    let response = result
                        .get("response")
                        .and_then(Value::as_str)
                        .filter(|text| !text.is_empty())
                        .map(str::to_owned);
                    let usage = result
                        .get("usage")
                        .map(usage_from_event)
                        .unwrap_or_default();
                    return Ok(TurnOutput::Success { response, usage });
                }
                _ => {}
            }
        }
    }
}

impl std::fmt::Debug for AntigravityProcess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AntigravityProcess")
            .field("model", &self.model)
            .finish_non_exhaustive()
    }
}

impl Drop for AntigravityProcess {
    fn drop(&mut self) {
        self.stderr_handle.abort();
        let _ = self.child.start_kill();
    }
}

/// Everything needed to spawn a child, captured so the stream body can respawn
/// without borrowing the provider.
#[derive(Clone)]
struct SpawnSettings {
    command: PathBuf,
    working_dir: PathBuf,
    mode: GoslingMode,
}

impl SpawnSettings {
    fn build_command(&self, model: &str) -> Result<Command, ProviderError> {
        let mut cmd = Command::new(&self.command);
        cmd.current_dir(&self.working_dir);

        if let Ok(path) = SearchPaths::builder().path() {
            cmd.env("PATH", path);
        }

        cmd.arg("--print=")
            .arg("--input-format")
            .arg("stream-json")
            .arg("--output-format")
            .arg("stream-json")
            .arg("--print-timeout")
            .arg(PRINT_TIMEOUT)
            .arg("--disable-slash-commands")
            .arg("--model")
            .arg(model);

        apply_permission_flags(&mut cmd, self.mode)?;

        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        Ok(cmd)
    }

    async fn spawn(&self, model: &str) -> Result<AntigravityProcess, ProviderError> {
        let cmd = self.build_command(model)?;
        let (mut child, group) = spawn_cli(cmd).map_err(|e| {
            ProviderError::RequestFailed(format!(
                "Failed to spawn Antigravity CLI '{}': {e}. \
                 Install the Antigravity CLI and make sure `agy` is on the configured search paths.",
                self.command.display()
            ))
        })?;

        let stdin = child
            .stdin()
            .take()
            .ok_or_else(|| ProviderError::RequestFailed("Failed to capture stdin".to_string()))?;
        let stdout = child
            .stdout()
            .take()
            .ok_or_else(|| ProviderError::RequestFailed("Failed to capture stdout".to_string()))?;
        let stderr = child.stderr().take();

        // The child persists across turns, so keep only a bounded tail while
        // draining so it never blocks on a full stderr pipe.
        let stderr_handle = tokio::spawn(async move {
            let mut captured: Vec<u8> = Vec::new();
            if let Some(mut stderr) = stderr {
                let mut chunk = [0u8; 8192];
                loop {
                    match stderr.read(&mut chunk).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            captured.extend_from_slice(&chunk[..n]);
                            if captured.len() > MAX_STDERR_CAPTURE {
                                let excess = captured.len() - MAX_STDERR_CAPTURE;
                                captured.drain(..excess);
                            }
                        }
                    }
                }
            }
            String::from_utf8_lossy(&captured).into_owned()
        });

        Ok(AntigravityProcess {
            child,
            _process_group: group,
            stdin: Box::new(stdin),
            reader: BufReader::new(Box::new(stdout)),
            stderr_handle,
            model: model.to_string(),
        })
    }
}

/// Antigravity's headless print mode exposes no channel for routing an approval
/// back to the caller: a tool its own `toolPermission` setting will not clear is
/// soft-denied rather than surfaced. Only Auto has an honest mapping.
fn apply_permission_flags(cmd: &mut Command, mode: GoslingMode) -> Result<(), ProviderError> {
    match mode {
        GoslingMode::Auto => {
            cmd.arg("--dangerously-skip-permissions");
            Ok(())
        }
        GoslingMode::SmartApprove | GoslingMode::Approve | GoslingMode::Chat => {
            Err(ProviderError::ExecutionError(format!(
                "antigravity cannot route Gosling mode '{mode}' approvals in headless mode"
            )))
        }
    }
}

fn user_event_line(prompt: &str) -> String {
    let event = json!({
        "event": "user",
        "message": { "role": "user", "content": prompt },
    });
    format!("{event}\n")
}

fn usage_from_event(usage: &Value) -> Usage {
    let get = |key: &str| {
        usage
            .get(key)
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok())
    };
    // Antigravity reports `input_tokens` and `total_tokens` exclusive of the
    // tokens it served from cache, which it counts separately.
    Usage::from_cache_exclusive_input(
        get("input_tokens"),
        get("output_tokens"),
        get("total_tokens"),
        get("cache_read_tokens"),
        None,
    )
}

fn error_from_result(result: &Value) -> ProviderError {
    let message = result
        .get("error")
        .and_then(Value::as_str)
        .filter(|e| !e.is_empty())
        .unwrap_or("Unknown error");
    if message.contains("context window exceeded") || message.contains("context length") {
        ProviderError::ContextLengthExceeded(message.to_string())
    } else {
        ProviderError::RequestFailed(format!("Antigravity CLI error: {message}"))
    }
}

fn parse_model_listing(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(id, _display)| id.trim().to_string())
        .filter(|id| !id.is_empty())
        .collect()
}

#[derive(Debug, serde::Serialize)]
pub struct AntigravityProvider {
    command: PathBuf,
    #[serde(skip)]
    name: String,
    working_dir: PathBuf,
    #[serde(skip)]
    process: Arc<tokio::sync::Mutex<Option<AntigravityProcess>>>,
    #[serde(skip)]
    gosling_mode: RwLock<GoslingMode>,
}

impl AntigravityProvider {
    fn spawn_settings(&self) -> Result<SpawnSettings, ProviderError> {
        let mode = *self
            .gosling_mode
            .read()
            .map_err(|_| ProviderError::RequestFailed("Antigravity mode lock poisoned".into()))?;
        Ok(SpawnSettings {
            command: self.command.clone(),
            working_dir: self.working_dir.clone(),
            mode,
        })
    }

    fn last_user_text(messages: &[Message]) -> String {
        messages
            .iter()
            .rev()
            .find(|m| m.role == Role::User)
            .map(|m| m.as_concat_text())
            .unwrap_or_default()
    }

    /// The CLI has no system-prompt flag, so a freshly spawned child gets the
    /// system prompt folded into its first user turn. On a mid-session respawn
    /// it also gets a bounded replay of Gosling's own record, which the child
    /// has no other way to know about.
    fn build_prompt(system: &str, messages: &[Message], is_fresh: bool) -> String {
        let user_text = Self::last_user_text(messages);
        if !is_fresh {
            return user_text;
        }

        let mut parts = Vec::new();
        let filtered_system = filter_extensions_from_system_prompt(system);
        if !filtered_system.is_empty() {
            parts.push(filtered_system);
        }
        if let Some(backfill) = Self::restart_backfill_text(messages) {
            parts.push(backfill);
        }
        parts.push(user_text);
        parts.join("\n\n")
    }

    fn restart_backfill_text(messages: &[Message]) -> Option<String> {
        let latest_user_idx = messages.iter().rposition(|m| m.role == Role::User)?;
        let backfill_start =
            latest_user_idx.saturating_sub(RESTART_BACKFILL_MESSAGES.min(latest_user_idx));
        let backfill = &messages[backfill_start..latest_user_idx];
        if backfill.is_empty() {
            return None;
        }

        let replay = backfill
            .iter()
            .map(crate::context_mgmt::format_message_for_compacting)
            .collect::<Vec<_>>()
            .join("\n\n");

        Some(format!(
            "[Gosling reconnected to this session after a restart. The Antigravity CLI process \
             handling it did not survive, so it has no memory of the conversation below. \
             Replaying the last {} message(s) from Gosling's own record for context. This is not \
             a summary; some detail may still be missing if the conversation is longer than the \
             replay window.\n\n{}\n\n--- end of replay, continuing normally below ---]",
            backfill.len(),
            replay
        ))
    }

    async fn models_from_cli(&self) -> Result<Vec<String>, ProviderError> {
        let mut cmd = Command::new(&self.command);
        configure_subprocess(&mut cmd);
        cmd.current_dir(&self.working_dir);
        if let Ok(path) = SearchPaths::builder().path() {
            cmd.env("PATH", path);
        }
        cmd.arg("models")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let output = cmd.output().await.map_err(|e| {
            ProviderError::RequestFailed(format!(
                "Failed to run `{} models`: {e}",
                self.command.display()
            ))
        })?;

        let models = parse_model_listing(&String::from_utf8_lossy(&output.stdout));
        if models.is_empty() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(ProviderError::Authentication(format!(
                "Antigravity CLI returned no models. Sign in once by running `agy` in a terminal \
                 and completing the Google sign-in, then retry. Details: {}",
                stderr.trim()
            )));
        }
        Ok(models)
    }
}

impl gosling_providers::base::ProviderDescriptor for AntigravityProvider {
    fn metadata() -> ProviderMetadata {
        ProviderMetadata::with_models(
            ANTIGRAVITY_PROVIDER_NAME,
            "Antigravity",
            "Google's agentic coding CLI (`agy`), driven headless over its stream-json protocol. \
             Reuses the sign-in already held by the Antigravity CLI or IDE.",
            ANTIGRAVITY_DEFAULT_MODEL,
            ANTIGRAVITY_KNOWN_MODELS
                .iter()
                .map(|(name, context_limit)| ModelInfo::new(*name, *context_limit))
                .collect(),
            ANTIGRAVITY_DOC_URL,
            vec![ConfigKey::new(
                "ANTIGRAVITY_COMMAND",
                true,
                false,
                Some("agy"),
                true,
            )],
        )
        .with_fast_model(ANTIGRAVITY_FAST_MODEL)
        .with_setup_steps(vec![
            "Install the Antigravity CLI (it ships with the Antigravity IDE and the Antigravity VS Code extension), then run `agy install` to put `agy` on your PATH",
            "Sign in once in a terminal: run `agy`, complete the Google sign-in, then exit. Gosling reuses that session from `~/.gemini/`",
            "Confirm headless access works: `agy models` should list models without prompting",
            "Add to your gosling config file (`~/.config/gosling/config.yaml` on macOS/Linux):\n  GOSLING_PROVIDER: antigravity\n  GOSLING_MODEL: gemini-4-neon-high",
            "Restart gosling for changes to take effect",
        ])
    }
}

impl ProviderDef for AntigravityProvider {
    type Provider = Self;
    const MANAGES_OWN_CONTEXT: bool = true;
    const EXECUTES_TOOLS_OUTSIDE_GOSLING: bool = true;

    fn from_env(
        extensions: Vec<ExtensionConfig>,
        tls_config: Option<crate::providers::api_client::TlsConfig>,
    ) -> BoxFuture<'static, Result<Self::Provider>> {
        Self::from_env_with_working_dir(
            extensions,
            crate::providers::base::current_working_dir(),
            tls_config,
        )
    }

    fn from_env_with_working_dir(
        _extensions: Vec<ExtensionConfig>,
        working_dir: PathBuf,
        _tls_config: Option<crate::providers::api_client::TlsConfig>,
    ) -> BoxFuture<'static, Result<Self::Provider>> {
        Box::pin(async move {
            let config = Config::global();
            let command: String = config.get_antigravity_command().unwrap_or_default().into();
            let resolved_command = SearchPaths::builder().resolve(&command)?;

            Ok(Self {
                command: resolved_command,
                name: ANTIGRAVITY_PROVIDER_NAME.to_string(),
                working_dir,
                process: Arc::new(tokio::sync::Mutex::new(None)),
                gosling_mode: RwLock::new(config.effective_gosling_mode()),
            })
        })
    }
}

#[async_trait]
impl Provider for AntigravityProvider {
    fn get_name(&self) -> &str {
        &self.name
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities::provider_managed()
    }

    fn executes_tools_outside_gosling(&self) -> bool {
        true
    }

    async fn fetch_supported_models(&self) -> Result<Vec<String>, ProviderError> {
        self.models_from_cli().await
    }

    async fn update_mode(&self, _session_id: &str, mode: GoslingMode) -> Result<(), ProviderError> {
        if mode != GoslingMode::Auto {
            return Err(ProviderError::ExecutionError(format!(
                "antigravity cannot route Gosling mode '{mode}' approvals in headless mode"
            )));
        }
        *self
            .gosling_mode
            .write()
            .map_err(|_| ProviderError::RequestFailed("Antigravity mode lock poisoned".into()))? =
            mode;
        Ok(())
    }

    async fn stream(
        &self,
        model_config: &ModelConfig,
        system: &str,
        messages: &[Message],
        tools: &[Tool],
    ) -> Result<MessageStream, ProviderError> {
        reject_hosted_tools("Antigravity", tools)?;

        if is_session_description_request(system) {
            let (message, usage) =
                generate_simple_session_description(&model_config.model_name, messages)?;
            return Ok(stream_from_single_message(message, usage));
        }

        let settings = self.spawn_settings()?;
        let model_name = model_config.model_name.clone();
        let slot = Arc::clone(&self.process);
        let system = system.to_string();
        let messages = messages.to_vec();
        let message_id = uuid::Uuid::new_v4().to_string();

        Ok(Box::pin(try_stream! {
            // The lock serializes turns, but only the running stream owns the child.
            // Dropping a stream at any await or delta retires its unfinished turn.
            let result = 'turn: {
                let mut guard = slot.lock_owned().await;
                let cached = guard.take().filter(|child| child.model == model_name);
                let is_fresh = cached.is_none();
                let mut process = match cached {
                    Some(child) => child,
                    None => match settings.spawn(&model_name).await {
                        Ok(child) => child,
                        Err(err) => break 'turn Err(err),
                    },
                };
                let deadline = Instant::now() + MAX_TURN_DURATION;
                let prompt = AntigravityProvider::build_prompt(&system, &messages, is_fresh);
                if let Err(err) = process.send_prompt(&prompt).await {
                    break 'turn Err(err);
                }

                let timestamp = chrono::Utc::now().timestamp();
                let assistant = |text: String| {
                    let mut message = Message::new(
                        Role::Assistant, timestamp, vec![MessageContent::text(text)],
                    );
                    message.id = Some(message_id.clone());
                    message
                };
                let mut streamed_text = false;
                loop {
                    match process.next_output(deadline).await {
                        Ok(TurnOutput::Delta(text)) => {
                            streamed_text = true;
                            yield (Some(assistant(text)), None);
                        }
                        Ok(TurnOutput::Success { response, usage }) => {
                            *guard = Some(process);
                            let message = response.filter(|_| !streamed_text).map(assistant);
                            break Ok((message, usage));
                        }
                        Err(err) => break Err(err),
                    }
                }
            };
            // Release the slot before handing back a terminal item, even if the
            // consumer never polls again after an error or usage.
            let (final_message, usage) = result?;
            if let Some(message) = final_message {
                yield (Some(message), None);
            }
            yield (None, Some(ProviderUsage::new(model_name, usage)));
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;
    use gosling_providers::base::{collect_stream, ProviderDescriptor as _};
    use test_case::test_case;

    fn make_provider() -> AntigravityProvider {
        AntigravityProvider {
            command: PathBuf::from("agy"),
            name: ANTIGRAVITY_PROVIDER_NAME.to_string(),
            working_dir: PathBuf::from("/tmp"),
            process: Arc::new(tokio::sync::Mutex::new(None)),
            gosling_mode: RwLock::new(GoslingMode::Auto),
        }
    }

    #[test]
    fn metadata_names_the_agy_binary_and_a_known_default_model() {
        let metadata = AntigravityProvider::metadata();
        assert_eq!(metadata.name, ANTIGRAVITY_PROVIDER_NAME);
        assert_eq!(metadata.config_keys[0].default.as_deref(), Some("agy"));
        let default_model = metadata
            .known_models
            .iter()
            .find(|m| m.name == ANTIGRAVITY_DEFAULT_MODEL)
            .expect("default model is a known model");
        assert_eq!(default_model.context_limit, 1_048_576);
        assert_eq!(metadata.fast_model.as_deref(), Some(ANTIGRAVITY_FAST_MODEL));
    }

    #[test_case(GoslingMode::Auto, true; "auto_skips_permission_prompts")]
    #[test_case(GoslingMode::SmartApprove, false; "smart_approve_is_unroutable")]
    #[test_case(GoslingMode::Approve, false; "approve_is_unroutable")]
    #[test_case(GoslingMode::Chat, false; "chat_is_unroutable")]
    fn only_auto_mode_has_an_honest_headless_mapping(mode: GoslingMode, supported: bool) {
        let mut cmd = Command::new("agy");
        assert_eq!(apply_permission_flags(&mut cmd, mode).is_ok(), supported);
    }

    #[test]
    fn auto_mode_command_drives_the_stream_json_turn_protocol() {
        let settings = SpawnSettings {
            command: PathBuf::from("agy"),
            working_dir: PathBuf::from("/tmp"),
            mode: GoslingMode::Auto,
        };
        let cmd = settings.build_command("gemini-3.1-pro-high").unwrap();
        let args: Vec<String> = cmd
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();

        assert!(args.contains(&"--print=".to_string()));
        assert!(args
            .windows(2)
            .any(|w| w == ["--input-format", "stream-json"]));
        assert!(args
            .windows(2)
            .any(|w| w == ["--output-format", "stream-json"]));
        assert!(args
            .windows(2)
            .any(|w| w == ["--model", "gemini-3.1-pro-high"]));
        assert!(args.contains(&"--dangerously-skip-permissions".to_string()));
        assert!(args.contains(&"--disable-slash-commands".to_string()));
    }

    #[test]
    fn user_event_line_matches_the_cli_stream_input_schema() {
        let line = user_event_line("hello");
        assert!(line.ends_with('\n'));
        let parsed: Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(parsed["event"], "user");
        assert_eq!(parsed["message"]["role"], "user");
        assert_eq!(parsed["message"]["content"], "hello");
    }

    #[test]
    fn usage_folds_cache_reads_back_into_input_and_total() {
        // Values captured from a live `agy` turn.
        let usage = usage_from_event(&json!({
            "input_tokens": 30861,
            "output_tokens": 850,
            "thinking_tokens": 591,
            "cache_read_tokens": 48898,
            "total_tokens": 31711,
        }));
        assert_eq!(usage.input_tokens, Some(30861 + 48898));
        assert_eq!(usage.output_tokens, Some(850));
        assert_eq!(usage.total_tokens, Some(31711 + 48898));
        assert_eq!(usage.cache_read_input_tokens, Some(48898));
    }

    #[test]
    fn model_listing_parses_the_tab_separated_cli_output() {
        let stdout = "gemini-3.8-flash-high\tGemini 3.8 Flash (High)\n\
                      gemini-3.1-pro-high\tGemini 3.1 Pro (High)\n\
                      not a model row\n";
        assert_eq!(
            parse_model_listing(stdout),
            vec!["gemini-3.8-flash-high", "gemini-3.1-pro-high"]
        );
    }

    #[test_case(json!({"error": "the model request failed"}), false; "generic_failure")]
    #[test_case(json!({"error": "context window exceeded"}), true; "context_overflow")]
    fn result_errors_classify_context_overflow(result: Value, is_context_exceeded: bool) {
        assert_eq!(
            matches!(
                error_from_result(&result),
                ProviderError::ContextLengthExceeded(_)
            ),
            is_context_exceeded
        );
    }

    #[test]
    fn first_turn_folds_in_the_system_prompt_but_later_turns_do_not() {
        let messages = vec![Message::user().with_text("do the thing")];
        let fresh = AntigravityProvider::build_prompt("SYSTEM RULES", &messages, true);
        assert!(fresh.starts_with("SYSTEM RULES"));
        assert!(fresh.ends_with("do the thing"));

        let resumed = AntigravityProvider::build_prompt("SYSTEM RULES", &messages, false);
        assert_eq!(resumed, "do the thing");
    }

    #[test]
    fn a_fresh_child_mid_session_replays_prior_history() {
        let messages = vec![
            Message::user().with_text("first question"),
            Message::assistant().with_text("first answer"),
            Message::user().with_text("follow up"),
        ];
        let prompt = AntigravityProvider::build_prompt("", &messages, true);
        assert!(prompt.contains("Gosling reconnected to this session"));
        assert!(prompt.contains("first question"));
        assert!(prompt.ends_with("follow up"));
    }

    struct CannedTurn {
        provider: AntigravityProvider,
        text: String,
        usage: Option<ProviderUsage>,
        error: Option<ProviderError>,
    }

    async fn duplex_provider(capacity: usize) -> (AntigravityProvider, tokio::io::DuplexStream) {
        let provider = make_provider();
        let (client, server) = tokio::io::duplex(capacity);
        let (stdout, stdin) = tokio::io::split(client);

        // Keep a live child for the production drop path, with controllable pipes.
        let mut command = Command::new("cat");
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let (child, group) = spawn_cli(command).unwrap();
        let stderr_handle = tokio::spawn(async { String::new() });

        *provider.process.lock().await = Some(AntigravityProcess {
            child,
            _process_group: group,
            stdin: Box::new(stdin),
            reader: BufReader::new(Box::new(stdout)),
            stderr_handle,
            model: ANTIGRAVITY_DEFAULT_MODEL.to_string(),
        });
        (provider, server)
    }

    async fn start_turn(provider: &AntigravityProvider) -> MessageStream {
        let model = ModelConfig::new(ANTIGRAVITY_DEFAULT_MODEL);
        provider.stream(&model, "", &[], &[]).await.unwrap()
    }

    async fn stream_canned_turn(stdout: &str) -> CannedTurn {
        let (provider, mut server) = duplex_provider(64 * 1024).await;
        server.write_all(stdout.as_bytes()).await.unwrap();
        server.shutdown().await.unwrap();
        let mut stream = start_turn(&provider).await;
        let mut turn = CannedTurn {
            text: String::new(),
            usage: None,
            error: None,
            provider,
        };
        while let Some(item) = stream.next().await {
            match item {
                Ok((message, provider_usage)) => {
                    if let Some(message) = message {
                        assert!(turn.usage.is_none() && provider_usage.is_none());
                        turn.text.push_str(&message.as_concat_text());
                    }
                    if provider_usage.is_some() {
                        assert!(turn.usage.is_none(), "usage was reported twice");
                        turn.usage = provider_usage;
                    }
                }
                Err(e) => turn.error = Some(e),
            }
        }
        drop(stream);
        turn
    }

    #[tokio::test]
    async fn agent_response_deltas_concatenate_into_the_final_answer() {
        // Shape captured from a live `agy` stream-json turn.
        let stdout = concat!(
            r#"{"event":"init","conversation_id":"c1","init":{"cwd":"/tmp","tools":[]}}"#,
            "\n",
            r#"{"event":"step_update","step_update":{"step_index":0,"state":"DONE","step_type":"user_input"}}"#,
            "\n",
            r#"{"event":"step_update","step_update":{"step_index":1,"state":"ACTIVE","step_type":"tool","tool_name":"view_file"}}"#,
            "\n",
            r#"{"event":"step_update","step_update":{"step_index":2,"state":"ACTIVE","step_type":"agent_response","text_delta":"Files in "}}"#,
            "\n",
            r#"{"event":"step_update","step_update":{"step_index":2,"state":"DONE","step_type":"agent_response","text_delta":"the directory."}}"#,
            "\n",
            r#"{"event":"result","result":{"status":"SUCCESS","response":"Files in the directory.","usage":{"input_tokens":100,"output_tokens":20,"cache_read_tokens":5,"total_tokens":120}}}"#,
            "\n",
        );

        let turn = stream_canned_turn(stdout).await;
        assert!(turn.error.is_none());
        assert_eq!(turn.text, "Files in the directory.");
        let usage = turn.usage.unwrap();
        assert_eq!(usage.usage.input_tokens, Some(105));
        assert_eq!(usage.usage.output_tokens, Some(20));
        assert_eq!(usage.usage.cache_read_input_tokens, Some(5));
        // The child survives a clean turn and is reused by the next one.
        assert!(turn.provider.process.lock().await.is_some());
    }

    #[tokio::test]
    async fn an_error_result_retires_the_child_so_the_next_turn_starts_clean() {
        let stdout = concat!(
            r#"{"event":"result","result":{"status":"ERROR","response":"","error":"the model request failed"}}"#,
            "\n",
        );
        let turn = stream_canned_turn(stdout).await;
        assert!(matches!(turn.error, Some(ProviderError::RequestFailed(_))));
        assert!(turn.usage.is_none());
        assert!(turn.provider.process.lock().await.is_none());
    }

    const DELTA: &[u8] = b"{\"event\":\"step_update\",\"step_update\":{\"step_type\":\"agent_response\",\"text_delta\":\"part\"}}\n";
    const SUCCESS: &[u8] =
        b"{\"event\":\"result\",\"result\":{\"status\":\"SUCCESS\",\"response\":\"final\"}}\n";

    #[tokio::test]
    async fn final_only_response_and_usage_are_delivered_once() {
        let turn = stream_canned_turn(concat!(
            r#"{"event":"step_update","step_update":{"step_type":"agent_response","text_delta":""}}"#,
            "\n",
            r#"{"event":"result","result":{"status":"SUCCESS","response":"answer","usage":{"output_tokens":4}}}"#,
            "\n",
        )).await;
        assert!(turn.error.is_none());
        assert_eq!(turn.text, "answer");
        assert_eq!(turn.usage.unwrap().usage.output_tokens, Some(4));
        assert!(turn.provider.process.lock().await.is_some());
    }

    #[tokio::test]
    async fn malformed_results_and_premature_eof_never_report_usage_or_reuse() {
        for stdout in [
            r#"{"event":"result"}"#,
            r#"{"event":"result","result":null}"#,
            r#"{"event":"result","result":{"response":"no status"}}"#,
            r#"{"event":"init"}"#,
        ] {
            let turn = stream_canned_turn(stdout).await;
            assert!(turn.error.is_some(), "{stdout}");
            assert!(turn.text.is_empty());
            assert!(turn.usage.is_none());
            assert!(turn.provider.process.lock().await.is_none());
        }
    }

    #[tokio::test]
    async fn partial_output_does_not_make_a_missing_result_reusable() {
        let (provider, mut peer) = duplex_provider(4096).await;
        peer.write_all(DELTA).await.unwrap();
        peer.write_all(b"{\"event\":\"result\"}\n").await.unwrap();
        let mut turn = start_turn(&provider).await;
        let (delta, usage) = turn.next().await.unwrap().unwrap();
        assert!(delta.is_some() && usage.is_none());
        assert!(matches!(
            turn.next().await,
            Some(Err(ProviderError::ExecutionError(_)))
        ));
        assert!(provider.process.try_lock().unwrap().is_none());
        assert!(peer.write_all(SUCCESS).await.is_err());
        assert!(turn.next().await.is_none());
    }

    #[tokio::test]
    async fn successful_turn_reuses_the_pipe_and_resets_delta_tracking() {
        let (provider, mut peer) = duplex_provider(4096).await;
        peer.write_all(DELTA).await.unwrap();
        peer.write_all(SUCCESS).await.unwrap();
        let mut first = start_turn(&provider).await;
        let (text, usage) = first.next().await.unwrap().unwrap();
        assert_eq!(text.unwrap().as_concat_text(), "part");
        assert!(usage.is_none());
        let (text, usage) = first.next().await.unwrap().unwrap();
        assert!(text.is_none());
        assert!(usage.is_some());
        assert!(provider.process.try_lock().unwrap().is_some());

        peer.write_all(SUCCESS).await.unwrap();
        let (message, _) = collect_stream(start_turn(&provider).await).await.unwrap();
        assert_eq!(message.as_concat_text(), "final");
        assert!(first.next().await.is_none());
        let mut sent = vec![0; user_event_line("").len() * 2];
        timeout(Duration::from_secs(2), peer.read_exact(&mut sent))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(sent, user_event_line("").repeat(2).as_bytes());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancellation_after_a_delta_discards_late_output_and_restarts_with_history() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (mut provider, mut peer) = duplex_provider(4096).await;
        provider.working_dir = dir.path().to_owned();
        provider.command = dir.path().join("agy");
        std::fs::write(
            &provider.command,
            r#"#!/bin/sh
IFS= read -r line || exit 1
printf '%s\n' "$line" > prompt
echo '{"event":"result","result":{"status":"SUCCESS","response":"fresh"}}'
"#,
        )
        .unwrap();
        std::fs::set_permissions(&provider.command, std::fs::Permissions::from_mode(0o700))
            .unwrap();
        let pid = provider
            .process
            .lock()
            .await
            .as_ref()
            .unwrap()
            .child
            .id()
            .unwrap();
        peer.write_all(DELTA).await.unwrap();
        let mut first = start_turn(&provider).await;
        let (delta, _) = first.next().await.unwrap().unwrap();
        assert_eq!(delta.unwrap().as_concat_text(), "part");

        let messages = [
            Message::user().with_text("earlier"),
            Message::user().with_text("next"),
        ];
        let model = ModelConfig::new(ANTIGRAVITY_DEFAULT_MODEL);
        let mut next = provider
            .stream(&model, "rules", &messages, &[])
            .await
            .unwrap();
        assert!(futures::poll!(next.next()).is_pending());
        drop(first);
        assert!(peer.write_all(SUCCESS).await.is_err());
        timeout(Duration::from_secs(5), async {
            let (answer, _) = collect_stream(next).await.unwrap();
            assert_eq!(answer.as_concat_text(), "fresh");
            while crate::subprocess::process_is_running(pid) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let sent = std::fs::read_to_string(dir.path().join("prompt")).unwrap();
        assert_eq!(
            sent,
            user_event_line(&AntigravityProvider::build_prompt("rules", &messages, true))
        );
    }

    #[tokio::test]
    async fn cancelling_during_write_or_read_closes_the_pipe() {
        for capacity in [1, 4096] {
            let (provider, mut peer) = duplex_provider(capacity).await;
            let mut turn = start_turn(&provider).await;
            assert!(futures::poll!(turn.next()).is_pending());
            drop(turn);
            assert!(provider.process.try_lock().unwrap().is_none());
            assert!(peer.write_all(b"x").await.is_err());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn blocked_write_and_silent_read_time_out_and_retire_the_child() {
        for (capacity, phase) in [(1, "prompt write"), (4096, "response")] {
            let (provider, _peer) = duplex_provider(capacity).await;
            let mut turn = start_turn(&provider).await;
            let error = timeout(STALL_TIMEOUT + Duration::from_secs(1), turn.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap_err();
            assert!(error.to_string().contains(&format!("{phase} timed out")));
            assert!(provider.process.try_lock().unwrap().is_none());
            assert!(turn.next().await.is_none());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn repeated_status_updates_do_not_reset_the_stall_timeout() {
        let (provider, mut peer) = duplex_provider(4096).await;
        let mut turn = start_turn(&provider).await;
        assert!(futures::poll!(turn.next()).is_pending());
        for _ in 0..3 {
            tokio::time::advance(STALL_TIMEOUT / 4).await;
            peer.write_all(
                b"{\"event\":\"step_update\",\"step_update\":{\"step_type\":\"tool\"}}\n",
            )
            .await
            .unwrap();
            assert!(futures::poll!(turn.next()).is_pending());
        }
        let error = timeout(STALL_TIMEOUT / 4 + Duration::from_secs(1), turn.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert!(error.to_string().contains("response timed out"));
        assert!(provider.process.try_lock().unwrap().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn deltas_renew_the_stall_budget_but_not_the_turn_limit() {
        let (provider, mut peer) = duplex_provider(4096).await;
        let mut turn = start_turn(&provider).await;
        assert!(futures::poll!(turn.next()).is_pending());
        let interval = STALL_TIMEOUT / 2;
        let start = Instant::now();
        while start.elapsed() + interval < MAX_TURN_DURATION {
            tokio::time::advance(interval).await;
            peer.write_all(DELTA).await.unwrap();
            assert!(turn.next().await.unwrap().unwrap().0.is_some());
            assert!(futures::poll!(turn.next()).is_pending());
        }
        let error = timeout(interval + Duration::from_secs(1), turn.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert!(error.to_string().contains("response timed out"));
        assert!(provider.process.try_lock().unwrap().is_none());
    }
}
