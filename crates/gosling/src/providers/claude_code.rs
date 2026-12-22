use anyhow::Result;
use async_stream::try_stream;
use async_trait::async_trait;
use futures::future::BoxFuture;
use gosling_providers::conversation::token_usage::{ProviderUsage, Usage};
use gosling_providers::errors::ProviderError;
use rmcp::model::{Role, Tool};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tempfile::NamedTempFile;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot};

use super::base::{
    stream_from_single_message, ConfigKey, MessageStream, PermissionRouting, Provider,
    ProviderCapabilities, ProviderDef, ProviderMetadata,
};
use super::utils::filter_extensions_from_system_prompt;
use crate::action_required_manager::{ActionRequiredManager, ElicitationOutcome};
use crate::agents::mcp_client::ExtensionProcessGroup;
use crate::config::paths::Paths;
use crate::config::permission::PermissionLevel;
use crate::config::search_path::SearchPaths;
use crate::config::{Config, ExtensionConfig, GoslingMode, PermissionManager};
use crate::conversation::message::{Message, MessageContent};
use crate::permission::permission_confirmation::PrincipalType;
use crate::permission::{Permission, PermissionConfirmation};
use gosling_providers::http_status::MAX_JSON_RESPONSE_BYTES;
use gosling_providers::model::ModelConfig;

use super::cli_common::{
    error_from_event, error_from_message, extract_usage_tokens, read_stderr_tail, spawn_cli,
    CLI_PROBE_TIMEOUT,
};

const CLAUDE_CODE_PROVIDER_NAME: &str = "claude-code";
pub const CLAUDE_CODE_DEFAULT_MODEL: &str = "default";
pub const CLAUDE_CODE_DOC_URL: &str = "https://code.claude.com/docs/en/setup";
const CLAUDE_CODE_KNOWN_MODELS: &[&str] = &[
    "claude-opus-5-6",
    "claude-opus-5-5",
    "claude-opus-5",
    "claude-sonnet-5-6",
    "claude-sonnet-5-5",
    "claude-sonnet-5",
    "claude-fable-5-2",
    "claude-fable-5-1",
    "claude-fable-5",
    "claude-haiku-5-5",
    "claude-haiku-4-5",
];

/// How many prior messages to replay to a freshly spawned CLI child process
/// when Gosling's own conversation shows history the child can't possibly
/// know about (see `ClaudeCodeProvider::bootstrap_content_blocks`). Matches
/// `DEFAULT_SESSION_TAIL_LIMIT`, the window already shown to the user on a
/// compacted session reload, so the backfill matches what's visibly on screen.
const CLI_RESTART_BACKFILL_MESSAGES: usize = 50;

/// The CLI's clarifying-question tool. It arrives as a `can_use_tool`
/// control request like any other tool, but approving it does not answer
/// it: the CLI expects the permission response to carry the user's
/// `answers`, and without them the model is told the user gave no answer.
const ASK_USER_QUESTION_TOOL: &str = "AskUserQuestion";

/// Matches the desktop client's own elicitation timeout, after which it
/// cancels the form on its side anyway.
const ASK_USER_QUESTION_TIMEOUT: Duration = Duration::from_secs(300);

/// Opts back in to the CLI's background tasks (Bash `run_in_background`,
/// Monitor, background agents). Off by default: each task reports through a
/// turn the CLI starts on its own, and a turn that outlives
/// `BACKGROUND_TASK_QUIET_WAIT` is only shown at the next prompt.
const BACKGROUND_TASKS_CONFIG_KEY: &str = "CLAUDE_CODE_BACKGROUND_TASKS";

/// How long a stream keeps listening after the CLI goes quiet with only
/// background tasks left. A task that outlives it (a dev server, say) ends
/// the turn instead of holding it open indefinitely.
const BACKGROUND_TASK_QUIET_WAIT: Duration = Duration::from_secs(10 * 60);

/// When background tasks outlived the previous stream, the turns they started
/// since may already be waiting in the pipe. Reading until stdout has been
/// this quiet keeps their `idle` from being taken as the new prompt's.
const CATCH_UP_QUIET: Duration = Duration::from_millis(250);

const UNATTENDED_TOOL_DENIAL: &str =
    "No one was attending this Gosling turn, so the tool call was not approved. Ask the user in your next reply instead.";

#[derive(Debug, Clone, Deserialize)]
struct AskUserQuestion {
    question: String,
    #[serde(default)]
    header: String,
    #[serde(default)]
    options: Vec<AskUserQuestionOption>,
    #[serde(default, rename = "multiSelect")]
    multi_select: bool,
}

#[derive(Debug, Clone, Deserialize)]
struct AskUserQuestionOption {
    label: String,
    #[serde(default)]
    description: String,
}

fn parse_ask_user_questions(input: &serde_json::Map<String, Value>) -> Vec<AskUserQuestion> {
    input
        .get("questions")
        .cloned()
        .and_then(|questions| serde_json::from_value(questions).ok())
        .unwrap_or_default()
}

fn ask_user_question_field(index: usize) -> String {
    format!("q{}", index + 1)
}

fn ask_user_question_message(questions: &[AskUserQuestion]) -> String {
    let mut lines = vec!["Claude Code is asking you:".to_string()];
    for (index, question) in questions.iter().enumerate() {
        let header = question.header.trim();
        if header.is_empty() {
            lines.push(format!("{}. {}", index + 1, question.question.trim()));
        } else {
            lines.push(format!(
                "{}. [{}] {}",
                index + 1,
                header,
                question.question.trim()
            ));
        }
    }
    lines.join("\n")
}

/// Builds the elicitation form schema for a set of questions. Each question
/// becomes one field: a single-select string enum, or a multi-select array of
/// option labels. Field names are positional so the answers can be mapped
/// back to question text regardless of how the client orders its form.
fn ask_user_question_schema(questions: &[AskUserQuestion]) -> Value {
    let mut properties = serde_json::Map::new();
    let mut required = Vec::new();
    for (index, question) in questions.iter().enumerate() {
        let name = ask_user_question_field(index);
        let labels: Vec<String> = question
            .options
            .iter()
            .map(|option| option.label.clone())
            .collect();
        let mut description = question.question.trim().to_string();
        for option in &question.options {
            let detail = option.description.trim();
            if detail.is_empty() {
                description.push_str(&format!("\n- {}", option.label));
            } else {
                description.push_str(&format!("\n- {}: {}", option.label, detail));
            }
        }
        let title = if question.header.trim().is_empty() {
            question.question.trim().to_string()
        } else {
            question.header.trim().to_string()
        };
        let property = if question.multi_select {
            json!({
                "type": "array",
                "title": title,
                "description": description,
                "items": {"type": "string", "enum": labels},
                "minItems": 1,
            })
        } else {
            json!({
                "type": "string",
                "title": title,
                "description": description,
                "enum": labels,
            })
        };
        properties.insert(name.clone(), property);
        required.push(name);
    }
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
    })
}

/// Maps a submitted form back onto the CLI's `answers` contract: question
/// text as the key, the chosen option label as the value, multi-select
/// answers joined with ", ". Fields the user left empty are omitted.
fn ask_user_question_answers(
    questions: &[AskUserQuestion],
    user_data: &Value,
) -> serde_json::Map<String, Value> {
    let mut answers = serde_json::Map::new();
    for (index, question) in questions.iter().enumerate() {
        let answer = match user_data.get(ask_user_question_field(index)) {
            Some(Value::String(text)) => text.trim().to_string(),
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .collect::<Vec<_>>()
                .join(", "),
            _ => String::new(),
        };
        if !answer.is_empty() {
            answers.insert(question.question.clone(), Value::String(answer));
        }
    }
    answers
}

fn unanswered_question_denial(reason: &str) -> String {
    format!(
        "Gosling showed this question to the user, but no answer came back: {reason}. \
         Do not describe this as the user ignoring you and do not assume an answer. \
         Either continue on your best judgment and say which assumption you made, or end \
         your turn by restating the question as plain text so the user can reply in chat."
    )
}

fn ask_user_question_response(
    questions: &[AskUserQuestion],
    mut input: serde_json::Map<String, Value>,
    tool_use_id: String,
    outcome: anyhow::Result<ElicitationOutcome>,
) -> PermissionResponse {
    let reason = match outcome {
        Ok(ElicitationOutcome::Accept(user_data)) => {
            let answers = ask_user_question_answers(questions, &user_data);
            if answers.is_empty() {
                "the form was submitted without choosing any option"
            } else {
                input.insert("answers".to_string(), Value::Object(answers));
                return PermissionResponse::Allow {
                    updated_input: input,
                    tool_use_id,
                };
            }
        }
        Ok(ElicitationOutcome::Decline) => "the user declined to answer",
        Ok(ElicitationOutcome::Cancel) => {
            "the question was dismissed, or the client cannot display questions"
        }
        Err(error) if error.to_string().contains("Timeout") => {
            "nobody answered within five minutes"
        }
        Err(_) => "the question could not be delivered to the user",
    };
    PermissionResponse::Deny {
        message: unanswered_question_denial(reason),
    }
}

/// Maps a model value the CLI advertises onto the name Gosling passes back to it
/// as `--model`. Fable 5 and Fable 5.1 are separate models the CLI serves side by
/// side under separate names, and only a CLI new enough to advertise
/// `claude-fable-5-1` accepts it — an older one returns a terminal model error —
/// so each generation maps to itself rather than the newer name standing in for
/// both.
fn current_claude_model(model: &str) -> Option<&'static str> {
    match model.strip_suffix("[1m]").unwrap_or(model) {
        "best" | "opus" | "claude-opus-5" => Some("claude-opus-5"),
        "claude-opus-5-6" => Some("claude-opus-5-6"),
        "claude-opus-5-5" => Some("claude-opus-5-5"),
        "claude-sonnet-5-6" => Some("claude-sonnet-5-6"),
        "claude-sonnet-5-5" => Some("claude-sonnet-5-5"),
        "sonnet" | "claude-sonnet-5" => Some("claude-sonnet-5"),
        "fable" | "claude-fable-5" => Some("claude-fable-5"),
        "claude-fable-5-2" => Some("claude-fable-5-2"),
        "claude-fable-5-1" => Some("claude-fable-5-1"),
        "claude-haiku-5-5" => Some("claude-haiku-5-5"),
        "haiku" | "claude-haiku-4-5" | "claude-haiku-4-5-20251001" => Some("claude-haiku-4-5"),
        _ => None,
    }
}

fn normalize_model_names(models: Vec<String>) -> Vec<String> {
    if models.is_empty() {
        return CLAUDE_CODE_KNOWN_MODELS
            .iter()
            .map(|model| (*model).to_string())
            .collect();
    }

    let available: HashSet<_> = models
        .iter()
        .filter_map(|model| current_claude_model(model))
        .collect();

    CLAUDE_CODE_KNOWN_MODELS
        .iter()
        .filter(|model| available.contains(**model))
        .map(|model| (*model).to_string())
        .collect()
}

fn terminal_result_error(result: &Value) -> Option<ProviderError> {
    let is_error = result
        .get("is_error")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || result
            .get("subtype")
            .and_then(Value::as_str)
            .is_some_and(|subtype| subtype.starts_with("error_"));
    if !is_error {
        return None;
    }

    let message = result
        .get("result")
        .and_then(Value::as_str)
        .filter(|message| !message.trim().is_empty())
        .or_else(|| result.get("error").and_then(Value::as_str))
        .or_else(|| result.get("message").and_then(Value::as_str))
        .unwrap_or("Claude CLI returned an error result");
    Some(error_from_message("Claude CLI", message))
}

// https://github.com/anthropics/claude-agent-sdk-python/blob/0e9397e/src/claude_agent_sdk/types.py#L857-L859
#[derive(Serialize)]
struct ControlResponse<T: Serialize> {
    #[serde(rename = "type")]
    msg_type: &'static str,
    response: ControlResponseBody<T>,
}

#[derive(Serialize)]
struct ControlResponseBody<T: Serialize> {
    subtype: &'static str,
    request_id: String,
    response: T,
}

// https://github.com/anthropics/claude-agent-sdk-python/blob/0e9397e/src/claude_agent_sdk/types.py#L135-L153
#[derive(Serialize)]
#[serde(tag = "behavior")]
enum PermissionResponse {
    #[serde(rename = "allow")]
    Allow {
        #[serde(rename = "updatedInput")]
        updated_input: serde_json::Map<String, Value>,
        #[serde(rename = "toolUseID")]
        tool_use_id: String,
    },
    #[serde(rename = "deny")]
    Deny { message: String },
}

#[derive(Serialize)]
struct ControlRequest {
    #[serde(rename = "type")]
    msg_type: &'static str,
    request_id: String,
    request: ControlRequestBody,
}

#[derive(Serialize)]
#[serde(tag = "subtype")]
enum ControlRequestBody {
    #[serde(rename = "initialize")]
    Initialize,
    #[serde(rename = "set_model")]
    SetModel { model: String },
}

impl ControlRequestBody {
    fn label(&self) -> &'static str {
        match self {
            Self::Initialize => "initialize",
            Self::SetModel { .. } => "set_model",
        }
    }
}

#[derive(Deserialize)]
struct IncomingControlResponse {
    response: IncomingControlResponseBody,
}

#[derive(Deserialize)]
#[serde(tag = "subtype")]
enum IncomingControlResponseBody {
    #[serde(rename = "success")]
    Success {
        request_id: String,
        #[serde(default)]
        response: Option<Value>,
    },
    #[serde(rename = "error")]
    Error {
        request_id: String,
        #[serde(default)]
        error: String,
    },
}

#[derive(Deserialize)]
struct IncomingControlRequest {
    request_id: String,
    request: IncomingRequestBody,
}

#[derive(Deserialize)]
#[serde(tag = "subtype")]
enum IncomingRequestBody {
    #[serde(rename = "can_use_tool")]
    CanUseTool {
        tool_name: String,
        #[serde(default)]
        input: serde_json::Map<String, Value>,
        #[serde(default)]
        tool_use_id: String,
    },
}

impl<T: Serialize> ControlResponse<T> {
    fn success(request_id: String, response: T) -> Self {
        Self {
            msg_type: "control_response",
            response: ControlResponseBody {
                subtype: "success",
                request_id,
                response,
            },
        }
    }
}

/// Decides tool requests that need no one: Auto mode and saved grants allow,
/// Chat mode and saved denials deny.
struct PermissionPolicy {
    mode: GoslingMode,
    provider_name: String,
    permission_manager: Arc<PermissionManager>,
}

impl PermissionPolicy {
    /// `None` means the user has to decide.
    fn automatic(
        &self,
        tool_name: &str,
        input: &serde_json::Map<String, Value>,
        tool_use_id: &str,
    ) -> Option<PermissionResponse> {
        let saved = self
            .permission_manager
            .get_acp_provider_permission(&self.provider_name, tool_name);
        if !matches!(self.mode, GoslingMode::Auto | GoslingMode::Chat)
            && !matches!(
                saved,
                Some(PermissionLevel::AlwaysAllow | PermissionLevel::NeverAllow)
            )
        {
            return None;
        }
        Some(
            if self.mode != GoslingMode::Chat
                && saved != Some(PermissionLevel::NeverAllow)
                && (self.mode == GoslingMode::Auto || saved == Some(PermissionLevel::AlwaysAllow))
            {
                PermissionResponse::Allow {
                    updated_input: input.clone(),
                    tool_use_id: tool_use_id.to_string(),
                }
            } else {
                PermissionResponse::Deny {
                    message: if self.mode == GoslingMode::Chat {
                        "This Gosling session is in chat mode: tools that change anything are disabled. Answer in text instead.".to_string()
                    } else {
                        "Saved permission denies this tool call".to_string()
                    },
                }
            },
        )
    }
}

/// The assistant message a stream is filling. A new one starts with each CLI
/// turn and with each mid-turn message, so later text renders below both.
#[derive(Debug)]
struct TurnMessage {
    id: String,
    created: i64,
    has_text: bool,
}

impl TurnMessage {
    fn new() -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            created: chrono::Utc::now().timestamp(),
            has_text: false,
        }
    }
}

#[derive(Debug)]
struct ForwardedMessage {
    uuid: String,
    line: String,
}

/// How `deliver_mid_turn_message` reaches the running stream.
#[derive(Debug)]
struct LiveTurn {
    session_id: String,
    input: mpsc::UnboundedSender<ForwardedMessage>,
    message: Arc<std::sync::Mutex<TurnMessage>>,
}

enum StreamInput {
    Line(std::io::Result<Option<String>>),
    Forwarded(ForwardedMessage),
    BackgroundWaitElapsed,
}

struct CliProcess {
    child: Box<dyn process_wrap::tokio::ChildWrapper>,
    _process_group: ExtensionProcessGroup,
    stdin: Box<dyn tokio::io::AsyncWrite + Unpin + Send>,
    reader: BufReader<Box<dyn tokio::io::AsyncRead + Unpin + Send>>,
    /// Holds a stdout line whose read was dropped part-way; see `next_line`.
    line_buf: Vec<u8>,
    #[allow(dead_code)]
    stderr_handle: tokio::task::JoinHandle<String>,
    current_model: String,
    log_model_update: bool,
    next_request_id: u64,
    needs_drain: bool,
    /// Background tasks the CLI last reported running. Each one ends in a
    /// turn the CLI starts by itself, which nobody sees unless a stream is
    /// still reading.
    background_tasks: HashSet<String>,
    /// Set once the CLI emits `session_state_changed`: from then on `idle`,
    /// not `result`, is where it has nothing more to say.
    reports_session_state: bool,
    idle: bool,
}

impl std::fmt::Debug for CliProcess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CliProcess")
            .field("current_model", &self.current_model)
            .field("next_request_id", &self.next_request_id)
            .finish_non_exhaustive()
    }
}

impl CliProcess {
    fn next_request_id(&mut self) -> String {
        let id = self.next_request_id;
        self.next_request_id += 1;
        format!("req_{id}")
    }

    async fn send_control_request(
        &mut self,
        body: ControlRequestBody,
    ) -> Result<Option<Value>, ProviderError> {
        let request_id = self.next_request_id();
        let label = body.label();
        write_control_request(&mut self.stdin, &request_id, body).await?;
        loop {
            let line = match self.next_line().await {
                Ok(Some(line)) => line,
                Ok(None) => return Err(control_terminated(label)),
                Err(e) => return Err(control_read_failed(label, e)),
            };
            if let Some(response) = control_response_for(&line, &request_id, label) {
                return response;
            }
            if let Ok(event) = serde_json::from_str::<Value>(line.trim()) {
                self.observe(&event);
            }
        }
    }

    /// Cancel-safe: a read dropped part-way leaves its bytes in `line_buf`
    /// for the next call, so a stream can race stdout against other input.
    async fn next_line(&mut self) -> std::io::Result<Option<String>> {
        read_cli_line(&mut self.reader, &mut self.line_buf).await
    }

    async fn write_line(&mut self, line: &str) -> std::io::Result<()> {
        self.stdin.write_all(line.as_bytes()).await?;
        self.stdin.write_all(b"\n").await
    }

    /// Folds one stdout event into what is known about the CLI. Returns true
    /// when the event leaves it between turns with nothing queued.
    fn observe(&mut self, event: &Value) -> bool {
        match event.get("type").and_then(Value::as_str) {
            Some("result") if !self.reports_session_state => {
                self.idle = true;
                self.needs_drain = false;
                true
            }
            Some("system") => match event.get("subtype").and_then(Value::as_str) {
                Some("session_state_changed") => {
                    self.reports_session_state = true;
                    self.idle = event.get("state").and_then(Value::as_str) == Some("idle");
                    self.needs_drain = !self.idle;
                    self.idle
                }
                Some("init") => {
                    self.idle = false;
                    self.needs_drain = true;
                    false
                }
                Some("background_tasks_changed") => {
                    self.background_tasks = event
                        .get("tasks")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter(|task| task.get("ambient").and_then(Value::as_bool) != Some(true))
                        .filter_map(|task| task.get("task_id")?.as_str().map(String::from))
                        .collect();
                    false
                }
                _ => false,
            },
            _ => false,
        }
    }

    async fn send_set_model(&mut self, model: &str) -> Result<(), ProviderError> {
        if model == self.current_model {
            return Ok(());
        }
        self.send_control_request(ControlRequestBody::SetModel {
            model: model.to_string(),
        })
        .await?;
        self.current_model = model.to_string();
        self.log_model_update = true;
        Ok(())
    }

    /// Reads past what the CLI still produces for a stream that was dropped
    /// mid-turn. A tool request met here is answered, not discarded, so it
    /// cannot leave the CLI blocked in front of the next prompt.
    async fn drain_pending_response(&mut self, policy: &PermissionPolicy) {
        if !self.needs_drain {
            return;
        }
        tracing::debug!("Draining cancelled response from CLI process");

        let drain = async {
            loop {
                let line = match self.next_line().await {
                    Ok(Some(line)) => line,
                    Ok(None) | Err(_) => break,
                };
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(parsed) = serde_json::from_str::<Value>(trimmed) else {
                    tracing::trace!(line = trimmed, "Non-JSON line during drain");
                    continue;
                };
                if self.observe(&parsed) {
                    break;
                }
                match parsed.get("type").and_then(Value::as_str) {
                    Some("error") => break,
                    Some("control_request") => {
                        if let Ok(IncomingControlRequest {
                            request_id,
                            request:
                                IncomingRequestBody::CanUseTool {
                                    tool_name,
                                    input,
                                    tool_use_id,
                                },
                        }) = serde_json::from_value::<IncomingControlRequest>(parsed)
                        {
                            let unattended = PermissionResponse::Deny {
                                message: UNATTENDED_TOOL_DENIAL.to_string(),
                            };
                            let response = if tool_name == ASK_USER_QUESTION_TOOL {
                                unattended
                            } else {
                                policy
                                    .automatic(&tool_name, &input, &tool_use_id)
                                    .unwrap_or(unattended)
                            };
                            let line = serde_json::to_string(&ControlResponse::success(
                                request_id, response,
                            ))
                            .expect("serializing a permission response cannot fail");
                            if self.write_line(&line).await.is_err() {
                                break;
                            }
                        }
                    }
                    _ => {}
                }
            }
        };

        const DRAIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
        if tokio::time::timeout(DRAIN_TIMEOUT, drain).await.is_err() {
            // CLI is still producing the old response. Leave needs_drain
            // true so the next call retries — by then the old response
            // likely completed and drain will succeed quickly.
            tracing::warn!(
                "Drain did not complete in {DRAIN_TIMEOUT:?}; \
                 will retry on next request"
            );
            return;
        }

        self.needs_drain = false;
        tracing::debug!("Drain complete, protocol re-synced");
    }
}

impl Drop for CliProcess {
    fn drop(&mut self) {
        self.stderr_handle.abort();
        let _ = self.child.start_kill();
    }
}

/// Spawns the Claude Code CLI (`claude`) as a persistent child process using
/// `--input-format stream-json --output-format stream-json`. The CLI stays alive
/// across turns, maintaining conversation state internally. Messages are sent as
/// NDJSON on stdin with content arrays supporting text and image blocks. Responses
/// are NDJSON on stdout (`assistant` + `result` events per turn).
#[derive(Debug, serde::Serialize)]
pub struct ClaudeCodeProvider {
    command: PathBuf,
    #[serde(skip)]
    name: String,
    working_dir: PathBuf,
    /// Temp file holding MCP config JSON (auto-deleted on drop).
    #[serde(skip)]
    mcp_config_file: Option<NamedTempFile>,
    #[serde(skip)]
    cli_process: tokio::sync::OnceCell<Arc<tokio::sync::Mutex<CliProcess>>>,
    #[serde(skip)]
    pending_confirmations:
        Arc<tokio::sync::Mutex<HashMap<String, oneshot::Sender<PermissionConfirmation>>>>,
    #[serde(skip)]
    initial_mode: tokio::sync::Mutex<Option<GoslingMode>>,
    #[serde(skip)]
    permission_manager: Arc<PermissionManager>,
    background_tasks: bool,
    #[serde(skip)]
    live_turn: std::sync::Mutex<Option<LiveTurn>>,
}

impl ClaudeCodeProvider {
    /// Build content blocks from the last user message only. The CLI maintains
    /// conversation context internally per session_id.
    fn last_user_content_blocks(&self, messages: &[Message]) -> Vec<Value> {
        let msgs = match messages.iter().rev().find(|m| m.role == Role::User) {
            Some(msg) => std::slice::from_ref(msg),
            None => messages,
        };
        let mut blocks: Vec<Value> = Vec::new();
        for message in msgs {
            let prefix = match message.role {
                Role::User => "Human: ",
                Role::Assistant => "Assistant: ",
            };
            let mut text_parts = Vec::new();
            for content in &message.content {
                match content {
                    MessageContent::Text(t) => text_parts.push(t.text.clone()),
                    MessageContent::Image(img) => {
                        if !text_parts.is_empty() {
                            blocks.push(json!({"type":"text","text":format!("{}{}", prefix, text_parts.join("\n"))}));
                            text_parts.clear();
                        }
                        blocks.push(json!({"type":"image","source":{"type":"base64","media_type":img.mime_type,"data":img.data}}));
                    }
                    MessageContent::ToolRequest(req) => {
                        if let Ok(call) = &req.tool_call {
                            text_parts.push(format!("[tool_use: {} id={}]", call.name, req.id));
                        }
                    }
                    MessageContent::ToolResponse(resp) => {
                        if let Ok(result) = &resp.tool_result {
                            let text: String = result
                                .content
                                .iter()
                                .filter_map(|c| match &c.raw {
                                    rmcp::model::RawContent::Text(t) => Some(t.text.as_str()),
                                    _ => None,
                                })
                                .collect::<Vec<&str>>()
                                .join("\n");
                            text_parts.push(format!("[tool_result id={}] {}", resp.id, text));
                        }
                    }
                    _ => {}
                }
            }
            if !text_parts.is_empty() {
                blocks.push(
                    json!({"type":"text","text":format!("{}{}", prefix, text_parts.join("\n"))}),
                );
            }
        }
        blocks
    }

    /// Content blocks for the first turn sent to a freshly spawned CLI child
    /// process. The child's own conversation memory only ever lived in the
    /// *previous* process's memory (see the `Drop` impl for `CliProcess`,
    /// which kills the child, and the module doc comment) — if Gosling
    /// restarted mid-session, that memory is gone even though Gosling's own
    /// persisted conversation still has the full history. Without this, the
    /// child would receive only the newest message via
    /// `last_user_content_blocks` and have no way to know anything happened
    /// before it, silently stranding the user's turn with zero context. This
    /// prepends a bounded, clearly labeled replay of the prior conversation
    /// so the child starts caught up instead of guessing.
    fn bootstrap_content_blocks(&self, messages: &[Message]) -> Vec<Value> {
        let Some(latest_user_idx) = messages.iter().rposition(|m| m.role == Role::User) else {
            return self.last_user_content_blocks(messages);
        };
        let backfill_start =
            latest_user_idx.saturating_sub(CLI_RESTART_BACKFILL_MESSAGES.min(latest_user_idx));
        let backfill = &messages[backfill_start..latest_user_idx];
        if backfill.is_empty() {
            return self.last_user_content_blocks(messages);
        }

        let replay = backfill
            .iter()
            .map(crate::context_mgmt::format_message_for_compacting)
            .collect::<Vec<_>>()
            .join("\n\n");

        let mut blocks = vec![json!({
            "type": "text",
            "text": format!(
                "[Gosling reconnected to this session after a restart. The CLI process that was \
                 handling it — and its memory of the conversation — did not survive the restart. \
                 Replaying the last {} message(s) from Gosling's own record so you have context. \
                 This is not a summary; some detail may still be missing if the conversation is \
                 longer than the replay window.\n\n{}\n\n--- end of replay, continuing normally below ---]",
                backfill.len(),
                replay
            )
        })];
        blocks.extend(self.last_user_content_blocks(messages));
        blocks
    }

    fn build_stream_json_command(&self) -> Command {
        let mut cmd = Command::new(&self.command);
        cmd.current_dir(&self.working_dir);
        // Allow gosling to run inside a Claude Code session.
        cmd.env_remove("CLAUDECODE");
        cmd.env("CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS", "1");
        if !self.background_tasks {
            cmd.env("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS", "1");
        }
        cmd.arg("--input-format")
            .arg("stream-json")
            .arg("--output-format")
            .arg("stream-json")
            .arg("--verbose")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }

    /// Returns true when the control protocol is enabled.
    fn apply_permission_flags(cmd: &mut Command, gosling_mode: GoslingMode) -> bool {
        match gosling_mode {
            GoslingMode::Auto => {
                cmd.arg("--permission-prompt-tool").arg("stdio");
                true
            }
            GoslingMode::SmartApprove | GoslingMode::Approve => {
                cmd.arg("--permission-prompt-tool").arg("stdio");
                true
            }
            GoslingMode::Chat => {
                // Plan mode keeps the CLI read-only. The control protocol stays
                // on so clarifying questions still reach the user; every other
                // prompt is denied in `stream` rather than shown.
                cmd.arg("--permission-mode")
                    .arg("plan")
                    .arg("--permission-prompt-tool")
                    .arg("stdio");
                true
            }
        }
    }

    async fn spawn_process(
        &self,
        model: &ModelConfig,
        filtered_system: &str,
    ) -> Result<CliProcess, ProviderError> {
        let mut cmd = self.build_stream_json_command();

        if let Some(f) = &self.mcp_config_file {
            cmd.arg("--mcp-config").arg(f.path());
            cmd.arg("--strict-mcp-config");
        }

        cmd.arg("--include-partial-messages")
            .arg("--replay-user-messages")
            .arg("--system-prompt")
            .arg(filtered_system)
            .arg("--model")
            .arg(&model.model_name);

        let gosling_mode = (*self.initial_mode.lock().await)
            .unwrap_or_else(|| Config::global().effective_gosling_mode());
        let control_protocol_enabled = Self::apply_permission_flags(&mut cmd, gosling_mode);

        let (mut child, process_group) = spawn_cli(cmd).map_err(|e| {
            ProviderError::RequestFailed(format!(
                "Failed to spawn Claude CLI command '{:?}': {}.",
                self.command, e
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

        let stderr = child
            .stderr()
            .take()
            .ok_or_else(|| ProviderError::RequestFailed("Failed to capture stderr".to_string()))?;
        let stderr_handle = tokio::spawn(async move {
            String::from_utf8_lossy(&read_stderr_tail(stderr).await.unwrap_or_default())
                .into_owned()
        });

        let mut process = CliProcess {
            child,
            _process_group: process_group,
            stdin: Box::new(stdin),
            reader: BufReader::new(Box::new(stdout)),
            line_buf: Vec::new(),
            stderr_handle,
            current_model: model.model_name.clone(),
            log_model_update: false,
            next_request_id: 0,
            needs_drain: false,
            background_tasks: HashSet::new(),
            reports_session_state: false,
            idle: true,
        };

        if control_protocol_enabled {
            process
                .send_control_request(ControlRequestBody::Initialize)
                .await?;
        }

        Ok(process)
    }

    async fn get_or_init_process(
        &self,
        model_config: &ModelConfig,
        filtered_system: &str,
    ) -> Result<&Arc<tokio::sync::Mutex<CliProcess>>, ProviderError> {
        self.cli_process
            .get_or_try_init(|| async {
                Ok(Arc::new(tokio::sync::Mutex::new(
                    self.spawn_process(model_config, filtered_system).await?,
                )))
            })
            .await
    }
}

async fn read_cli_line(
    reader: &mut (impl AsyncBufRead + Unpin),
    buffer: &mut Vec<u8>,
) -> std::io::Result<Option<String>> {
    use tokio::io::AsyncReadExt;
    let remaining = (MAX_JSON_RESPONSE_BYTES + 1).saturating_sub(buffer.len());
    let read = reader
        .take(remaining as u64)
        .read_until(b'\n', buffer)
        .await?;
    if buffer.len() > MAX_JSON_RESPONSE_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "Claude CLI event exceeded the byte limit",
        ));
    }
    if read == 0 && buffer.is_empty() {
        return Ok(None);
    }
    Ok(Some(
        String::from_utf8_lossy(&std::mem::take(buffer)).into_owned(),
    ))
}

async fn exchange_control(
    stdin: &mut (impl AsyncWrite + Unpin),
    reader: &mut (impl AsyncBufRead + Unpin),
    request_id: &str,
    body: ControlRequestBody,
) -> Result<Option<Value>, ProviderError> {
    let label = body.label();
    write_control_request(stdin, request_id, body).await?;

    let mut buffer = Vec::new();
    loop {
        match read_cli_line(reader, &mut buffer).await {
            Ok(None) => return Err(control_terminated(label)),
            Ok(Some(line)) => {
                if let Some(response) = control_response_for(&line, request_id, label) {
                    return response;
                }
            }
            Err(e) => return Err(control_read_failed(label, e)),
        }
    }
}

async fn write_control_request(
    stdin: &mut (impl AsyncWrite + Unpin),
    request_id: &str,
    body: ControlRequestBody,
) -> Result<(), ProviderError> {
    let label = body.label();
    let req = ControlRequest {
        msg_type: "control_request",
        request_id: request_id.to_string(),
        request: body,
    };
    let mut req_str = serde_json::to_string(&req).map_err(|e| {
        ProviderError::RequestFailed(format!("Failed to serialize {label} request: {e}"))
    })?;
    req_str.push('\n');
    stdin
        .write_all(req_str.as_bytes())
        .await
        .map_err(|e| ProviderError::RequestFailed(format!("Failed to write {label} request: {e}")))
}

/// The outcome of control request `request_id` if `line` is its response.
fn control_response_for(
    line: &str,
    request_id: &str,
    label: &str,
) -> Option<Result<Option<Value>, ProviderError>> {
    let msg = serde_json::from_str::<IncomingControlResponse>(line.trim()).ok()?;
    match msg.response {
        IncomingControlResponseBody::Success {
            request_id: ref rid,
            response,
        } if rid == request_id => Some(Ok(response)),
        IncomingControlResponseBody::Error {
            request_id: ref rid,
            error,
        } if rid == request_id => Some(Err(ProviderError::RequestFailed(format!(
            "{label} failed: {error}"
        )))),
        _ => None,
    }
}

fn control_terminated(label: &str) -> ProviderError {
    ProviderError::RequestFailed(format!(
        "CLI process terminated while waiting for {label} response"
    ))
}

fn control_read_failed(label: &str, error: std::io::Error) -> ProviderError {
    ProviderError::RequestFailed(format!("Failed to read {label} response: {error}"))
}

/// Prefers each entry's `resolvedModel` over its alias: an alias like `opus`
/// moves to a new generation when the CLI updates (2.1.259 resolved it to Opus
/// 5, 2.1.282 to Opus 5.5), so only the resolved name says which model it is.
fn extract_model_aliases(response: Option<&Value>) -> Vec<String> {
    response
        .and_then(|v| v.get("models")?.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|m| {
                    m.get("resolvedModel")
                        .or_else(|| m.get("value"))?
                        .as_str()
                        .map(String::from)
                })
                .collect()
        })
        .unwrap_or_default()
}

fn build_stream_json_input(content_blocks: &[Value], session_id: &str) -> String {
    let msg = json!({"type":"user","session_id":session_id,"message":{"role":"user","content":content_blocks}});
    serde_json::to_string(&msg).expect("serializing JSON content blocks cannot fail")
}

/// Like `build_stream_json_input`, with a `uuid` the CLI echoes back (under
/// `--replay-user-messages`) once the message has been taken into a turn.
fn build_forwarded_input(content_blocks: &[Value], session_id: &str, uuid: &str) -> String {
    let msg = json!({"type":"user","session_id":session_id,"uuid":uuid,"message":{"role":"user","content":content_blocks}});
    serde_json::to_string(&msg).expect("serializing JSON content blocks cannot fail")
}

fn claude_mcp_config_json(extensions: &[ExtensionConfig]) -> Option<String> {
    let mut mcp_servers = serde_json::Map::new();

    for extension in extensions {
        match extension {
            ExtensionConfig::StreamableHttp { uri, headers, .. } => {
                let key = extension.key();
                let mut config = serde_json::Map::new();
                config.insert("type".to_string(), json!("http"));
                config.insert("url".to_string(), json!(uri));
                if !headers.is_empty() {
                    config.insert("headers".to_string(), json!(headers));
                }
                mcp_servers.insert(key, Value::Object(config));
            }
            ExtensionConfig::Stdio {
                cmd, args, envs, ..
            } => {
                let key = extension.key();
                let mut config = serde_json::Map::new();
                config.insert("type".to_string(), json!("stdio"));
                config.insert("command".to_string(), json!(cmd));
                if !args.is_empty() {
                    config.insert("args".to_string(), json!(args));
                }
                let env_map = envs.get_env();
                if !env_map.is_empty() {
                    config.insert("env".to_string(), json!(env_map));
                }
                mcp_servers.insert(key, Value::Object(config));
            }
            ExtensionConfig::Sse { name, .. } => {
                tracing::debug!(name, "skipping SSE extension, migrate to streamable_http");
            }
            _ => {}
        }
    }

    if mcp_servers.is_empty() {
        return None;
    }

    serde_json::to_string(&json!({ "mcpServers": mcp_servers })).ok()
}

const STALE_MCP_CONFIG_AGE: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// The temp file is removed when the provider drops, but a server killed on
/// app quit never runs destructors, so config files carrying extension
/// headers piled up across restarts. Anything older than a day cannot belong
/// to a live child.
fn remove_stale_mcp_config_files(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        let is_config = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("mcp-config-") && name.ends_with(".json"));
        if !is_config {
            continue;
        }
        let stale = entry
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age > STALE_MCP_CONFIG_AGE);
        if stale {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Write the MCP config JSON to a temp file with restricted permissions
/// so secrets (headers, env vars) are not leaked via process argv.
fn write_mcp_config_file(state_dir: &Path, json: &str) -> Result<NamedTempFile, anyhow::Error> {
    let dir = state_dir.join("claude-code");
    std::fs::create_dir_all(&dir)?;
    remove_stale_mcp_config_files(&dir);
    let prefix = format!("mcp-config-{}_", chrono::Utc::now().format("%Y%m%d"));
    let mut tmp = tempfile::Builder::new()
        .prefix(&prefix)
        .suffix(".json")
        .tempfile_in(&dir)?;
    tmp.write_all(json.as_bytes())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(tmp)
}

impl gosling_providers::base::ProviderDescriptor for ClaudeCodeProvider {
    fn metadata() -> ProviderMetadata {
        ProviderMetadata::new(
            CLAUDE_CODE_PROVIDER_NAME,
            "Claude Code CLI",
            "[Deprecated: use claude-acp instead] Drives the claude CLI over stream-json; stdio and streamable-http extensions are passed through as MCP servers. Prefer claude-acp.",
            CLAUDE_CODE_DEFAULT_MODEL,
            CLAUDE_CODE_KNOWN_MODELS.to_vec(),
            CLAUDE_CODE_DOC_URL,
            vec![
                ConfigKey::new("CLAUDE_CODE_COMMAND", true, false, Some("claude"), true),
                ConfigKey::new(BACKGROUND_TASKS_CONFIG_KEY, false, false, Some("false"), false),
            ],
        )
    }
}

impl ProviderDef for ClaudeCodeProvider {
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
        extensions: Vec<ExtensionConfig>,
        working_dir: PathBuf,
        _tls_config: Option<crate::providers::api_client::TlsConfig>,
    ) -> BoxFuture<'static, Result<Self::Provider>> {
        Box::pin(async move {
            let config = crate::config::Config::global();
            let command: String = config.get_claude_code_command().unwrap_or_default().into();
            let resolved_command = SearchPaths::builder().with_npm().resolve(command)?;
            let background_tasks = config
                .get_param::<bool>(BACKGROUND_TASKS_CONFIG_KEY)
                .unwrap_or(false);

            let mut resolved = Vec::with_capacity(extensions.len());
            for ext in extensions {
                resolved.push(ext.resolve(config).await?);
            }

            let mcp_config_file = claude_mcp_config_json(&resolved)
                .map(|json| write_mcp_config_file(&Paths::state_dir(), &json))
                .transpose()?;

            Ok(Self {
                command: resolved_command,
                name: CLAUDE_CODE_PROVIDER_NAME.to_string(),
                working_dir,
                mcp_config_file,
                cli_process: tokio::sync::OnceCell::new(),
                pending_confirmations: Arc::new(tokio::sync::Mutex::new(HashMap::new())),
                initial_mode: tokio::sync::Mutex::new(None),
                permission_manager: PermissionManager::instance(),
                background_tasks,
                live_turn: std::sync::Mutex::new(None),
            })
        })
    }
}

#[async_trait]
impl Provider for ClaudeCodeProvider {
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
        // Uses a separate short-lived process because --system-prompt is a CLI-only
        // flag with no NDJSON equivalent. The persistent process needs it at spawn,
        // but it's unavailable during model listing.
        // See: https://code.claude.com/docs/en/cli-reference#system-prompt-flags
        let mut cmd = self.build_stream_json_command();
        cmd.stderr(Stdio::null());
        let (mut child, _group) = spawn_cli(cmd).map_err(|e| {
            ProviderError::RequestFailed(format!("Failed to spawn CLI for model listing: {e}"))
        })?;

        let mut stdin = child
            .stdin()
            .take()
            .ok_or_else(|| ProviderError::RequestFailed("Failed to capture stdin".to_string()))?;
        let stdout = child
            .stdout()
            .take()
            .ok_or_else(|| ProviderError::RequestFailed("Failed to capture stdout".to_string()))?;

        let mut reader = BufReader::new(stdout);
        let response = tokio::time::timeout(
            CLI_PROBE_TIMEOUT,
            exchange_control(
                &mut stdin,
                &mut reader,
                "model_list",
                ControlRequestBody::Initialize,
            ),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .flatten();
        let fetched = extract_model_aliases(response.as_ref());
        Ok(normalize_model_names(fetched))
    }

    async fn update_mode(&self, _session_id: &str, mode: GoslingMode) -> Result<(), ProviderError> {
        // Mode is baked into the subprocess at spawn; claude-acp replaces
        // this provider (#7801).
        let mut guard = self.initial_mode.lock().await;
        let current = *guard.get_or_insert(mode);
        if current != mode {
            return Err(ProviderError::RequestFailed(format!(
                "Mode change not supported: session is {current}, requested {mode}",
            )));
        }
        Ok(())
    }

    fn permission_routing(&self) -> PermissionRouting {
        PermissionRouting::ActionRequired
    }

    async fn handle_permission_confirmation(
        &self,
        request_id: &str,
        confirmation: &PermissionConfirmation,
    ) -> bool {
        let mut pending = self.pending_confirmations.lock().await;
        let Some(tx) = pending.remove(request_id) else {
            return false;
        };
        if tx.send(confirmation.clone()).is_ok() {
            return true;
        }
        // The next stream still owes the CLI a denial for this abandoned request.
        let (cancel_guard, _) = oneshot::channel();
        pending.insert(request_id.to_owned(), cancel_guard);
        false
    }

    async fn stream(
        &self,
        model_config: &ModelConfig,
        system: &str,
        messages: &[Message],
        tools: &[Tool],
    ) -> Result<MessageStream, ProviderError> {
        super::cli_common::reject_hosted_tools("Claude Code", tools)?;
        let session_id = crate::session_context::current_session_id().unwrap_or_default();
        if super::cli_common::is_session_description_request(system) {
            let (message, usage) = super::cli_common::generate_simple_session_description(
                &model_config.model_name,
                messages,
            )?;
            return Ok(stream_from_single_message(message, usage));
        }

        let filtered_system = filter_extensions_from_system_prompt(system);
        let is_fresh_spawn = self.cli_process.get().is_none();
        let process_arc = Arc::clone(
            self.get_or_init_process(model_config, &filtered_system)
                .await?,
        );

        // Prepare the payload outside the lock — these don't need the process.
        let blocks = if is_fresh_spawn {
            self.bootstrap_content_blocks(messages)
        } else {
            self.last_user_content_blocks(messages)
        };
        let ndjson_line = build_stream_json_input(&blocks, &session_id);
        let model_name = model_config.model_name.clone();
        let pending_confirmations = Arc::clone(&self.pending_confirmations);
        let permission_manager = Arc::clone(&self.permission_manager);
        let provider_name = self.name.clone();
        let policy = PermissionPolicy {
            mode: self
                .initial_mode
                .lock()
                .await
                .unwrap_or_else(|| Config::global().effective_gosling_mode()),
            provider_name: provider_name.clone(),
            permission_manager: Arc::clone(&permission_manager),
        };
        let turn_message = Arc::new(std::sync::Mutex::new(TurnMessage::new()));
        let (forward_tx, mut forwarded) = mpsc::unbounded_channel();
        *self.live_turn.lock().unwrap() = Some(LiveTurn {
            session_id: session_id.clone(),
            input: forward_tx,
            message: Arc::clone(&turn_message),
        });

        Ok(Box::pin(try_stream! {
            // Single lock acquisition covers write-to-stdin and read-from-stdout,
            // eliminating the race window between the two.
            let mut process = process_arc.lock_owned().await;

            // Clean up pending permissions from a cancelled stream
            {
                let mut pending = pending_confirmations.lock().await;
                for (req_id, tx) in pending.drain() {
                    drop(tx);
                    let resp = ControlResponse::success(
                        req_id,
                        PermissionResponse::Deny { message: "Stream cancelled".to_string() },
                    );
                    let mut s = serde_json::to_string(&resp).map_err(|e| {
                        ProviderError::RequestFailed(format!("Failed to serialize cleanup deny response: {e}"))
                    })?;
                    s.push('\n');
                    let _ = process.stdin.write_all(s.as_bytes()).await;
                }
            }

            process.drain_pending_response(&policy).await;
            process.send_set_model(&model_name).await?;

            // Background tasks outlived the previous stream, so turns they have
            // started since may already be waiting; read those before the prompt.
            let mut unsent_prompt = Some(ndjson_line);
            if process.background_tasks.is_empty() {
                let prompt = unsent_prompt.take().expect("prompt not sent yet");
                process.write_line(&prompt).await.map_err(|e| {
                    ProviderError::RequestFailed(format!("Failed to write to stdin: {e}"))
                })?;
                process.needs_drain = true;
                process.idle = false;
            }

            let mut unechoed: HashSet<String> = HashSet::new();
            let mut accumulated_usage = Usage::default();
            let mut stream_error: Option<ProviderError> = None;
            let mut separate_next_text = false;

            loop {
                let input = if unsent_prompt.is_some() {
                    match tokio::time::timeout(CATCH_UP_QUIET, process.next_line()).await {
                        Ok(read) => StreamInput::Line(read),
                        Err(_) => {
                            let prompt = unsent_prompt.take().expect("prompt not sent yet");
                            process.write_line(&prompt).await.map_err(|e| {
                                ProviderError::RequestFailed(format!("Failed to write to stdin: {e}"))
                            })?;
                            process.needs_drain = true;
                            process.idle = false;
                            continue;
                        }
                    }
                } else {
                    let waiting_on_background = process.idle
                        && !process.background_tasks.is_empty()
                        && unechoed.is_empty();
                    tokio::select! {
                        biased;
                        Some(message) = forwarded.recv() => StreamInput::Forwarded(message),
                        read = process.next_line() => StreamInput::Line(read),
                        _ = tokio::time::sleep(BACKGROUND_TASK_QUIET_WAIT), if waiting_on_background => {
                            StreamInput::BackgroundWaitElapsed
                        }
                    }
                };

                let settled = match input {
                    StreamInput::Forwarded(message) => {
                        process.write_line(&message.line).await.map_err(|e| {
                            ProviderError::RequestFailed(format!("Failed to forward a mid-turn message: {e}"))
                        })?;
                        process.needs_drain = true;
                        unechoed.insert(message.uuid);
                        continue;
                    }
                    StreamInput::BackgroundWaitElapsed => true,
                    StreamInput::Line(Ok(None)) => {
                        process.needs_drain = false;
                        stream_error = Some(ProviderError::RequestFailed(
                            "Claude CLI process terminated unexpectedly".to_string(),
                        ));
                        break;
                    }
                    StreamInput::Line(Err(e)) => {
                        process.needs_drain = false;
                        stream_error = Some(ProviderError::RequestFailed(format!(
                            "Failed to read streaming output: {e}"
                        )));
                        break;
                    }
                    StreamInput::Line(Ok(Some(line))) => {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let Ok(parsed) = serde_json::from_str::<Value>(trimmed) else {
                            continue;
                        };
                        let cli_settled = process.observe(&parsed);

                        match parsed.get("type").and_then(|t| t.as_str()) {
                            Some("stream_event") => {
                                if let Some(event) = parsed.get("event") {
                                    match event.get("type").and_then(|t| t.as_str()) {
                                        Some("content_block_start") => {
                                            separate_next_text = event
                                                .pointer("/content_block/type")
                                                .and_then(Value::as_str)
                                                == Some("text");
                                        }
                                        Some("content_block_delta") => {
                                            if let Some(text) = event
                                                .get("delta")
                                                .filter(|d| {
                                                    d.get("type").and_then(|t| t.as_str())
                                                        == Some("text_delta")
                                                })
                                                .and_then(|d| d.get("text"))
                                                .and_then(|t| t.as_str())
                                            {
                                                if !text.is_empty() {
                                                    let (id, created, separate) = {
                                                        let mut message = turn_message.lock().unwrap();
                                                        let separate = std::mem::take(&mut separate_next_text)
                                                            && message.has_text;
                                                        message.has_text = true;
                                                        (message.id.clone(), message.created, separate)
                                                    };
                                                    let text = if separate {
                                                        format!("\n\n{text}")
                                                    } else {
                                                        text.to_string()
                                                    };
                                                    let mut partial_message = Message::new(
                                                        Role::Assistant,
                                                        created,
                                                        vec![MessageContent::text(text)],
                                                    );
                                                    partial_message.id = Some(id);
                                                    yield (Some(partial_message), None);
                                                }
                                            }
                                        }
                                        Some("message_start") => {
                                            if let Some(usage_info) = event
                                                .get("message")
                                                .and_then(|m| m.get("usage"))
                                            {
                                                let new = extract_usage_tokens(usage_info);
                                                if let Some(i) = new.input_tokens {
                                                    accumulated_usage.input_tokens = Some(i);
                                                    accumulated_usage.cache_read_input_tokens =
                                                        new.cache_read_input_tokens;
                                                    accumulated_usage.cache_write_input_tokens =
                                                        new.cache_write_input_tokens;
                                                }
                                            }
                                        }
                                        Some("message_delta") => {
                                            if let Some(usage_info) = event.get("usage") {
                                                let new = extract_usage_tokens(usage_info);
                                                if let Some(o) = new.output_tokens {
                                                    accumulated_usage.output_tokens = Some(o);
                                                }
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            Some("result") => {
                                if let Some(error) = terminal_result_error(&parsed) {
                                    stream_error = Some(error);
                                    break;
                                }
                                if let Some(usage_info) = parsed.get("usage") {
                                    let new = extract_usage_tokens(usage_info);
                                    let reports_own_cache = new.cache_read_input_tokens.is_some()
                                        || new.cache_write_input_tokens.is_some();
                                    let cache_read = new
                                        .cache_read_input_tokens
                                        .or(accumulated_usage.cache_read_input_tokens);
                                    let cache_write = new
                                        .cache_write_input_tokens
                                        .or(accumulated_usage.cache_write_input_tokens);
                                    // A result with raw input but no cache breakdown
                                    // inherits the streamed breakdown; fold it back in
                                    // so input stays inclusive of cache tokens.
                                    let output_tokens =
                                        new.output_tokens.or(accumulated_usage.output_tokens);
                                    accumulated_usage = if new.input_tokens.is_some()
                                        && !reports_own_cache
                                    {
                                        Usage::from_cache_exclusive_input(
                                            new.input_tokens,
                                            output_tokens,
                                            None,
                                            cache_read,
                                            cache_write,
                                        )
                                    } else {
                                        Usage::new(
                                            new.input_tokens.or(accumulated_usage.input_tokens),
                                            output_tokens,
                                            None,
                                        )
                                        .with_cache_tokens(cache_read, cache_write)
                                    };
                                }
                                let usage = std::mem::take(&mut accumulated_usage);
                                yield (None, Some(ProviderUsage::new(model_name.clone(), usage)));
                                *turn_message.lock().unwrap() = TurnMessage::new();
                            }
                            Some("error") => {
                                process.needs_drain = false;
                                stream_error = Some(error_from_event("Claude CLI", &parsed));
                                break;
                            }
                            Some("user") => {
                                if parsed.get("isReplay").and_then(Value::as_bool) == Some(true) {
                                    if let Some(uuid) = parsed.get("uuid").and_then(Value::as_str) {
                                        unechoed.remove(uuid);
                                    }
                                }
                            }
                            Some("control_request") => {
                                if let Ok(IncomingControlRequest {
                                    request_id,
                                    request: IncomingRequestBody::CanUseTool { tool_name, input, tool_use_id },
                                }) = serde_json::from_str::<IncomingControlRequest>(trimmed) {
                                    tracing::debug!(raw = %parsed, "can_use_tool control_request received");

                                    if tool_name == ASK_USER_QUESTION_TOOL {
                                        let questions = parse_ask_user_questions(&input);
                                        let pending = ActionRequiredManager::global()
                                            .open_pending(session_id.clone(), Some(crate::elicitation::ElicitationRequester::Provider(CLAUDE_CODE_PROVIDER_NAME.into())));
                                        // Registered so a cancelled stream's cleanup
                                        // above still sends the CLI a deny for this
                                        // request instead of leaving it blocked.
                                        let (cancel_guard, _) = oneshot::channel();
                                        pending_confirmations.lock().await.insert(request_id.clone(), cancel_guard);

                                        let elicitation = Message::assistant()
                                            .with_content(MessageContent::action_required_elicitation(
                                                pending.id().to_string(),
                                                ask_user_question_message(&questions),
                                                ask_user_question_schema(&questions),
                                            ))
                                            .user_only();
                                        yield (Some(elicitation), None);

                                        let outcome = ActionRequiredManager::global()
                                            .wait_for_pending(pending, ASK_USER_QUESTION_TIMEOUT)
                                            .await;
                                        pending_confirmations.lock().await.remove(&request_id);

                                        let perm_resp = ask_user_question_response(&questions, input, tool_use_id, outcome);
                                        let resp = ControlResponse::success(request_id, perm_resp);
                                        let mut resp_str = serde_json::to_string(&resp).map_err(|e| {
                                            ProviderError::RequestFailed(format!("Failed to serialize question response: {e}"))
                                        })?;
                                        resp_str.push('\n');
                                        process.stdin.write_all(resp_str.as_bytes()).await.map_err(|e| {
                                            ProviderError::RequestFailed(format!("Failed to write question response: {e}"))
                                        })?;
                                        continue;
                                    }

                                    if let Some(perm_resp) = policy.automatic(&tool_name, &input, &tool_use_id) {
                                        let resp = ControlResponse::success(request_id, perm_resp);
                                        let mut resp_str = serde_json::to_string(&resp).map_err(|e| {
                                            ProviderError::RequestFailed(format!("Failed to serialize automatic permission response: {e}"))
                                        })?;
                                        resp_str.push('\n');
                                        process.stdin.write_all(resp_str.as_bytes()).await.map_err(|e| {
                                            ProviderError::RequestFailed(format!("Failed to write automatic permission response: {e}"))
                                        })?;
                                        continue;
                                    }

                                    let (tx, rx) = oneshot::channel();
                                    pending_confirmations.lock().await.insert(request_id.clone(), tx);

                                    let action_msg = Message::assistant().with_action_required(
                                        request_id.clone(), tool_name.clone(), input.clone(), None, None, None,
                                    );
                                    yield (Some(action_msg), None);

                                    let confirmation = rx.await.unwrap_or(PermissionConfirmation {
                                        principal_type: PrincipalType::Tool,
                                        permission: Permission::Cancel,
                                    });
                                    pending_confirmations.lock().await.remove(&request_id);

                                    let persistent_level = match confirmation.permission {
                                        Permission::AlwaysAllow => Some(PermissionLevel::AlwaysAllow),
                                        Permission::AlwaysDeny => Some(PermissionLevel::NeverAllow),
                                        _ => None,
                                    };
                                    if let Some(level) = persistent_level {
                                        if let Err(error) = permission_manager.update_acp_provider_permission(&provider_name, &tool_name, level) {
                                            let message = format!("Could not save Claude Code tool permission; the tool was not approved: {error}");
                                            let response = ControlResponse::success(request_id.clone(), PermissionResponse::Deny { message: message.clone() });
                                            let mut line = serde_json::to_string(&response).map_err(|error| ProviderError::RequestFailed(error.to_string()))?;
                                            line.push('\n');
                                            process.stdin.write_all(line.as_bytes()).await.map_err(|error| ProviderError::RequestFailed(error.to_string()))?;
                                            Err::<(), _>(ProviderError::RequestFailed(message))?;
                                        }
                                    }

                                    let perm_resp = match confirmation.permission {
                                        Permission::AlwaysAllow | Permission::AllowOnce => {
                                            PermissionResponse::Allow {
                                                updated_input: input,
                                                tool_use_id,
                                            }
                                        }
                                        _ => PermissionResponse::Deny {
                                            message: "User denied the tool call".to_string(),
                                        },
                                    };
                                    let resp = ControlResponse::success(request_id, perm_resp);
                                    let mut resp_str = serde_json::to_string(&resp).map_err(|e| {
                                        ProviderError::RequestFailed(format!("Failed to serialize permission response: {e}"))
                                    })?;
                                    tracing::debug!(json = %resp_str, "can_use_tool control_response sent");
                                    resp_str.push('\n');
                                    process.stdin.write_all(resp_str.as_bytes()).await.map_err(|e| {
                                        ProviderError::RequestFailed(format!("Failed to write permission response: {e}"))
                                    })?;
                                }
                            }
                            Some("system")
                                if process.log_model_update
                                    && parsed.get("subtype").and_then(Value::as_str) == Some("init") =>
                            {
                                if let Some(resolved) = parsed.get("model").and_then(|m| m.as_str()) {
                                    tracing::debug!(
                                        from = %process.current_model,
                                        to = %resolved,
                                        "set_model resolved"
                                    );
                                }
                                process.log_model_update = false;
                            }
                            _ => {}
                        }

                        cli_settled
                            && unsent_prompt.is_none()
                            && process.background_tasks.is_empty()
                            && unechoed.is_empty()
                    }
                };

                if settled {
                    // Once closed, `deliver_mid_turn_message` reports failure and
                    // the agent sends the message as the next request instead;
                    // one that got in first is still answered in this stream.
                    forwarded.close();
                    let mut late = false;
                    while let Ok(message) = forwarded.try_recv() {
                        process.write_line(&message.line).await.map_err(|e| {
                            ProviderError::RequestFailed(format!("Failed to forward a mid-turn message: {e}"))
                        })?;
                        process.needs_drain = true;
                        unechoed.insert(message.uuid);
                        late = true;
                    }
                    if !late {
                        break;
                    }
                }
            }

            if let Some(err) = stream_error {
                Err(err)?;
            }
        }))
    }

    fn accepts_mid_turn_messages(&self) -> bool {
        true
    }

    async fn deliver_mid_turn_message(&self, message: &Message) -> bool {
        let blocks = self.last_user_content_blocks(std::slice::from_ref(message));
        if blocks.is_empty() {
            return false;
        }
        let live_turn = self.live_turn.lock().unwrap();
        let Some(turn) = live_turn.as_ref() else {
            return false;
        };
        let uuid = uuid::Uuid::new_v4().to_string();
        let line = build_forwarded_input(&blocks, &turn.session_id, &uuid);
        if turn.input.send(ForwardedMessage { uuid, line }).is_err() {
            return false;
        }
        *turn.message.lock().unwrap() = TurnMessage::new();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::extension::Envs;
    use chrono::Utc;
    use gosling_test_support::session::TEST_SESSION_ID;
    use serde_json::json;
    use std::collections::HashMap;
    use std::fs;
    use tempfile::tempdir;
    use test_case::test_case;

    #[test_case(
        GoslingMode::Auto,
        true,
        vec!["--permission-prompt-tool", "stdio"];
        "auto_routes_permission_protocol_for_denial"
    )]
    #[test_case(
        GoslingMode::SmartApprove,
        true,
        vec!["--permission-prompt-tool", "stdio"];
        "smart_approve_uses_permission_protocol"
    )]
    #[test_case(
        GoslingMode::Approve,
        true,
        vec!["--permission-prompt-tool", "stdio"];
        "approve_uses_permission_protocol"
    )]
    #[test_case(
        GoslingMode::Chat,
        true,
        vec!["--permission-mode", "plan", "--permission-prompt-tool", "stdio"];
        "chat_uses_plan_mode_and_keeps_questions_reachable"
    )]
    fn permission_flags_follow_session_mode(
        mode: GoslingMode,
        expected_control_protocol: bool,
        expected_args: Vec<&str>,
    ) {
        let mut command = Command::new("claude");

        let control_protocol = ClaudeCodeProvider::apply_permission_flags(&mut command, mode);
        let args = command
            .as_std()
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>();

        assert_eq!(control_protocol, expected_control_protocol);
        assert_eq!(args, expected_args);
    }

    #[test_case(
        json!({"input_tokens": 100, "output_tokens": 50}),
        Some(100), Some(50)
        ; "both_tokens"
    )]
    #[test_case(json!({"input_tokens": 100}), Some(100), None ; "input_only")]
    #[test_case(json!({}), None, None ; "empty_usage")]
    fn test_extract_usage_tokens(
        usage_json: Value,
        expected_input: Option<i32>,
        expected_output: Option<i32>,
    ) {
        let usage = extract_usage_tokens(&usage_json);
        assert_eq!(usage.input_tokens, expected_input);
        assert_eq!(usage.output_tokens, expected_output);
    }

    #[tokio::test]
    async fn test_result_without_cache_fields_keeps_streamed_cache_coherent() {
        use futures::StreamExt;

        let (_provider, mut stream, _stdin_reader) = stream_with_canned_stdout(&[
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"req_0"}}"#,
            r#"{"type":"stream_event","event":{"type":"message_start","message":{"usage":{"input_tokens":7,"cache_read_input_tokens":5000,"cache_creation_input_tokens":1000,"output_tokens":0}}}}"#,
            r#"{"type":"result","result":"Done","usage":{"input_tokens":10,"output_tokens":50}}"#,
        ])
        .await;

        let mut final_usage = None;
        while let Some(item) = stream.next().await {
            if let Ok((_, Some(usage))) = item {
                final_usage = Some(usage);
            }
        }

        let usage = final_usage.expect("stream should yield usage").usage;
        assert_eq!(usage.cache_read_input_tokens, Some(5000));
        assert_eq!(usage.cache_write_input_tokens, Some(1000));
        assert_eq!(usage.input_tokens, Some(6010)); // 10 + 5000 + 1000
        assert_eq!(usage.output_tokens, Some(50));
    }

    #[tokio::test]
    async fn terminal_error_result_is_not_reported_as_a_successful_empty_turn() {
        use futures::StreamExt;

        let (_provider, mut stream, _stdin_reader) = stream_with_canned_stdout(&[
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"req_0"}}"#,
            r#"{"type":"result","subtype":"error_during_execution","is_error":true,"result":"API Error: 400 installed CLI does not support this model","usage":{"input_tokens":0,"output_tokens":0}}"#,
        ])
        .await;

        let error = stream
            .next()
            .await
            .expect("terminal result should finish the stream")
            .expect_err("an explicit error result must not become successful usage");
        assert!(matches!(error, ProviderError::RequestFailed(_)));
        assert!(error
            .to_string()
            .contains("installed CLI does not support this model"));
        assert!(stream.next().await.is_none());
    }

    #[test]
    fn terminal_error_result_preserves_context_length_classification() {
        let error = terminal_result_error(&json!({
            "type": "result",
            "subtype": "error_during_execution",
            "result": "context window exceeded"
        }))
        .expect("error subtype should be terminal");

        assert!(matches!(error, ProviderError::ContextLengthExceeded(_)));
        assert!(terminal_result_error(&json!({
            "type": "result",
            "subtype": "success",
            "is_error": false,
            "result": "Done"
        }))
        .is_none());
    }

    #[test_case(
        r#"{"type":"error","error":"context window exceeded"}"#,
        true
        ; "context_exceeded"
    )]
    #[test_case(
        r#"{"type":"error","error":"Model not supported"}"#,
        false
        ; "generic_error_from_event"
    )]
    #[test_case(r#"{"type":"error"}"#, false ; "missing_error_field")]
    fn test_error_from_event(line: &str, is_context_exceeded: bool) {
        let parsed: Value = serde_json::from_str(line).unwrap();
        let err = error_from_event("Claude CLI", &parsed);
        if is_context_exceeded {
            assert!(matches!(err, ProviderError::ContextLengthExceeded(_)));
        } else {
            assert!(matches!(err, ProviderError::RequestFailed(_)));
        }
    }

    /// (role, text, optional (image_data, mime_type))
    type MsgSpec<'a> = (&'a str, &'a str, Option<(&'a str, &'a str)>);

    fn build_messages(specs: &[MsgSpec]) -> Vec<Message> {
        specs
            .iter()
            .map(|(role, text, image)| {
                let role = if *role == "user" {
                    Role::User
                } else {
                    Role::Assistant
                };
                let mut msg = Message::new(role, 0, vec![]);
                if !text.is_empty() {
                    msg = Message::new(msg.role.clone(), 0, vec![MessageContent::text(*text)]);
                }
                if let Some((data, mime)) = image {
                    msg.content.push(MessageContent::image(*data, *mime));
                }
                msg
            })
            .collect()
    }

    #[test_case(
        build_messages(&[]),
        &[]
        ; "empty"
    )]
    #[test_case(
        build_messages(&[("user", "Hello", None)]),
        &[json!({"type":"text","text":"Human: Hello"})]
        ; "single_user"
    )]
    #[test_case(
        build_messages(&[("user", "Hello", None), ("assistant", "Hi there!", None)]),
        &[json!({"type":"text","text":"Human: Hello"})]
        ; "picks_last_user_ignores_assistant"
    )]
    #[test_case(
        build_messages(&[("user", "First", None), ("assistant", "Reply", None), ("user", "Second", None)]),
        &[json!({"type":"text","text":"Human: Second"})]
        ; "multi_turn_picks_last_user"
    )]
    #[test_case(
        build_messages(&[("user", "Describe this", Some(("base64data", "image/png")))]),
        &[json!({"type":"text","text":"Human: Describe this"}),
          json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":"base64data"}})]
        ; "user_with_image"
    )]
    #[test_case(
        build_messages(&[("user", "", Some(("iVBORw0KGgo", "image/png")))]),
        &[json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":"iVBORw0KGgo"}})]
        ; "image_only"
    )]
    #[test_case(
        vec![Message::new(Role::Assistant, 0, vec![
            MessageContent::tool_request("call_123", Ok(rmcp::model::CallToolRequestParams::new("developer__shell").with_arguments(serde_json::from_value(json!({"cmd": "ls"})).unwrap())))
        ])],
        &[json!({"type":"text","text":"Assistant: [tool_use: developer__shell id=call_123]"})]
        ; "tool_request_no_user_fallback"
    )]
    #[test_case(
        vec![Message::new(Role::User, 0, vec![
            MessageContent::tool_response("call_123", Ok(rmcp::model::CallToolResult::success(vec![rmcp::model::Content::text("file1.txt\nfile2.txt")])))
        ])],
        &[json!({"type":"text","text":"Human: [tool_result id=call_123] file1.txt\nfile2.txt"})]
        ; "tool_response"
    )]
    #[test_case(
        vec![Message::new(Role::User, 0, vec![MessageContent::text("hidden input")]).user_only()],
        &[json!({"type":"text","text":"Human: hidden input"})]
        ; "user_only_message_not_dropped"
    )]
    fn test_last_user_content_blocks(messages: Vec<Message>, expected: &[Value]) {
        let provider = make_provider();
        let blocks = provider.last_user_content_blocks(&messages);
        assert_eq!(blocks, expected);
    }

    #[test_case(
        &[json!({"type":"text","text":"Hello"})],
        json!({"type":"user","session_id":TEST_SESSION_ID,"message":{"role":"user","content":[{"type":"text","text":"Hello"}]}})
        ; "text_block"
    )]
    #[test_case(
        &[json!({"type":"text","text":"Look"}), json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":"abc"}})],
        json!({"type":"user","session_id":TEST_SESSION_ID,"message":{"role":"user","content":[{"type":"text","text":"Look"},{"type":"image","source":{"type":"base64","media_type":"image/png","data":"abc"}}]}})
        ; "text_and_image_blocks"
    )]
    fn test_build_stream_json_input(blocks: &[Value], expected: Value) {
        let line = build_stream_json_input(blocks, TEST_SESSION_ID);
        let parsed: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(parsed, expected);
    }

    #[test_case(
        Some(json!({"models":[{"value":"default","displayName":"Default"},{"value":"sonnet","displayName":"Sonnet"},{"value":"haiku","displayName":"Haiku"}]})),
        vec!["default".into(), "sonnet".into(), "haiku".into()]
        ; "success"
    )]
    #[test_case(
        Some(json!({"models":[{"value":"default","displayName":"Default"},{"value":null,"displayName":"Bad"}]})),
        vec!["default".into()]
        ; "filters_null_values"
    )]
    #[test_case(
        None,
        vec![]
        ; "none_input"
    )]
    #[test_case(
        Some(json!({"other":"data"})),
        vec![]
        ; "no_models_key"
    )]
    fn test_extract_model_aliases(response: Option<Value>, expected: Vec<String>) {
        assert_eq!(extract_model_aliases(response.as_ref()), expected);
    }

    /// Values captured from a live `claude` 2.1.259 initialize response.
    #[test]
    fn test_normalize_model_names_uses_current_claude_models() {
        let models = normalize_model_names(vec![
            "default".to_string(),
            "opus[1m]".to_string(),
            "claude-fable-5-1[1m]".to_string(),
            "sonnet".to_string(),
            "claude-haiku-4-5-20251001".to_string(),
            "claude-opus-4-8".to_string(),
        ]);

        assert_eq!(
            models,
            vec![
                "claude-opus-5",
                "claude-sonnet-5",
                "claude-fable-5-1",
                "claude-haiku-4-5",
            ]
        );
    }

    /// A CLI too old to serve Fable 5.1 advertises the 5 generation instead, and
    /// must be offered that name — passing it `claude-fable-5-1` returns a terminal
    /// model error. Values captured from `claude` 2.1.228.
    #[test]
    fn test_normalize_model_names_keeps_older_fable_on_older_cli() {
        let models = normalize_model_names(vec![
            "default".to_string(),
            "opus[1m]".to_string(),
            "claude-fable-5[1m]".to_string(),
            "sonnet".to_string(),
            "haiku".to_string(),
        ]);

        assert_eq!(
            models,
            vec![
                "claude-opus-5",
                "claude-sonnet-5",
                "claude-fable-5",
                "claude-haiku-4-5",
            ]
        );
    }

    #[test_case(
        json!({"models": [
            {"value": "default", "resolvedModel": "claude-opus-5-5[1m]"},
            {"value": "sonnet", "resolvedModel": "claude-sonnet-5-5"},
            {"value": "claude-fable-5-1[1m]", "resolvedModel": "claude-fable-5-1"},
            {"value": "haiku", "resolvedModel": "claude-haiku-4-5-20251001"},
            {"value": "claude-sonnet-5", "resolvedModel": "claude-sonnet-5"},
            {"value": "claude-opus-5", "resolvedModel": "claude-opus-5"},
            {"value": "claude-opus-4-8", "resolvedModel": "claude-opus-4-8"}
        ]}),
        vec![
            "claude-opus-5-5", "claude-opus-5", "claude-sonnet-5-5", "claude-sonnet-5",
            "claude-fable-5-1", "claude-haiku-4-5"
        ]
        ; "cli_2_1_284_resolves_sonnet_to_5_5"
    )]
    #[test_case(
        json!({"models": [
            {"value": "opus", "resolvedModel": "claude-opus-5-6"},
            {"value": "sonnet", "resolvedModel": "claude-sonnet-5-6"},
            {"value": "fable", "resolvedModel": "claude-fable-5-2"},
            {"value": "haiku", "resolvedModel": "claude-haiku-5-5"}
        ]}),
        vec!["claude-opus-5-6", "claude-sonnet-5-6", "claude-fable-5-2", "claude-haiku-5-5"]
        ; "current_generation_is_listed"
    )]
    #[test_case(
        json!({"models": [
            {"value": "default", "resolvedModel": "claude-opus-5-5[1m]"},
            {"value": "opus[1m]", "resolvedModel": "claude-opus-5-5[1m]"},
            {"value": "claude-fable-5-1[1m]", "resolvedModel": "claude-fable-5-1"},
            {"value": "sonnet", "resolvedModel": "claude-sonnet-5"},
            {"value": "haiku", "resolvedModel": "claude-haiku-4-5-20251001"}
        ]}),
        vec!["claude-opus-5-5", "claude-sonnet-5", "claude-fable-5-1", "claude-haiku-4-5"]
        ; "cli_2_1_282_resolves_opus_to_5_5"
    )]
    #[test_case(
        json!({"models": [
            {"value": "default", "resolvedModel": "claude-opus-5[1m]"},
            {"value": "opus[1m]", "resolvedModel": "claude-opus-5[1m]"},
            {"value": "claude-fable-5-1[1m]", "resolvedModel": "claude-fable-5-1"},
            {"value": "sonnet", "resolvedModel": "claude-sonnet-5"},
            {"value": "haiku", "resolvedModel": "claude-haiku-4-5-20251001"}
        ]}),
        vec!["claude-opus-5", "claude-sonnet-5", "claude-fable-5-1", "claude-haiku-4-5"]
        ; "cli_2_1_259_resolves_opus_to_5"
    )]
    #[test_case(
        json!({"models": [{"value": "opus[1m]"}, {"value": "sonnet"}]}),
        vec!["claude-opus-5", "claude-sonnet-5"]
        ; "aliases_without_resolved_models_still_map"
    )]
    fn test_listed_models_follow_what_the_cli_resolves(response: Value, expected: Vec<&str>) {
        assert_eq!(
            normalize_model_names(extract_model_aliases(Some(&response))),
            expected
        );
    }

    #[test]
    fn test_normalize_model_names_filters_unavailable_models() {
        let models = normalize_model_names(vec![
            "sonnet".to_string(),
            "haiku".to_string(),
            "claude-opus-4-8".to_string(),
        ]);

        assert_eq!(models, vec!["claude-sonnet-5", "claude-haiku-4-5"]);
    }

    #[test]
    fn test_normalize_model_names_falls_back_when_discovery_is_empty() {
        assert_eq!(normalize_model_names(Vec::new()), CLAUDE_CODE_KNOWN_MODELS);
    }

    #[test_case(
        vec![],
        None
        ; "empty_extensions_returns_none"
    )]
    #[test_case(
        vec![ExtensionConfig::Sse {
            name: "legacy".into(),
            description: String::new(),
            uri: Some("http://localhost/sse".into()),
        }],
        None
        ; "sse_only_returns_none"
    )]
    #[test_case(
        vec![ExtensionConfig::Stdio {
            name: "lookup".into(),
            description: String::new(),
            cmd: "node".into(),
            args: vec!["server.js".into()],
            envs: Envs::new([("API_KEY".into(), "secret".into())].into()),
            env_keys: vec![],
            timeout: None,
            cwd: None,
            bundled: Some(false),
            available_tools: vec![],
        }],
        Some(json!({ "mcpServers": {
            "lookup": {
                "type": "stdio",
                "command": "node",
                "args": ["server.js"],
                "env": { "API_KEY": "secret" }
            }
        }}))
        ; "stdio_converts_to_mcp_config_json"
    )]
    #[test_case(
        vec![ExtensionConfig::StreamableHttp {
            name: "lookup".into(),
            description: String::new(),
            uri: "http://localhost/mcp".into(),
            envs: Envs::default(),
            env_keys: vec![],
            headers: HashMap::from([("Authorization".into(), "Bearer token".into())]),
            timeout: None,
            socket: None,
            client_id: None,
            client_secret_key: None,
            scopes: vec![],
            bundled: Some(false),
            available_tools: vec![],
        }],
        Some(json!({ "mcpServers": {
            "lookup": {
                "type": "http",
                "url": "http://localhost/mcp",
                "headers": { "Authorization": "Bearer token" }
            }
        }}))
        ; "streamable_http_converts_to_mcp_config_json"
    )]
    #[test_case(
        vec![ExtensionConfig::StreamableHttp {
            name: "mcp_kiwi_com".into(),
            description: String::new(),
            uri: "https://mcp.kiwi.com".into(),
            envs: Envs::default(),
            env_keys: vec![],
            headers: HashMap::new(),
            timeout: None,
            socket: None,
            client_id: None,
            client_secret_key: None,
            scopes: vec![],
            bundled: None,
            available_tools: vec![],
        }],
        Some(json!({ "mcpServers": {
            "mcp_kiwi_com": {
                "type": "http",
                "url": "https://mcp.kiwi.com"
            }
        }}))
        ; "resolved_name_used_as_key"
    )]
    fn test_claude_mcp_config_json(extensions: Vec<ExtensionConfig>, expected: Option<Value>) {
        let result = claude_mcp_config_json(&extensions)
            .map(|json| serde_json::from_str::<Value>(&json).unwrap());
        assert_eq!(result, expected);
    }

    #[test]
    fn test_write_mcp_config_file() {
        let state_dir = tempdir().unwrap();
        let json = r#"{"mcpServers":{}}"#;

        let tmp = write_mcp_config_file(state_dir.path(), json).unwrap();

        assert_eq!(fs::read_to_string(tmp.path()).unwrap(), json);

        let norm_path = tmp.path().to_string_lossy().replace('\\', "/");
        let expected_prefix = format!("claude-code/mcp-config-{}_", Utc::now().format("%Y%m%d"));
        assert!(norm_path.contains(&expected_prefix));
        assert!(norm_path.ends_with(".json"));
    }

    #[test]
    fn stale_mcp_config_files_are_removed_and_fresh_ones_kept() {
        let state_dir = tempdir().unwrap();
        let dir = state_dir.path().join("claude-code");
        fs::create_dir_all(&dir).unwrap();
        let stale = dir.join("mcp-config-20260717_old.json");
        let fresh = dir.join("mcp-config-20260906_new.json");
        let unrelated = dir.join("notes.txt");
        for path in [&stale, &fresh, &unrelated] {
            fs::write(path, "{}").unwrap();
        }
        let two_days_ago =
            std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 24 * 60 * 60);
        for path in [&stale, &unrelated] {
            fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(two_days_ago)
                .unwrap();
        }

        let tmp = write_mcp_config_file(state_dir.path(), "{}").unwrap();

        assert!(!stale.exists(), "a day-old config file is swept");
        assert!(
            fresh.exists(),
            "a recent config file may belong to a live child"
        );
        assert!(unrelated.exists(), "only config files are touched");
        assert!(tmp.path().exists());
    }

    #[test]
    fn test_write_mcp_config_file_invalid_state_dir() {
        assert!(write_mcp_config_file(Path::new("/dev/null"), "{}").is_err());
    }

    fn make_provider() -> ClaudeCodeProvider {
        ClaudeCodeProvider {
            command: PathBuf::from("claude"),
            name: "claude-code".to_string(),
            working_dir: PathBuf::from("/tmp/claude-project"),
            mcp_config_file: None,
            cli_process: tokio::sync::OnceCell::new(),
            pending_confirmations: Arc::new(tokio::sync::Mutex::new(HashMap::new())),
            initial_mode: tokio::sync::Mutex::new(None),
            permission_manager: Arc::new(PermissionManager::new(tempdir().unwrap().keep())),
            background_tasks: false,
            live_turn: std::sync::Mutex::new(None),
        }
    }

    #[test]
    fn command_uses_session_working_directory() {
        assert_eq!(
            make_provider()
                .build_stream_json_command()
                .as_std()
                .get_current_dir(),
            Some(PathBuf::from("/tmp/claude-project").as_path())
        );
    }

    #[test]
    fn bootstrap_content_blocks_replays_prior_history_when_present() {
        let provider = make_provider();
        let messages = vec![
            Message::user().with_text("turn1 request"),
            Message::assistant().with_text("turn1 response"),
            Message::user().with_text("turn2 request"),
        ];

        let blocks = provider.bootstrap_content_blocks(&messages);

        let replay_text = blocks[0]["text"].as_str().expect("first block is text");
        assert!(replay_text.contains("reconnected to this session after a restart"));
        assert!(replay_text.contains("turn1 request"));
        assert!(replay_text.contains("turn1 response"));
        assert!(!replay_text.contains("turn2 request"));

        // Everything after the replay block is exactly the normal latest-turn payload.
        assert_eq!(
            &blocks[1..],
            provider.last_user_content_blocks(&messages).as_slice()
        );
    }

    #[test]
    fn bootstrap_content_blocks_skips_replay_with_no_prior_history() {
        let provider = make_provider();
        let messages = vec![Message::user().with_text("only turn")];

        let blocks = provider.bootstrap_content_blocks(&messages);

        assert_eq!(blocks, provider.last_user_content_blocks(&messages));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn model_probe_ignores_stderr_flood_and_does_not_wait_for_exit() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir().unwrap();
        let script = dir.path().join("claude");
        fs::write(&script, r#"#!/bin/sh
head -c 131072 /dev/zero >&2
read request
echo '{"response":{"subtype":"success","request_id":"model_list","response":{"models":[{"value":"sonnet"}]}}}'
sleep 30
"#).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let mut provider = make_provider();
        provider.command = script;
        provider.working_dir = dir.path().to_owned();
        let models =
            tokio::time::timeout(Duration::from_secs(5), provider.fetch_supported_models())
                .await
                .unwrap()
                .unwrap();
        assert_eq!(models, ["claude-sonnet-5"]);
    }

    #[tokio::test]
    async fn claude_line_budget_includes_buffered_bytes() {
        let mut buffer = vec![b'x'; MAX_JSON_RESPONSE_BYTES - 2];
        let error = read_cli_line(&mut &b"abcd\n"[..], &mut buffer)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(buffer.len(), MAX_JSON_RESPONSE_BYTES + 1);
    }

    fn make_test_process(canned_stdout: &str) -> (CliProcess, tokio::io::DuplexStream) {
        test_process(Box::new(std::io::Cursor::new(
            canned_stdout.as_bytes().to_vec(),
        )))
    }

    fn test_process(
        stdout: Box<dyn tokio::io::AsyncRead + Unpin + Send>,
    ) -> (CliProcess, tokio::io::DuplexStream) {
        let (child, process_group) =
            spawn_cli(tokio::process::Command::new("true")).expect("failed to spawn true");
        // Nothing reads the test stdin until the stream finishes, so the
        // buffer must hold every control response a test writes.
        let (stdin_writer, stdin_reader) = tokio::io::duplex(64 * 1024);
        let process = CliProcess {
            child,
            _process_group: process_group,
            stdin: Box::new(stdin_writer),
            reader: BufReader::new(stdout),
            line_buf: Vec::new(),
            stderr_handle: tokio::spawn(async { String::new() }),
            current_model: String::new(),
            log_model_update: false,
            next_request_id: 0,
            needs_drain: false,
            background_tasks: HashSet::new(),
            reports_session_state: false,
            idle: true,
        };
        (process, stdin_reader)
    }

    async fn stream_with_canned_stdout(
        canned_lines: &[&str],
    ) -> (ClaudeCodeProvider, MessageStream, tokio::io::DuplexStream) {
        stream_with_canned_stdout_in_mode(canned_lines, GoslingMode::Approve).await
    }

    async fn stream_with_canned_stdout_in_mode(
        canned_lines: &[&str],
        mode: GoslingMode,
    ) -> (ClaudeCodeProvider, MessageStream, tokio::io::DuplexStream) {
        stream_with_provider(canned_lines, mode, make_provider()).await
    }

    async fn stream_with_provider(
        canned_lines: &[&str],
        mode: GoslingMode,
        provider: ClaudeCodeProvider,
    ) -> (ClaudeCodeProvider, MessageStream, tokio::io::DuplexStream) {
        let canned_stdout = canned_lines.join("\n");
        let (process, stdin_reader) = make_test_process(&canned_stdout);
        *provider.initial_mode.lock().await = Some(mode);
        let process_arc = Arc::new(tokio::sync::Mutex::new(process));
        provider.cli_process.set(process_arc).unwrap();

        let messages = vec![Message::user().with_text("test")];
        let model = ModelConfig::new(CLAUDE_CODE_DEFAULT_MODEL)
            .with_canonical_limits(CLAUDE_CODE_PROVIDER_NAME);
        let stream = provider.stream(&model, "", &messages, &[]).await.unwrap();
        (provider, stream, stdin_reader)
    }

    #[tokio::test]
    async fn auto_mode_allows_provider_native_tools_without_prompting() {
        use futures::StreamExt;

        let (provider, mut stream, stdin_reader) = stream_with_canned_stdout_in_mode(
            &[
                r#"{"type":"control_response","response":{"subtype":"success","request_id":"req_0"}}"#,
                r#"{"type":"control_request","request_id":"perm_1","request":{"subtype":"can_use_tool","tool_name":"WebSearch","input":{"query":"rust"},"tool_use_id":"tu_1"}}"#,
                r#"{"type":"result","result":"Done","usage":{"input_tokens":10,"output_tokens":5}}"#,
            ],
            GoslingMode::Auto,
        )
        .await;

        while let Some(item) = stream.next().await {
            item.unwrap();
        }
        drop(stream);

        assert!(provider.pending_confirmations.lock().await.is_empty());
        let stdin_str = capture_stdin(&provider, stdin_reader).await;
        assert_eq!(
            extract_permission_response(&stdin_str, "perm_1"),
            json!({"behavior":"allow","updatedInput":{"query":"rust"},"toolUseID":"tu_1"})
        );
    }

    #[test_case(Permission::AlwaysAllow, false; "persistent grant")]
    #[test_case(Permission::AllowOnce, true; "one time grant")]
    #[tokio::test]
    async fn native_permission_reuse_matches_the_selected_lifetime(
        permission: Permission,
        prompts_again: bool,
    ) {
        use futures::StreamExt;
        let lines = [
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"req_0"}}"#,
            r#"{"type":"control_request","request_id":"first","request":{"subtype":"can_use_tool","tool_name":"Write","input":{},"tool_use_id":"first-use"}}"#,
            r#"{"type":"control_request","request_id":"second","request":{"subtype":"can_use_tool","tool_name":"Write","input":{},"tool_use_id":"second-use"}}"#,
            r#"{"type":"result","result":"Done","usage":{"input_tokens":10,"output_tokens":5}}"#,
        ];
        let (provider, mut stream, stdin) = stream_with_canned_stdout(&lines).await;
        let mut prompts = Vec::new();
        while let Some(item) = stream.next().await {
            if let Some(message) = item.unwrap().0 {
                for content in message.content {
                    if let MessageContent::ActionRequired(action) = content {
                        if let crate::conversation::message::ActionRequiredData::ToolConfirmation { id, .. } = action.data {
                            prompts.push(id.clone());
                            assert!(provider.handle_permission_confirmation(&id, &PermissionConfirmation {
                                principal_type: PrincipalType::Tool, permission: permission.clone(),
                            }).await);
                        }
                    }
                }
            }
        }
        assert_eq!(
            prompts,
            if prompts_again {
                vec!["first", "second"]
            } else {
                vec!["first"]
            }
        );
        drop(stream);
        let captured = capture_stdin(&provider, stdin).await;
        assert_eq!(
            extract_permission_response(&captured, "second")["behavior"],
            "allow"
        );

        let mut recreated = make_provider();
        recreated.permission_manager = Arc::new(PermissionManager::new(
            provider
                .permission_manager
                .get_config_path()
                .parent()
                .unwrap()
                .into(),
        ));
        let (recreated, mut stream, stdin) =
            stream_with_provider(&lines, GoslingMode::Approve, recreated).await;
        let mut prompt_count = 0;
        while let Some(item) = stream.next().await {
            if let Some(message) = item.unwrap().0 {
                for content in message.content {
                    if let MessageContent::ActionRequired(action) = content {
                        if let crate::conversation::message::ActionRequiredData::ToolConfirmation { id, .. } = action.data {
                            prompt_count += 1;
                            recreated.handle_permission_confirmation(&id, &PermissionConfirmation {
                                principal_type: PrincipalType::Tool, permission: Permission::AllowOnce,
                            }).await;
                        }
                    }
                }
            }
        }
        assert_eq!(prompt_count, if prompts_again { 2 } else { 0 });
        drop(stream);
        let captured = capture_stdin(&recreated, stdin).await;
        assert_eq!(
            extract_permission_response(&captured, "first")["behavior"],
            "allow"
        );
    }

    #[tokio::test]
    async fn native_permission_save_failure_reports_error_and_answers_the_waiting_cli() {
        use futures::StreamExt;
        let (provider, mut stream, stdin) = stream_with_canned_stdout(&[
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"req_0"}}"#,
            r#"{"type":"control_request","request_id":"permission","request":{"subtype":"can_use_tool","tool_name":"Write","input":{},"tool_use_id":"use"}}"#,
            r#"{"type":"result","result":"Done","usage":{"input_tokens":10,"output_tokens":5}}"#,
        ]).await;
        loop {
            let item = stream.next().await.unwrap().unwrap();
            if item.0.is_some_and(|message| {
                message
                    .content
                    .iter()
                    .any(|c| c.as_action_required().is_some())
            }) {
                break;
            }
        }
        std::fs::create_dir(provider.permission_manager.get_config_path()).unwrap();
        provider
            .handle_permission_confirmation(
                "permission",
                &PermissionConfirmation {
                    principal_type: PrincipalType::Tool,
                    permission: Permission::AlwaysAllow,
                },
            )
            .await;
        let error = stream.next().await.unwrap().unwrap_err();
        assert!(error
            .to_string()
            .contains("Could not save Claude Code tool permission"));
        drop(stream);
        let captured = capture_stdin(&provider, stdin).await;
        assert_eq!(
            extract_permission_response(&captured, "permission")["behavior"],
            "deny"
        );
        assert!(provider.pending_confirmations.lock().await.is_empty());
    }

    async fn capture_stdin(
        provider: &ClaudeCodeProvider,
        mut reader: tokio::io::DuplexStream,
    ) -> String {
        use tokio::io::AsyncReadExt;
        provider.cli_process.get().unwrap().lock().await.stdin = Box::new(tokio::io::sink());
        let mut buf = Vec::new();
        reader.read_to_end(&mut buf).await.unwrap();
        String::from_utf8(buf).unwrap()
    }

    fn extract_permission_response(stdin_str: &str, request_id: &str) -> Value {
        let line = stdin_str
            .lines()
            .find(|l| l.contains(request_id) && l.contains("control_response"))
            .unwrap();
        let json: Value = serde_json::from_str(line).unwrap();
        json.pointer("/response/response").unwrap().clone()
    }

    #[test_case(
        &[r#"{"type":"control_response","response":{"subtype":"success","request_id":"req_0"}}"#],
        Some("default"), "sonnet",
        Ok(()),
        "{\"type\":\"control_request\",\"request_id\":\"req_0\",\"request\":{\"subtype\":\"set_model\",\"model\":\"sonnet\"}}\n"
        ; "default_to_sonnet"
    )]
    #[test_case(
        &[r#"{"type":"control_response","response":{"subtype":"success","request_id":"req_0"}}"#],
        Some("sonnet"), "default",
        Ok(()),
        "{\"type\":\"control_request\",\"request_id\":\"req_0\",\"request\":{\"subtype\":\"set_model\",\"model\":\"default\"}}\n"
        ; "sonnet_to_default"
    )]
    #[test_case(
        &[r#"{"type":"control_response","response":{"subtype":"error","request_id":"req_0","error":"bad model"}}"#],
        None, "bad",
        Err(ProviderError::RequestFailed("set_model failed: bad model".into())),
        "{\"type\":\"control_request\",\"request_id\":\"req_0\",\"request\":{\"subtype\":\"set_model\",\"model\":\"bad\"}}\n"
        ; "failure"
    )]
    #[test_case(
        &[],
        Some("sonnet"), "sonnet",
        Ok(()), ""
        ; "skip_when_same_model"
    )]
    #[test_case(
        &[],
        None, "sonnet",
        Err(ProviderError::RequestFailed("CLI process terminated while waiting for set_model response".into())),
        "{\"type\":\"control_request\",\"request_id\":\"req_0\",\"request\":{\"subtype\":\"set_model\",\"model\":\"sonnet\"}}\n"
        ; "eof"
    )]
    #[tokio::test]
    async fn test_send_set_model(
        lines: &[&str],
        initial_model: Option<&str>,
        target_model: &str,
        expected: Result<(), ProviderError>,
        expected_stdin: &str,
    ) {
        use tokio::io::AsyncReadExt;

        let stdout = lines.join("\n");
        let (mut process, mut stdin_reader) = make_test_process(&stdout);
        if let Some(m) = initial_model {
            process.current_model = m.to_string();
        }

        let result = process.send_set_model(target_model).await;
        process.stdin = Box::new(tokio::io::sink());
        let mut stdin_bytes = Vec::new();
        stdin_reader.read_to_end(&mut stdin_bytes).await.unwrap();

        assert_eq!(result, expected);
        if expected.is_ok() {
            assert_eq!(process.current_model, target_model);
        }
        assert_eq!(String::from_utf8(stdin_bytes).unwrap(), expected_stdin);
    }

    #[test_case(
        Permission::AllowOnce,
        json!({"behavior":"allow","updatedInput":{"path":"foo.txt","content":"hello"},"toolUseID":"tu_1"})
        ; "allow"
    )]
    #[test_case(
        Permission::DenyOnce,
        json!({"behavior":"deny","message":"User denied the tool call"})
        ; "deny"
    )]
    #[tokio::test]
    async fn test_can_use_tool(permission: Permission, expected_response: Value) {
        use futures::StreamExt;

        let (provider, mut stream, stdin_reader) = stream_with_canned_stdout(&[
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"req_0"}}"#,
            r#"{"type":"control_request","request_id":"perm_1","request":{"subtype":"can_use_tool","tool_name":"Write","input":{"path":"foo.txt","content":"hello"},"tool_use_id":"tu_1"}}"#,
            r#"{"type":"result","result":"Done","usage":{"input_tokens":10,"output_tokens":5}}"#,
        ]).await;

        let first_msg = loop {
            let (message, _) = stream.next().await.unwrap().unwrap();
            if let Some(message) = message {
                break message;
            }
        };
        let ar = first_msg
            .content
            .iter()
            .find_map(|c| c.as_action_required())
            .unwrap();
        match &ar.data {
            crate::conversation::message::ActionRequiredData::ToolConfirmation {
                id,
                tool_name,
                ..
            } => {
                assert_eq!(id, "perm_1");
                assert_eq!(tool_name, "Write");
            }
            _ => panic!("expected ToolConfirmation"),
        }

        let handled = provider
            .handle_permission_confirmation(
                "perm_1",
                &PermissionConfirmation {
                    principal_type: PrincipalType::Tool,
                    permission: permission.clone(),
                },
            )
            .await;
        assert!(handled);
        assert!(provider.pending_confirmations.lock().await.is_empty());

        while let Some(item) = stream.next().await {
            item.unwrap();
        }
        drop(stream);

        let stdin_str = capture_stdin(&provider, stdin_reader).await;
        let response_data = extract_permission_response(&stdin_str, "perm_1");
        assert_eq!(response_data, expected_response);
    }

    fn ask_user_question_control_request() -> &'static str {
        r#"{"type":"control_request","request_id":"perm_q","request":{"subtype":"can_use_tool","tool_name":"AskUserQuestion","input":{"questions":[{"question":"How should I format the output?","header":"Format","options":[{"label":"Summary","description":"Brief overview"},{"label":"Detailed","description":"Full explanation"}],"multiSelect":false},{"question":"Which sections should I include?","header":"Sections","options":[{"label":"Introduction","description":"Opening context"},{"label":"Conclusion","description":"Final summary"}],"multiSelect":true}]},"tool_use_id":"tu_q"}}"#
    }

    async fn first_elicitation_id(stream: &mut MessageStream) -> String {
        use futures::StreamExt;

        loop {
            let (message, _) = stream.next().await.unwrap().unwrap();
            let Some(message) = message else { continue };
            let ar = message
                .content
                .iter()
                .find_map(|c| c.as_action_required())
                .expect("first message is an action-required message");
            match &ar.data {
                crate::conversation::message::ActionRequiredData::Elicitation {
                    id,
                    message: prompt,
                    requested_schema,
                } => {
                    assert!(prompt.contains("How should I format the output?"));
                    assert_eq!(
                        requested_schema["properties"]["q1"]["enum"],
                        json!(["Summary", "Detailed"])
                    );
                    assert_eq!(requested_schema["properties"]["q2"]["type"], json!("array"));
                    assert!(message.is_user_visible());
                    assert!(!message.is_agent_visible());
                    return id.clone();
                }
                other => panic!("expected an elicitation, got {other:?}"),
            }
        }
    }

    #[test_case(GoslingMode::Auto ; "auto_mode_still_asks_the_user")]
    #[test_case(GoslingMode::Approve ; "approve_mode_asks_the_user")]
    #[tokio::test]
    async fn ask_user_question_is_answered_through_an_elicitation(mode: GoslingMode) {
        use futures::StreamExt;

        let (provider, mut stream, stdin_reader) = stream_with_canned_stdout_in_mode(
            &[
                r#"{"type":"control_response","response":{"subtype":"success","request_id":"req_0"}}"#,
                ask_user_question_control_request(),
                r#"{"type":"result","result":"Done","usage":{"input_tokens":10,"output_tokens":5}}"#,
            ],
            mode,
        )
        .await;

        let elicitation_id = first_elicitation_id(&mut stream).await;
        ActionRequiredManager::global()
            .claim_response("", &elicitation_id)
            .await
            .unwrap()
            .submit(ElicitationOutcome::Accept(json!({
                "q1": "Summary",
                "q2": ["Introduction", "Conclusion"],
            })))
            .unwrap();

        while let Some(item) = stream.next().await {
            item.unwrap();
        }
        drop(stream);

        assert!(provider.pending_confirmations.lock().await.is_empty());
        let stdin_str = capture_stdin(&provider, stdin_reader).await;
        let response = extract_permission_response(&stdin_str, "perm_q");
        assert_eq!(response["behavior"], "allow");
        assert_eq!(response["toolUseID"], "tu_q");
        assert_eq!(
            response["updatedInput"]["answers"],
            json!({
                "How should I format the output?": "Summary",
                "Which sections should I include?": "Introduction, Conclusion",
            })
        );
        assert_eq!(
            response["updatedInput"]["questions"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }

    #[tokio::test]
    async fn chat_mode_denies_tools_without_prompting_but_still_asks_questions() {
        use futures::StreamExt;

        let (provider, mut stream, stdin_reader) = stream_with_canned_stdout_in_mode(
            &[
                r#"{"type":"control_response","response":{"subtype":"success","request_id":"req_0"}}"#,
                r#"{"type":"control_request","request_id":"perm_w","request":{"subtype":"can_use_tool","tool_name":"Write","input":{"path":"foo.txt"},"tool_use_id":"tu_w"}}"#,
                ask_user_question_control_request(),
                r#"{"type":"result","result":"Done","usage":{"input_tokens":10,"output_tokens":5}}"#,
            ],
            GoslingMode::Chat,
        )
        .await;

        let elicitation_id = first_elicitation_id(&mut stream).await;
        ActionRequiredManager::global()
            .claim_response("", &elicitation_id)
            .await
            .unwrap()
            .submit(ElicitationOutcome::Accept(
                json!({"q1": "Summary", "q2": ["Conclusion"]}),
            ))
            .unwrap();

        while let Some(item) = stream.next().await {
            item.unwrap();
        }
        drop(stream);

        let stdin_str = capture_stdin(&provider, stdin_reader).await;
        let write_response = extract_permission_response(&stdin_str, "perm_w");
        assert_eq!(write_response["behavior"], "deny");
        assert!(write_response["message"]
            .as_str()
            .unwrap()
            .contains("chat mode"));
        assert_eq!(
            extract_permission_response(&stdin_str, "perm_q")["behavior"],
            "allow"
        );
    }

    #[test_case(ElicitationOutcome::Decline, "declined" ; "declined")]
    #[test_case(ElicitationOutcome::Cancel, "dismissed" ; "cancelled")]
    #[test_case(ElicitationOutcome::Accept(json!({"q1": ""})), "without choosing" ; "empty_submission")]
    #[tokio::test]
    async fn unanswered_question_is_denied_with_an_explanation(
        outcome: ElicitationOutcome,
        expected_reason: &str,
    ) {
        use futures::StreamExt;

        let (provider, mut stream, stdin_reader) = stream_with_canned_stdout(&[
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"req_0"}}"#,
            ask_user_question_control_request(),
            r#"{"type":"result","result":"Done","usage":{"input_tokens":10,"output_tokens":5}}"#,
        ])
        .await;

        let elicitation_id = first_elicitation_id(&mut stream).await;
        ActionRequiredManager::global()
            .claim_response("", &elicitation_id)
            .await
            .unwrap()
            .submit(outcome)
            .unwrap();

        while let Some(item) = stream.next().await {
            item.unwrap();
        }
        drop(stream);

        let stdin_str = capture_stdin(&provider, stdin_reader).await;
        let response = extract_permission_response(&stdin_str, "perm_q");
        assert_eq!(response["behavior"], "deny");
        let message = response["message"].as_str().unwrap();
        assert!(message.contains(expected_reason), "{message}");
        assert!(message.contains("Do not describe this as the user ignoring you"));
    }

    #[test]
    fn ask_user_question_schema_maps_each_question_to_a_field() {
        let questions = parse_ask_user_questions(
            serde_json::from_str::<Value>(ask_user_question_control_request()).unwrap()["request"]
                ["input"]
                .as_object()
                .unwrap(),
        );
        let schema = ask_user_question_schema(&questions);

        serde_json::from_value::<agent_client_protocol::schema::v1::ElicitationSchema>(
            schema.clone(),
        )
        .expect("schema is a valid ACP form elicitation schema");
        assert_eq!(schema["required"], json!(["q1", "q2"]));
        assert_eq!(schema["properties"]["q1"]["title"], json!("Format"));
        assert_eq!(
            schema["properties"]["q1"]["description"],
            json!("How should I format the output?\n- Summary: Brief overview\n- Detailed: Full explanation")
        );
        assert_eq!(
            schema["properties"]["q2"]["items"],
            json!({"type": "string", "enum": ["Introduction", "Conclusion"]})
        );
        assert_eq!(schema["properties"]["q2"]["minItems"], json!(1));
        assert_eq!(
            ask_user_question_message(&questions),
            "Claude Code is asking you:\n1. [Format] How should I format the output?\n2. [Sections] Which sections should I include?"
        );
    }

    #[tokio::test]
    async fn test_can_use_tool_cancel_on_drop() {
        use futures::StreamExt;

        let (provider, mut stream, stdin_reader) = stream_with_canned_stdout(&[
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"req_0"}}"#,
            r#"{"type":"control_request","request_id":"perm_1","request":{"subtype":"can_use_tool","tool_name":"Write","input":{"path":"foo.txt"},"tool_use_id":"tu_1"}}"#,
            r#"{"type":"result","result":"Done","usage":{"input_tokens":10,"output_tokens":5}}"#,
        ]).await;

        let pending = Arc::clone(&provider.pending_confirmations);

        let first_msg = loop {
            let (message, _) = stream.next().await.unwrap().unwrap();
            if let Some(message) = message {
                break message;
            }
        };
        assert!(first_msg
            .content
            .iter()
            .any(|c| c.as_action_required().is_some()));

        let tx = pending.lock().await.remove("perm_1").unwrap();
        drop(tx);

        while let Some(item) = stream.next().await {
            item.unwrap();
        }
        drop(stream);

        let stdin_str = capture_stdin(&provider, stdin_reader).await;
        let response_data = extract_permission_response(&stdin_str, "perm_1");
        assert_eq!(
            response_data,
            json!({"behavior":"deny","message":"User denied the tool call"})
        );
    }

    #[tokio::test]
    async fn test_pending_permissions_cleaned_on_new_stream() {
        use futures::StreamExt;

        let canned_stdout = [
            r#"{"type":"control_response","response":{"subtype":"success","request_id":"req_0"}}"#,
            r#"{"type":"result","result":"Done","usage":{"input_tokens":10,"output_tokens":5}}"#,
        ]
        .join("\n");

        let (process, stdin_reader) = make_test_process(&canned_stdout);
        let provider = make_provider();
        let process_arc = Arc::new(tokio::sync::Mutex::new(process));
        provider.cli_process.set(process_arc).unwrap();

        let (tx, _) = oneshot::channel();
        provider
            .pending_confirmations
            .lock()
            .await
            .insert("stale_1".to_string(), tx);
        assert!(
            !provider
                .handle_permission_confirmation(
                    "stale_1",
                    &PermissionConfirmation {
                        principal_type: PrincipalType::Tool,
                        permission: Permission::AllowOnce,
                    },
                )
                .await
        );

        let messages = vec![Message::user().with_text("test")];
        let model = ModelConfig::new(CLAUDE_CODE_DEFAULT_MODEL)
            .with_canonical_limits(CLAUDE_CODE_PROVIDER_NAME);
        let mut stream = provider.stream(&model, "", &messages, &[]).await.unwrap();

        while let Some(item) = stream.next().await {
            item.unwrap();
        }
        drop(stream);

        assert!(provider.pending_confirmations.lock().await.is_empty());

        let stdin_str = capture_stdin(&provider, stdin_reader).await;
        let response_data = extract_permission_response(&stdin_str, "stale_1");
        assert_eq!(response_data["behavior"], "deny");
    }

    const SET_MODEL_OK: &str =
        r#"{"type":"control_response","response":{"subtype":"success","request_id":"req_0"}}"#;
    const RUNNING: &str =
        r#"{"type":"system","subtype":"session_state_changed","state":"running"}"#;
    const IDLE: &str = r#"{"type":"system","subtype":"session_state_changed","state":"idle"}"#;
    const INIT: &str = r#"{"type":"system","subtype":"init"}"#;
    const TEXT_BLOCK: &str = r#"{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}}"#;
    const TOOL_BLOCK: &str = r#"{"type":"stream_event","event":{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"tu_x","name":"Bash","input":{}}}}"#;
    const RESULT: &str = r#"{"type":"result","subtype":"success","result":"","usage":{"input_tokens":10,"output_tokens":5}}"#;
    const NO_BACKGROUND_TASKS: &str =
        r#"{"type":"system","subtype":"background_tasks_changed","tasks":[]}"#;

    fn text_delta(text: &str) -> String {
        json!({"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":text}}}).to_string()
    }

    async fn collect_stream(stream: &mut MessageStream) -> (Vec<(String, String)>, usize) {
        use futures::StreamExt;
        let mut texts = Vec::new();
        let mut usages = 0;
        while let Some(item) = stream.next().await {
            let (message, usage) = item.unwrap();
            if let Some(message) = message {
                texts.push((message.id.clone().unwrap(), message.as_concat_text()));
            }
            usages += usize::from(usage.is_some());
        }
        (texts, usages)
    }

    #[test_case(false, Some("1") ; "background_tasks_are_off_by_default")]
    #[test_case(true, None ; "operator_opted_back_in")]
    fn command_disables_background_tasks_unless_opted_in(
        background_tasks: bool,
        disabled: Option<&str>,
    ) {
        let mut provider = make_provider();
        provider.background_tasks = background_tasks;
        let command = provider.build_stream_json_command();
        let env = |key: &str| {
            command
                .as_std()
                .get_envs()
                .find(|(name, _)| *name == key)
                .and_then(|(_, value)| value)
                .and_then(|value| value.to_str())
                .map(str::to_string)
        };
        assert_eq!(
            env("CLAUDE_CODE_DISABLE_BACKGROUND_TASKS").as_deref(),
            disabled
        );
        assert_eq!(
            env("CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS").as_deref(),
            Some("1")
        );
    }

    #[test_case(true ; "cli_reports_session_state")]
    #[test_case(false ; "older_cli_without_session_state")]
    #[tokio::test]
    async fn turn_stays_open_until_a_background_task_reports(reports_session_state: bool) {
        let started = text_delta("Started.");
        let finished = text_delta("Finished.");
        let never_read = text_delta("Never read.");
        let lines: Vec<&str> = [
            SET_MODEL_OK,
            RUNNING,
            INIT,
            TEXT_BLOCK,
            &started,
            r#"{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"b1","task_type":"local_bash","description":"retire worktrees"}]}"#,
            RESULT,
            IDLE,
            NO_BACKGROUND_TASKS,
            r#"{"type":"system","subtype":"task_notification","task_id":"b1","status":"completed"}"#,
            RUNNING,
            INIT,
            r#"{"type":"control_request","request_id":"perm_follow_up","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"git worktree list"},"tool_use_id":"tu_1"}}"#,
            TEXT_BLOCK,
            &finished,
            RESULT,
            IDLE,
            &never_read,
        ]
        .into_iter()
        .filter(|line| reports_session_state || !line.contains("session_state_changed"))
        .collect();

        let (provider, mut stream, stdin) =
            stream_with_canned_stdout_in_mode(&lines, GoslingMode::Auto).await;
        let (texts, usages) = collect_stream(&mut stream).await;
        drop(stream);

        let shown: Vec<&str> = texts.iter().map(|(_, text)| text.as_str()).collect();
        assert_eq!(shown, ["Started.", "Finished."]);
        assert_ne!(
            texts[0].0, texts[1].0,
            "the follow-up turn renders as its own message"
        );
        assert_eq!(usages, 2);
        let captured = capture_stdin(&provider, stdin).await;
        assert_eq!(
            extract_permission_response(&captured, "perm_follow_up")["behavior"],
            "allow",
            "the follow-up turn's tool request is answered instead of blocking the CLI"
        );
    }

    #[tokio::test]
    async fn ambient_background_tasks_do_not_hold_the_turn() {
        let done = text_delta("Done.");
        let never_read = text_delta("Never read.");
        let (_provider, mut stream, _stdin) = stream_with_canned_stdout(&[
            SET_MODEL_OK,
            RUNNING,
            TEXT_BLOCK,
            &done,
            r#"{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"w1","task_type":"monitor_ws","description":"housekeeping","ambient":true}]}"#,
            RESULT,
            IDLE,
            &never_read,
        ])
        .await;

        let (texts, _) = collect_stream(&mut stream).await;
        assert_eq!(texts.len(), 1);
        assert_eq!(texts[0].1, "Done.");
    }

    #[tokio::test]
    async fn text_after_a_tool_call_starts_a_new_paragraph() {
        let checking = text_delta("Checking.");
        let found = text_delta("Found it.");
        let (_provider, mut stream, _stdin) = stream_with_canned_stdout(&[
            SET_MODEL_OK,
            TEXT_BLOCK,
            &checking,
            TOOL_BLOCK,
            TEXT_BLOCK,
            &found,
            RESULT,
        ])
        .await;

        let (texts, _) = collect_stream(&mut stream).await;
        let joined: String = texts.into_iter().map(|(_, text)| text).collect();
        assert_eq!(joined, "Checking.\n\nFound it.");
    }

    #[test_case(GoslingMode::Auto, "allow" ; "auto_mode_lets_the_dropped_turn_finish")]
    #[test_case(GoslingMode::Approve, "deny" ; "nobody_is_there_to_approve")]
    #[tokio::test]
    async fn draining_a_dropped_turn_answers_its_tool_requests(mode: GoslingMode, expected: &str) {
        let stale = text_delta("Stale.");
        let fresh = text_delta("Fresh.");
        let lines = [
            RUNNING,
            r#"{"type":"control_request","request_id":"perm_stale","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"ls"},"tool_use_id":"tu_s"}}"#,
            TEXT_BLOCK,
            &stale,
            RESULT,
            IDLE,
            SET_MODEL_OK,
            RUNNING,
            INIT,
            TEXT_BLOCK,
            &fresh,
            RESULT,
            IDLE,
        ];
        let (mut process, stdin) = make_test_process(&lines.join("\n"));
        process.needs_drain = true;
        let provider = make_provider();
        *provider.initial_mode.lock().await = Some(mode);
        provider
            .cli_process
            .set(Arc::new(tokio::sync::Mutex::new(process)))
            .unwrap();
        let model = ModelConfig::new(CLAUDE_CODE_DEFAULT_MODEL)
            .with_canonical_limits(CLAUDE_CODE_PROVIDER_NAME);
        let mut stream = provider
            .stream(&model, "", &[Message::user().with_text("next")], &[])
            .await
            .unwrap();

        let (texts, _) = collect_stream(&mut stream).await;
        drop(stream);

        let shown: Vec<&str> = texts.iter().map(|(_, text)| text.as_str()).collect();
        assert_eq!(shown, ["Fresh."]);
        let captured = capture_stdin(&provider, stdin).await;
        let response = extract_permission_response(&captured, "perm_stale");
        assert_eq!(response["behavior"], expected);
        if expected == "deny" {
            assert_eq!(response["message"], UNATTENDED_TOOL_DENIAL);
        }
    }

    type StreamItem = Result<(Option<Message>, Option<ProviderUsage>), ProviderError>;

    /// Drives a stream against a CLI the test speaks for line by line, for
    /// exchanges where what the CLI says next depends on what it was sent.
    struct LiveCli {
        stdin: tokio::io::Lines<BufReader<tokio::io::DuplexStream>>,
        stdout: tokio::io::DuplexStream,
        items: mpsc::UnboundedReceiver<StreamItem>,
    }

    impl LiveCli {
        /// Starts a stream for the prompt "test" and answers its set_model
        /// request, followed by `first_lines`.
        async fn start(
            provider: &ClaudeCodeProvider,
            prepare: impl FnOnce(&mut CliProcess),
            first_lines: &[&str],
        ) -> Self {
            let (stdout, stdout_reader) = tokio::io::duplex(64 * 1024);
            let (mut process, stdin) = test_process(Box::new(stdout_reader));
            prepare(&mut process);
            *provider.initial_mode.lock().await = Some(GoslingMode::Auto);
            provider
                .cli_process
                .set(Arc::new(tokio::sync::Mutex::new(process)))
                .unwrap();
            let model = ModelConfig::new(CLAUDE_CODE_DEFAULT_MODEL)
                .with_canonical_limits(CLAUDE_CODE_PROVIDER_NAME);
            let mut stream = provider
                .stream(&model, "", &[Message::user().with_text("test")], &[])
                .await
                .unwrap();
            let (tx, items) = mpsc::unbounded_channel();
            tokio::spawn(async move {
                use futures::StreamExt;
                while let Some(item) = stream.next().await {
                    if tx.send(item).is_err() {
                        break;
                    }
                }
            });

            let mut cli = Self {
                stdin: BufReader::new(stdin).lines(),
                stdout,
                items,
            };
            assert_eq!(cli.read_stdin().await["request"]["subtype"], "set_model");
            cli.say(&[SET_MODEL_OK]).await;
            cli.say(first_lines).await;
            cli
        }

        async fn say(&mut self, lines: &[&str]) {
            for line in lines {
                self.stdout.write_all(line.as_bytes()).await.unwrap();
                self.stdout.write_all(b"\n").await.unwrap();
            }
        }

        async fn read_stdin(&mut self) -> Value {
            let line = tokio::time::timeout(Duration::from_secs(5), self.stdin.next_line())
                .await
                .expect("the stream sent the CLI nothing")
                .unwrap()
                .expect("stdin closed");
            serde_json::from_str(&line).unwrap()
        }

        /// The next assistant text the stream yields, as (message id, text).
        async fn next_text(&mut self) -> (String, String) {
            loop {
                let item = tokio::time::timeout(Duration::from_secs(5), self.items.recv())
                    .await
                    .expect("the stream yielded nothing")
                    .expect("the stream ended");
                if let (Some(message), _) = item.unwrap() {
                    return (message.id.clone().unwrap(), message.as_concat_text());
                }
            }
        }

        async fn expect_end(&mut self) {
            loop {
                match tokio::time::timeout(Duration::from_secs(5), self.items.recv())
                    .await
                    .expect("the stream did not end")
                {
                    None => return,
                    Some(Ok((None, Some(_)))) => continue,
                    Some(other) => panic!("expected the stream to end, got {other:?}"),
                }
            }
        }
    }

    #[tokio::test]
    async fn mid_turn_message_is_answered_before_the_stream_ends() {
        let provider = make_provider();
        let status = Message::user().with_text("status?");
        assert!(
            !provider.deliver_mid_turn_message(&status).await,
            "no stream is running yet"
        );

        let working = text_delta("Working.");
        let mut cli = LiveCli::start(&provider, |_| {}, &[]).await;
        assert_eq!(
            cli.read_stdin().await["message"]["content"][0]["text"],
            "Human: test"
        );
        cli.say(&[RUNNING, INIT, TEXT_BLOCK, &working]).await;
        let (working_id, _) = cli.next_text().await;

        assert!(provider.deliver_mid_turn_message(&status).await);
        let forwarded = cli.read_stdin().await;
        assert_eq!(forwarded["message"]["content"][0]["text"], "Human: status?");
        let uuid = forwarded["uuid"].as_str().unwrap().to_string();

        // The CLI finishes the turn it was in before taking the message up,
        // so this `idle` must not end the stream.
        let done = text_delta("Done.");
        cli.say(&[TEXT_BLOCK, &done, RESULT, IDLE]).await;
        let (done_id, done_text) = cli.next_text().await;
        assert_eq!(done_text, "Done.");
        assert_ne!(
            done_id, working_id,
            "text after a delivered message renders below it"
        );

        let echo = json!({"type":"user","isReplay":true,"uuid":uuid,"message":{"role":"user","content":[{"type":"text","text":"Human: status?"}]}}).to_string();
        let answer = text_delta("All seven removed.");
        cli.say(&[RUNNING, INIT, &echo, TEXT_BLOCK, &answer, RESULT, IDLE])
            .await;
        let (answer_id, answer_text) = cli.next_text().await;
        assert_eq!(answer_text, "All seven removed.");
        assert_ne!(answer_id, done_id);
        cli.expect_end().await;

        assert!(
            !provider.deliver_mid_turn_message(&status).await,
            "the stream has ended"
        );
    }

    #[tokio::test]
    async fn turns_that_ran_while_no_stream_listened_are_read_before_the_prompt() {
        let provider = make_provider();
        let report = text_delta("Report.");
        // The previous stream ended while a background task was running, and
        // the turn reporting it has since run to `idle` with no one reading.
        let mut cli = LiveCli::start(
            &provider,
            |process| {
                process.background_tasks.insert("b1".to_string());
                process.reports_session_state = true;
            },
            &[
                RUNNING,
                INIT,
                TEXT_BLOCK,
                &report,
                NO_BACKGROUND_TASKS,
                RESULT,
                IDLE,
            ],
        )
        .await;
        assert_eq!(cli.next_text().await.1, "Report.");

        assert_eq!(
            cli.read_stdin().await["message"]["content"][0]["text"],
            "Human: test",
            "the prompt goes out once the backlog has been read"
        );
        let answer = text_delta("Answer.");
        cli.say(&[RUNNING, INIT, TEXT_BLOCK, &answer, RESULT, IDLE])
            .await;
        assert_eq!(cli.next_text().await.1, "Answer.");
        cli.expect_end().await;
    }
}
