use crate::agents::extension::PlatformExtensionContext;
use crate::agents::mcp_client::{Error, McpClientTrait};
use crate::agents::subagent_handler::SubagentSlot;
use crate::agents::tool_execution::ToolCallContext;
use crate::agents::{AgentEvent, SessionConfig};
use crate::config::{Config, GoslingMode};
use crate::context_mgmt::format_message_for_compacting;
use crate::conversation::message::Message;
use crate::execution::manager::AgentManager;
use crate::providers::base::Provider;
use crate::session::session_manager::SessionType;
use anyhow::Result;
use async_trait::async_trait;
use futures::stream::BoxStream;
use futures::StreamExt;
use rmcp::model::{
    CallToolResult, Content, Implementation, InitializeResult, JsonObject, ListToolsResult,
    ServerCapabilities, Tool,
};
use schemars::{schema_for, JsonSchema};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

pub static EXTENSION_NAME: &str = "orchestrator";

struct CancelTokenGuard {
    manager: Arc<AgentManager>,
    session_id: String,
    disarmed: bool,
}

impl CancelTokenGuard {
    fn new(manager: Arc<AgentManager>, session_id: String) -> Self {
        Self {
            manager,
            session_id,
            disarmed: false,
        }
    }

    fn disarm(&mut self) {
        self.disarmed = true;
    }
}

impl Drop for CancelTokenGuard {
    fn drop(&mut self) {
        if !self.disarmed {
            let manager = self.manager.clone();
            let session_id = self.session_id.clone();
            tokio::spawn(async move {
                manager.unregister_cancel_token(&session_id).await;
            });
        }
    }
}

const DEFAULT_LIST_LIMIT: usize = 10;

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
struct ListSessionsParams {
    /// Filter by session type: "user", "sub_agent", "scheduled", "hidden", "terminal", "acp".
    /// If omitted, returns all session types.
    session_type: Option<String>,
    /// Maximum number of sessions to return (most recent first). Defaults to 10.
    last_n: Option<usize>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
struct ViewSessionParams {
    /// The session ID to inspect
    session_id: String,
    /// How to view the conversation: "first_last" returns the first and last message,
    /// "summarize" calls the LLM to produce a summary. If omitted, returns first and last.
    mode: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
struct StartAgentParams {
    /// Working directory for the new agent session
    working_dir: String,
    /// Human-readable name for the session
    name: Option<String>,
    // TODO[POLISH-20260827-007]: Add a "model_tier" parameter (e.g. "fast" vs "normal") to let the orchestrator
    // choose between a fast/cheap model and the default one. For now we inherit the
    // orchestrator's own provider and model.
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
struct SendMessageParams {
    /// The session ID of the agent to send a message to
    session_id: String,
    /// The message text to send
    message: String,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
struct InterruptAgentParams {
    /// The session ID of the agent to interrupt
    session_id: String,
}

pub struct OrchestratorClient {
    info: InitializeResult,
    context: PlatformExtensionContext,
}

impl OrchestratorClient {
    pub fn new(context: PlatformExtensionContext) -> Result<Self> {
        let info = InitializeResult::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(
                Implementation::new(EXTENSION_NAME, "1.0.0").with_title("Orchestrator"),
            )
            .with_instructions(
                "Manage agent sessions: list, view, start, send messages, and interrupt agents.",
            );

        Ok(Self { info, context })
    }

    async fn get_agent_manager(&self) -> Result<Arc<AgentManager>, String> {
        let host = self
            .context
            .extension_manager
            .as_ref()
            .map(|weak| weak.upgrade().ok_or("Extension manager not available"))
            .transpose()?;
        let manager = match host
            .as_ref()
            .and_then(|host| host.delegation_services.as_ref())
            .and_then(|services| services.manager.as_ref())
        {
            Some(owner) => owner.upgrade().ok_or("Agent manager not available")?,
            None => AgentManager::instance()
                .await
                .map_err(|e| format!("Failed to get agent manager: {}", e))?,
        };
        if manager.session_manager().data_dir() != self.context.session_manager.data_dir() {
            return Err("Cannot manage sessions in a different session store".into());
        }
        Ok(manager)
    }

    async fn get_provider(&self) -> Result<Arc<dyn Provider>, String> {
        let extension_manager = self
            .context
            .extension_manager
            .as_ref()
            .and_then(|weak| weak.upgrade())
            .ok_or("Extension manager not available")?;

        let provider_guard = extension_manager.get_provider().lock().await;
        provider_guard
            .as_ref()
            .cloned()
            .ok_or_else(|| "Provider not available".to_string())
    }

    // Orchestrator is a single-operator, store-wide capability. Subagents
    // cannot exercise it, even if an older snapshot still includes the tool.
    async fn authorize_management(&self, ctx: &ToolCallContext, name: &str) -> Result<(), String> {
        let parent = self
            .context
            .session_manager
            .get_session(&ctx.session_id, false)
            .await
            .map_err(|e| e.to_string())?;
        if parent.session_type == SessionType::SubAgent {
            return Err("Subagents cannot manage other sessions".into());
        }
        if parent.gosling_mode == GoslingMode::Chat {
            return Err("Session management is unavailable in Chat mode".into());
        }
        if matches!(name, "send_message" | "interrupt_agent")
            && parent.gosling_mode != GoslingMode::Auto
            && !ctx.user_confirmed
        {
            return Err(
                "Managing another agent requires Autonomous mode or explicit user confirmation"
                    .into(),
            );
        }
        Ok(())
    }

    async fn handle_list_sessions(
        &self,
        arguments: Option<JsonObject>,
    ) -> Result<CallToolResult, String> {
        let type_filter = arguments
            .as_ref()
            .and_then(|args| args.get("session_type"))
            .and_then(|v| v.as_str());

        let limit = arguments
            .as_ref()
            .and_then(|args| args.get("last_n"))
            .and_then(|v| v.as_u64())
            .map(|v| v as usize)
            .unwrap_or(DEFAULT_LIST_LIMIT);

        let manager = self.get_agent_manager().await?;

        let mut sessions = if let Some(type_str) = type_filter {
            let session_type: SessionType = type_str
                .parse()
                .map_err(|e| format!("Invalid session type '{}': {}", type_str, e))?;
            self.context
                .session_manager
                .list_sessions_by_types(&[session_type])
                .await
                .map_err(|e| format!("Failed to list sessions: {}", e))?
        } else {
            self.context
                .session_manager
                .list_sessions()
                .await
                .map_err(|e| format!("Failed to list sessions: {}", e))?
        };

        // Most recent first
        sessions.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        let total = sessions.len();
        sessions.truncate(limit);

        if sessions.is_empty() {
            return Ok(CallToolResult::success(vec![Content::text(
                "No sessions found.",
            )]));
        }

        let active_ids = manager.list_active_session_ids().await;

        let mut lines = vec![format!(
            "Showing {} of {} session(s):\n",
            sessions.len(),
            total
        )];
        for session in &sessions {
            let is_loaded = active_ids.contains(&session.id);
            let is_busy = if is_loaded {
                manager.is_session_busy(&session.id).await
            } else {
                false
            };

            let status = if is_busy {
                "🔄 busy"
            } else if is_loaded {
                "✓ loaded"
            } else {
                "○ idle"
            };

            lines.push(format!(
                "- **{}** ({})\n  Type: {} | Status: {} | Messages: {} | Updated: {}",
                session.name,
                session.id,
                session.session_type,
                status,
                session.message_count,
                session.updated_at.format("%Y-%m-%d %H:%M"),
            ));
        }

        Ok(CallToolResult::success(vec![Content::text(
            lines.join("\n"),
        )]))
    }

    async fn handle_view_session(
        &self,
        session_id_for_llm: &str,
        cancel: &CancellationToken,
        arguments: Option<JsonObject>,
    ) -> Result<CallToolResult, String> {
        let args = arguments.ok_or("Missing arguments")?;
        let session_id = extract_string(&args, "session_id")?;
        let mode = args
            .get("mode")
            .and_then(|v| v.as_str())
            .unwrap_or("first_last");

        let session = self
            .context
            .session_manager
            .get_session(&session_id, true)
            .await
            .map_err(|e| format!("Session '{}' not found: {}", session_id, e))?;

        let manager = self.get_agent_manager().await?;
        let is_busy = manager.is_session_busy(&session_id).await;

        let mut output = vec![format!(
            "# Session: {} ({})\n\nType: {} | Status: {} | Working dir: {}\nMessages: {} | Updated: {}\n",
            session.name,
            session.id,
            session.session_type,
            if is_busy { "🔄 busy" } else { "idle" },
            session.working_dir.display(),
            session.message_count,
            session.updated_at.format("%Y-%m-%d %H:%M"),
        )];

        match mode {
            "first_last" => {
                if let Some(conversation) = &session.conversation {
                    let messages = conversation.messages();
                    if messages.is_empty() {
                        output.push("No messages in this session.".to_string());
                    } else {
                        output.push("## First message\n".to_string());
                        output.push(format_message_for_compacting(&messages[0]));

                        if messages.len() > 1 {
                            output.push(format!("\n*({} messages omitted)*\n", messages.len() - 2));
                            output.push("## Last message\n".to_string());
                            output
                                .push(format_message_for_compacting(&messages[messages.len() - 1]));
                        }
                    }
                } else {
                    output.push("No messages in this session.".to_string());
                }
            }
            "summarize" => {
                if let Some(conversation) = &session.conversation {
                    let messages = conversation.messages();
                    if messages.is_empty() {
                        output.push("No messages to summarize.".to_string());
                    } else {
                        let summary = self
                            .summarize_conversation(session_id_for_llm, messages, cancel)
                            .await?;
                        output.push(format!("## Summary\n\n{}", summary));
                    }
                } else {
                    output.push("No messages to summarize.".to_string());
                }
            }
            other => {
                return Err(format!(
                    "Unknown mode '{}'. Use 'first_last' or 'summarize'.",
                    other
                ));
            }
        }

        Ok(CallToolResult::success(vec![Content::text(
            output.join("\n"),
        )]))
    }

    async fn summarize_conversation(
        &self,
        session_id: &str,
        messages: &[Message],
        cancel: &CancellationToken,
    ) -> Result<String, String> {
        let provider = self.get_provider().await?;
        let model_config = self.context.model_config_for_session(session_id).await?;
        let fast_config = crate::model_config::get_fast_model(provider.get_name(), &model_config)
            .await
            .map_err(|e| e.to_string())?;
        let mut prompt = super::summarize::SummaryPrompt::new(
            model_config.context_limit().min(fast_config.context_limit()),
            "Summarize this conversation concisely, capturing key topics, decisions and current state.",
        )?;
        for message in messages.iter().filter(|m| m.is_agent_visible()) {
            if cancel.is_cancelled() {
                return Err("Summarization cancelled".into());
            }
            prompt.push("message", &format_message_for_compacting(message))?;
        }
        let user_message = Message::user().with_text(prompt.into_text());
        let (response, _usage) = crate::model_config::complete_fast(
            provider.as_ref(),
            &model_config,
            session_id,
            super::summarize::SUMMARY_SYSTEM,
            &[user_message],
            &[],
        )
        .await
        .map_err(|e| format!("LLM summarization failed: {}", e))?;

        Ok(response
            .content
            .iter()
            .filter_map(|c| {
                if let crate::conversation::message::MessageContent::Text(t) = c {
                    Some(t.text.clone())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join("\n"))
    }

    async fn handle_start_agent(
        &self,
        parent_session_id: &str,
        arguments: Option<JsonObject>,
    ) -> Result<CallToolResult, String> {
        let args = arguments.ok_or("Missing arguments")?;
        let working_dir = extract_string(&args, "working_dir")?;
        let name = args
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("Orchestrated Agent")
            .to_string();

        let parent = self
            .context
            .session_manager
            .get_session(parent_session_id, false)
            .await
            .map_err(|e| e.to_string())?;
        if parent.session_type == SessionType::SubAgent {
            return Err("Subagents cannot start further agents".to_string());
        }
        super::summon::ensure_parent_allows_delegation(parent.gosling_mode)?;
        let _slot = SubagentSlot::reserve()?;
        let path = super::summon::resolve_working_dir(&parent.working_dir, &working_dir)
            .map_err(|e| e.to_string())?;
        let extensions =
            super::summon::delegatable_extensions(&parent).map_err(|e| e.to_string())?;
        let parent_provider = self.get_provider().await?;
        if parent.provider_name.as_deref() != Some(parent_provider.get_name()) {
            return Err("Parent provider does not match the saved session".into());
        }
        let external = parent_provider.executes_tools_outside_gosling();
        let mode = super::summon::delegate_mode(external);
        let model_config = parent
            .model_config
            .as_ref()
            .ok_or("Parent has no saved model")?;
        let extension_data = super::summon::delegate_extension_data(
            &parent,
            &path,
            &extensions,
            Some(&name),
            external,
        )
        .map_err(|e| e.to_string())?;
        let manager = self.get_agent_manager().await?;
        let session = self
            .context
            .session_manager
            .create_subagent_session(
                &parent,
                path,
                name.clone(),
                mode,
                extension_data,
                (parent_provider.get_name(), model_config),
            )
            .await
            .map_err(|e| format!("Failed to create session: {e}"))?;
        manager
            .get_managed_agent(&session.id)
            .await
            .map_err(|e| format!("Failed to restore provider for new agent: {e}"))?;

        Ok(CallToolResult::success(vec![Content::text(format!(
            "Started agent session '{}' with ID: {}\n\nUse send_message with this session_id to interact with it.",
            name, session.id
        ))]))
    }

    async fn handle_send_message(
        &self,
        parent_session_id: &str,
        parent_cancel: &CancellationToken,
        arguments: Option<JsonObject>,
    ) -> Result<CallToolResult, String> {
        let args = arguments.ok_or("Missing arguments")?;
        let session_id = extract_string(&args, "session_id")?;
        let message_text = extract_string(&args, "message")?;

        if session_id == parent_session_id {
            return Err("Cannot send a message to the orchestrator's own session".into());
        }

        let _slot = SubagentSlot::reserve()?;
        let manager = self.get_agent_manager().await?;
        let cancel_token = parent_cancel.child_token();
        let _cancel_on_drop = cancel_token.clone().drop_guard();
        manager
            .try_register_cancel_token(&session_id, cancel_token.clone())
            .await
            .map_err(|_| {
                format!(
                    "Session '{}' is currently busy. Use interrupt_agent first, or wait.",
                    session_id
                )
            })?;

        let mut guard = CancelTokenGuard::new(manager.clone(), session_id.clone());

        let config = Config::global();
        let max_turns = config
            .get_param::<u32>("GOSLING_SUBAGENT_MAX_TURNS")
            .ok()
            .filter(|turns| *turns > 0)
            .unwrap_or(crate::agents::subagent_task_config::DEFAULT_SUBAGENT_MAX_TURNS as u32);
        let budget = config
            .get_param::<u64>("GOSLING_SYNC_DELEGATE_TIMEOUT_SECS")
            .ok()
            .filter(|secs| *secs > 0)
            .unwrap_or(1800);
        let result = bounded_reply(&cancel_token, Duration::from_secs(budget), async {
            let lease = Arc::new(
                manager
                    .session_manager()
                    .acquire_session_turn_lease(&session_id, Some(&cancel_token))
                    .await
                    .map_err(|e| format!("Could not claim managed session: {e}"))?,
            );
            let agent = lease
                .scope(manager.get_managed_agent(&session_id))
                .await
                .map_err(|e| format!("Failed to get agent for session '{session_id}': {e}"))?;
            let session_config = SessionConfig {
                id: session_id.clone(),
                max_turns: Some(max_turns),
                compacted_context: false,
                tail_limit: None,
            };
            let mut stream = agent
                .reply_with_turn_lease(
                    Message::user().with_text(message_text),
                    session_config,
                    Some(cancel_token.clone()),
                    Some(lease),
                )
                .await
                .map_err(|e| format!("Failed to start reply: {e}"))?;
            drain_managed_agent_reply(&session_id, &mut stream, &cancel_token, parent_cancel).await
        })
        .await;
        manager.unregister_cancel_token(&session_id).await;
        guard.disarm();

        let response_parts = result?;

        if response_parts.is_empty() {
            Ok(CallToolResult::success(vec![Content::text(
                "Agent completed without producing text output.",
            )]))
        } else {
            Ok(CallToolResult::success(vec![Content::text(format!(
                "## Response from session {}\n\n{}",
                session_id,
                response_parts.join("\n\n")
            ))]))
        }
    }

    async fn handle_interrupt_agent(
        &self,
        parent_session_id: &str,
        arguments: Option<JsonObject>,
    ) -> Result<CallToolResult, String> {
        let args = arguments.ok_or("Missing arguments")?;
        let session_id = extract_string(&args, "session_id")?;

        if session_id == parent_session_id {
            return Err("Cannot interrupt the orchestrator's own session".into());
        }
        let manager = self.get_agent_manager().await?;

        manager
            .cancel_session(&session_id)
            .await
            .map_err(|e| format!("Failed to interrupt session '{}': {}", session_id, e))?;

        Ok(CallToolResult::success(vec![Content::text(format!(
            "Interrupted agent session '{}'.",
            session_id
        ))]))
    }
}

#[async_trait]
impl McpClientTrait for OrchestratorClient {
    async fn list_tools(
        &self,
        _session_id: &str,
        _next_cursor: Option<String>,
        _cancel_token: CancellationToken,
    ) -> Result<ListToolsResult, Error> {
        let tools = vec![
            Tool::new(
                "list_sessions".to_string(),
                "List agent sessions with their status (loaded, busy, idle). Returns the most recent 10 by default. Optionally filter by session type."
                    .to_string(),
                schema::<ListSessionsParams>(),
            ),
            Tool::new(
                "view_session".to_string(),
                "View a session's details and conversation. Mode 'first_last' (default) returns the first and last message. Mode 'summarize' calls the LLM to produce a conversation summary."
                    .to_string(),
                schema::<ViewSessionParams>(),
            ),
            Tool::new(
                "start_agent".to_string(),
                "Start a new agent session with its own working directory. Inherits the current provider and model. Returns a session_id for future interaction."
                    .to_string(),
                schema::<StartAgentParams>(),
            ),
            Tool::new(
                "send_message".to_string(),
                "Send a message to an existing agent session and get the response. Returns an error if the agent is currently busy."
                    .to_string(),
                schema::<SendMessageParams>(),
            ),
            Tool::new(
                "interrupt_agent".to_string(),
                "Interrupt a busy agent by cancelling its current operation."
                    .to_string(),
                schema::<InterruptAgentParams>(),
            ),
        ];

        Ok(ListToolsResult {
            tools,
            next_cursor: None,
            meta: None,
        })
    }

    async fn call_tool(
        &self,
        ctx: &ToolCallContext,
        name: &str,
        arguments: Option<JsonObject>,
        cancel_token: CancellationToken,
    ) -> Result<CallToolResult, Error> {
        if let Err(error) = self.authorize_management(ctx, name).await {
            return Ok(CallToolResult::error(vec![Content::text(error)]));
        }
        let result = match name {
            "list_sessions" => self.handle_list_sessions(arguments).await,
            "view_session" => {
                super::summarize::bounded_summary(
                    &cancel_token,
                    super::summarize::SUMMARY_TIMEOUT,
                    self.handle_view_session(&ctx.session_id, &cancel_token, arguments),
                )
                .await
            }
            "start_agent" => self.handle_start_agent(&ctx.session_id, arguments).await,
            "send_message" => {
                self.handle_send_message(&ctx.session_id, &cancel_token, arguments)
                    .await
            }
            "interrupt_agent" => {
                self.handle_interrupt_agent(&ctx.session_id, arguments)
                    .await
            }
            _ => Err(format!("Unknown tool: {}", name)),
        };

        match result {
            Ok(result) => Ok(result),
            Err(error) => Ok(CallToolResult::error(vec![Content::text(format!(
                "Error: {}",
                error
            ))])),
        }
    }

    fn get_info(&self) -> Option<&InitializeResult> {
        Some(&self.info)
    }
}

fn schema<T: JsonSchema>() -> JsonObject {
    let mut obj = serde_json::to_value(schema_for!(T))
        .map(|v| v.as_object().unwrap().clone())
        .expect("valid schema");
    obj.entry("properties")
        .or_insert_with(|| serde_json::json!({}));
    obj
}

fn extract_string(args: &JsonObject, key: &str) -> Result<String, String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| format!("Missing or invalid '{}'", key))
}

async fn bounded_reply<T>(
    cancel: &CancellationToken,
    budget: Duration,
    run: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err("Managed reply cancelled".into()),
        _ = tokio::time::sleep(budget) => {
            cancel.cancel();
            Err(format!("Managed reply timed out after {} seconds", budget.as_secs()))
        }
        result = run => result,
    }
}

fn managed_failure(reason: &str, parts: &[String]) -> String {
    let mut error = format!("Error during agent processing: {reason}");
    if !parts.is_empty() {
        error.push_str("\n\nPartial response (agent did not complete):\n");
        error.push_str(&parts.join("\n\n"));
    }
    error
}

async fn drain_managed_agent_reply<'a>(
    session_id: &str,
    stream: &mut BoxStream<'a, Result<AgentEvent>>,
    cancel_token: &CancellationToken,
    parent_cancel: &CancellationToken,
) -> Result<Vec<String>, String> {
    let mut response_parts: Vec<String> = Vec::new();
    let mut terminal_error = None;

    loop {
        tokio::select! {
            _ = parent_cancel.cancelled() => {
                cancel_token.cancel();
                return Err("Cancelled by parent session".into());
            }
            event = stream.next() => {
                match event {
                    Some(Ok(AgentEvent::Message(msg))) => {
                        if let Some(error) = crate::agents::subagent_handler::unattended_input_error(session_id, &msg).await {
                            cancel_token.cancel();
                            return Err(error);
                        }
                        // Drain the stream so the reply loop still finalizes its session.
                        if let Some(error) = msg.metadata.terminal_error {
                            terminal_error = Some(error);
                            continue;
                        }
                        let text = msg.as_concat_text();
                        if !text.is_empty() {
                            response_parts.push(text);
                        }
                    }
                    Some(Ok(_)) => {}
                    Some(Err(e)) => {
                        cancel_token.cancel();
                        return Err(managed_failure(&e.to_string(), &response_parts));
                    }
                    None => break,
                }
            }
        }
    }

    match terminal_error {
        Some(error) => Err(managed_failure(&error, &response_parts)),
        // The stream also just ends when the turn is interrupted.
        None if cancel_token.is_cancelled() => {
            Err(managed_failure("Managed reply cancelled", &response_parts))
        }
        None => Ok(response_parts),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::stream;
    use std::time::Duration;
    use tokio::time::timeout;

    #[tokio::test]
    async fn stream_failure_preserves_partial_output_as_an_error() {
        let cancel = CancellationToken::new();
        let parent = CancellationToken::new();
        let mut events = stream::iter(vec![
            Ok(AgentEvent::Message(
                Message::assistant().with_text("partial work"),
            )),
            Err(anyhow::anyhow!("provider failed")),
        ])
        .boxed();
        let error = drain_managed_agent_reply("child", &mut events, &cancel, &parent)
            .await
            .unwrap_err();
        assert!(error.contains("provider failed"));
        assert!(error.contains("Partial response"));
        assert!(error.contains("partial work"));
        assert!(cancel.is_cancelled());
    }

    #[tokio::test]
    async fn managed_reply_rejects_terminal_messages_even_after_partial_text() {
        let cancel = CancellationToken::new();
        let parent = CancellationToken::new();
        let mut events = stream::iter(vec![
            Ok(AgentEvent::Message(
                Message::assistant().with_text("partial work"),
            )),
            Ok(AgentEvent::Message(
                Message::assistant()
                    .with_text("please retry")
                    .with_terminal_error("provider refused"),
            )),
        ])
        .boxed();
        let error = drain_managed_agent_reply("child", &mut events, &cancel, &parent)
            .await
            .unwrap_err();
        assert!(error.contains("provider refused"));
        assert!(error.contains("partial work"));
        assert!(!error.contains("please retry"));
    }

    #[tokio::test]
    async fn managed_reply_cancels_unanswerable_input_requests() {
        use crate::conversation::message::MessageContent;
        let messages = [
            Message::assistant().with_content(MessageContent::action_required_elicitation(
                "question",
                "Choose a value".into(),
                serde_json::json!({}),
            )),
            Message::assistant().with_frontend_tool_request(
                "save",
                Ok(rmcp::model::CallToolRequestParams::new("frontend__save")),
            ),
        ];
        for message in messages {
            let cancel = CancellationToken::new();
            let parent = CancellationToken::new();
            let mut events = pending_forever_after(Ok(AgentEvent::Message(message)));
            let err = timeout(
                Duration::from_secs(1),
                drain_managed_agent_reply("child", &mut events, &cancel, &parent),
            )
            .await
            .expect("unattended reply waited on user input")
            .unwrap_err();
            assert!(err.contains("child"));
            assert!(cancel.is_cancelled());
        }
    }

    #[tokio::test]
    async fn managed_turns_observe_deadlines_and_interrupts_during_setup() {
        let token = CancellationToken::new();
        let pending = std::future::pending::<Result<(), String>>();
        let err = bounded_reply(&token, Duration::from_millis(1), pending)
            .await
            .unwrap_err();
        assert!(err.contains("timed out"));
        assert!(token.is_cancelled());
        let err = bounded_reply(&token, Duration::from_secs(30), async { Ok(()) })
            .await
            .unwrap_err();
        assert!(err.contains("cancelled"));
        let token = CancellationToken::new();
        assert_eq!(
            bounded_reply(&token, Duration::from_secs(30), async { Ok("done") })
                .await
                .unwrap(),
            "done"
        );
    }

    #[tokio::test]
    async fn management_requires_an_operator_session_and_confirms_non_auto_mutations() {
        let root = tempfile::tempdir().unwrap();
        let manager = Arc::new(crate::session::SessionManager::new(
            root.path().join("data"),
        ));
        let client = OrchestratorClient::new(PlatformExtensionContext {
            extension_manager: None,
            session_manager: manager.clone(),
            session: None,
            use_login_shell_path: false,
            code_execution_runtime: crate::config::CodeExecutionRuntime::Enabled,
        })
        .unwrap();
        for (kind, mode) in [
            (SessionType::SubAgent, GoslingMode::Auto),
            (SessionType::User, GoslingMode::Chat),
            (SessionType::User, GoslingMode::Approve),
            (SessionType::User, GoslingMode::SmartApprove),
            (SessionType::User, GoslingMode::Auto),
        ] {
            let session = manager
                .create_session(root.path().to_owned(), "Caller".into(), kind, mode)
                .await
                .unwrap();
            let mut ctx = ToolCallContext::new(session.id, None, None);
            let operator = kind == SessionType::User && mode != GoslingMode::Chat;
            for confirmed in [false, true] {
                ctx.user_confirmed = confirmed;
                for name in [
                    "list_sessions",
                    "view_session",
                    "send_message",
                    "interrupt_agent",
                ] {
                    let read_only = matches!(name, "list_sessions" | "view_session");
                    let allowed = operator && (read_only || confirmed || mode == GoslingMode::Auto);
                    assert_eq!(
                        client.authorize_management(&ctx, name).await.is_ok(),
                        allowed
                    );
                    if !allowed {
                        let result = client
                            .call_tool(&ctx, name, None, CancellationToken::new())
                            .await
                            .unwrap();
                        assert_eq!(result.is_error, Some(true));
                    }
                }
            }
        }
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn start_agent_rejects_unapproved_parents_and_outside_directories() {
        use crate::config::GoslingMode;
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let manager = Arc::new(crate::session::SessionManager::new(
            data.path().to_path_buf(),
        ));
        let client = OrchestratorClient::new(PlatformExtensionContext {
            extension_manager: None,
            session_manager: Arc::clone(&manager),
            session: None,
            use_login_shell_path: false,
            code_execution_runtime: crate::config::CodeExecutionRuntime::Enabled,
        })
        .unwrap();
        let user = manager
            .create_session(
                root.path().to_path_buf(),
                "Parent".into(),
                SessionType::User,
                GoslingMode::SmartApprove,
            )
            .await
            .unwrap();
        let arguments = || {
            Some(
                serde_json::json!({"working_dir": "."})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
        };
        let error = client
            .handle_start_agent(&user.id, arguments())
            .await
            .unwrap_err();
        assert!(error.contains("Autonomous"));
        let child = manager
            .create_session(
                root.path().to_path_buf(),
                "Child".into(),
                SessionType::SubAgent,
                GoslingMode::Auto,
            )
            .await
            .unwrap();
        assert!(client
            .handle_start_agent(&child.id, arguments())
            .await
            .unwrap_err()
            .contains("Subagents cannot"));
        manager
            .update(&user.id)
            .gosling_mode(GoslingMode::Auto)
            .apply()
            .await
            .unwrap();
        let arguments = Some(
            serde_json::json!({"working_dir": outside.path()})
                .as_object()
                .unwrap()
                .clone(),
        );
        assert!(client
            .handle_start_agent(&user.id, arguments)
            .await
            .unwrap_err()
            .contains("outside the parent"));
    }

    fn pending_forever_after<'a>(
        first: anyhow::Result<AgentEvent>,
    ) -> BoxStream<'a, Result<AgentEvent>> {
        stream::once(async move { first })
            .chain(stream::pending())
            .boxed()
    }

    // Reproduces ORCH-003: a managed agent's tool call needing approval used to hang
    // `drain_managed_agent_reply` forever, since nothing ever answers the confirmation
    // channel for an orchestrator-managed session. This stream mimics that exactly: it
    // yields the `ActionRequired` message the real approval flow would emit, then never
    // yields again (as `handle_approval_tool_requests` would, parked on `confirmation_rx`).
    #[tokio::test]
    async fn drain_managed_agent_reply_fails_closed_on_approval_request_instead_of_hanging() {
        let action_required_msg = Message::assistant().with_action_required(
            "req-1".to_string(),
            "developer__shell".to_string(),
            serde_json::Map::new(),
            None,
            None,
            None,
        );
        let mut fake_stream = pending_forever_after(Ok(AgentEvent::Message(action_required_msg)));

        let cancel_token = CancellationToken::new();
        let parent_cancel = CancellationToken::new();

        let result = timeout(
            Duration::from_secs(5),
            drain_managed_agent_reply("session-1", &mut fake_stream, &cancel_token, &parent_cancel),
        )
        .await
        .expect("drain_managed_agent_reply hung instead of failing closed");

        let err = result.expect_err("expected an Err when approval is required and unanswerable");
        assert!(
            err.contains("session-1"),
            "error should name the session: {err}"
        );
        assert!(
            err.contains("developer__shell"),
            "error should name the blocked tool: {err}"
        );
        assert!(
            cancel_token.is_cancelled(),
            "the managed agent's turn should be cancelled so it doesn't keep running"
        );
    }

    #[tokio::test]
    async fn drain_managed_agent_reply_returns_text_when_no_approval_needed() {
        let mut fake_stream = stream::iter(vec![
            Ok(AgentEvent::Message(Message::assistant().with_text("hello"))),
            Ok(AgentEvent::Message(Message::assistant().with_text("world"))),
        ])
        .boxed();

        let cancel_token = CancellationToken::new();
        let parent_cancel = CancellationToken::new();

        let result = timeout(
            Duration::from_secs(5),
            drain_managed_agent_reply("session-1", &mut fake_stream, &cancel_token, &parent_cancel),
        )
        .await
        .expect("drain_managed_agent_reply should not hang on a normal stream");

        assert_eq!(result, Ok(vec!["hello".to_string(), "world".to_string()]));
        assert!(
            !cancel_token.is_cancelled(),
            "the normal path must not cancel the managed agent's turn"
        );
    }

    #[tokio::test]
    async fn an_interrupt_during_the_last_step_is_not_reported_as_success() {
        let cancel_token = CancellationToken::new();
        let interrupt = cancel_token.clone();
        let mut fake_stream = stream::iter([Message::assistant().with_text("half done")])
            .map(move |message| {
                interrupt.cancel();
                Ok(AgentEvent::Message(message))
            })
            .boxed();

        let error = drain_managed_agent_reply(
            "session-1",
            &mut fake_stream,
            &cancel_token,
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();

        assert!(error.contains("cancelled"), "{error}");
        assert!(error.contains("half done"), "{error}");
    }

    #[tokio::test]
    async fn drain_managed_agent_reply_honors_parent_cancellation() {
        let mut fake_stream: BoxStream<'_, Result<AgentEvent>> = stream::pending().boxed();

        let cancel_token = CancellationToken::new();
        let parent_cancel = CancellationToken::new();
        parent_cancel.cancel();

        let result = timeout(
            Duration::from_secs(5),
            drain_managed_agent_reply("session-1", &mut fake_stream, &cancel_token, &parent_cancel),
        )
        .await
        .expect("drain_managed_agent_reply should not hang when the parent cancels");

        assert_eq!(result, Err("Cancelled by parent session".to_string()));
        assert!(cancel_token.is_cancelled());
    }
}
