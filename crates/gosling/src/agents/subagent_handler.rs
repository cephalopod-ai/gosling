use crate::session::session_manager::SessionTurnLease;
use crate::{
    agents::{subagent_task_config::TaskConfig, Agent, AgentConfig, AgentEvent, SessionConfig},
    conversation::{
        message::{Message, MessageContent},
        Conversation,
    },
    prompt_template::render_template,
};
use anyhow::{anyhow, Result};
use futures::StreamExt;
use rmcp::model::{
    ErrorCode, ErrorData, LoggingLevel, LoggingMessageNotificationParam, Notification,
    ServerNotification,
};
use serde::Serialize;
use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use tracing::debug;

pub type OnMessageCallback = Arc<dyn Fn(&Message) + Send + Sync>;

// A parent can have multiple extension clients and each session has its own
// agent. They all consume the same process resources.
static ACTIVE_SUBAGENTS: AtomicUsize = AtomicUsize::new(0);

pub(crate) struct SubagentSlot(());

impl SubagentSlot {
    pub(crate) fn reserve() -> Result<Self, String> {
        let limit = crate::config::Config::global()
            .get_param::<usize>("GOSLING_MAX_CONCURRENT_SUBAGENTS")
            .unwrap_or(5);
        if limit == 0 {
            return Err("Delegation is disabled by GOSLING_MAX_CONCURRENT_SUBAGENTS=0.".into());
        }
        ACTIVE_SUBAGENTS
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |active| {
                (active < limit).then(|| active + 1)
            })
            .map(|_| Self(()))
            .map_err(|_| format!(
                "Subagent limit reached (GOSLING_MAX_CONCURRENT_SUBAGENTS={limit}). Wait for a task to finish before delegating."
            ))
    }
}

impl Drop for SubagentSlot {
    fn drop(&mut self) {
        ACTIVE_SUBAGENTS.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Serialize)]
pub struct SubagentPromptContext {
    pub max_turns: usize,
    pub subagent_id: String,
    pub task_instructions: String,
    pub tool_count: usize,
    pub available_tools: String,
}

type AgentMessagesFuture =
    Pin<Box<dyn Future<Output = Result<(Conversation, Option<String>, Vec<String>)>> + Send>>;

/// The unit of work delegated to a subagent: system instructions plus the
/// user-facing prompt that kicks it off.
#[derive(Debug, Clone, Default)]
pub struct SubagentTask {
    pub instructions: Option<String>,
    pub prompt: Option<String>,
}

pub struct SubagentRunParams {
    pub slot: SubagentSlot,
    pub lease: Arc<SessionTurnLease>,
    pub config: AgentConfig,
    pub task: SubagentTask,
    pub task_config: TaskConfig,
    pub return_last_only: bool,
    pub session_id: String,
    pub cancellation_token: Option<CancellationToken>,
    pub on_message: Option<OnMessageCallback>,
    pub notification_tx: Option<tokio::sync::mpsc::UnboundedSender<ServerNotification>>,
    pub parent_tool_request_id: Option<String>,
}

pub async fn run_subagent_task(params: SubagentRunParams) -> Result<String, anyhow::Error> {
    let return_last_only = params.return_last_only;
    let resolved_extensions = params
        .task_config
        .extensions
        .iter()
        .map(crate::agents::ExtensionConfig::name)
        .collect::<Vec<_>>();
    let (messages, final_output, failed_extensions) =
        get_agent_messages(params).await.map_err(|e| {
            ErrorData::new(
                ErrorCode::INTERNAL_ERROR,
                format!("Failed to execute task: {}", e),
                None,
            )
        })?;

    let response = match final_output {
        Some(output) => output,
        None => extract_response_text(&messages, return_last_only),
    };

    let response = prepend_extension_failure_warning(response, &failed_extensions);
    Ok(prepend_resolved_authority(response, &resolved_extensions))
}

fn prepend_resolved_authority(response: String, extensions: &[String]) -> String {
    let authority = if extensions.is_empty() {
        "none".to_string()
    } else {
        extensions.join(", ")
    };
    format!("[Resolved delegate authority: extensions = {authority}]\n\n{response}")
}

/// Requested extensions the subagent couldn't load run with a silently
/// reduced tool surface unless the caller sees this: prefix the response
/// with a warning naming them, so the delegating model (and any operator
/// reading the result) knows the task ran with fewer tools than requested
/// rather than assuming the extensions were simply unnecessary.
fn prepend_extension_failure_warning(response: String, failed_extensions: &[String]) -> String {
    if failed_extensions.is_empty() {
        return response;
    }
    format!(
        "[Warning: the following requested extension(s) failed to load and were unavailable \
        to this subagent: {}]\n\n{}",
        failed_extensions.join(", "),
        response
    )
}

fn extract_response_text(messages: &Conversation, return_last_only: bool) -> String {
    if return_last_only {
        messages
            .messages()
            .last()
            .and_then(|message| {
                message.content.iter().find_map(|content| match content {
                    crate::conversation::message::MessageContent::Text(text_content) => {
                        Some(text_content.text.clone())
                    }
                    _ => None,
                })
            })
            .unwrap_or_else(|| String::from("No text content in last message"))
    } else {
        let all_text_content: Vec<String> = messages
            .iter()
            .flat_map(|message| {
                message.content.iter().filter_map(|content| match content {
                    crate::conversation::message::MessageContent::Text(text_content) => {
                        Some(text_content.text.clone())
                    }
                    crate::conversation::message::MessageContent::ToolResponse(tool_response) => {
                        if let Ok(result) = &tool_response.tool_result {
                            let texts: Vec<String> = result
                                .content
                                .iter()
                                .filter_map(|content| {
                                    if let rmcp::model::RawContent::Text(raw_text_content) =
                                        &content.raw
                                    {
                                        Some(raw_text_content.text.clone())
                                    } else {
                                        None
                                    }
                                })
                                .collect();
                            if !texts.is_empty() {
                                Some(format!("Tool result: {}", texts.join("\n")))
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    }
                    _ => None,
                })
            })
            .collect();

        all_text_content.join("\n")
    }
}

pub const SUBAGENT_TOOL_REQUEST_TYPE: &str = "subagent_tool_request";

// Dropping the sender also releases shutdown if a timeout or task abort
// drops the run future. Normal and error returns await teardown.
async fn run_with_shutdown<T>(
    agent: Arc<Agent>,
    slot: SubagentSlot,
    lease: Arc<SessionTurnLease>,
    run: impl Future<Output = Result<T>>,
) -> Result<T> {
    let (finished, waiter) = tokio::sync::oneshot::channel::<()>();
    let run_lease = lease.clone();
    let shutdown = tokio::spawn(async move {
        let _slot = slot;
        let _ = waiter.await;
        agent.shutdown().await;
        // An immediate follow-up should not race a detached lease release.
        if let Ok(lease) = Arc::try_unwrap(lease) {
            lease.release().await?;
        }
        Ok::<_, anyhow::Error>(())
    });
    let result = run_lease.scope(run).await;
    drop(run_lease);
    drop(finished);
    shutdown.await??;
    result
}

/// Delegated turns have no client polling their reply for interactive input.
pub(super) async fn unattended_input_error(session_id: &str, message: &Message) -> Option<String> {
    use crate::action_required_manager::{ActionRequiredManager, ElicitationOutcome};
    use crate::conversation::message::ActionRequiredData;

    for content in &message.content {
        let reason = match content {
            MessageContent::ActionRequired(action) => match &action.data {
                ActionRequiredData::ToolConfirmation { tool_name, .. } => {
                    format!("requires approval for tool `{tool_name}`")
                }
                ActionRequiredData::Elicitation { id, .. } => {
                    if let Ok(claim) = ActionRequiredManager::global()
                        .claim_response(session_id, id)
                        .await
                    {
                        let _ = claim.submit(ElicitationOutcome::Cancel);
                    }
                    "requires a response from the user".into()
                }
                ActionRequiredData::ElicitationResponse { .. } => continue,
            },
            MessageContent::FrontendToolRequest(_) => "requires a frontend tool".into(),
            _ => continue,
        };
        return Some(format!(
            "Agent session '{session_id}' {reason}. Open the session to continue interactively."
        ));
    }
    None
}

fn get_agent_messages(params: SubagentRunParams) -> AgentMessagesFuture {
    let agent = Arc::new(Agent::with_config(params.config.clone()));
    let shutdown_agent = agent.clone();
    let SubagentRunParams {
        lease,
        slot,
        task,
        task_config,
        session_id,
        cancellation_token,
        on_message,
        notification_tx,
        parent_tool_request_id,
        ..
    } = params;
    let run_lease = lease.clone();
    let run = async move {
        let system_instructions = task.instructions.clone().unwrap_or_default();
        let user_task = task.prompt.clone().unwrap_or_else(|| "Begin.".to_string());

        agent
            .update_provider(
                task_config.provider.clone(),
                task_config.model_config.clone(),
                &session_id,
            )
            .await
            .map_err(|e| anyhow!("Failed to set provider on sub agent: {}", e))?;

        let mut failed_extensions = Vec::new();
        for extension in &task_config.extensions {
            if let Err(e) = agent.start_extension(extension.clone(), &session_id).await {
                debug!(
                    "Failed to add extension '{}' to subagent: {}",
                    extension.name(),
                    e
                );
                failed_extensions.push(extension.name().to_string());
            }
        }

        let subagent_prompt =
            build_subagent_prompt(&agent, &task_config, &session_id, system_instructions).await?;
        agent.override_system_prompt(subagent_prompt).await;

        let user_message = Message::user().with_text(user_task);
        let mut conversation = Conversation::new_unvalidated(vec![user_message.clone()]);

        let session_config = SessionConfig {
            id: session_id.clone(),
            max_turns: task_config.max_turns.map(|v| v as u32),
            compacted_context: false,
            tail_limit: None,
        };

        // Kept alongside the clone moved into `reply` so cancellation can
        // still be observed after the loop below ends, whether the loop
        // exited because the stream completed normally or because it was
        // cancelled mid-run.
        let cancellation_check = cancellation_token.clone();

        let mut stream =
            crate::session_context::with_session_id(Some(session_id.to_string()), async {
                agent
                    .reply_with_turn_lease(
                        user_message,
                        session_config,
                        cancellation_token,
                        Some(run_lease),
                    )
                    .await
            })
            .await
            .map_err(|e| anyhow!("Failed to get reply from agent: {}", e))?;

        loop {
            let message_result = tokio::select! {
                biased;
                _ = crate::utils::wait_for_cancellation(&cancellation_check) => break,
                message_result = stream.next() => message_result,
            };
            let Some(message_result) = message_result else {
                break;
            };
            match message_result {
                Ok(AgentEvent::Message(msg)) => {
                    if let Some(error) = unattended_input_error(&session_id, &msg).await {
                        if let Some(token) = &cancellation_check {
                            token.cancel();
                        }
                        return Err(anyhow!(error));
                    }
                    if let Some(ref callback) = on_message {
                        callback(&msg);
                    }
                    if let Some(ref tx) = notification_tx {
                        for content in &msg.content {
                            if let Some(notif) = create_tool_notification(
                                content,
                                &session_id,
                                parent_tool_request_id.as_deref(),
                            ) {
                                if tx.send(notif).is_err() {
                                    debug!(
                                        "Notification receiver dropped for subagent {}",
                                        session_id
                                    );
                                }
                            }
                        }
                    }
                    conversation.push(msg);
                }
                Ok(AgentEvent::Usage(_)) => {}
                Ok(AgentEvent::ContextUsage(_)) => {}
                Ok(AgentEvent::McpNotification(_)) => {}
                Ok(AgentEvent::HistoryReplaced(updated_conversation)) => {
                    conversation = updated_conversation;
                }
                Err(e) => {
                    tracing::error!("Error receiving message from subagent: {}", e);
                    return Err(
                        e.context("subagent's reply stream ended with an error before completing")
                    );
                }
            }
        }

        // The reply loop breaks out on cancellation with no terminal
        // message appended (see Agent::reply_internal), so a cancelled run
        // and a normally-completed run are otherwise indistinguishable here
        // — without this check, a cancelled delegate() would return
        // whatever partial text streamed before cancellation wrapped in
        // CallToolResult::success, misreporting a truncated, incomplete run
        // as having finished normally.
        if crate::utils::is_token_cancelled(&cancellation_check) {
            anyhow::bail!("subagent task was cancelled before completing");
        }

        if let Some(error) = terminal_failure(&conversation) {
            anyhow::bail!("subagent run ended with an error: {error}");
        }

        Ok((conversation, None, failed_extensions))
    };
    Box::pin(run_with_shutdown(shutdown_agent, slot, lease, run))
}

/// A provider failure that ended the reply is rendered as assistant text for interactive users;
/// for a delegate it must surface as a failed run, not as the delegate's answer.
fn terminal_failure(conversation: &Conversation) -> Option<String> {
    conversation
        .messages()
        .iter()
        .rev()
        // HistoryReplaced can carry an older, failed assignment on resume.
        .take_while(|message| message.role != rmcp::model::Role::User)
        .find_map(|message| message.metadata.terminal_error.clone())
}

async fn build_subagent_prompt(
    agent: &Agent,
    task_config: &TaskConfig,
    session_id: &str,
    system_instructions: String,
) -> Result<String> {
    let tools: Vec<_> = agent
        .list_tools(session_id, None)
        .await?
        .into_iter()
        .filter(super::reply_parts::is_tool_visible_to_model)
        .collect();
    render_template(
        "subagent_system.md",
        &SubagentPromptContext {
            max_turns: task_config
                .max_turns
                .expect("TaskConfig always sets max_turns"),
            subagent_id: session_id.to_string(),
            task_instructions: system_instructions,
            tool_count: tools.len(),
            available_tools: tools
                .iter()
                .map(|t| t.name.to_string())
                .collect::<Vec<_>>()
                .join(", "),
        },
    )
    .map_err(|e| anyhow!("Failed to render subagent system prompt: {}", e))
}

/// `parent_tool_request_id` names the delegate call that owns the subagent. Every concurrent
/// tool stream of the parent receives the summon client's broadcast, so this is what lets the
/// parent attach the notification to the right delegate call.
pub fn create_tool_notification(
    content: &MessageContent,
    subagent_id: &str,
    parent_tool_request_id: Option<&str>,
) -> Option<ServerNotification> {
    if let MessageContent::ToolRequest(req) = content {
        let tool_call = req.tool_call.as_ref().ok()?;

        let mut data = serde_json::json!({
            "type": SUBAGENT_TOOL_REQUEST_TYPE,
            "subagent_id": subagent_id,
            "tool_request_id": req.id,
            "tool_call": {
                "name": tool_call.name,
                "arguments": tool_call.arguments
            }
        });
        if let Some(parent_tool_request_id) = parent_tool_request_id {
            data["parent_tool_request_id"] = parent_tool_request_id.into();
        }

        Some(ServerNotification::LoggingMessageNotification(
            Notification::new(
                LoggingMessageNotificationParam::new(LoggingLevel::Info, data)
                    .with_logger(format!("subagent:{}", subagent_id)),
            ),
        ))
    } else {
        None
    }
}

pub(crate) fn should_forward_subagent_tool_notification(
    seen: &mut HashSet<(String, String)>,
    request_id: &str,
    notification: &ServerNotification,
) -> bool {
    let ServerNotification::LoggingMessageNotification(notification) = notification else {
        return true;
    };
    let Some(data) = notification.params.data.as_object() else {
        return true;
    };
    if data.get("type").and_then(|value| value.as_str()) != Some(SUBAGENT_TOOL_REQUEST_TYPE) {
        return true;
    }
    let Some(subagent_id) = data.get("subagent_id").and_then(|value| value.as_str()) else {
        return true;
    };
    let Some(tool_request_id) = data.get("tool_request_id").and_then(|value| value.as_str()) else {
        return true;
    };
    if data
        .get("parent_tool_request_id")
        .and_then(|value| value.as_str())
        .is_some_and(|owner| owner != request_id)
    {
        return false;
    }
    seen.insert((subagent_id.to_string(), tool_request_id.to_string()))
}

#[cfg(test)]
mod tests {
    use super::{
        create_tool_notification, should_forward_subagent_tool_notification,
        SUBAGENT_TOOL_REQUEST_TYPE,
    };
    use crate::conversation::message::{Message, MessageContent};
    use rmcp::model::{CallToolRequestParams, ServerNotification};
    use serde_json::json;
    use std::collections::HashSet;

    #[tokio::test]
    async fn approval_unavailable_error_names_session_and_tool() {
        let message = Message::assistant().with_action_required(
            "req",
            "developer__shell".into(),
            serde_json::Map::new(),
            None,
            None,
            None,
        );
        let error = super::unattended_input_error("session-42", &message)
            .await
            .unwrap();
        assert!(error.contains("session-42"));
        assert!(error.contains("developer__shell"));
        assert!(error.contains("approval"));
    }

    #[tokio::test]
    async fn unattended_elicitation_cancels_the_session_request() {
        use crate::action_required_manager::{ActionRequiredManager, ElicitationOutcome};
        let manager = ActionRequiredManager::global();
        let pending = manager.open_pending("child".into(), None);
        let message = Message::assistant().with_content(
            MessageContent::action_required_elicitation(pending.id(), "Choose".into(), json!({})),
        );
        assert!(super::unattended_input_error("child", &message)
            .await
            .is_some());
        assert_eq!(
            manager
                .wait_for_pending(pending, std::time::Duration::from_secs(1))
                .await
                .unwrap(),
            ElicitationOutcome::Cancel
        );
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn delegate_shutdown_drains_live_extensions_on_error_and_abort() {
        use crate::agents::{Agent, AgentConfig, ExtensionConfig, GoslingPlatform};
        use crate::config::{permission::PermissionManager, GoslingMode};
        use crate::session::{SessionManager, SessionType};
        use std::sync::Arc;

        let root = tempfile::tempdir().unwrap();
        let sessions = Arc::new(SessionManager::new(root.path().join("data")));
        let session = sessions
            .create_session(
                root.path().to_owned(),
                "Test".into(),
                SessionType::SubAgent,
                GoslingMode::Auto,
            )
            .await
            .unwrap();
        let agent = Arc::new(Agent::with_config(AgentConfig::new(
            sessions.clone(),
            PermissionManager::instance(),
            GoslingMode::Auto,
            true,
            GoslingPlatform::GoslingCli,
        )));
        for abort in [false, true] {
            agent
                .start_extension(
                    ExtensionConfig::Platform {
                        name: "developer".into(),
                        description: "Developer".into(),
                        display_name: None,
                        bundled: Some(true),
                        available_tools: vec![],
                    },
                    &session.id,
                )
                .await
                .unwrap();
            let extensions = &agent.extension_manager;
            assert!(extensions.is_extension_enabled("developer").await);
            let slot = super::SubagentSlot::reserve().unwrap();
            let lease = Arc::new(
                sessions
                    .acquire_session_turn_lease(&session.id, None)
                    .await
                    .unwrap(),
            );
            if abort {
                let (ready, started) = tokio::sync::oneshot::channel();
                let run = tokio::spawn(super::run_with_shutdown(
                    agent.clone(),
                    slot,
                    lease,
                    async move {
                        ready.send(()).unwrap();
                        std::future::pending::<anyhow::Result<()>>().await
                    },
                ));
                started.await.unwrap();
                run.abort();
                assert!(run.await.unwrap_err().is_cancelled());
                tokio::time::timeout(std::time::Duration::from_secs(5), async {
                    while extensions.is_extension_enabled("developer").await {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .unwrap();
            } else {
                let result: anyhow::Result<()> =
                    super::run_with_shutdown(agent.clone(), slot, lease, async {
                        anyhow::bail!("delegate failed")
                    })
                    .await;
                assert_eq!(result.unwrap_err().to_string(), "delegate failed");
            }
            assert!(!extensions.is_extension_enabled("developer").await);
        }
    }

    #[test]
    fn create_tool_notification_for_tool_request() {
        let tool_call = CallToolRequestParams::new("developer__shell".to_string())
            .with_arguments(json!({"command": "ls"}).as_object().unwrap().clone());
        let content = MessageContent::tool_request("req1", Ok(tool_call));
        let notification =
            create_tool_notification(&content, "session_1", None).expect("expected notification");

        let ServerNotification::LoggingMessageNotification(log_notif) = notification else {
            panic!("expected logging notification");
        };
        let data = log_notif
            .params
            .data
            .as_object()
            .expect("expected object data");
        assert_eq!(
            data.get("type").and_then(|v| v.as_str()),
            Some(SUBAGENT_TOOL_REQUEST_TYPE)
        );
        assert_eq!(
            data.get("subagent_id").and_then(|v| v.as_str()),
            Some("session_1")
        );
        assert_eq!(
            data.get("tool_request_id").and_then(|v| v.as_str()),
            Some("req1")
        );
        let tool_call = data
            .get("tool_call")
            .and_then(|v| v.as_object())
            .expect("expected tool_call object");
        assert_eq!(
            tool_call.get("name").and_then(|v| v.as_str()),
            Some("developer__shell")
        );
    }

    #[test]
    fn create_tool_notification_ignores_non_tool_request() {
        let content = MessageContent::text("hello");
        assert!(create_tool_notification(&content, "session_1", None).is_none());
    }

    #[test]
    fn owned_subagent_tool_notification_is_forwarded_only_by_its_delegate_call() {
        let tool_call = CallToolRequestParams::new("developer__write".to_string());
        let notification = create_tool_notification(
            &MessageContent::tool_request("req1", Ok(tool_call)),
            "session_1",
            Some("delegate_1"),
        )
        .unwrap();
        let ServerNotification::LoggingMessageNotification(log_notif) = &notification else {
            panic!("expected logging notification");
        };
        assert_eq!(
            log_notif.params.data["parent_tool_request_id"],
            json!("delegate_1")
        );
        let mut seen = HashSet::new();

        assert!(!should_forward_subagent_tool_notification(
            &mut seen,
            "delegate_0",
            &notification
        ));
        assert!(should_forward_subagent_tool_notification(
            &mut seen,
            "delegate_1",
            &notification
        ));
        assert!(!should_forward_subagent_tool_notification(
            &mut seen,
            "delegate_1",
            &notification
        ));
    }

    #[test]
    fn rebroadcast_subagent_tool_notification_is_forwarded_once() {
        let tool_call = CallToolRequestParams::new("developer__shell".to_string())
            .with_arguments(json!({"command": "ls"}).as_object().unwrap().clone());
        let first = create_tool_notification(
            &MessageContent::tool_request("req1", Ok(tool_call.clone())),
            "session_1",
            None,
        )
        .unwrap();
        let second = create_tool_notification(
            &MessageContent::tool_request("req2", Ok(tool_call)),
            "session_1",
            None,
        )
        .unwrap();
        let mut seen = HashSet::new();

        assert!(should_forward_subagent_tool_notification(
            &mut seen, "delegate", &first
        ));
        assert!(!should_forward_subagent_tool_notification(
            &mut seen, "delegate", &first
        ));
        assert!(should_forward_subagent_tool_notification(
            &mut seen, "delegate", &second
        ));
    }

    #[test]
    fn prepend_extension_failure_warning_leaves_response_untouched_when_nothing_failed() {
        let response = super::prepend_extension_failure_warning("done".to_string(), &[]);
        assert_eq!(response, "done");
    }

    #[test]
    fn prepend_extension_failure_warning_names_failed_extensions() {
        let response = super::prepend_extension_failure_warning(
            "done".to_string(),
            &["computercontroller".to_string(), "summarize".to_string()],
        );
        assert!(response.starts_with("[Warning:"));
        assert!(response.contains("computercontroller"));
        assert!(response.contains("summarize"));
        assert!(
            response.ends_with("done"),
            "the original response text must still be present: {response}"
        );
    }

    #[test]
    fn resolved_authority_is_disclosed_for_empty_and_nonempty_extension_sets() {
        assert_eq!(
            super::prepend_resolved_authority("done".to_string(), &[]),
            "[Resolved delegate authority: extensions = none]\n\ndone"
        );
        assert_eq!(
            super::prepend_resolved_authority(
                "done".to_string(),
                &["developer".to_string(), "summarize".to_string()],
            ),
            "[Resolved delegate authority: extensions = developer, summarize]\n\ndone"
        );
    }

    #[test]
    fn terminal_provider_failure_fails_the_subagent_run() {
        let conversation = crate::conversation::Conversation::new_unvalidated(vec![
            Message::user().with_text("research"),
            Message::assistant()
                .with_text(
                    "Ran into this error: Request failed: fake external provider failure.\n\n\
                     Please retry if you think this is a transient or recoverable error.",
                )
                .with_terminal_error("Request failed: fake external provider failure"),
        ]);
        assert_eq!(
            super::terminal_failure(&conversation).as_deref(),
            Some("Request failed: fake external provider failure")
        );
    }

    #[test]
    fn completed_and_recovered_subagent_runs_are_not_failures() {
        let conversation = crate::conversation::Conversation::new_unvalidated(vec![
            Message::user().with_text("earlier attempt"),
            Message::assistant()
                .with_text("failed")
                .with_terminal_error("earlier failure"),
            Message::user().with_text("research"),
            Message::assistant().with_text(
                "Request failed: blip\n\nContinuing with the tool results already collected.",
            ),
            Message::assistant().with_text("final answer"),
        ]);
        assert_eq!(super::terminal_failure(&conversation), None);
    }
}
