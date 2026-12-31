//! ACP prompt conversion, execution, completion, and usage projection.
//!
//! Maintainers: preserve run fencing, stream ordering, and terminal-state persistence here.
//! Clients: prompt cancellation, notifications, usage, and response semantics remain stable.

use super::*;

/// Shown in the chat, and carried as the prompt error, when a Deep Research
/// turn ends on a question to the operator instead of a report.
const RESEARCH_AWAITING_REPLY_NOTICE: &str =
    "Deep Research is waiting for your reply. Answer the question above and it will continue and write the report.";
const RESEARCH_AWAITING_REPLY_REASON: &str = "deep_research_awaiting_reply";
const RESEARCH_PERMISSION_DENIED_REASON: &str = "deep_research_permission_denied";
const SESSION_ARCHIVED_REASON: &str = "session_archived";
/// Prefix `Agent::handle_denied_tools` puts on the result of a tool call the
/// permission policy refused.
const POLICY_DENIED_TOOL_RESULT_PREFIX: &str = "Tool denied by policy:";
/// How long a cancelled prompt waits for its closing writes before it answers
/// anyway. Clients expect a cancel to end the prompt within seconds, even while
/// another writer holds the session store.
const CANCELLED_TURN_BOOKKEEPING_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);
/// Artifacts announced after a turn: every one the turn recorded or re-saw.
/// Re-announcing the newest 200-row page instead left a turn with more outputs
/// showing only 200 of them until a reload, and re-sent unchanged rows every
/// turn. The cap matches the desktop's `ARTIFACT_TOTAL_LIMIT`.
const ARTIFACT_UPDATE_LIMIT: usize = 2000;

/// Tool calls this turn that the permission policy refused. A research turn
/// that wrote nothing after such a refusal is blocked on a permission, not on
/// an answer from the operator.
#[derive(Default)]
struct PolicyDeniedTools {
    requested: HashMap<String, String>,
    denied: Vec<String>,
}

impl PolicyDeniedTools {
    fn observe(&mut self, content: &MessageContent) {
        match content {
            MessageContent::ToolRequest(request) => {
                if let Ok(call) = &request.tool_call {
                    self.requested
                        .insert(request.id.clone(), call.name.to_string());
                }
            }
            MessageContent::ToolResponse(response) => {
                let Ok(result) = &response.tool_result else {
                    return;
                };
                let denied_by_policy = result.is_error == Some(true)
                    && result.content.iter().any(|content| {
                        content.as_text().is_some_and(|text| {
                            text.text.starts_with(POLICY_DENIED_TOOL_RESULT_PREFIX)
                        })
                    });
                if !denied_by_policy {
                    return;
                }
                if let Some(name) = self.requested.get(&response.id) {
                    if !self.denied.contains(name) {
                        self.denied.push(name.clone());
                    }
                }
            }
            _ => {}
        }
    }

    fn research_notice(&self) -> Option<String> {
        if self.denied.is_empty() {
            return None;
        }
        let tools = self
            .denied
            .iter()
            .map(|name| format!("`{name}`"))
            .collect::<Vec<_>>()
            .join(", ");
        Some(format!(
            "Deep Research could not write the report: the permission policy denied this turn's \
             {tools} tool calls. Change those tools' Never Allow permission to Always Allow, \
             then send your message again."
        ))
    }
}

fn to_nonnegative_u64(value: Option<i32>) -> Option<u64> {
    value.and_then(|v| u64::try_from(v).ok())
}

pub(super) fn build_prompt_usage(session: &Session) -> Option<Usage> {
    prompt_usage_from_tokens(session.usage)
}

fn prompt_usage_from_tokens(
    tokens: gosling_providers::conversation::token_usage::Usage,
) -> Option<Usage> {
    let total = to_nonnegative_u64(tokens.total_tokens)?;
    let input = to_nonnegative_u64(tokens.input_tokens).unwrap_or(0);
    let output = to_nonnegative_u64(tokens.output_tokens).unwrap_or(0);
    Some(Usage::new(total, input, output))
}

pub(in crate::acp) struct UsageUpdates {
    pub(in crate::acp) custom: GoslingSessionNotification,
    pub(in crate::acp) standard: UsageUpdate,
}

#[cfg(test)]
pub(in crate::acp) fn build_usage_updates(session: &Session) -> Option<UsageUpdates> {
    build_usage_updates_inner(session, None, None)
}

pub(in crate::acp) fn build_usage_updates_with_limit(
    session: &Session,
    context_limit: Option<usize>,
) -> Option<UsageUpdates> {
    build_usage_updates_inner(session, None, context_limit)
}

pub(in crate::acp) fn build_usage_updates_with_context(
    session: &Session,
    context: Option<&crate::context_mgmt::ContextUsageSnapshot>,
) -> Option<UsageUpdates> {
    build_usage_updates_inner(session, context, None)
}

fn build_usage_updates_inner(
    session: &Session,
    context: Option<&crate::context_mgmt::ContextUsageSnapshot>,
    context_limit: Option<usize>,
) -> Option<UsageUpdates> {
    let persisted_context_limit = session.model_config.as_ref()?.context_limit();
    let persisted_used = session.usage.total_tokens.unwrap_or(0).max(0) as u64;
    let last_request_used = context
        .and_then(|context| context.last_request_tokens)
        .map(|tokens| tokens as u64)
        .or_else(|| to_nonnegative_u64(session.last_request_tokens));
    let (used, ctx_limit, estimated) = match context {
        Some(context) => (
            context.current_tokens as u64,
            context.context_limit as u64,
            true,
        ),
        None => (
            persisted_used,
            context_limit.unwrap_or(persisted_context_limit) as u64,
            session.context_usage_estimated,
        ),
    };
    let accumulated_input_tokens =
        to_nonnegative_u64(session.accumulated_usage.input_tokens).unwrap_or(0);
    let accumulated_output_tokens =
        to_nonnegative_u64(session.accumulated_usage.output_tokens).unwrap_or(0);
    Some(UsageUpdates {
        custom: GoslingSessionNotification {
            session_id: session.id.clone(),
            update: GoslingSessionUpdate::UsageUpdate(SessionUsageUpdate {
                used,
                context_limit: ctx_limit,
                estimated,
                last_request_used,
                accumulated_input_tokens,
                accumulated_output_tokens,
                accumulated_cost: session.accumulated_cost,
            }),
        },
        standard: {
            let mut standard = UsageUpdate::new(used, ctx_limit);
            if let Some(amount) = session.accumulated_cost {
                standard = standard.cost(Cost::new(amount, "USD"));
            }
            standard
        },
    })
}

pub(in crate::acp) async fn resolve_active_context_limit(
    agent: &Agent,
    session: &Session,
) -> Option<usize> {
    let model_config = session.model_config.as_ref()?;
    let fallback = model_config.context_limit();
    let Ok(provider) = agent.provider().await else {
        return Some(fallback);
    };
    Some(
        provider
            .get_context_limit(model_config)
            .await
            .unwrap_or(fallback),
    )
}

impl GoslingAcpAgent {
    /// Convert ACP prompt content blocks into a user message.
    pub(super) fn convert_acp_prompt_to_message(prompt: &[ContentBlock]) -> Message {
        let mut message = Message::user();
        for block in prompt {
            match block {
                ContentBlock::Text(text) => {
                    let annotated = if let Some(ref ann) = text.annotations {
                        let audience: Vec<Role> = ann
                            .audience
                            .as_ref()
                            .map(|roles| {
                                roles
                                    .iter()
                                    .filter_map(|r| match r {
                                        agent_client_protocol::schema::v1::Role::Assistant => {
                                            Some(Role::Assistant)
                                        }
                                        agent_client_protocol::schema::v1::Role::User => {
                                            Some(Role::User)
                                        }
                                        _ => None,
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        let raw = RawTextContent {
                            text: sanitize_unicode_tags(&text.text),
                            meta: None,
                        };
                        if audience.is_empty() {
                            raw.no_annotation()
                        } else {
                            raw.no_annotation().with_audience(audience)
                        }
                    } else {
                        // No annotations — regular user text.
                        let sanitized = sanitize_unicode_tags(&text.text);
                        RawTextContent {
                            text: sanitized,
                            meta: None,
                        }
                        .no_annotation()
                    };
                    message = message.with_content(MessageContent::Text(annotated));
                }
                ContentBlock::Image(image) => {
                    message = message.with_image(&image.data, &image.mime_type);
                }
                ContentBlock::Resource(resource) => {
                    if let EmbeddedResourceResource::TextResourceContents(text_resource) =
                        &resource.resource
                    {
                        let header = format!("--- Resource: {} ---\n", text_resource.uri);
                        let content = format!("{}{}\n---\n", header, text_resource.text);
                        message = message.with_text(&content);
                    }
                }
                ContentBlock::ResourceLink(link) => {
                    if let Some(text) = read_resource_link(link.clone()) {
                        message = message.with_text(text);
                    }
                }
                ContentBlock::Audio(..) | _ => (),
            }
        }
        message
    }

    async fn record_acp_prompt_state(
        &self,
        session_id: &str,
        state: AcpPromptRunState,
    ) -> Result<(), agent_client_protocol::Error> {
        let value = state.to_value().map_err(|error| {
            agent_client_protocol::Error::internal_error()
                .data(format!("failed to serialize ACP prompt state: {error}"))
        })?;
        let key = format!(
            "{}.{}",
            AcpPromptRunState::EXTENSION_NAME,
            AcpPromptRunState::VERSION
        );
        self.session_manager
            .merge_extension_state(session_id, &key, value)
            .await
            .map_err(|error| {
                agent_client_protocol::Error::internal_error()
                    .data(format!("failed to persist ACP prompt state: {error}"))
            })
    }

    /// Closes a cancelled turn and records how it ended, giving up after
    /// [`CANCELLED_TURN_BOOKKEEPING_LIMIT`]. A turn left open that way is
    /// closed on the session's next load or prompt.
    async fn record_cancelled_turn(
        &self,
        session_id: &str,
        state: AcpPromptRunState,
        stopped_by_shutdown: bool,
    ) -> Result<Option<Message>, agent_client_protocol::Error> {
        let bookkeeping = async {
            // Without a closed turn the cancelled prompt merges into the next
            // one and the model re-executes it as live instruction.
            let closed = if stopped_by_shutdown {
                self.session_manager
                    .close_turn_stopped_by_shutdown(session_id)
                    .await
                    .map(|closed| (closed, None))
            } else {
                self.session_manager.close_cancelled_turn(session_id).await
            };
            let (_, notice) = closed.internal_err_ctx("Failed to record the cancelled turn")?;
            self.record_acp_prompt_state(session_id, state).await?;
            Ok(notice)
        };
        match tokio::time::timeout(CANCELLED_TURN_BOOKKEEPING_LIMIT, bookkeeping).await {
            Ok(recorded) => recorded,
            Err(_) => {
                warn!(
                    session_id,
                    "session store stayed busy; the cancelled turn is closed on its next load or prompt"
                );
                Ok(None)
            }
        }
    }

    /// Another window or client may archive a session this connection still
    /// has loaded; new input would then grow a session hidden from history.
    pub(super) async fn reject_archived_session(
        &self,
        session_id: &str,
    ) -> Result<(), agent_client_protocol::Error> {
        let Ok(session) = self
            .session_manager
            .get_session_without_message_stats(session_id)
            .await
        else {
            return Ok(());
        };
        if session.archived_at.is_none() {
            return Ok(());
        }
        let message = format!("session {session_id} is archived; restore it to continue");
        Err(
            agent_client_protocol::Error::new(-32600, message.clone()).data(serde_json::json!({
                "reason": SESSION_ARCHIVED_REASON,
                "message": message,
                "sessionId": session_id,
            })),
        )
    }

    pub(super) async fn on_prompt(
        &self,
        cx: &ConnectionTo<Client>,
        args: PromptRequest,
    ) -> Result<PromptResponse, agent_client_protocol::Error> {
        // The ACP session_id IS the thread ID.
        let session_id = args.session_id.0.to_string();
        // An empty prompt (or one with only unsupported blocks) used to reach
        // the provider as a placeholder "Hello" turn.
        let mut user_message = Self::convert_acp_prompt_to_message(&args.prompt);
        if let Some(value) = args
            .meta
            .as_ref()
            .and_then(|meta| meta.get("gosling/clientMessageId"))
        {
            let id = value
                .as_str()
                .and_then(|id| id.strip_prefix("client_"))
                .and_then(|id| Uuid::parse_str(id).ok())
                .ok_or_else(|| {
                    agent_client_protocol::Error::invalid_params()
                        .data("Invalid gosling/clientMessageId")
                })?;
            user_message = user_message.with_id(format!("client_{id}"));
        }
        if user_message.content.is_empty() {
            return Err(agent_client_protocol::Error::invalid_params()
                .data("prompt must contain at least one supported content block"));
        }
        self.reject_archived_session(&session_id).await?;
        let run_id = format!("run_{}", Uuid::new_v4());
        let cancel_token = self.prompt_run_shutdown.run_token();
        let _in_flight = self.prompt_run_shutdown.track();
        let _turn_claim = self
            .start_active_run(&session_id, run_id.clone(), cancel_token.clone())
            .await?;

        let result = self
            .run_registered_prompt(cx, &args, user_message, &run_id, &cancel_token)
            .await;
        if let Some(_guard) = self.clear_active_run(&session_id, &run_id).await {
            let _ = Self::send_active_run_update(cx, &args.session_id, None);
        }
        result
    }

    async fn run_registered_prompt(
        &self,
        cx: &ConnectionTo<Client>,
        args: &PromptRequest,
        user_message: Message,
        run_id: &str,
        cancel_token: &CancellationToken,
    ) -> Result<PromptResponse, agent_client_protocol::Error> {
        let session_id = args.session_id.0.to_string();
        let sid = sid_short(&session_id);
        let t_start = std::time::Instant::now();
        let turn_started_at = chrono::Utc::now();
        let research_run_started_at = turn_started_at - chrono::Duration::seconds(1);
        let agent = self.get_session_agent(&session_id).await?;

        if cancel_token.is_cancelled() {
            return Ok(PromptResponse::new(StopReason::Cancelled));
        }
        Self::send_active_run_update(cx, &args.session_id, Some(run_id))?;

        // A refusal by another store must leave that store's active run intact.
        let turn_lease = tokio::select! {
            biased;
            _ = cancel_token.cancelled() => return Ok(PromptResponse::new(StopReason::Cancelled)),
            acquired = self.session_manager.acquire_session_turn_lease(&session_id, Some(cancel_token)) => {
                Arc::new(acquired.map_err(|error| agent_client_protocol::Error::internal_error()
                    .data(format!("Error getting agent reply: {error}")))?)
            }
        };
        tokio::select! {
            biased;
            _ = cancel_token.cancelled() => return Ok(PromptResponse::new(StopReason::Cancelled)),
            recorded = turn_lease.scope(self.record_acp_prompt_state(&session_id, AcpPromptRunState::InProgress)) => recorded?,
        }

        let (compacted_context, tail_limit) = {
            let sessions = self.sessions.lock().await;
            sessions
                .get(&session_id)
                .map(|session| (session.compacted_context, session.tail_limit))
                .unwrap_or((false, DEFAULT_SESSION_TAIL_LIMIT))
        };

        let session_config = SessionConfig {
            id: session_id.clone(),
            max_turns: None,
            compacted_context,
            tail_limit: Some(tail_limit),
        };

        // Starting the turn waits on the session store; a cancel then ends it
        // like any other cancelled turn, closing whatever it already wrote.
        let reply = tokio::select! {
            biased;
            _ = cancel_token.cancelled() => Ok(stream::empty().boxed()),
            reply = turn_lease.scope(Box::pin(agent.reply_with_turn_lease(
                user_message, session_config, Some(cancel_token.clone()), Some(Arc::clone(&turn_lease)),
            ))) => reply,
        };
        let mut stream = match reply {
            Ok(stream) => stream,
            Err(error) => {
                turn_lease
                    .scope(self.record_acp_prompt_state(&session_id, AcpPromptRunState::Failed))
                    .await?;
                return Err(agent_client_protocol::Error::internal_error()
                    .data(format!("Error getting agent reply: {error}")));
            }
        };

        let mut was_cancelled = false;
        let mut first_event_logged = false;
        let mut event_count: u32 = 0;
        // Streaming chain buffer: tracks consecutive tool requests across
        // `AgentEvent::Message` events so chains that span multiple rows are
        // still registered. Sequential tool use (Bedrock/Anthropic) yields
        // request → response → request → response across separate
        // assistant/user messages, so tool responses are chain-neutral; only
        // non-tool content (text, thinking, image, etc.) breaks the run.
        // Holds `(tool_call_id, message_id_of_owning_row)` in arrival order;
        // re-registered eagerly each time a request arrives so
        // `handle_tool_response` finds the chain when subsequent responses
        // are processed.
        let mut chain_buffer: Vec<(String, String)> = Vec::new();
        let mut stream_error = None;
        let mut terminal_assistant_text = String::new();
        let mut current_assistant_message_ids = HashSet::new();
        let mut latest_context_usage = None;
        let mut last_provider_usage = None;
        let mut provider_usage_after_context = false;
        let mut policy_denied_tools = PolicyDeniedTools::default();
        let mut turn_limit_reached = false;
        let mut shown_message_ids: Vec<String> = Vec::new();

        loop {
            let event = tokio::select! {
                biased;
                _ = cancel_token.cancelled() => {
                    was_cancelled = true;
                    break;
                }
                event = stream.next() => event,
            };
            let Some(event) = event else {
                break;
            };
            event_count += 1;
            if !first_event_logged {
                debug!(
                    target: "perf",
                    sid = %sid,
                    ttft_ms = t_start.elapsed().as_millis() as u64,
                    "perf: prompt first stream event (time-to-first-token from prompt start)"
                );
                first_event_logged = true;
            }

            match event {
                Ok(crate::agents::AgentEvent::Message(message)) => {
                    // Agent persists messages via session_manager.add_message() internally.
                    let stored_message_id = message.id.clone();
                    turn_limit_reached |= message.metadata.turn_limit.is_some();
                    if let Some(message_id) = stored_message_id.as_ref() {
                        if !shown_message_ids.contains(message_id) {
                            shown_message_ids.push(message_id.clone());
                        }
                    }

                    if let Some(update) = message_projection::progressive_update(
                        &message,
                        self.supports_gosling_custom_notifications(),
                        false,
                    ) {
                        cx.send_notification(SessionNotification::new(
                            args.session_id.clone(),
                            update,
                        ))?;
                    }

                    if message.role == Role::Assistant
                        && (message.metadata.progressive.is_none() || message.is_agent_visible())
                    {
                        if let Some(message_id) = stored_message_id.as_ref() {
                            current_assistant_message_ids.insert(message_id.clone());
                        }
                        let mut message_text = String::new();
                        for content_item in &message.content {
                            if let MessageContent::Text(text) = content_item {
                                message_text.push_str(&text.text);
                                message_text.push('\n');
                            }
                        }
                        if !message_text.is_empty() {
                            terminal_assistant_text = message_text;
                        }
                    }

                    let mut sessions = self.sessions.lock().await;
                    let Some(session) = sessions.get_mut(&session_id) else {
                        stream_error = Some(
                            agent_client_protocol::Error::invalid_params()
                                .data(format!("Session not found: {}", session_id)),
                        );
                        break;
                    };

                    for content_item in &message.content {
                        if message.metadata.progressive.is_some()
                            && matches!(
                                content_item,
                                MessageContent::Text(_)
                                    | MessageContent::Thinking(_)
                                    | MessageContent::RedactedThinking(_)
                            )
                        {
                            continue;
                        }
                        policy_denied_tools.observe(content_item);
                        if let Some(error) = prompt_error_from_message_content(content_item) {
                            stream_error = Some(error);
                            break;
                        }

                        match content_item {
                            MessageContent::ToolRequest(tr) => {
                                if let Some(msg_id) = stored_message_id.as_deref() {
                                    chain_buffer.push((tr.id.clone(), msg_id.to_string()));
                                    // Re-register eagerly so the chain is in
                                    // place by the time the matching
                                    // `tool_response` triggers
                                    // `maybe_summarize_chain` (sequential
                                    // tool use interleaves request/response
                                    // events).
                                    extend_chain_membership(
                                        &chain_buffer,
                                        &mut session.chain_membership,
                                    );
                                }
                            }
                            MessageContent::ToolResponse(_) => {
                                // Chain-neutral: a response between two
                                // requests doesn't break the run, matching
                                // the frontend's `groupContentSections`.
                            }
                            _ => {
                                // Text, thinking, image, etc. end the run.
                                chain_buffer.clear();
                            }
                        }

                        if let Err(error) = self
                            .handle_message_content(
                                content_item,
                                &args.session_id,
                                &session_id,
                                stored_message_id.as_deref(),
                                message.created,
                                &message.role,
                                message.metadata.steer,
                                &agent,
                                session,
                                cx,
                            )
                            .await
                        {
                            stream_error = Some(error);
                            break;
                        }
                    }
                    if stream_error.is_none() {
                        stream_error = prompt_error_from_message(&message);
                    }
                    if stream_error.is_some() {
                        break;
                    }
                }
                Ok(crate::agents::AgentEvent::McpNotification((request_id, notification))) => {
                    if let Some(update) =
                        tool_notifications::tool_notification_update(request_id, notification)
                    {
                        if let Err(error) = cx.send_notification(SessionNotification::new(
                            args.session_id.clone(),
                            update,
                        )) {
                            stream_error = Some(error);
                            break;
                        }
                    }
                }
                Ok(crate::agents::AgentEvent::Usage(usage)) => {
                    last_provider_usage = Some(usage.usage);
                    provider_usage_after_context = true;
                }
                Ok(crate::agents::AgentEvent::ContextUsage(context_usage)) => {
                    latest_context_usage = Some(context_usage);
                    provider_usage_after_context = false;
                    let projected = async {
                        let session = self
                            .session_manager
                            .get_session(&session_id, false)
                            .await
                            .internal_err_ctx("Failed to load live context usage")?;
                        if let Some(updates) = build_usage_updates_with_context(
                            &session,
                            latest_context_usage.as_ref(),
                        ) {
                            if self.supports_gosling_custom_notifications() {
                                cx.send_notification(updates.custom)?;
                            }
                            cx.send_notification(SessionNotification::new(
                                args.session_id.clone(),
                                SessionUpdate::UsageUpdate(updates.standard),
                            ))?;
                        }
                        Ok(())
                    }
                    .await;
                    if let Err(error) = projected {
                        stream_error = Some(error);
                        break;
                    }
                }
                Ok(crate::agents::AgentEvent::HistoryReplaced(conversation)) => {
                    let retracted = self
                        .session_manager
                        .retracted_message_ids(&session_id, &conversation, &shown_message_ids)
                        .await
                        .internal_err_ctx("Failed to load the session history");
                    let retracted = match retracted {
                        Ok(retracted) => retracted,
                        Err(error) => {
                            stream_error = Some(error);
                            break;
                        }
                    };
                    if !retracted.is_empty() {
                        shown_message_ids.retain(|id| !retracted.contains(id));
                        if let Err(error) = cx.send_notification(retracted_messages_update(
                            &args.session_id,
                            &retracted,
                        )) {
                            stream_error = Some(error);
                            break;
                        }
                    }
                }
                Err(e) => {
                    stream_error = Some(
                        agent_client_protocol::Error::internal_error()
                            .data(format!("Error in agent response stream: {}", e)),
                    );
                    break;
                }
            }
        }
        // A stream left mid-poll by a cancel can hold the session store's
        // write gate or an open transaction; the writes below would wait on it
        // forever.
        drop(stream);

        {
            let mut sessions = self.sessions.lock().await;
            if let Some(session) = sessions.get_mut(&session_id) {
                // Final safety net: in case the stream ended without any
                // chain-breaking content, make sure a multi-tool buffer is
                // registered. (Eager registration during the loop usually
                // covers this.)
                extend_chain_membership(&chain_buffer, &mut session.chain_membership);
            }
        }
        let completed_run = self.clear_active_run(&session_id, run_id).await;
        let active_run_update = Self::send_active_run_update(cx, &args.session_id, None);
        was_cancelled |= cancel_token.is_cancelled();
        if was_cancelled {
            // Stopped by the server shutting down, not by the user: recorded
            // like a turn whose process went away.
            let stopped_by_shutdown = self.prompt_run_shutdown.is_stopping();
            let terminal_state = if stream_error.is_some() {
                AcpPromptRunState::Failed
            } else if stopped_by_shutdown {
                AcpPromptRunState::Interrupted
            } else {
                AcpPromptRunState::Cancelled
            };
            let notice = turn_lease
                .scope(self.record_cancelled_turn(&session_id, terminal_state, stopped_by_shutdown))
                .await?;
            if let Some(update) = notice.as_ref().and_then(|message| {
                message_projection::progressive_update(
                    message,
                    self.supports_gosling_custom_notifications(),
                    false,
                )
            }) {
                cx.send_notification(SessionNotification::new(args.session_id.clone(), update))?;
            }
        }
        if stream_error.is_none() && !was_cancelled {
            match research_completion::verify_deep_research_completion(
                &self.session_manager,
                &session_id,
                &terminal_assistant_text,
                research_run_started_at,
                &current_assistant_message_ids,
            )
            .await
            {
                Ok(research_completion::ResearchOutcome::AwaitingReply) => {
                    let permission_notice = policy_denied_tools.research_notice();
                    let notice = permission_notice
                        .as_deref()
                        .unwrap_or(RESEARCH_AWAITING_REPLY_NOTICE);
                    let message = Message::assistant()
                        .with_system_notification(SystemNotificationType::InlineMessage, notice);
                    turn_lease
                        .scope(self.session_manager.add_message(&session_id, &message))
                        .await
                        .internal_err_ctx("Failed to record the research status")?;
                    for content in &message.content {
                        if let MessageContent::SystemNotification(notification) = content {
                            send_status_message_update(
                                cx,
                                self.supports_gosling_custom_notifications(),
                                &session_id,
                                notification,
                            )?;
                        }
                    }
                    stream_error = Some(match &permission_notice {
                        Some(notice) => agent_client_protocol::Error::new(-32603, notice.clone())
                            .data(serde_json::json!({
                                "reason": RESEARCH_PERMISSION_DENIED_REASON,
                                "message": notice,
                                "deniedTools": policy_denied_tools.denied,
                            })),
                        None => agent_client_protocol::Error::new(-32603, "Waiting for your reply")
                            .data(serde_json::json!({
                                "reason": RESEARCH_AWAITING_REPLY_REASON,
                                "message": RESEARCH_AWAITING_REPLY_NOTICE,
                            })),
                    });
                }
                Ok(research_completion::ResearchOutcome::Verified(notes)) => {
                    for note in notes {
                        let message = Message::assistant()
                            .with_system_notification(SystemNotificationType::InlineMessage, note);
                        turn_lease
                            .scope(self.session_manager.add_message(&session_id, &message))
                            .await
                            .internal_err_ctx("Failed to record the research closeout")?;
                        for content in &message.content {
                            if let MessageContent::SystemNotification(notification) = content {
                                send_status_message_update(
                                    cx,
                                    self.supports_gosling_custom_notifications(),
                                    &session_id,
                                    notification,
                                )?;
                            }
                        }
                    }
                }
                Err(error) => {
                    stream_error = Some(
                        agent_client_protocol::Error::internal_error()
                            .data(format!("Deep Research was not completed: {error}")),
                    );
                }
            }
        }
        if !was_cancelled {
            let terminal_state = if stream_error.is_some() {
                AcpPromptRunState::Failed
            } else {
                AcpPromptRunState::Completed
            };
            turn_lease
                .scope(self.record_acp_prompt_state(&session_id, terminal_state))
                .await?;
        }
        if let Some(error) = stream_error {
            return Err(error);
        }
        active_run_update?;

        let session = self
            .session_manager
            .get_session(&session_id, false)
            .await
            .internal_err_ctx("Failed to load session")?;
        let updates = match latest_context_usage.as_ref() {
            Some(context) if !provider_usage_after_context => {
                build_usage_updates_with_context(&session, Some(context))
            }
            // The agent reports its snapshot before each provider call; the
            // total that provider recorded afterwards is the newer measurement.
            Some(context) => build_usage_updates_with_limit(&session, Some(context.context_limit)),
            None => {
                let context_limit = resolve_active_context_limit(&agent, &session).await;
                build_usage_updates_with_limit(&session, context_limit)
            }
        };
        if let Some(updates) = updates {
            if self.supports_gosling_custom_notifications() {
                cx.send_notification(updates.custom)?;
            }
            // Standard ACP notification — emitted alongside the custom one for
            // backwards compatibility. Remove once all known clients have
            // migrated to `_gosling/unstable/session/update`.
            cx.send_notification(SessionNotification::new(
                args.session_id.clone(),
                SessionUpdate::UsageUpdate(updates.standard),
            ))?;
        }
        if self.supports_gosling_custom_notifications() {
            let artifacts = self
                .session_manager
                .list_session_artifacts_seen_since(
                    &session_id,
                    turn_started_at,
                    ARTIFACT_UPDATE_LIMIT,
                )
                .await
                .internal_err_ctx("Failed to load session artifacts")?;
            for artifact in artifacts {
                cx.send_notification(GoslingSessionNotification {
                    session_id: session_id.clone(),
                    update: GoslingSessionUpdate::ArtifactUpdate(ArtifactUpdate {
                        artifact: session_artifact_dto(artifact),
                    }),
                })?;
            }
        }

        debug!(
            target: "perf",
            sid = %sid,
            ms = t_start.elapsed().as_millis() as u64,
            events = event_count,
            cancelled = was_cancelled,
            "perf: prompt done"
        );
        let stop_reason = if was_cancelled {
            StopReason::Cancelled
        } else if turn_limit_reached {
            StopReason::MaxTurnRequests
        } else {
            StopReason::EndTurn
        };

        let mut response = PromptResponse::new(stop_reason);
        let usage = if session.provider_name.as_deref()
            == Some(crate::providers::muse_code::MUSE_CODE_PROVIDER_NAME)
        {
            last_provider_usage.and_then(prompt_usage_from_tokens)
        } else {
            build_prompt_usage(&session)
        };
        if let Some(usage) = usage {
            response = response.usage(usage);
        }
        drop(completed_run);
        Ok(response)
    }
}

#[cfg(test)]
mod policy_denied_tools_tests {
    use super::*;
    use rmcp::model::{CallToolRequestParams, CallToolResult, Content};

    fn request(id: &str, name: &str) -> MessageContent {
        MessageContent::tool_request(id, Ok(CallToolRequestParams::new(name.to_string())))
    }

    fn error_response(id: &str, text: &str) -> MessageContent {
        MessageContent::tool_response(id, Ok(CallToolResult::error(vec![Content::text(text)])))
    }

    #[test]
    fn research_notice_names_tools_the_policy_denied_this_turn() {
        let mut tools = PolicyDeniedTools::default();
        for content in [
            request("w1", "write"),
            error_response(
                "w1",
                "Tool denied by policy: User permission denies this tool",
            ),
            request("s1", "shell"),
            error_response(
                "s1",
                "Tool denied by policy: User permission denies this tool",
            ),
            request("w2", "write"),
            error_response(
                "w2",
                "Tool denied by policy: User permission denies this tool",
            ),
        ] {
            tools.observe(&content);
        }

        assert_eq!(tools.denied, vec!["write", "shell"]);
        let notice = tools.research_notice().unwrap();
        assert!(notice.contains("`write`, `shell`"), "{notice}");
        assert!(notice.contains("Always Allow"), "{notice}");
        assert!(!notice.contains("Answer the question above"), "{notice}");
    }

    #[test]
    fn ordinary_tool_errors_keep_the_awaiting_reply_status() {
        let mut tools = PolicyDeniedTools::default();
        for content in [
            request("r1", "read"),
            error_response("r1", "File not found"),
            MessageContent::text("Which scope should I use?"),
        ] {
            tools.observe(&content);
        }

        assert!(tools.denied.is_empty());
        assert_eq!(tools.research_notice(), None);
    }
}
