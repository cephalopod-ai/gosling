use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::time::{timeout_at, Instant};
use tokio_util::codec::FramedRead;
use tokio_util::task::AbortOnDropHandle;

use super::base::{
    stream_from_single_message, MessageStream, Provider, ProviderCapabilities, ProviderDef,
    ProviderMetadata,
};
use super::cli_common::{error_from_event, extract_usage_tokens, read_stderr_tail, spawn_cli};
use super::utils::filter_extensions_from_system_prompt;
use crate::config::search_path::SearchPaths;
use crate::config::Config;
use crate::config::GoslingMode;
use crate::conversation::message::{Message, MessageContent};
use crate::providers::base::ConfigKey;
use async_stream::try_stream;
use futures::future::BoxFuture;
use futures::StreamExt;
use gosling_providers::conversation::token_usage::{ProviderUsage, Usage};
use gosling_providers::errors::ProviderError;
use gosling_providers::model::ModelConfig;
use rmcp::model::Role;
use rmcp::model::Tool;

const GEMINI_CLI_PROVIDER_NAME: &str = "gemini-cli";
pub const GEMINI_CLI_DEFAULT_MODEL: &str = "gemini-3.8-flash";
pub const GEMINI_CLI_KNOWN_MODELS: &[&str] = &[
    "gemini-4-neon",
    "gemini-4-hydrogen",
    "gemini-4-carbon",
    "gemini-helium",
    "gemini-3.8-flash",
    "gemini-3.5-flash-lite",
    "gemini-3.1-pro-preview",
    "gemini-2.5-flash-lite",
];

pub const GEMINI_CLI_DOC_URL: &str = "https://ai.google.dev/gemini-api/docs";

/// How many prior messages to replay into the prompt when Gosling has no
/// resumable `cli_session_id` yet but its own conversation shows history the
/// CLI can't know about (see `GeminiCliProvider::restart_backfill_text`).
/// Matches `DEFAULT_SESSION_TAIL_LIMIT`, the window already shown to the user
/// on a compacted session reload, so the backfill matches what's on screen.
const RESTART_BACKFILL_MESSAGES: usize = 50;

#[derive(Debug, serde::Serialize)]
pub struct GeminiCliProvider {
    command: PathBuf,
    #[serde(skip)]
    name: String,
    #[serde(skip)]
    cli_session_id: Arc<OnceLock<String>>,
    working_dir: PathBuf,
    #[serde(skip)]
    gosling_mode: RwLock<GoslingMode>,
}

impl GeminiCliProvider {
    pub async fn from_env(
        tls_config: Option<crate::providers::api_client::TlsConfig>,
    ) -> Result<Self> {
        Self::from_env_with_working_dir(tls_config, crate::providers::base::current_working_dir())
            .await
    }

    async fn from_env_with_working_dir(
        _tls_config: Option<crate::providers::api_client::TlsConfig>,
        working_dir: PathBuf,
    ) -> Result<Self> {
        let config = Config::global();
        let command: String = config.get_gemini_cli_command().unwrap_or_default().into();
        let resolved_command = SearchPaths::builder().with_npm().resolve(&command)?;

        Ok(Self {
            command: resolved_command,
            name: GEMINI_CLI_PROVIDER_NAME.to_string(),
            cli_session_id: Arc::new(OnceLock::new()),
            working_dir,
            gosling_mode: RwLock::new(config.effective_gosling_mode()),
        })
    }

    fn session_id(&self) -> Option<&str> {
        self.cli_session_id.get().map(|s| s.as_str())
    }

    fn last_user_message_text(messages: &[Message]) -> String {
        messages
            .iter()
            .rev()
            .find(|m| m.role == Role::User)
            .map(|m| m.as_concat_text())
            .unwrap_or_default()
    }

    /// Build the prompt for the CLI invocation. When resuming a session the CLI
    /// maintains conversation context internally, so only the latest user
    /// message is needed. On the first turn in this process there is no
    /// `-r <session_id>` to resume from — either this is genuinely a new
    /// conversation (typically just one user message, so the backfill below
    /// is a no-op), or Gosling restarted mid-session and lost the in-memory
    /// session id the CLI needs to resume its own history (`cli_session_id`
    /// is never persisted). In the latter case, replay a bounded tail of
    /// Gosling's own conversation so the CLI isn't silently started from
    /// scratch with no way to know anything came before this turn.
    fn build_prompt(&self, system: &str, messages: &[Message]) -> String {
        let user_text = Self::last_user_message_text(messages);

        if self.session_id().is_some() {
            return user_text;
        }

        let filtered_system = filter_extensions_from_system_prompt(system);
        let mut parts = Vec::new();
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
            "[Gosling reconnected to this session after a restart. The CLI process handling it \
             did not survive, so it has no memory of the conversation below. Replaying the last \
             {} message(s) from Gosling's own record for context. This is not a summary; some \
             detail may still be missing if the conversation is longer than the replay \
             window.\n\n{}\n\n--- end of replay, continuing normally below ---]",
            backfill.len(),
            replay
        ))
    }

    fn build_command(
        &self,
        model_name: &str,
        gosling_mode: GoslingMode,
    ) -> Result<Command, ProviderError> {
        let mut cmd = Command::new(&self.command);
        cmd.current_dir(&self.working_dir);

        if let Ok(path) = SearchPaths::builder().with_npm().path() {
            cmd.env("PATH", path);
        }

        cmd.arg("-m").arg(model_name);

        if let Some(sid) = self.session_id() {
            cmd.arg("-r").arg(sid);
        }

        let approval_mode = match gosling_mode {
            GoslingMode::Auto => "yolo",
            GoslingMode::SmartApprove => "auto_edit",
            GoslingMode::Approve => "default",
            GoslingMode::Chat => {
                return Err(ProviderError::ExecutionError(
                    "Gemini CLI plan mode can transition into tool execution and cannot enforce Gosling chat mode"
                        .to_string(),
                ));
            }
        };

        cmd.arg("--output-format")
            .arg("stream-json")
            .arg("--approval-mode")
            .arg(approval_mode);

        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        Ok(cmd)
    }
}

impl gosling_providers::base::ProviderDescriptor for GeminiCliProvider {
    fn metadata() -> ProviderMetadata {
        ProviderMetadata::new(
            GEMINI_CLI_PROVIDER_NAME,
            "Gemini CLI",
            "[Deprecated: use Google Gemini (API Key) instead] Execute Gemini models via gemini CLI tool. Requires gemini CLI installed.",
            GEMINI_CLI_DEFAULT_MODEL,
            GEMINI_CLI_KNOWN_MODELS.to_vec(),
            GEMINI_CLI_DOC_URL,
            vec![ConfigKey::new(
                "GEMINI_CLI_COMMAND",
                true,
                false,
                Some("gemini"),
                true,
            )],
        )
    }
}

impl ProviderDef for GeminiCliProvider {
    type Provider = Self;
    const MANAGES_OWN_CONTEXT: bool = true;
    const EXECUTES_TOOLS_OUTSIDE_GOSLING: bool = true;

    fn from_env(
        _extensions: Vec<crate::config::ExtensionConfig>,
        tls_config: Option<crate::providers::api_client::TlsConfig>,
    ) -> BoxFuture<'static, Result<Self::Provider>> {
        Box::pin(Self::from_env(tls_config))
    }

    fn from_env_with_working_dir(
        _extensions: Vec<crate::config::ExtensionConfig>,
        working_dir: PathBuf,
        tls_config: Option<crate::providers::api_client::TlsConfig>,
    ) -> BoxFuture<'static, Result<Self::Provider>> {
        Box::pin(Self::from_env_with_working_dir(tls_config, working_dir))
    }
}

#[async_trait]
impl Provider for GeminiCliProvider {
    fn get_name(&self) -> &str {
        &self.name
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities::provider_managed()
    }

    fn executes_tools_outside_gosling(&self) -> bool {
        true
    }

    async fn update_mode(&self, _session_id: &str, mode: GoslingMode) -> Result<(), ProviderError> {
        if mode == GoslingMode::Chat {
            return Err(ProviderError::ExecutionError(
                "Gemini CLI plan mode can transition into tool execution and cannot enforce Gosling chat mode"
                    .to_string(),
            ));
        }
        *self
            .gosling_mode
            .write()
            .map_err(|_| ProviderError::RequestFailed("Gemini mode lock poisoned".to_string()))? =
            mode;
        Ok(())
    }

    async fn fetch_supported_models(&self) -> Result<Vec<String>, ProviderError> {
        Ok(GEMINI_CLI_KNOWN_MODELS
            .iter()
            .map(|s| s.to_string())
            .collect())
    }

    async fn stream(
        &self,
        model_config: &ModelConfig,
        system: &str,
        messages: &[Message],
        tools: &[Tool],
    ) -> Result<MessageStream, ProviderError> {
        super::cli_common::reject_hosted_tools("Gemini CLI", tools)?;
        if super::cli_common::is_session_description_request(system) {
            let (message, provider_usage) = super::cli_common::generate_simple_session_description(
                &model_config.model_name,
                messages,
            )?;
            return Ok(stream_from_single_message(message, provider_usage));
        }

        let prompt = self.build_prompt(system, messages);
        let model_name = model_config.model_name.clone();
        let mode = *self
            .gosling_mode
            .read()
            .map_err(|_| ProviderError::RequestFailed("Gemini mode lock poisoned".to_string()))?;
        let command = self.build_command(&model_name, mode)?;
        let (mut child, process_group) = spawn_cli(command).map_err(|error| {
            ProviderError::RequestFailed(format!(
                "Failed to spawn Gemini CLI command '{}': {error}",
                self.command.display()
            ))
        })?;
        let mut stdin = child
            .stdin()
            .take()
            .ok_or_else(|| ProviderError::RequestFailed("Failed to capture stdin".into()))?;
        let stdout = child
            .stdout()
            .take()
            .ok_or_else(|| ProviderError::RequestFailed("Failed to capture stdout".into()))?;
        let stderr = child
            .stderr()
            .take()
            .ok_or_else(|| ProviderError::RequestFailed("Failed to capture stderr".into()))?;
        let session_id_lock = Arc::clone(&self.cli_session_id);
        let message_id = uuid::Uuid::new_v4().to_string();

        Ok(Box::pin(try_stream! {
            let _group = process_group;
            let deadline = Instant::now() + Duration::from_secs(super::base::DEFAULT_PROVIDER_TIMEOUT_SECS);
            let timed_out = |_| ProviderError::RequestFailed("Gemini CLI command timed out".into());
            let input = AbortOnDropHandle::new(tokio::spawn(async move {
                stdin.write_all(prompt.as_bytes()).await
            }));
            let diagnostics = AbortOnDropHandle::new(tokio::spawn(read_stderr_tail(stderr)));
            let mut reader = FramedRead::new(stdout, gosling_providers::http_status::provider_line_codec());
            let mut accumulated_usage = Usage::default();
            let stream_timestamp = chrono::Utc::now().timestamp();

            while let Some(line) = timeout_at(deadline, reader.next()).await.map_err(timed_out)? {
                let line = line.map_err(|error| ProviderError::RequestFailed(format!("Failed to read streaming output: {error}")))?;
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }

                if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
                    match parsed.get("type").and_then(|t| t.as_str()) {
                        Some("init") => {
                            if let Some(sid) =
                                parsed.get("session_id").and_then(|s| s.as_str())
                            {
                                let _ = session_id_lock.set(sid.to_string());
                            }
                        }
                        Some("message") => {
                            let is_assistant = parsed.get("role").and_then(|r| r.as_str())
                                == Some("assistant");
                            let content = parsed
                                .get("content")
                                .and_then(|c| c.as_str())
                                .unwrap_or("");
                            if is_assistant && !content.is_empty() {
                                let mut partial = Message::new(
                                    Role::Assistant,
                                    stream_timestamp,
                                    vec![MessageContent::text(content)],
                                );
                                partial.id = Some(message_id.clone());
                                yield (Some(partial), None);
                            }
                        }
                        Some("result") => {
                            if let Some(stats) = parsed.get("stats") {
                                accumulated_usage = extract_usage_tokens(stats);
                            }
                            break;
                        }
                        Some("error") => {
                            Err(error_from_event("Gemini CLI", &parsed))?;
                        }
                        _ => {}
                    }
                }
            }

            let exit_deadline = deadline.min(Instant::now() + Duration::from_secs(10));
            let (exit_status, stderr) = timeout_at(exit_deadline, async {
                let mut stdout = reader.into_inner();
                let mut sink = tokio::io::sink();
                let (_, status) = tokio::try_join!(tokio::io::copy(&mut stdout, &mut sink), child.wait())?;
                input.await??;
                Ok::<_, std::io::Error>((status, diagnostics.await??))
            }).await.map_err(timed_out)?
                .map_err(|error| ProviderError::RequestFailed(format!("Gemini CLI I/O failed: {error}")))?;

            if !exit_status.success() {
                let stderr_text = String::from_utf8_lossy(&stderr);
                let stderr_snippet = stderr_text.trim();
                let detail = if stderr_snippet.is_empty() {
                    format!("exit code {:?}", exit_status.code())
                } else {
                    format!("exit code {:?}: {stderr_snippet}", exit_status.code())
                };
                Err(ProviderError::RequestFailed(format!(
                    "Gemini CLI command failed ({detail})"
                )))?;
            }

            let provider_usage = ProviderUsage::new(model_name, accumulated_usage);
            yield (None, Some(provider_usage));
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_provider() -> GeminiCliProvider {
        GeminiCliProvider {
            command: PathBuf::from("gemini"),
            name: "gemini-cli".to_string(),
            cli_session_id: Arc::new(OnceLock::new()),
            working_dir: PathBuf::from("/tmp/gemini-project"),
            gosling_mode: RwLock::new(GoslingMode::SmartApprove),
        }
    }

    #[test]
    fn test_build_prompt_first_and_resume() {
        let provider = make_provider();
        let messages = vec![Message::new(
            Role::User,
            0,
            vec![MessageContent::text("Hello")],
        )];

        let prompt = provider.build_prompt("You are helpful.", &messages);
        assert!(prompt.contains("You are helpful."));
        assert!(prompt.contains("Hello"));

        let _ = provider.cli_session_id.set("session-123".to_string());
        let messages = vec![
            Message::new(Role::User, 0, vec![MessageContent::text("Hello")]),
            Message::new(Role::Assistant, 0, vec![MessageContent::text("Hi!")]),
            Message::new(
                Role::User,
                0,
                vec![MessageContent::text("Follow up question")],
            ),
        ];
        let prompt = provider.build_prompt("You are helpful.", &messages);
        assert_eq!(prompt, "Follow up question");
    }

    #[test]
    fn test_build_prompt_backfills_history_when_session_id_was_lost() {
        // No cli_session_id set (e.g. Gosling just restarted), but Gosling's
        // own conversation has real prior turns — build_prompt must replay
        // them instead of silently sending only the newest message.
        let provider = make_provider();
        let messages = vec![
            Message::new(Role::User, 0, vec![MessageContent::text("turn1 request")]),
            Message::new(
                Role::Assistant,
                0,
                vec![MessageContent::text("turn1 response")],
            ),
            Message::new(Role::User, 0, vec![MessageContent::text("turn2 request")]),
        ];

        let prompt = provider.build_prompt("You are helpful.", &messages);

        assert!(prompt.contains("reconnected to this session after a restart"));
        assert!(prompt.contains("turn1 request"));
        assert!(prompt.contains("turn1 response"));
        assert!(prompt.ends_with("turn2 request"));
    }

    #[test]
    fn test_build_prompt_no_backfill_for_genuine_first_turn() {
        let provider = make_provider();
        let messages = vec![Message::new(
            Role::User,
            0,
            vec![MessageContent::text("Hello")],
        )];

        let prompt = provider.build_prompt("You are helpful.", &messages);

        assert!(!prompt.contains("reconnected to this session"));
        assert_eq!(prompt, "You are helpful.\n\nHello");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn gemini_receives_large_prompt_over_stdin_and_streams_the_response() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("gemini");
        std::fs::write(
            &script,
            r#"#!/bin/sh
case "$*" in *sensitive*) exit 1;; esac
head -c 131072 /dev/zero >&2
echo '{"type":"message","role":"assistant","content":"done"}'
echo '{"type":"result"}'
head -c 1048576 /dev/zero
cat > prompt
"#,
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut provider = make_provider();
        provider.command = script;
        provider.working_dir = dir.path().to_path_buf();
        let messages = [Message::user().with_text("sensitive".repeat(32 * 1024))];
        let expected = provider.build_prompt("system", &messages);
        let mut stream = provider
            .stream(&ModelConfig::new("model"), "system", &messages, &[])
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            let message = stream.next().await.unwrap().unwrap().0.unwrap();
            assert_eq!(message.as_concat_text(), "done");
            assert!(stream.next().await.unwrap().unwrap().1.is_some());
            assert!(stream.next().await.is_none());
        })
        .await
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("prompt")).unwrap(),
            expected
        );
    }

    #[test]
    fn command_maps_modes_and_working_directory() {
        let provider = make_provider();
        for (mode, expected) in [
            (GoslingMode::Auto, "yolo"),
            (GoslingMode::SmartApprove, "auto_edit"),
            (GoslingMode::Approve, "default"),
        ] {
            let command = provider.build_command("model", mode).unwrap();
            let args = command
                .as_std()
                .get_args()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect::<Vec<_>>();
            assert!(args
                .windows(2)
                .any(|args| args == ["--approval-mode", expected]));
            assert_eq!(
                command.as_std().get_current_dir(),
                Some(PathBuf::from("/tmp/gemini-project").as_path())
            );
        }

        assert!(provider.build_command("model", GoslingMode::Chat).is_err());
    }
}
