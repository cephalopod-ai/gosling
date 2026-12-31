//! Agent streaming turn-loop state machine.
//!
//! Maintainers: this cohesive loop intentionally stays intact; preserve retry, tool,
//! cancellation, persistence, compaction, and stop-hook ordering as one state machine.
//! Clients: streamed events, retries, tool execution, and terminal behavior remain stable.

use super::*;
use crate::conversation::message::TurnLimit;
use rmcp::model::Role;
use std::collections::HashSet;

const MAX_THINKING_CONTINUATIONS: usize = 3;
const THINKING_CONTINUATION: &str = "Your last response ended before you answered. Answer the user's original request concisely. Do not repeat completed actions.";

#[derive(Default)]
struct ReplyProgress {
    reasoning: bool,
    answered: bool,
    output_limit: bool,
}

impl ReplyProgress {
    fn observe(&mut self, message: &Message) {
        if message.role != Role::Assistant {
            self.answered = true;
            return;
        }
        self.output_limit |= message.metadata.output_token_limit_reached;
        self.answered |=
            message.metadata.terminal_error.is_some() || message.metadata.turn_limit.is_some();
        for content in &message.content {
            match content {
                MessageContent::Thinking(thinking) => {
                    self.reasoning |=
                        !thinking.thinking.trim().is_empty() || !thinking.signature.is_empty();
                }
                MessageContent::RedactedThinking(thinking) => {
                    self.reasoning |= !thinking.data.is_empty()
                }
                MessageContent::Text(text) => self.answered |= !text.text.trim().is_empty(),
                MessageContent::Image(image) => self.answered |= !image.data.is_empty(),
                MessageContent::SystemNotification(note) => {
                    self.answered |= !note.msg.trim().is_empty()
                }
                _ => self.answered = true,
            }
        }
    }

    fn limit_notice(&self) -> &'static str {
        if self.answered {
            "The model reached its output token limit. The answer may be incomplete. Ask it to continue or increase the output limit."
        } else if self.reasoning {
            "Reasoning used the entire output token budget before the model could answer. Reduce reasoning effort or increase the output limit, then resend your request."
        } else {
            "The model reached its output token limit before answering. Reduce reasoning effort or increase the output limit, then resend your request."
        }
    }
}

impl Agent {
    async fn inference_metadata_for(
        provider: &Arc<dyn Provider>,
        model_config: &ModelConfig,
    ) -> Option<InferenceMetadata> {
        let requested_model = model_config.model_name.clone();
        let resolved_model = provider
            .fetch_model_info(&requested_model)
            .await
            .ok()
            .and_then(|model_info| model_info.resolved_model);
        Some(InferenceMetadata {
            provider: provider.get_name().to_string(),
            requested_model,
            resolved_model,
        })
    }

    pub(super) async fn reply_internal(
        &self,
        invocation: ReplyInvocation,
    ) -> Result<BoxStream<'_, Result<AgentEvent>>> {
        let ReplyInvocation {
            conversation,
            session_config,
            session,
            pending_handoff_snapshot_id,
            cancel_token,
            implementation_reference,
            interaction_policy,
        } = invocation;
        self.tool_inspection_manager.start_turn(&session_config.id);
        let context = self
            .prepare_reply_context(
                &session.id,
                conversation,
                session.working_dir.as_path(),
                &session.additional_working_dirs,
                implementation_reference.as_deref(),
                &interaction_policy,
            )
            .await?;
        let ReplyContext {
            mut conversation,
            mut tools,
            mut toolshim_tools,
            mut system_prompt,
            tool_call_cut_off,
            gosling_mode,
            model_config,
            interaction_policy,
        } = context;
        self.subdirectory_hint_tracker
            .lock()
            .await
            .remember_injected_hints(conversation.messages());
        // Kept separately (rather than only the merged `system_prompt`) so the
        // Context Manager can account for system vs. project-instructions
        // tokens as distinct slots instead of double-counting the addendum.
        let base_system_prompt = system_prompt.clone();
        let project_addendum = self.load_project_instructions(&session).await;
        if let Some(ref addendum) = project_addendum {
            system_prompt = format!("{system_prompt}\n\n{addendum}");
        }

        let primary_provider = self.provider().await?;

        let planning_turn = matches!(
            &interaction_policy,
            crate::session::InteractionPolicy::Planning { .. }
        );
        let bounded_client = crate::session::client_tool_policy::is_bounded(
            &self
                .config
                .session_manager
                .get_session(&session_config.id, false)
                .await?,
        );
        let configured_context_side_channels_allowed =
            !bounded_client && configured_context_side_channels_allowed(&interaction_policy);
        let (turn, mut progressive) = if configured_context_side_channels_allowed {
            progressive::Turn::prepare(
                self,
                &session,
                implementation_reference.as_deref(),
                &primary_provider,
                &model_config,
                &cancel_token,
            )
            .await?
            .unzip()
        } else {
            (None, None)
        };
        let (primary_provider, model_config) = if let Some(turn) = &turn {
            let route = turn.route();
            (route.provider, route.model_config)
        } else {
            (primary_provider, model_config)
        };
        let inference = Self::inference_metadata_for(&primary_provider, &model_config).await;
        // A planning turn is bound to the provider captured in its durable
        // generation. A fallback route must never inherit that authority.
        let failover_target = if planning_turn
            || bounded_client
            || turn.as_ref().is_some_and(|turn| !turn.allows_failover())
        {
            None
        } else {
            self.provider_failover_target()
        };
        let session_manager = self.config.session_manager.clone();
        let session_id = session_config.id.clone();
        // Session naming is itself a provider invocation. Keep it outside the
        // immutable planner turn so a successful review submission has one
        // and only one provider stream and cannot race an ancillary prompt.
        if progressive.is_none()
            && configured_context_side_channels_allowed
            && !self.config.disable_session_naming
        {
            let provider = primary_provider.clone();
            let manager_for_spawn = session_manager.clone();
            let session_name_update_tx = self.config.session_name_update_tx.clone();
            tokio::spawn(async move {
                match manager_for_spawn
                    .maybe_update_name(&session_id, provider)
                    .await
                {
                    Ok(Some(update)) => {
                        if let Some(tx) = session_name_update_tx {
                            if tx.send(update).is_err() {
                                warn!("Failed to publish generated session name");
                            }
                        }
                    }
                    Ok(None) => {}
                    Err(e) => warn!("Failed to generate session description: {}", e),
                }
            });
        }

        // Count tool calls present before this reply — everything added during
        // the reply loop is part of the current turn and should not be summarized.
        let pre_turn_tool_count = conversation
            .messages()
            .iter()
            .flat_map(|m| m.content.iter())
            .filter(|c| matches!(c, MessageContent::ToolRequest(_)))
            .count();

        let working_dir = session.working_dir.clone();
        let reply_stream_span = tracing::info_span!(
            target: "gosling::agents::agent",
            "reply_stream",
            trace_output = tracing::field::Empty,
            session.id = %session_config.id,
            session.user = %crate::session_context::session_user(),
            session.host = %crate::session_context::session_host(),
            session.agent_type = "gosling",
        );
        let inner = Box::pin(async_stream::try_stream! {
            // Dropping a timed-out reply must also signal tools holding cloned tokens.
            let cancel_token = if progressive.is_some() {
                Some(cancel_token.unwrap_or_default().child_token())
            } else {
                cancel_token
            };
            let _cancel_on_drop = progressive.as_ref().and_then(|_| cancel_token.clone()).map(CancellationToken::drop_guard);
            let mut steer_window = (!planning_turn).then(|| self.begin_steer_window(&session_config.id));
            let mut turns_taken = 0u32;
            let max_turns = session_config.max_turns.unwrap_or_else(|| {
                Config::global()
                    .get_param::<u32>("GOSLING_MAX_TURNS")
                    .unwrap_or(DEFAULT_MAX_TURNS)
            });
            let mut compaction_attempts = 0;
            let mut last_assistant_text = String::new();
            let mut goal_check_pending = false;
            let mut grind_nudges_sent = 0u32;
            let mut tool_pair_summarization_done = false;
            let mut stop_hook_handled_for_exit = false;
            let mut retrying_after_stop_hook_denial = false;
            let mut mid_stream_retries = 0usize;
            let mut thinking_continuations = 0usize;
            let mut retrying_stream = false;
            let mut active_provider = primary_provider.clone();
            let mut active_model_config = model_config.clone();
            let mut inference = inference;
            let mut failover_target = failover_target;
            let mut failover_attempted = false;
            let mut consecutive_stop_hook_blocks = 0u32;
            let mut repetition_denials: Vec<String> = Vec::new();
            let stop_hook_block_cap = self.stop_hook_block_cap();
            let mut can_drain_pending_steers = false;
            let turn_started_at = chrono::Utc::now() - chrono::Duration::seconds(1);
            let research_state = crate::session::DeepResearchState::from_extension_data(&session.extension_data);
            let mut research_nudge_sent = false;
            let mut pending_handoff_snapshot_id = pending_handoff_snapshot_id;
            let mut token_accumulator = crate::context_mgmt::ConversationTokenAccumulator::new();
            let mut provider_request_started = false;
            let mut reported_compaction_unavailable = false;

            'reply: loop {
                if is_token_cancelled(&cancel_token) {
                    break;
                }

                if can_drain_pending_steers {
                    for message in self.drain_pending_steers(&session_config.id).await {
                        thinking_continuations = 0;
                        if !planning_turn {
                            self.emit_steer_prompt_hook(&session_config.id, &message).await;
                        }
                        session_manager.add_message(&session_config.id, &message).await?;
                        conversation.push(message.clone());
                        yield AgentEvent::Message(message);
                    }
                }

                // Neither a stop-hook retry nor a re-issued stream is a new turn:
                // counting them would spend the user's `max_turns` budget on
                // recovery rather than on work.
                if retrying_after_stop_hook_denial {
                    retrying_after_stop_hook_denial = false;
                } else if retrying_stream {
                    retrying_stream = false;
                } else {
                    turns_taken += 1;
                }
                if turns_taken > max_turns {
                    last_assistant_text = MAX_TURNS_MESSAGE.to_string();
                    yield AgentEvent::Message(
                        Message::assistant()
                            .with_text(last_assistant_text.clone())
                            .with_turn_limit(TurnLimit::MaxTurns),
                    );
                    break;
                }
                if repetition_denials.len() >= MAX_REPETITION_DENIALS_PER_TURN {
                    last_assistant_text = repeated_tool_denials_message(
                        repetition_denials.last().map(String::as_str).unwrap_or_default(),
                    );
                    yield AgentEvent::Message(
                        Message::assistant()
                            .with_text(last_assistant_text.clone())
                            .with_turn_limit(TurnLimit::RepeatedToolDenials),
                    );
                    break;
                }

                // Proactively compact if the conversation has grown past the threshold since
                // the check in reply(). This catches growth during tool loops, including
                // long approval-pending waits.
                // Reload the session to get current token counts — the stale snapshot
                // passed into reply_internal won't reflect updates from update_session_metrics.
                let current_session_for_compact = session_manager.get_session_without_message_stats(&session_config.id).await?;
                #[cfg(test)]
                let auto_compact_threshold_override = self.config.auto_compact_threshold_override;
                #[cfg(not(test))]
                let auto_compact_threshold_override = None;
                let mut budget = None;
                if let Some(auto_compaction) = crate::context_mgmt::auto_compaction_check_incremental(
                    active_provider.as_ref(),
                    &conversation,
                    &current_session_for_compact,
                    auto_compact_threshold_override,
                    None,
                    &mut token_accumulator,
                )
                .await?
                {
                    let (system_tokens, tool_definition_tokens) = crate::context_mgmt::request_overhead_breakdown(&system_prompt, &tools).await?;
                    budget = Some(crate::custom_requests::ContextWindowBudget {
                        system_tokens,
                        tool_definition_tokens,
                        message_tokens: auto_compaction.usage.estimated_tokens,
                        context_limit: auto_compaction.usage.context_limit,
                    });
                    let request_overhead = system_tokens + tool_definition_tokens;
                    let reported_usage = auto_compaction.usage.clone().with_request_overhead(request_overhead);
                    yield AgentEvent::ContextUsage(reported_usage.clone());
                    if let Some(plan) = auto_compaction.plan {
                        yield AgentEvent::Message(
                            Message::assistant().with_system_notification(
                                SystemNotificationType::InlineMessage,
                                auto_compaction_started_message(&reported_usage, &plan),
                            )
                        );
                        yield AgentEvent::Message(
                            Message::assistant().with_system_notification(
                                SystemNotificationType::ThinkingMessage,
                                COMPACTION_THINKING_TEXT,
                            )
                        );

                        match self.perform_compact_with_provider(
                            active_provider.clone(),
                            &active_model_config,
                            &session_config,
                            &conversation,
                            plan.tokens_to_remove,
                            cancel_token.as_ref(),
                        ).await {
                            Ok(compacted_conversation) => {
                                conversation = compacted_conversation;
                                token_accumulator.reset();
                                let after_tokens = crate::context_mgmt::estimate_conversation_tokens(&conversation).await?;
                                let reported_after_tokens = after_tokens + request_overhead;
                                yield AgentEvent::HistoryReplaced(conversation.clone());
                                yield AgentEvent::ContextUsage(context_usage_after_compaction(&reported_usage, reported_after_tokens));
                                yield AgentEvent::Message(
                                    Message::assistant().with_system_notification(
                                        SystemNotificationType::InlineMessage,
                                        auto_compaction_completed_message(&reported_usage, reported_after_tokens, request_overhead, &plan),
                                    )
                                );
                                if let Some(exceeded) = crate::context_mgmt::context_window_exceeded(
                                    &active_model_config.model_name,
                                    after_tokens,
                                    auto_compaction.usage.context_limit,
                                ) {
                                    yield AgentEvent::Message(
                                        self.close_oversized_turn(&session_config.id, exceeded.mid_turn_message(), false).await?
                                    );
                                    break;
                                }
                            }
                            Err(e) if e.is::<crate::context_mgmt::CompactionNoReductionError>() => {
                                if let Some(exceeded) = crate::context_mgmt::context_window_exceeded(
                                    &active_model_config.model_name,
                                    auto_compaction.usage.estimated_tokens,
                                    auto_compaction.usage.context_limit,
                                ) {
                                    yield AgentEvent::Message(
                                        self.close_oversized_turn(&session_config.id, exceeded.mid_turn_message(), false).await?
                                    );
                                    break;
                                }
                                yield AgentEvent::Message(
                                    Message::assistant().with_system_notification(
                                        SystemNotificationType::InlineMessage,
                                        crate::context_mgmt::auto_compaction_skipped_message(),
                                    )
                                );
                            }
                            Err(e) => {
                                if is_token_cancelled(&cancel_token) {
                                    break;
                                }
                                let failure_message = Message::assistant()
                                    .with_text(crate::context_mgmt::auto_compaction_failure_message(&e))
                                    .with_terminal_error(e.to_string());
                                if let Err(checkpoint_error) = self
                                    .persist_provider_failure_checkpoint(
                                        &session_config.id,
                                        &active_provider,
                                        &active_model_config,
                                        &failure_message,
                                    )
                                    .await
                                {
                                    warn!("Failed to prepare provider recovery checkpoint: {checkpoint_error}");
                                }
                                yield AgentEvent::Message(failure_message);
                                break;
                            }
                        }
                    }
                }

                let conversation_with_moim = if configured_context_side_channels_allowed {
                    crate::agents::moim::inject_moim(
                        &session_config.id,
                        &conversation,
                        &self.extension_manager,
                        turns_taken,
                        max_turns,
                    )
                    .await
                } else {
                    None
                };
                let conversation_for_context = conversation_with_moim.as_ref().unwrap_or(&conversation);

                let (provider_system_prompt, mut provider_messages, selection) = if configured_context_side_channels_allowed {
                    self.apply_context_manager(
                        active_provider.as_ref(),
                        &session_config.id,
                        &base_system_prompt,
                        project_addendum.as_deref(),
                        &system_prompt,
                        conversation_for_context,
                        &active_model_config,
                        &working_dir,
                    )
                    .await
                } else {
                    // Planning consumes only the already-bounded conversation and
                    // host-built prompt. Do not retrieve cross-session memory or
                    // launch a fact-writing context summarizer.
                    (
                        system_prompt.clone(),
                        conversation_for_context.messages().clone(),
                        None,
                    )
                };

                let muse_run = active_provider.get_name() == crate::providers::muse_code::MUSE_CODE_PROVIDER_NAME;
                let external_tools = active_provider.executes_tools_outside_gosling();
                // A continuation belongs only to this request. It must not become
                // operator input in durable history or reach an external tool runner.
                if thinking_continuations > 0 && !external_tools {
                    provider_messages.push(Message::user().with_text(THINKING_CONTINUATION).agent_only());
                }
                let initial_request = !provider_request_started;
                let external_context_tokens = if external_tools
                    && active_provider.capabilities().context_ownership == crate::providers::base::ContextOwnership::Gosling
                {
                    let counter = crate::token_counter::shared_token_counter().await.map_err(|error| anyhow!(error))?;
                    let estimated_tokens = counter.count_chat_tokens(&provider_system_prompt, &provider_messages, &[]);
                    let context_limit = active_provider.get_context_limit(&active_model_config).await
                        .unwrap_or_else(|_| active_model_config.context_limit());
                    yield AgentEvent::ContextUsage(crate::context_mgmt::ContextUsageSnapshot {
                        context_limit,
                        current_tokens: estimated_tokens,
                        last_request_tokens: current_session_for_compact.last_request_tokens.and_then(|tokens| usize::try_from(tokens).ok()),
                        estimated_tokens,
                    });
                    if let Some(exceeded) = crate::context_mgmt::context_window_exceeded(
                        &active_model_config.model_name, estimated_tokens, context_limit,
                    ) {
                        drop(steer_window.take());
                        let pending_steers = self.preserve_undelivered_steers(&session_config.id).await?;
                        let failure = self.close_oversized_turn(
                            &session_config.id, exceeded.uncompacted_message(initial_request), initial_request,
                        ).await?;
                        for message in pending_steers {
                            yield AgentEvent::Message(message);
                        }
                        yield AgentEvent::Message(failure);
                        break;
                    }
                    if !reported_compaction_unavailable && crate::context_mgmt::enabled_auto_compact_threshold(auto_compact_threshold_override)
                        .is_some_and(|threshold| context_limit > 0 && estimated_tokens as f64 / context_limit as f64 > threshold)
                    {
                        reported_compaction_unavailable = true;
                        yield AgentEvent::Message(Message::assistant().with_system_notification(
                            SystemNotificationType::InlineMessage,
                            format!("This conversation is nearing the context limit. Automatic compaction is unavailable for this provider. {}", crate::context_mgmt::EXTERNAL_COMPACTION_RECOVERY),
                        ));
                    }
                    Some(estimated_tokens)
                } else {
                    None
                };

                *self.last_context_check.lock().await = Some(crate::context_mgmt::inspection::ContextCheck {
                    session_id: session_config.id.clone(),
                    budget,
                    selection,
                });
                let provider_messages = Arc::new(provider_messages);
                let request_model = if let Some(control) = &mut progressive {
                    control.prepare_request(
                        active_provider.get_name(), &active_model_config, &provider_system_prompt,
                        provider_messages.clone(), &tools,
                    ).await?
                } else {
                    active_model_config.clone()
                };
                provider_request_started = true;
                let (retry_notice_tx, mut retry_notices) = tokio::sync::mpsc::unbounded_channel();
                let mut stream_setup = Box::pin(gosling_providers::retry::with_retry_notices(
                    Arc::new(move |notice| {
                        let _ = retry_notice_tx.send(notice);
                    }),
                    Self::stream_response_from_provider(
                        active_provider.clone(),
                        request_model,
                        &session_config.id,
                        &provider_system_prompt,
                        &provider_messages,
                        &tools,
                        &toolshim_tools,
                        &interaction_policy,
                    ),
                ));
                let stream_setup_result = loop {
                    let notice = tokio::select! {
                        result = &mut stream_setup => break result,
                        Some(notice) = retry_notices.recv() => notice,
                    };
                    yield AgentEvent::Message(
                        Message::assistant().with_system_notification(
                            SystemNotificationType::InlineMessage,
                            notice.to_string(),
                        )
                    );
                };
                drop(stream_setup);
                let (mut stream, stream_setup_failed) = match stream_setup_result {
                    Ok(stream) => (stream, false),
                    Err(error) => {
                        let failed: crate::providers::base::MessageStream = Box::pin(stream::once(async move { Err(error) }));
                        (failed, true)
                    }
                };
                if let Some(control) = &progressive {
                    stream = control.guard_stream(stream).await?;
                }
                last_assistant_text.clear();

                let current_turn_tool_count = conversation.messages().iter()
                    .flat_map(|m| m.content.iter())
                    .filter(|c| matches!(c, MessageContent::ToolRequest(_)))
                    .count()
                    .saturating_sub(pre_turn_tool_count);

                let tool_pair_summarization_task = if progressive.is_some() || planning_turn || tool_pair_summarization_done {
                    None
                } else {
                    crate::context_mgmt::maybe_summarize_tool_pairs(
                        active_provider.clone(),
                        active_model_config.clone(),
                        session_config.id.clone(),
                        &conversation,
                        tool_call_cut_off,
                        current_turn_tool_count,
                    )
                };

                let mut no_tools_called = true;
                let mut messages_to_add = Conversation::default();
                let mut tools_updated = false;
                let mut did_recovery_compact_this_iteration = false;
                let mut exit_chat = false;
                let stream_message_id = format!("msg_{}", Uuid::new_v4());
                let mut last_stream_checkpoint_at: Option<Instant> = None;
                let mut last_stream_checkpoint_id: Option<String> = None;
                // First message this stream persisted, so a mid-stream failure can
                // truncate the session back to where the stream began.
                let mut stream_rollback_anchor: Option<String> = None;

                // Track whether this provider turn has already emitted visible
                // thinking so a later tool-call chunk can suppress replayed
                // reasoning without hiding final-only non-streaming thoughts.
                let mut surfaced_thinking_in_turn = false;
                let mut progress = ReplyProgress::default();
                let mut completed_stream = false;
                let mut planning_review_committed = false;
                let forwards_steers_mid_turn =
                    !planning_turn && active_provider.accepts_mid_turn_messages();

                'provider_stream: loop {
                    let wake = tokio::select! {
                        _ = crate::utils::wait_for_cancellation(&cancel_token) => break,
                        next = stream.next() => ProviderStreamWake::Next(next),
                        _ = self.steer_arrived.notified(), if forwards_steers_mid_turn => ProviderStreamWake::Steer,
                    };
                    let next = match wake {
                        ProviderStreamWake::Next(Some(next)) => next,
                        ProviderStreamWake::Next(None) => {
                            completed_stream = true;
                            break;
                        }
                        ProviderStreamWake::Steer => {
                            for message in self
                                .forward_pending_steers(&session_config.id, active_provider.as_ref())
                                .await
                            {
                                self.emit_steer_prompt_hook(&session_config.id, &message).await;
                                session_manager.add_message(&session_config.id, &message).await?;
                                conversation.push(message.clone());
                                yield AgentEvent::Message(message);
                            }
                            continue;
                        }
                    };
                    if is_token_cancelled(&cancel_token) || exit_chat {
                        break;
                    }

                    match next {
                        Ok((response, usage)) => {
                            compaction_attempts = 0;

                            if let Some(ref usage) = usage {
                                if let Some(control) = &mut progressive {
                                    control.observe_usage(usage.usage.output_tokens);
                                }
                                if let Some(estimated_tokens) = external_context_tokens.filter(|_| muse_run) {
                                    session_manager.record_run_usage(
                                        &session_config.id,
                                        usage.usage,
                                        estimated_tokens,
                                    ).await?;
                                    if let Some(snapshot_id) = pending_handoff_snapshot_id.take() {
                                        session_manager.acknowledge_handoff_snapshot(&snapshot_id).await?;
                                    }
                                } else {
                                    self.update_session_metrics(&session_config.id, usage, active_provider.get_name()).await?;
                                }
                                yield AgentEvent::Usage(usage.clone());
                            }

                            if let Some(response) = response {
                                progress.observe(&response);
                                if response.metadata.output_token_limit_reached && response.content.is_empty() {
                                    continue;
                                }
                                if let Some(snapshot_id) = pending_handoff_snapshot_id.take_if(|_| !muse_run) {
                                    session_manager
                                        .acknowledge_handoff_snapshot(&snapshot_id)
                                        .await?;
                                }
                                let response = if response.id.is_some() {
                                    response
                                } else {
                                    response.with_id(stream_message_id.clone())
                                };
                                let ToolCategorizeResult {
                                    mut frontend_requests,
                                    mut remaining_requests,
                                    filtered_response,
                                } = self
                                    .categorize_tools(
                                        &response,
                                        &tools,
                                        surfaced_thinking_in_turn,
                                    )
                                    .await;
                                let all_frontend_requests = frontend_requests.clone();
                                let all_remaining_requests = remaining_requests.clone();
                                let (planning_denials, planning_review_request_id) = self
                                    .guard_planning_tool_requests(
                                        &session_config.id,
                                        &interaction_policy,
                                        &mut frontend_requests,
                                        &mut remaining_requests,
                                    )
                                    .await;

                                let mut filtered_response = if let Some(inference) = inference.as_ref() {
                                    filtered_response.with_inference(inference.clone())
                                } else {
                                    filtered_response
                                };
                                let mut response = if let Some(inference) = inference.as_ref() {
                                    response.with_inference(inference.clone())
                                } else {
                                    response
                                };

                                if let Some(control) = &mut progressive {
                                    control.mark(&mut response, &mut filtered_response);
                                }
                                if gosling_mode == GoslingMode::Auto {
                                    let mut permission_request_ids =
                                        take_tool_confirmation_requests(&mut response);
                                    for request_id in
                                        take_tool_confirmation_requests(&mut filtered_response)
                                    {
                                        if !permission_request_ids.contains(&request_id) {
                                            permission_request_ids.push(request_id);
                                        }
                                    }

                                    for request_id in permission_request_ids {
                                        self.handle_confirmation(
                                            request_id,
                                            PermissionConfirmation {
                                                principal_type: PrincipalType::Tool,
                                                permission: Permission::DenyOnce,
                                            },
                                        )
                                        .await;
                                    }

                                    if filtered_response.content.is_empty() {
                                        continue;
                                    }
                                }

                                surfaced_thinking_in_turn |= filtered_response.content.iter().any(
                                    |content| {
                                        matches!(
                                            content,
                                            MessageContent::Thinking(_)
                                                | MessageContent::RedactedThinking(_)
                                        )
                                    },
                                );

                                let num_tool_requests =
                                    all_frontend_requests.len() + all_remaining_requests.len();
                                if num_tool_requests == 0 {
                                    let text = filtered_response.as_concat_text();
                                    if !text.is_empty() {
                                        last_assistant_text.push_str(&text);
                                    }
                                    messages_to_add.push(response);

                                    if let Some(message) = messages_to_add.last() {
                                        let is_new_message = message.id.as_deref()
                                            != last_stream_checkpoint_id.as_deref();
                                        let checkpoint_due = last_stream_checkpoint_at
                                            .map(|checkpoint| checkpoint.elapsed() >= STREAM_CHECKPOINT_INTERVAL)
                                            .unwrap_or(true);
                                        if is_new_message || checkpoint_due {
                                            session_manager
                                                .upsert_message(
                                                    &session_config.id,
                                                    &message.clone().with_incomplete(),
                                                )
                                                .await?;
                                            last_stream_checkpoint_at = Some(Instant::now());
                                            last_stream_checkpoint_id = message.id.clone();
                                            if stream_rollback_anchor.is_none() {
                                                stream_rollback_anchor = message.id.clone();
                                            }
                                        }
                                    }

                                    yield AgentEvent::Message(filtered_response.clone());
                                    tokio::task::yield_now().await;
                                    continue;
                                }

                                yield AgentEvent::Message(filtered_response.clone());
                                tokio::task::yield_now().await;

                                let mut request_to_response_map = HashMap::new();
                                let mut request_metadata: HashMap<String, Option<ProviderMetadata>> = HashMap::new();
                                for request in all_frontend_requests
                                    .iter()
                                    .chain(all_remaining_requests.iter())
                                {
                                    request_to_response_map.insert(request.id.clone(), Message::user().with_generated_id());
                                    request_metadata.insert(request.id.clone(), request.metadata.clone());
                                }

                                let direct_thinking: Vec<MessageContent> = response
                                    .content
                                    .iter()
                                    .filter(|content| {
                                        matches!(
                                            content,
                                            MessageContent::Thinking(_)
                                                | MessageContent::RedactedThinking(_)
                                        )
                                    })
                                    .cloned()
                                    .collect();
                                if !direct_thinking.is_empty() {
                                    let mut thinking_msg = Message::new(
                                        response.role.clone(),
                                        response.created,
                                        direct_thinking.clone(),
                                    )
                                    .with_id(format!("msg_{}", Uuid::new_v4()));
                                    if progressive.is_some() {
                                        thinking_msg = thinking_msg.agent_only();
                                        thinking_msg.metadata.progressive = response.metadata.progressive.clone();
                                    }
                                    session_manager
                                        .upsert_message(&session_config.id, &thinking_msg)
                                        .await?;
                                    messages_to_add.push(thinking_msg);
                                }
                                let response_thinking = if direct_thinking.is_empty() {
                                    messages_to_add
                                        .messages()
                                        .iter()
                                        .rev()
                                        .find(|message| {
                                            message.role == response.role
                                                && !message.content.is_empty()
                                                && message.content.iter().all(|content| {
                                                    matches!(
                                                        content,
                                                        MessageContent::Thinking(_)
                                                            | MessageContent::RedactedThinking(_)
                                                    )
                                                })
                                        })
                                        .map(|message| message.content.clone())
                                        .unwrap_or_default()
                                } else {
                                    direct_thinking
                                };

                                let mut request_msg = Message::assistant()
                                    .with_id(format!("msg_{}", Uuid::new_v4()));
                                if let Some(inference) = inference.as_ref() {
                                    request_msg = request_msg.with_inference(inference.clone());
                                }
                                request_msg.metadata.progressive = response.metadata.progressive.clone();
                                for thinking in &response_thinking {
                                    request_msg = request_msg.with_content(thinking.clone());
                                }
                                for content in response.content.iter().filter(|content| {
                                    matches!(content, MessageContent::Text(_) | MessageContent::Image(_))
                                }) {
                                    request_msg = request_msg.with_content(content.clone());
                                }
                                for request in all_frontend_requests
                                    .iter()
                                    .chain(all_remaining_requests.iter())
                                {
                                    let history_tool_call = match &request.tool_call {
                                        Ok(_) => request.tool_call.clone(),
                                        Err(_) => Ok(CallToolRequestParams::new(
                                            "unparseable_tool_call",
                                        )
                                        .with_arguments(serde_json::Map::new())),
                                    };
                                    request_msg = request_msg.with_tool_request_with_metadata(
                                        request.id.clone(),
                                        history_tool_call,
                                        request.metadata.as_ref(),
                                        request.tool_meta.clone(),
                                    );
                                    if let Some(response_placeholder) =
                                        request_to_response_map.get(&request.id)
                                    {
                                        if request_msg.created > response_placeholder.created {
                                            request_msg.created = response_placeholder.created;
                                        }
                                    }
                                }
                                session_manager
                                    .upsert_message(&session_config.id, &request_msg)
                                    .await?;
                                messages_to_add.push(request_msg);

                                for (request, error) in &planning_denials {
                                    if let Some(response_msg) =
                                        request_to_response_map.get_mut(&request.id)
                                    {
                                        response_msg.add_tool_response_with_metadata(
                                            request.id.clone(),
                                            Err(error.clone()),
                                            request.metadata.as_ref(),
                                        );
                                    }
                                }

                                // Chat mode must run no tools at all. This loop
                                // used to sit above the `GoslingMode::Chat`
                                // branch below, which only skipped
                                // `remaining_requests` — so frontend tool
                                // requests still executed in the one mode whose
                                // entire contract is "answer, don't act".
                                // (STT-GOS-001)
                                if gosling_mode == GoslingMode::Chat {
                                    for request in frontend_requests.iter() {
                                        Self::record_chat_mode_tool_skip(
                                            request,
                                            &mut request_to_response_map,
                                        );
                                    }
                                } else {
                                    for request in frontend_requests.iter() {
                                        if is_token_cancelled(&cancel_token) {
                                            break 'provider_stream;
                                        }
                                        let response_msg = request_to_response_map.get_mut(&request.id)
                                            .ok_or_else(|| anyhow::anyhow!("missing response entry for request {}", request.id))?;
                                        let mut frontend_tool_stream = self.handle_frontend_tool_request(
                                            request,
                                            response_msg,
                                            cancel_token.clone(),
                                            &session,
                                            &interaction_policy,
                                        );

                                        while let Some(msg) = frontend_tool_stream.try_next().await? {
                                            yield AgentEvent::Message(msg);
                                        }
                                        if is_token_cancelled(&cancel_token) {
                                            break 'provider_stream;
                                        }
                                    }
                                }
                                if gosling_mode == GoslingMode::Chat {
                                    for request in remaining_requests.iter() {
                                        Self::record_chat_mode_tool_skip(
                                            request,
                                            &mut request_to_response_map,
                                        );
                                    }
                                } else {
                                    let (inspection_results, mut permission_check_result) =
                                        if matches!(
                                            &interaction_policy,
                                            crate::session::InteractionPolicy::Planning { .. }
                                        ) {
                                            (
                                                Vec::new(),
                                                PermissionCheckResult {
                                                    approved: remaining_requests.clone(),
                                                    needs_approval: Vec::new(),
                                                    denied: Vec::new(),
                                                },
                                            )
                                        } else {
                                            let inspection_results = self
                                                .tool_inspection_manager
                                                .inspect_tools(
                                                    &session_config.id,
                                                    &remaining_requests,
                                                    conversation.messages(),
                                                    gosling_mode,
                                                )
                                                .await?;
                                            let permission_check_result = self
                                                .tool_inspection_manager
                                                .process_inspection_results_with_permission_inspector(
                                                    &remaining_requests,
                                                    &inspection_results,
                                                )
                                                .unwrap_or_else(|| {
                                                    let mut result = PermissionCheckResult {
                                                        approved: vec![],
                                                        needs_approval: vec![],
                                                        denied: vec![],
                                                    };
                                                    result.needs_approval.extend(
                                                        remaining_requests.iter().cloned(),
                                                    );
                                                    result
                                                });
                                            (inspection_results, permission_check_result)
                                        };
                                    repetition_denials.extend(
                                        inspection_results
                                            .iter()
                                            .filter(|result| crate::tool_monitor::is_repetition_denial(result))
                                            .map(|result| result.reason.clone()),
                                    );

                                    Self::redirect_unapprovable_subagent_requests(
                                        gosling_mode,
                                        session.session_type,
                                        &mut permission_check_result,
                                        &mut request_to_response_map,
                                    );

                                    let extension_change_ids = remaining_requests.iter()
                                        .filter(|request| request.tool_call.as_ref().is_ok_and(|call| {
                                            call.name == MANAGE_EXTENSIONS_TOOL_NAME_COMPLETE
                                        }))
                                        .map(|request| request.id.as_str())
                                        .collect::<HashSet<_>>();

                                    let mut tool_futures = self.handle_approved_and_denied_tools(
                                        &permission_check_result,
                                        &inspection_results,
                                        &mut request_to_response_map,
                                        cancel_token.clone(),
                                        &session,
                                        &interaction_policy,
                                    ).await?;

                                    {
                                        let mut tool_approval_stream = self.handle_approval_tool_requests(
                                            &permission_check_result.needs_approval,
                                            &mut tool_futures,
                                            &mut request_to_response_map,
                                            cancel_token.clone(),
                                            &session,
                                            &interaction_policy,
                                            &inspection_results,
                                        );

                                        while let Some(msg) = tool_approval_stream.try_next().await? {
                                            yield AgentEvent::Message(msg);
                                        }
                                    }

                                    let with_id = tool_futures
                                        .into_iter()
                                        .map(|(request_id, stream)| {
                                            stream.map(move |item| (request_id.clone(), item))
                                        })
                                        .collect::<Vec<_>>();

                                    let mut combined = stream::select_all(with_id);
                                    let mut extension_state_changed = false;
                                    let mut tool_persistence_error = None;
                                    let mut planning_review_call_succeeded = false;
                                    let mut seen_subagent_tool_notifications = HashSet::new();

                                    loop {
                                        tokio::select! {
                                            biased;

                                            _ = crate::utils::wait_for_cancellation(&cancel_token) => break,

                                            tool_item = combined.next() => {
                                                match tool_item {
                                                    Some((request_id, item)) => {
                                                        match item {
                                                            ToolStreamItem::ActionRequired(mut msg) => {
                                                                if msg.id.is_none() {
                                                                    msg = msg.with_generated_id();
                                                                }
                                                                if let Err(e) = session_manager.add_message(&session_config.id, &msg).await {
                                                                    warn!("Failed to save elicitation message to session: {}", e);
                                                                }
                                                                yield AgentEvent::Message(msg);
                                                            }
                                                            ToolStreamItem::Result(output) => {
                                                                let succeeded = output.as_ref().is_ok_and(|result| {
                                                                    result.is_error != Some(true)
                                                                });
                                                                extension_state_changed |= succeeded
                                                                    && extension_change_ids.contains(request_id.as_str());
                                                                let review_call_succeeded = succeeded
                                                                    && planning_review_request_id.as_deref() == Some(request_id.as_str());
                                                                if let Ok(ref call_result) = output {
                                                                    if let Some(ref meta) = call_result.meta {
                                                                        if let Some(notification_data) = meta.0.get("platform_notification") {
                                                                            if let Some(method) = notification_data.get("method").and_then(|v| v.as_str()) {
                                                                                let params = notification_data.get("params").cloned();
                                                                                let custom_notification = rmcp::model::CustomNotification::new(
                                                                                    method.to_string(),
                                                                                    params,
                                                                                );

                                                                                let server_notification = rmcp::model::ServerNotification::CustomNotification(custom_notification);
                                                                                yield AgentEvent::McpNotification((request_id.clone(), server_notification));
                                                                            }
                                                                        }
                                                                    }
                                                                }

                                                                if let Some(response) = request_to_response_map.get_mut(&request_id) {
                                                                    let metadata = request_metadata.get(&request_id).and_then(|m| m.as_ref());
                                                                    response.add_tool_response_with_metadata(request_id.clone(), output, metadata);
                                                                    if let Err(error) = session_manager
                                                                        .persist_tool_operation_response(
                                                                            &session_config.id,
                                                                            &request_id,
                                                                            response,
                                                                        )
                                                                        .await
                                                                    {
                                                                        tool_persistence_error = Some(error);
                                                                        break;
                                                                    }
                                                                    planning_review_call_succeeded |=
                                                                        review_call_succeeded;
                                                                }
                                                            }
                                                            ToolStreamItem::Message(msg) => {
                                                                if crate::agents::subagent_handler::should_forward_subagent_tool_notification(
                                                                    &mut seen_subagent_tool_notifications,
                                                                    &request_id,
                                                                    &msg,
                                                                ) {
                                                                    yield AgentEvent::McpNotification((request_id, msg));
                                                                }
                                                            }
                                                        }
                                                    }
                                                    None => break,
                                                }
                                            }

                                        }
                                    }

                                    if let Some(error) = tool_persistence_error {
                                        Err(error)?;
                                    }

                                    if planning_review_call_succeeded {
                                        let snapshot = session_manager
                                            .plans()
                                            .snapshot(&session_config.id)
                                            .await
                                            .map_err(|error| anyhow!(error.to_string()))?;
                                        planning_review_committed = matches!(
                                            (&interaction_policy, snapshot.as_ref()),
                                            (
                                                crate::session::InteractionPolicy::Planning {
                                                    plan_id,
                                                    generation,
                                                    ..
                                                },
                                                Some(snapshot)
                                            ) if snapshot.plan.id == *plan_id
                                                && snapshot.plan.generation == *generation
                                                && snapshot.plan.status
                                                    == crate::session::PlanStatus::AwaitingReview
                                        );
                                    }

                                    if extension_state_changed {
                                        self.save_extension_state(&session_config).await
                                            .context("Runtime extensions changed, but the session extension state could not be saved")?;
                                        tools_updated = true;
                                    }
                                }

                                // Denied requests still need a matching response in the persisted exchange.
                                for request in all_frontend_requests.iter().chain(all_remaining_requests.iter()) {
                                    let final_response = match &request.tool_call {
                                        Ok(_) => {
                                            let Some(response) =
                                                request_to_response_map.remove(&request.id)
                                            else {
                                                continue;
                                            };
                                            let has_tool_response =
                                                response.content.iter().any(|c| {
                                                    matches!(c, MessageContent::ToolResponse(r) if r.id == request.id)
                                                });
                                            if !has_tool_response {
                                                // Cancelled before this tool call's result
                                                // arrived: the placeholder is still empty.
                                                // Leave it out of this turn's persisted
                                                // history rather than pairing an
                                                // already-durable ToolRequest with a
                                                // misleading empty response
                                                // (AOC-ORCH-002); `recover_tool_operations`
                                                // synthesizes the correct in-doubt response
                                                // for it on the next `reply()` call.
                                                continue;
                                            }
                                            response
                                        }
                                        Err(error) => {
                                            error!("Tool call could not be parsed: {error}");
                                            let mut response = request_to_response_map
                                                .remove(&request.id)
                                                .unwrap_or_else(|| Message::user().with_generated_id());
                                            // Only feed the parse error back if this id isn't
                                            // already answered. In Chat mode the skip branch above
                                            // already added a tool response for it; adding another
                                            // here would duplicate the tool_call_id (which strict
                                            // providers reject).
                                            let already_answered = response.content.iter().any(|c| {
                                                matches!(c, MessageContent::ToolResponse(r) if r.id == request.id)
                                            });
                                            if !already_answered {
                                                response.add_tool_response_with_metadata(
                                                    request.id.clone(),
                                                    Err(error.clone()),
                                                    request.metadata.as_ref(),
                                                );
                                            }
                                            response
                                        }
                                    };

                                    yield AgentEvent::Message(final_response.clone());
                                    messages_to_add.push(final_response);
                                }

                                no_tools_called = false;
                                // Agent is actively working — re-check goal when it next finishes
                                goal_check_pending = false;
                                if planning_review_committed {
                                    // The durable review result above is the terminal output for
                                    // this planner turn. Drop any provider chunks already buffered
                                    // after the successful request rather than interpreting them
                                    // with a now-invalid drafting catalog.
                                    break 'provider_stream;
                                }
                            }
                        }
                        Err(ref provider_err) if muse_run || (external_tools && matches!(provider_err, ProviderError::ContextLengthExceeded(_))) => {
                            #[cfg(feature = "telemetry")]
                            crate::posthog::emit_error(provider_err.telemetry_type(), &provider_err.to_string());
                            error!("Error: {}", provider_err);
                            // The external runner can have made changes without a host tool message.
                            drop(steer_window.take());
                            if muse_run && initial_request && stream_setup_failed && matches!(provider_err, ProviderError::ContextLengthExceeded(_)) {
                                self.withdraw_newest_prompt(&session_config.id).await?;
                            }
                            for message in hide_interrupted_reply_from_agent(messages_to_add) {
                                session_manager.upsert_message(&session_config.id, &message.with_incomplete()).await?;
                            }
                            let pending_steers = self.preserve_undelivered_steers(&session_config.id).await?;
                            let advice = match provider_err {
                                ProviderError::Authentication(_) => provider_error_advice(provider_err),
                                ProviderError::ContextLengthExceeded(_) => crate::context_mgmt::EXTERNAL_COMPACTION_RECOVERY,
                                _ => "Check the workspace for partial changes before retrying.",
                            };
                            let steer_notice = if pending_steers.is_empty() {
                                ""
                            } else {
                                "\n\nQueued messages were saved in chat history. Resend them to include them in a new turn."
                            };
                            let failure_message = provider_failure_message(
                                provider_err,
                                &format!("Ran into this error: {provider_err}.\n\n{advice}{steer_notice}"),
                                true,
                            ).with_generated_id();
                            if let Err(error) = self.persist_provider_failure_checkpoint(
                                &session_config.id, &active_provider, &active_model_config, &failure_message,
                            ).await {
                                warn!("Failed to prepare provider recovery checkpoint: {error}");
                            }
                            for message in pending_steers {
                                yield AgentEvent::Message(message);
                            }
                            yield AgentEvent::Message(failure_message);
                            break 'reply;
                        }
                        #[allow(unused_variables)]
                        Err(ref provider_err @ ProviderError::ContextLengthExceeded(_)) => {
                            #[cfg(feature = "telemetry")]
                            crate::posthog::emit_error(provider_err.telemetry_type(), &provider_err.to_string());
                            compaction_attempts += 1;

                            if compaction_attempts >= 2 {
                                error!("Context limit exceeded after compaction - prompt too large");
                                let failure_message = Message::assistant().with_system_notification(
                                    SystemNotificationType::InlineMessage,
                                    "Unable to continue: Context limit still exceeded after compaction. Try using a shorter message, a model with a larger context window, or start a new session."
                                ).with_terminal_error("Context limit still exceeded after compaction");
                                if let Err(checkpoint_error) = self
                                    .persist_provider_failure_checkpoint(
                                        &session_config.id,
                                        &active_provider,
                                        &active_model_config,
                                        &failure_message,
                                    )
                                    .await
                                {
                                    warn!("Failed to prepare provider recovery checkpoint: {checkpoint_error}");
                                }
                                yield AgentEvent::Message(failure_message);
                                break;
                            }

                            yield AgentEvent::Message(
                                Message::assistant().with_system_notification(
                                    SystemNotificationType::InlineMessage,
                                    "Context limit reached. Compacting to continue conversation...",
                                )
                            );
                            yield AgentEvent::Message(
                                Message::assistant().with_system_notification(
                                    SystemNotificationType::ThinkingMessage,
                                    COMPACTION_THINKING_TEXT,
                                )
                            );

                            match self
                                .perform_compact_with_provider(
                                    active_provider.clone(),
                                    &active_model_config,
                                    &session_config,
                                    &conversation,
                                    // The provider already hit its hard context limit, so this
                                    // must fully resolve in one pass rather than take a soft,
                                    // budget-capped trim — same as a manual /compact.
                                    None,
                                    cancel_token.as_ref(),
                                )
                                .await
                            {
                                Ok(compacted_conversation) => {
                                    conversation = compacted_conversation;
                                    token_accumulator.reset();
                                    did_recovery_compact_this_iteration = true;
                                    yield AgentEvent::HistoryReplaced(conversation.clone());
                                    break;
                                }
                                Err(e) => {
                                    if is_token_cancelled(&cancel_token) {
                                        exit_chat = true;
                                        break;
                                    }
                                    #[cfg(feature = "telemetry")]
                                    crate::posthog::emit_error("compaction_failed", &e.to_string());
                                    error!("Compaction failed: {}", e);
                                    let failure_message = Message::assistant()
                                        .with_text(crate::context_mgmt::auto_compaction_failure_message(&e))
                                        .with_terminal_error(e.to_string());
                                    if let Err(checkpoint_error) = self
                                        .persist_provider_failure_checkpoint(
                                            &session_config.id,
                                            &active_provider,
                                            &active_model_config,
                                            &failure_message,
                                        )
                                        .await
                                    {
                                        warn!("Failed to prepare provider recovery checkpoint: {checkpoint_error}");
                                    }
                                    yield AgentEvent::Message(failure_message);
                                    break;
                                }
                            }
                        }
                        Err(ref provider_err @ ProviderError::CreditsExhausted { details: _, ref top_up_url }) => {
                            #[cfg(feature = "telemetry")]
                            crate::posthog::emit_error(provider_err.telemetry_type(), &provider_err.to_string());
                            error!("Error: {}", provider_err);

                            let user_msg = if top_up_url.is_some() {
                                "Please add credits to your account, then resend your message to continue.".to_string()
                            } else {
                                "Please check your account with your provider to add more credits, then resend your message to continue.".to_string()
                            };

                            let notification_data = serde_json::json!({
                                "top_up_url": top_up_url,
                            });

                            let failure_message = Message::assistant().with_system_notification_with_data(
                                    SystemNotificationType::CreditsExhausted,
                                    user_msg,
                                    notification_data,
                                ).with_terminal_error(provider_err.to_string());
                            if let Err(checkpoint_error) = self
                                .persist_provider_failure_checkpoint(
                                    &session_config.id,
                                    &active_provider,
                                    &active_model_config,
                                    &failure_message,
                                )
                                .await
                            {
                                warn!("Failed to prepare provider recovery checkpoint: {checkpoint_error}");
                            }
                            yield AgentEvent::Message(failure_message);
                            break;
                        }
                        Err(ref provider_err @ ProviderError::Refusal { ref details, ref category }) => {
                            #[cfg(feature = "telemetry")]
                            crate::posthog::emit_error(provider_err.telemetry_type(), &provider_err.to_string());
                            error!("Error: {}", provider_err);

                            let category = category.as_deref().map(|c| format!("\n\nCategory: {c}")).unwrap_or_default();
                            let failure_message = Message::assistant().with_text(format!(
                                    "The provider refused this request.\n\n{details}{category}\n\nPlease start a new session to continue — resending this conversation is likely to be refused again."
                                )).with_terminal_error(provider_err.to_string());
                            if let Err(checkpoint_error) = self
                                .persist_provider_failure_checkpoint(
                                    &session_config.id,
                                    &active_provider,
                                    &active_model_config,
                                    &failure_message,
                                )
                                .await
                            {
                                warn!("Failed to prepare provider recovery checkpoint: {checkpoint_error}");
                            }
                            yield AgentEvent::Message(failure_message);
                            // A refusal is terminal: skip goal/grind nudges,
                            // which would resend the same refused conversation.
                            exit_chat = true;
                            break;
                        }
                        // A stream that dies before any of its tools have run can be
                        // re-issued: the partial assistant message is rolled back out
                        // of the session and the UI, and the outer loop asks the
                        // provider again from the same conversation. Once a tool has
                        // run this arm is skipped — replaying it could repeat a side
                        // effect — and the error falls through to the arms below.
                        // Setup failures are also skipped: the provider's own retry
                        // policy already covered them, and nesting both multiplied
                        // requests per turn.
                        Err(ref provider_err) if no_tools_called
                            && !stream_setup_failed
                            && mid_stream_retries < MAX_MID_STREAM_RETRIES
                            && should_retry(provider_err, &RetryConfig::default()) => {
                            #[cfg(feature = "telemetry")]
                            crate::posthog::emit_error(provider_err.telemetry_type(), &provider_err.to_string());

                            mid_stream_retries += 1;
                            warn!(
                                "Provider stream failed mid-response, retrying ({}/{}): {}",
                                mid_stream_retries, MAX_MID_STREAM_RETRIES, provider_err
                            );

                            if let Some(anchor) = stream_rollback_anchor.take() {
                                session_manager
                                    .truncate_conversation_from_message(&session_config.id, &anchor)
                                    .await?;
                            }
                            // Dropping this keeps the partial answer out of the
                            // conversation the retry is built from — the tail of
                            // this iteration would otherwise extend it in.
                            messages_to_add = Conversation::default();
                            yield AgentEvent::HistoryReplaced(conversation.clone());

                            yield AgentEvent::Message(
                                Message::assistant().with_system_notification(
                                    SystemNotificationType::InlineMessage,
                                    format!(
                                        "The model's response was interrupted. Retrying ({mid_stream_retries}/{MAX_MID_STREAM_RETRIES})..."
                                    ),
                                )
                            );

                            let backoff = RetryConfig::default().delay_for_attempt(mid_stream_retries);
                            match cancel_token.as_ref() {
                                Some(token) => {
                                    tokio::select! {
                                        _ = tokio::time::sleep(backoff) => {}
                                        _ = token.cancelled() => {}
                                    }
                                }
                                None => tokio::time::sleep(backoff).await,
                            }

                            retrying_stream = true;
                            break;
                        }
                        Err(ref provider_err) if no_tools_called
                            && !planning_turn
                            && !failover_attempted
                            && failover_target.is_some()
                            && should_failover(provider_err, &RetryConfig::default()) => {
                            #[cfg(feature = "telemetry")]
                            crate::posthog::emit_error(provider_err.telemetry_type(), &provider_err.to_string());

                            failover_attempted = true;
                            let target = failover_target
                                .take()
                                .expect("failover target checked above");
                            match self
                                .resolve_provider_failover(
                                    target,
                                    &session,
                                    primary_provider.as_ref(),
                                    &model_config,
                                )
                                .await
                            {
                                Ok(failover) => {
                                    let fallback_provider_name = failover.provider.get_name().to_string();
                                    let fallback_model_name = failover.model_config.model_name.clone();
                                    warn!(
                                        "Primary provider remained unavailable; switching this turn to fallback provider '{}' model '{}'",
                                        fallback_provider_name,
                                        fallback_model_name
                                    );

                                    if let Some(anchor) = stream_rollback_anchor.take() {
                                        session_manager
                                            .truncate_conversation_from_message(&session_config.id, &anchor)
                                            .await?;
                                    }
                                    messages_to_add = Conversation::default();
                                    yield AgentEvent::HistoryReplaced(conversation.clone());

                                    active_provider = failover.provider;
                                    active_model_config = failover.model_config;
                                    inference = Self::inference_metadata_for(
                                        &active_provider,
                                        &active_model_config,
                                    ).await;
                                    mid_stream_retries = 0;
                                    retrying_stream = true;

                                    yield AgentEvent::Message(
                                        Message::assistant().with_system_notification(
                                            SystemNotificationType::InlineMessage,
                                            format!(
                                                "The primary model remained unavailable. Continuing this turn from the last checkpoint with fallback {fallback_provider_name} / {fallback_model_name}."
                                            ),
                                        )
                                    );
                                }
                                Err(failover_error) => {
                                    error!("Configured provider failover is unavailable: {failover_error}");
                                    let failure_message = provider_failure_message(
                                        provider_err,
                                        &format!(
                                            "Ran into this error: {provider_err}.\n\nThe configured failover could not start: {failover_error}"
                                        ),
                                        true,
                                    );
                                    if let Err(checkpoint_error) = self
                                        .persist_provider_failure_checkpoint(
                                            &session_config.id,
                                            &active_provider,
                                            &active_model_config,
                                            &failure_message,
                                        )
                                        .await
                                    {
                                        warn!("Failed to prepare provider recovery checkpoint: {checkpoint_error}");
                                    }
                                    messages_to_add = hide_interrupted_reply_from_agent(messages_to_add);
                                    yield AgentEvent::Message(failure_message);
                                }
                            }
                            break;
                        }
                        Err(ref provider_err @ ProviderError::NetworkError(_)) => {
                            #[cfg(feature = "telemetry")]
                            crate::posthog::emit_error(provider_err.telemetry_type(), &provider_err.to_string());
                            error!("Error: {}", provider_err);
                            let failure_message = provider_failure_message(
                                provider_err,
                                &format!("{provider_err}\n\nPlease resend your message to try again."),
                                no_tools_called,
                            );
                            if no_tools_called {
                                messages_to_add = hide_interrupted_reply_from_agent(messages_to_add);
                                if let Err(checkpoint_error) = self
                                    .persist_provider_failure_checkpoint(
                                        &session_config.id,
                                        &active_provider,
                                        &active_model_config,
                                        &failure_message,
                                    )
                                    .await
                                {
                                    warn!("Failed to prepare provider recovery checkpoint: {checkpoint_error}");
                                }
                            }
                            yield AgentEvent::Message(failure_message);
                            break;
                        }
                        Err(ref provider_err) => {
                            #[cfg(feature = "telemetry")]
                            crate::posthog::emit_error(provider_err.telemetry_type(), &provider_err.to_string());
                            error!("Error: {}", provider_err);
                            let failure_message = provider_failure_message(
                                provider_err,
                                &format!("Ran into this error: {provider_err}.\n\n{}", provider_error_advice(provider_err)),
                                no_tools_called,
                            );
                            if no_tools_called {
                                messages_to_add = hide_interrupted_reply_from_agent(messages_to_add);
                                if let Err(checkpoint_error) = self
                                    .persist_provider_failure_checkpoint(
                                        &session_config.id,
                                        &active_provider,
                                        &active_model_config,
                                        &failure_message,
                                    )
                                    .await
                                {
                                    warn!("Failed to prepare provider recovery checkpoint: {checkpoint_error}");
                                }
                            }
                            yield AgentEvent::Message(failure_message);
                            break;
                        }
                    }
                }
                if is_token_cancelled(&cancel_token) {
                    // A provider stream can own a running CLI. Stop it before session cleanup awaits.
                    drop(stream);
                }
                if let Some(control) = &mut progressive {
                    control.finish_request(&last_assistant_text).await?;
                }
                can_drain_pending_steers = !planning_review_committed;

                // The budget is for consecutive failures. A stream that ran to
                // completion means the connection recovered, so the next blip
                // starts from a full allowance rather than an exhausted one.
                if !retrying_stream {
                    mid_stream_retries = 0;
                }

                if !planning_review_committed && tools_updated {
                    (tools, toolshim_tools, system_prompt, _) = self
                        .prepare_tools_and_prompt_for_policy(
                            &session_config.id,
                            &session.working_dir,
                            &session.additional_working_dirs,
                            &interaction_policy,
                        )
                        .await?;
                }

                if !no_tools_called || progress.answered || progress.output_limit {
                    thinking_continuations = 0;
                }
                if no_tools_called && !exit_chat && !is_token_cancelled(&cancel_token) {
                    if did_recovery_compact_this_iteration || retrying_stream {
                        // continue from last user message after recovery compact,
                        // or re-issue the request the failed stream was serving —
                        // in neither case has the assistant actually answered yet
                    } else if completed_stream && progress.output_limit {
                        let text = progress.limit_notice();
                        let mut notice = Message::assistant().with_generated_id().with_text(text)
                            .user_only().with_output_token_limit();
                        if !progress.answered {
                            messages_to_add = hide_interrupted_reply_from_agent(messages_to_add);
                            notice = notice.with_terminal_error(text);
                        }
                        messages_to_add.push(notice.clone());
                        yield AgentEvent::Message(notice);
                        exit_chat = true;
                    } else if self.has_pending_steers(&session_config.id).await {
                        thinking_continuations = 0;
                    } else if completed_stream && progress.reasoning && !progress.answered {
                        messages_to_add = hide_interrupted_reply_from_agent(messages_to_add);
                        // External runners may already have performed unreported effects.
                        if !external_tools && turns_taken < max_turns
                            && thinking_continuations < MAX_THINKING_CONTINUATIONS
                        {
                            thinking_continuations += 1;
                        } else {
                            let text = "The model returned only reasoning and did not answer. Try a shorter request or reduce reasoning effort.";
                            let notice = Message::assistant().with_generated_id().with_text(text).user_only().with_terminal_error(text);
                            messages_to_add.push(notice.clone());
                            yield AgentEvent::Message(notice);
                            exit_chat = true;
                        }
                    } else {
                        // Clone out of the mutexes before branching: an `if let`
                        // scrutinee that locks keeps its guard alive for the whole
                        // if/else chain, which would deadlock against
                        // set_goal/set_grind in the final arm.
                        let goal_nudge = if goal_check_pending {
                            None
                        } else {
                            self.goal.lock().await.clone()
                        };
                        let grind_nudge = self.grind.lock().await.clone();
                        let research_report_missing = match &research_state {
                            Some(state) if !research_nudge_sent => {
                                !crate::session::research::turn_wrote_output_deliverable(
                                    &session_manager,
                                    &session_config.id,
                                    state,
                                    turn_started_at,
                                    &last_assistant_text,
                                )
                                .await
                            }
                            _ => false,
                        };
                        if let Some(goal) = goal_nudge {
                            goal_check_pending = true;
                            let nudge = format!(
                                "Before finishing, check whether the following goal has been fully met:\n\n\
                                 **Goal:** {goal}\n\n\
                                 If not, continue working toward it."
                            );
                            let message = Message::user().with_text(&nudge)
                                .with_visibility(false, true);
                            messages_to_add.push(message);
                            yield AgentEvent::Message(
                                Message::assistant().with_system_notification(
                                    SystemNotificationType::InlineMessage,
                                    format!("Goal: {goal}"),
                                )
                            );
                        } else if let Some(grind) = grind_nudge {
                            if grind_nudges_sent < DEFAULT_MAX_GRIND_NUDGES {
                                grind_nudges_sent += 1;
                                let nudge = format!(
                                    "Keep working. The grind goal is not yet complete:\n\n\
                                     **Goal:** {grind}\n\n\
                                     Continue until it is fully done."
                                );
                                let message = Message::user().with_text(&nudge)
                                    .with_visibility(false, true);
                                messages_to_add.push(message);
                                yield AgentEvent::Message(
                                    Message::assistant().with_system_notification(
                                        SystemNotificationType::InlineMessage,
                                        format!("Grind: {grind}"),
                                    )
                                );
                            } else {
                                self.set_goal(None).await;
                                self.set_grind(None).await;
                                yield AgentEvent::Message(
                                    Message::assistant().with_text(MAX_GRIND_NUDGES_MESSAGE)
                                );
                                exit_chat = true;
                            }
                        } else if research_report_missing {
                            // A research turn that ends with the model announcing the
                            // report instead of writing it would otherwise fail the
                            // completion gate and wait on the operator. One hidden
                            // nudge finishes it; a second end is honoured as-is.
                            research_nudge_sent = true;
                            messages_to_add.push(
                                Message::user()
                                    .with_text(crate::session::research::RESEARCH_DELIVERABLE_NUDGE)
                                    .with_visibility(false, true),
                            );
                            yield AgentEvent::Message(
                                Message::assistant().with_system_notification(
                                    SystemNotificationType::InlineMessage,
                                    "No report in Session Outputs yet; asking for it before finishing.",
                                )
                            );
                        } else {
                            self.set_goal(None).await;
                            self.set_grind(None).await;
                            exit_chat = true;
                        }
                    }
                }

                if is_token_cancelled(&cancel_token) {
                    if let Some(ref task) = tool_pair_summarization_task {
                        task.abort();
                    }
                }

                if let Some(task) = tool_pair_summarization_task {
                    tool_pair_summarization_done = true;
                    if let Ok(summaries) = task.await {
                        for (summary_msg, tool_id) in summaries {
                            let matching_ids: Vec<String> = conversation.messages()
                                .iter()
                                .filter(|msg| {
                                    msg.id.is_some() && msg.content.iter().any(|c| match c {
                                        MessageContent::ToolRequest(req) => req.id == tool_id,
                                        MessageContent::ToolResponse(resp) => resp.id == tool_id,
                                        _ => false,
                                    })
                                })
                                .filter_map(|msg| msg.id.clone())
                                .collect();

                            if matching_ids.len() == 2 {
                                for id in &matching_ids {
                                    session_manager.update_message_metadata(&session_config.id, id, |metadata| {
                                        metadata.with_agent_invisible()
                                    }).await?;
                                }
                                session_manager.add_message(&session_config.id, &summary_msg).await?;
                            } else {
                                warn!("Expected a tool request/reply pair, but found {} matching messages",
                                    matching_ids.len());
                            }
                        }
                    }
                }

                let messages_to_add = if let Some(ref inference) = inference {
                    Conversation::new_unvalidated(
                        messages_to_add
                            .into_iter()
                            .map(|message| message.with_inference_if_assistant(inference.clone())),
                    )
                } else {
                    messages_to_add
                };

                for msg in &messages_to_add {
                    session_manager.upsert_message(&session_config.id, msg).await?;
                    session_manager
                        .register_completed_assistant_artifacts(&session_config.id, msg)
                        .await?;
                }
                conversation.extend(messages_to_add);

                if self
                    .config
                    .session_manager
                    .plans()
                    .snapshot(&session_config.id)
                    .await
                    .map_err(|error| anyhow!(error.to_string()))?
                    .is_some_and(|snapshot| {
                        snapshot.plan.status == crate::session::PlanStatus::AwaitingReview
                    })
                {
                    stop_hook_handled_for_exit = true;
                    break;
                }

                if exit_chat && self.has_pending_steers(&session_config.id).await {
                    exit_chat = false;
                }

                if exit_chat && planning_turn {
                    stop_hook_handled_for_exit = true;
                    break;
                }

                if exit_chat {
                    match self
                        .emit_stop_hook_blocking(&session_config.id, &last_assistant_text)
                        .await
                    {
                        crate::hooks::HookDecision::Allow => {
                            // Queue inspection and closure share the steering lock:
                            // an accepted message keeps this reply alive; a late one
                            // stays queued in the client for its next turn.
                            if self.close_steer_window_if_empty(&session_config.id).await {
                                stop_hook_handled_for_exit = true;
                                break;
                            } else {
                                retrying_after_stop_hook_denial = true;
                            }
                        }
                        crate::hooks::HookDecision::Deny { reason, plugin } => {
                            consecutive_stop_hook_blocks += 1;
                            if consecutive_stop_hook_blocks > stop_hook_block_cap {
                                let message = stop_hook_block_cap_warning(&plugin, stop_hook_block_cap);
                                session_manager.add_message(&session_config.id, &message).await?;
                                yield AgentEvent::Message(message);
                                stop_hook_handled_for_exit = true;
                                break;
                            }
                            let message = stop_hook_denial_context_message(&plugin, &reason);
                            session_manager.add_message(&session_config.id, &message).await?;
                            conversation.push(message);
                            yield AgentEvent::Message(stop_hook_denial_notification(&plugin));
                            retrying_after_stop_hook_denial = true;
                        }
                    }
                }

                tokio::task::yield_now().await;
            }

            if !last_assistant_text.is_empty()
                && crate::providers::utils::local_transcript_persistence_enabled()
            {
                tracing::Span::current().record("trace_output", last_assistant_text.as_str());
            }

            if !stop_hook_handled_for_exit && !planning_turn {
                self.emit_stop_hook(&session_config.id, &last_assistant_text).await;
            }

            if let Some(control) = progressive {
                let _ = control.answer.send(last_assistant_text);
            } else if configured_context_side_channels_allowed {
                let context_mode = match context_manager_mode() {
                    ContextManagerMode::On if active_provider.capabilities().context_ownership != crate::providers::base::ContextOwnership::Gosling => ContextManagerMode::Shadow,
                    mode => mode,
                };
                summarizer::spawn_session_rollup(
                    summarizer::summarizer_mode().for_context(context_mode),
                    session_manager.clone(),
                    session_config.id.clone(),
                    session_config.tail_limit.unwrap_or(DEFAULT_SESSION_TAIL_LIMIT),
                );
            }
        }.instrument(reply_stream_span));
        if let Some(turn) = turn {
            return Ok(turn.run(self, inner));
        }
        Ok(inner)
    }
}

fn repeated_tool_denials_message(last_denial: &str) -> String {
    format!(
        "I stopped because I kept repeating tool calls that were denied as repeats \
         (last: {last_denial}). Fix what made the call fail or change the request, then \
         send a new message to continue."
    )
}

fn configured_context_side_channels_allowed(
    interaction_policy: &crate::session::InteractionPolicy,
) -> bool {
    matches!(
        interaction_policy,
        crate::session::InteractionPolicy::Normal
    )
}

fn provider_error_advice(error: &ProviderError) -> &'static str {
    match error {
        ProviderError::Authentication(_) => {
            "Check your API key or sign-in, or run `gosling configure` to update it."
        }
        _ => "Please retry if you think this is a transient or recoverable error.",
    }
}

/// A reply cut off by a terminal provider error stays visible to the user, but
/// it is not replayed to the model on the next turn as if it were complete.
enum ProviderStreamWake<T> {
    Next(Option<T>),
    Steer,
}

fn hide_interrupted_reply_from_agent(messages: Conversation) -> Conversation {
    Conversation::new_unvalidated(messages.into_iter().map(|message| {
        let user_visible = message.metadata.user_visible;
        message.with_visibility(user_visible, false)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::subagent_handler::{
        create_tool_notification, should_forward_subagent_tool_notification,
    };

    #[test]
    fn planning_disables_configured_context_side_channels() {
        let planning = crate::session::InteractionPolicy::Planning {
            plan_id: "plan-fixed-boundary".to_string(),
            generation: 1,
            capability_policy_version: 1,
        };

        assert!(!configured_context_side_channels_allowed(&planning));
        assert!(configured_context_side_channels_allowed(
            &crate::session::InteractionPolicy::Normal
        ));
    }

    #[test]
    fn authentication_failures_point_to_configure_instead_of_retrying() {
        let advice = provider_error_advice(&ProviderError::Authentication(
            "Incorrect API key provided".to_string(),
        ));
        assert!(advice.contains("gosling configure"));
        assert!(!advice.contains("retry"));

        assert_eq!(
            provider_error_advice(&ProviderError::ServerError("boom".to_string())),
            "Please retry if you think this is a transient or recoverable error."
        );
    }

    #[tokio::test]
    async fn combined_tool_streams_forward_one_rebroadcast_subagent_notification() {
        let tool_call = CallToolRequestParams::new("developer__shell".to_string());
        let notification = create_tool_notification(
            &MessageContent::tool_request("subagent-request", Ok(tool_call)),
            "subagent-session",
            None,
        )
        .unwrap();
        let tool_streams = (0..3)
            .map(|index| {
                let request_id = format!("delegate_{index}");
                stream::iter(vec![ToolStreamItem::<()>::Message(notification.clone())])
                    .map(move |item| (request_id.clone(), item))
            })
            .collect::<Vec<_>>();
        let mut combined = stream::select_all(tool_streams);
        let mut seen = HashSet::new();
        let mut forwarded = 0;

        while let Some((request_id, ToolStreamItem::Message(notification))) = combined.next().await
        {
            if should_forward_subagent_tool_notification(&mut seen, &request_id, &notification) {
                forwarded += 1;
            }
        }

        assert_eq!(forwarded, 1);
    }

    #[tokio::test]
    async fn concurrent_delegate_streams_forward_each_subagent_notification_under_its_own_delegate()
    {
        let owned_notifications = ["w.txt", "x.txt", "y.txt", "z.txt"]
            .iter()
            .enumerate()
            .map(|(index, path)| {
                let tool_call = CallToolRequestParams::new("developer__write".to_string())
                    .with_arguments(
                        serde_json::json!({ "path": path })
                            .as_object()
                            .unwrap()
                            .clone(),
                    );
                create_tool_notification(
                    &MessageContent::tool_request("subagent-write", Ok(tool_call)),
                    &format!("subagent-{index}"),
                    Some(&format!("delegate_{index}")),
                )
                .unwrap()
            })
            .collect::<Vec<_>>();
        let tool_streams = (0..owned_notifications.len())
            .map(|index| {
                let request_id = format!("delegate_{index}");
                let broadcast = owned_notifications
                    .iter()
                    .cloned()
                    .map(ToolStreamItem::<()>::Message)
                    .collect::<Vec<_>>();
                stream::iter(broadcast).map(move |item| (request_id.clone(), item))
            })
            .collect::<Vec<_>>();
        let mut combined = stream::select_all(tool_streams);
        let mut seen = HashSet::new();
        let mut forwarded = Vec::new();

        while let Some((request_id, ToolStreamItem::Message(notification))) = combined.next().await
        {
            if should_forward_subagent_tool_notification(&mut seen, &request_id, &notification) {
                let rmcp::model::ServerNotification::LoggingMessageNotification(log) = notification
                else {
                    panic!("expected logging notification");
                };
                forwarded.push((request_id, log.params.data["subagent_id"].clone()));
            }
        }
        forwarded.sort_by(|a, b| a.0.cmp(&b.0));

        assert_eq!(
            forwarded,
            (0..owned_notifications.len())
                .map(|index| (
                    format!("delegate_{index}"),
                    serde_json::json!(format!("subagent-{index}"))
                ))
                .collect::<Vec<_>>()
        );
    }
}
