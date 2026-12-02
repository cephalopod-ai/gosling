//! Public reply entry, provider readiness, compaction, and context-manager integration.
//!
//! Maintainers: preserve pre-persistence checks and context fallback behavior here.
//! Clients: reply submission, compaction notices, and provider errors remain stable.

use super::*;

const OVERSIZED_TURN_NOTICE: &str =
    "Run ended before completion: the request did not fit the context window and was not sent.";

const OVERSIZED_MID_TURN_NOTICE: &str =
    "Run ended before completion: the turn outgrew the context window. The tool calls above already ran.";

impl Agent {
    /// Get a reference count clone to the provider
    pub async fn provider(&self) -> Result<Arc<dyn Provider>, anyhow::Error> {
        match &*self.provider.lock().await {
            Some(provider) => Ok(Arc::clone(provider)),
            None => Err(anyhow!("Provider not set")),
        }
    }

    /// Resolve the active model config for a session.
    ///
    /// The session is the source of truth for the selected model and its
    /// settings. When the session has no stored config (e.g. before the
    /// provider has been persisted), fall back to the configured provider
    /// defaults.
    pub async fn model_config_for_session(
        &self,
        session_id: &str,
    ) -> Result<gosling_providers::model::ModelConfig> {
        if let Ok(session) = self
            .config
            .session_manager
            .get_session(session_id, false)
            .await
        {
            if let Some(model_config) = session.model_config {
                return Ok(model_config);
            }
        }

        let config = Config::global();
        let provider_name = config
            .get_gosling_provider()
            .map_err(|_| anyhow!("Could not resolve model config: missing provider"))?;
        let model_name = config
            .get_gosling_model()
            .map_err(|_| anyhow!("Could not resolve model config: missing model"))?;
        crate::model_config::model_config_from_user_config(&provider_name, &model_name)
            .map_err(|e| anyhow!("Could not resolve model config: {e}"))
    }

    /// Handle a confirmation response for a tool request
    pub async fn handle_confirmation(
        &self,
        request_id: String,
        confirmation: PermissionConfirmation,
    ) {
        let provider = self.provider.lock().await.clone();
        if let Some(provider) = provider.as_ref() {
            if provider.permission_routing() == PermissionRouting::ActionRequired
                && provider
                    .handle_permission_confirmation(&request_id, &confirmation)
                    .await
            {
                return;
            }
        }
        if !self
            .tool_confirmation_router
            .deliver(request_id, confirmation)
            .await
        {
            error!("Failed to deliver confirmation");
        }
    }

    pub async fn supports_action_required_permissions(&self) -> bool {
        if let Some(provider) = self.provider.lock().await.as_ref() {
            return provider.permission_routing() == PermissionRouting::ActionRequired;
        }
        false
    }

    /// Pre-flight for paths that reach the provider. Must run before the user
    /// message is persisted: bailing after `add_message` leaves a stray copy in
    /// the conversation that gets replayed to the provider once a later submit
    /// succeeds.
    async fn ensure_provider_ready(
        &self,
        session_id: &str,
        restrict_to_working_dirs: bool,
        turn_policy: &crate::session::InteractionPolicy,
    ) -> Result<()> {
        let provider = self.provider().await?;
        let session = self
            .config
            .session_manager
            .get_session(session_id, false)
            .await?;
        if crate::session::client_tool_policy::is_bounded(&session)
            && provider.executes_tools_outside_gosling()
        {
            anyhow::bail!("This provider executes tools outside Gosling and cannot enforce the bounded client policy");
        }
        let plan_snapshot = self
            .config
            .session_manager
            .plans()
            .snapshot(session_id)
            .await
            .map_err(|error| anyhow!(error.to_string()))?;
        match turn_policy {
            crate::session::InteractionPolicy::Planning {
                plan_id,
                generation,
                capability_policy_version,
            } => {
                let snapshot = plan_snapshot.ok_or_else(|| {
                    anyhow!("the captured planning turn no longer has a durable plan")
                })?;
                if snapshot.plan.status == crate::session::PlanStatus::AwaitingReview {
                    anyhow::bail!(
                        "Plan {} is awaiting review; submit feedback before starting another planner turn",
                        snapshot.plan.id
                    );
                }
                if snapshot.plan.id != *plan_id
                    || snapshot.plan.generation != *generation
                    || snapshot.plan.capability_policy_version != *capability_policy_version
                    || snapshot.plan.status != crate::session::PlanStatus::Drafting
                {
                    anyhow::bail!(
                        "the captured planning turn is stale or no longer in drafting state"
                    );
                }
                if provider.executes_tools_outside_gosling() {
                    anyhow::bail!(
                        "Provider '{}' runs tools outside gosling's inspection pipeline and cannot be used for host-enforced planning",
                        provider.get_name()
                    );
                }
            }
            crate::session::InteractionPolicy::Normal => {
                if plan_snapshot.is_some_and(|snapshot| snapshot.plan.status.is_open()) {
                    anyhow::bail!(
                        "the captured normal turn policy is stale because a plan is now open"
                    );
                }
            }
        }
        if restrict_to_working_dirs && provider.executes_tools_outside_gosling() {
            anyhow::bail!(
                "Provider '{}' runs tools outside Gosling's inspection pipeline, so it can't be used while this session restricts tools to working directories. Turn off \"Restrict tools to working directories\" for this session to allow it — the toggle is in the working-directories menu (folder icon in the chat's top-right corner).",
                provider.get_name()
            );
        }
        Ok(())
    }

    pub async fn reply(
        &self,
        user_message: Message,
        session_config: SessionConfig,
        cancel_token: Option<CancellationToken>,
    ) -> Result<BoxStream<'_, Result<AgentEvent>>> {
        self.reply_with_turn_lease(user_message, session_config, cancel_token, None)
            .await
    }

    #[instrument(
        skip(self, user_message, session_config, cancel_token, turn_lease),
        fields(user_message, trace_input, session.id = %session_config.id)
    )]
    pub(crate) async fn reply_with_turn_lease(
        &self,
        user_message: Message,
        session_config: SessionConfig,
        cancel_token: Option<CancellationToken>,
        turn_lease: Option<Arc<crate::session::session_manager::SessionTurnLease>>,
    ) -> Result<BoxStream<'_, Result<AgentEvent>>> {
        if is_token_cancelled(&cancel_token) {
            return Ok(Box::pin(futures::stream::empty()));
        }

        let session_manager = self.config.session_manager.clone();
        session_manager
            .recover_tool_operations(&session_config.id)
            .await?;

        let message_text_for_trace = user_message.as_concat_text();
        if crate::providers::utils::local_transcript_persistence_enabled() {
            tracing::Span::current().record("user_message", message_text_for_trace.as_str());
            tracing::Span::current().record("trace_input", message_text_for_trace.as_str());
        }

        for content in &user_message.content {
            if let MessageContent::ActionRequired(action_required) = content {
                if let ActionRequiredData::ElicitationResponse {
                    id,
                    user_data,
                    action,
                } = &action_required.data
                {
                    // Surface stale/cancelled/timed-out elicitations as a hard
                    // error so callers (e.g. the HTTP handler) can propagate
                    // failure to the client instead of silently reporting
                    // success while the blocked tool call stays unblocked.
                    // The success path returns an empty stream after the MCP
                    // server receives the user's accept/decline/cancel action.
                    let response = match action {
                        ElicitationAction::Accept => ElicitationOutcome::Accept(user_data.clone()),
                        ElicitationAction::Decline => ElicitationOutcome::Decline,
                        ElicitationAction::Cancel => ElicitationOutcome::Cancel,
                    };
                    crate::elicitation::complete_elicitation_with_message(
                        &session_manager,
                        &session_config.id,
                        id,
                        response,
                        &user_message,
                    )
                    .await
                    .map_err(|e| {
                        error!("Failed to submit elicitation response: {}", e);
                        anyhow!("Failed to submit elicitation response: {}", e)
                    })?;
                    return Ok(Box::pin(futures::stream::empty()));
                }
            }
        }

        let turn_lease = match turn_lease {
            Some(lease) => lease,
            None => Arc::new(
                session_manager
                    .acquire_session_turn_lease(&session_config.id, cancel_token.as_ref())
                    .await?,
            ),
        };
        let mut stream = turn_lease
            .scope(Box::pin(self.reply_under_lease(
                user_message,
                session_config,
                cancel_token,
                turn_lease.turn_cancel_token(),
            )))
            .await?;
        Ok(Box::pin(async_stream::try_stream! {
            while let Some(event) = turn_lease.scope(stream.next()).await {
                yield event?;
            }
        }))
    }

    async fn reply_under_lease(
        &self,
        user_message: Message,
        session_config: SessionConfig,
        caller_cancel_token: Option<CancellationToken>,
        turn_cancel_token: CancellationToken,
    ) -> Result<BoxStream<'_, Result<AgentEvent>>> {
        // Everything below runs under the lease's token, not the caller's: it
        // is a child of the caller's, so an explicit cancel still propagates,
        // and it additionally fires if another process takes this session's
        // turn lease over (REL-GSL-005).
        let cancel_token = Some(turn_cancel_token);
        let session_manager = self.config.session_manager.clone();

        let message_text = user_message.as_concat_text();

        let session = session_manager
            .get_session(&session_config.id, false)
            .await?;
        // An open plan changes the meaning of this submission. Reject an
        // awaiting-review state or provider-owned tool runtime before prompt
        // hooks and slash-command handlers can observe or act on the text.
        let interaction_policy = session_manager
            .plans()
            .interaction_policy(&session_config.id)
            .await?;
        let planning_turn = matches!(
            &interaction_policy,
            crate::session::InteractionPolicy::Planning { .. }
        );
        if planning_turn {
            self.ensure_provider_ready(
                &session.id,
                session.restrict_tools_to_working_dirs,
                &interaction_policy,
            )
            .await?;
            if crate::agents::execute_commands::parse_slash_command(&message_text).is_some() {
                anyhow::bail!(
                    "Slash commands are unavailable while a plan is open; submit planner feedback or abandon the plan first"
                );
            }
        }
        // A previous turn that stopped without closing its history (killed
        // process, lost client, lost lease) would otherwise have its prompt
        // merged into this one and re-executed.
        session_manager
            .close_unfinished_turn(&session_config.id)
            .await?;
        let is_first_turn = session.message_count == 0;
        if is_first_turn && !planning_turn {
            self.emit_hook(crate::hooks::HookEvent::SessionStart, &session_config.id)
                .await;
        }

        if !planning_turn
            && self
                .hook_manager
                .has_hooks(crate::hooks::HookEvent::UserPromptSubmit)
        {
            let ctx = crate::hooks::HookContext::new(
                crate::hooks::HookEvent::UserPromptSubmit,
                &session_config.id,
            )
            .with_message(message_text.clone());
            self.hook_manager
                .emit(crate::hooks::HookEvent::UserPromptSubmit, ctx)
                .await;
        }

        let command_result = self
            .execute_command_with_cancel(&message_text, &session_config.id, cancel_token.as_ref())
            .await;

        if is_token_cancelled(&cancel_token) {
            Self::ensure_turn_not_revoked(&cancel_token, &caller_cancel_token)?;
            return Ok(Box::pin(stream::empty()));
        }

        let mut command_preamble: Vec<AgentEvent> = Vec::new();
        // Only the current ordinary user submission may resolve an approved
        // implementation plan. Never rediscover authority from older transcript
        // entries during compaction, retries, or a later unrelated turn.
        let mut implementation_reference = None;

        match command_result {
            Err(e) => {
                let error_message = Message::assistant()
                    .with_text(e.to_string())
                    .with_terminal_error(e.to_string())
                    .with_visibility(true, false);
                return Ok(Box::pin(stream::once(async move {
                    Ok(AgentEvent::Message(error_message))
                })));
            }
            Ok(Some(response))
                if response.role == rmcp::model::Role::Assistant
                    && crate::agents::execute_commands::command_starts_turn(&message_text) =>
            {
                // Setting a goal/grind should immediately start a turn so the
                // agent begins pursuing it, rather than waiting for the next
                // user prompt. Record the command and its confirmation as
                // user-visible only, then inject an agent-visible kickoff and
                // fall through into the reply loop.
                self.ensure_provider_ready(
                    &session.id,
                    session.restrict_tools_to_working_dirs,
                    &interaction_policy,
                )
                .await?;
                session_manager
                    .add_message(
                        &session_config.id,
                        &user_message.clone().with_visibility(true, false),
                    )
                    .await?;
                session_manager
                    .add_message(
                        &session_config.id,
                        &response.clone().with_visibility(true, false),
                    )
                    .await?;
                let goal_text = crate::agents::execute_commands::parse_slash_command(&message_text)
                    .map(|parsed| parsed.params_str.to_string())
                    .unwrap_or_default();
                let kickoff = Message::user()
                    .with_text(format!(
                        "Start working toward this goal now:\n\n**Goal:** {goal_text}"
                    ))
                    .with_visibility(false, true);
                session_manager
                    .add_message(&session_config.id, &kickoff)
                    .await?;

                command_preamble = vec![
                    AgentEvent::Message(user_message.clone()),
                    AgentEvent::Message(response.clone()),
                ];
            }
            Ok(Some(response)) if response.role == rmcp::model::Role::Assistant => {
                session_manager
                    .add_message(
                        &session_config.id,
                        &user_message.clone().with_visibility(true, false),
                    )
                    .await?;
                session_manager
                    .add_message(
                        &session_config.id,
                        &response.clone().with_visibility(true, false),
                    )
                    .await?;

                let modifies_history = response.metadata.terminal_error.is_none()
                    && (crate::agents::execute_commands::COMPACT_TRIGGERS
                        .contains(&message_text.trim())
                        || message_text.trim() == "/clear");

                return Ok(Box::pin(async_stream::try_stream! {
                    yield AgentEvent::Message(user_message);
                    yield AgentEvent::Message(response);

                    // After commands that modify history, notify UI that history was replaced
                    if modifies_history {
                        let updated_session = session_manager.get_session(&session_config.id, true)
                            .await
                            .map_err(|e| anyhow!("Failed to fetch updated session: {}", e))?;
                        let updated_conversation = updated_session
                            .conversation
                            .ok_or_else(|| anyhow!("Session has no conversation after history modification"))?;
                        yield AgentEvent::HistoryReplaced(updated_conversation);
                    }
                }));
            }
            Ok(Some(resolved_message)) => {
                self.ensure_provider_ready(
                    &session.id,
                    session.restrict_tools_to_working_dirs,
                    &interaction_policy,
                )
                .await?;
                session_manager
                    .add_message(
                        &session_config.id,
                        &user_message.clone().with_visibility(true, false),
                    )
                    .await?;
                session_manager
                    .add_message(
                        &session_config.id,
                        &resolved_message.clone().with_visibility(false, true),
                    )
                    .await?;
            }
            Ok(None) => {
                self.ensure_provider_ready(
                    &session.id,
                    session.restrict_tools_to_working_dirs,
                    &interaction_policy,
                )
                .await?;
                session_manager
                    .add_message(&session_config.id, &user_message)
                    .await?;
                implementation_reference = Some(message_text.clone());
            }
        }
        let session = if session_config.compacted_context {
            session_manager
                .get_session_for_compacted_resume(
                    &session_config.id,
                    session_config
                        .tail_limit
                        .unwrap_or(DEFAULT_SESSION_TAIL_LIMIT),
                )
                .await?
        } else {
            session_manager
                .get_session(&session_config.id, true)
                .await?
        };
        let provider = self.provider().await?;
        let conversation = session
            .conversation
            .clone()
            .ok_or_else(|| anyhow::anyhow!("Session {} has no conversation", session_config.id))?;
        let (conversation, pending_handoff_snapshot_id) =
            crate::session::handoff::conversation_for_pending_handoff(
                &session_manager,
                &session_config.id,
                &conversation,
            )
            .await?;

        #[cfg(test)]
        let auto_compact_threshold_override = self.config.auto_compact_threshold_override;
        #[cfg(not(test))]
        let auto_compact_threshold_override = None;
        let auto_compaction = crate::context_mgmt::auto_compaction_check(
            provider.as_ref(),
            &conversation,
            &session,
            auto_compact_threshold_override,
            None,
        )
        .await?;

        Ok(Box::pin(async_stream::try_stream! {
            for event in command_preamble {
                yield event;
            }

            let final_conversation = if let Some(check) = auto_compaction {
                if let Some(plan) = check.plan {
                    let request_overhead = self.request_overhead_tokens(&session, &interaction_policy).await?;
                    let reported_usage = check.usage.clone().with_request_overhead(request_overhead);
                    yield AgentEvent::ContextUsage(reported_usage.clone());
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

                    let compact_model_config = self.model_config_for_session(&session_config.id).await?;
                    match self
                        .perform_compact(
                            &compact_model_config,
                            &session_config,
                            &conversation,
                            plan.tokens_to_remove,
                            cancel_token.as_ref(),
                        )
                        .await
                    {
                        Ok(compacted_conversation) => {
                            let after_tokens = crate::context_mgmt::estimate_conversation_tokens(&compacted_conversation).await?;
                            let reported_after_tokens = after_tokens + request_overhead;
                            yield AgentEvent::HistoryReplaced(compacted_conversation.clone());
                            yield AgentEvent::ContextUsage(context_usage_after_compaction(&reported_usage, reported_after_tokens));
                            yield AgentEvent::Message(
                                Message::assistant().with_system_notification(
                                    SystemNotificationType::InlineMessage,
                                    auto_compaction_completed_message(&reported_usage, reported_after_tokens, request_overhead, &plan),
                                )
                            );
                            if let Some(exceeded) = crate::context_mgmt::context_window_exceeded(
                                &compact_model_config.model_name,
                                after_tokens,
                                check.usage.context_limit,
                            ) {
                                yield AgentEvent::Message(
                                        self.close_oversized_turn(&session_config.id, exceeded.to_string(), true).await?
                                );
                                return;
                            }
                            compacted_conversation
                        }
                        Err(e) if e.is::<crate::context_mgmt::CompactionNoReductionError>() => {
                            if let Some(exceeded) = crate::context_mgmt::context_window_exceeded(
                                &compact_model_config.model_name,
                                check.usage.estimated_tokens,
                                check.usage.context_limit,
                            ) {
                                yield AgentEvent::Message(
                                    self.close_oversized_turn(&session_config.id, exceeded.to_string(), true).await?
                                );
                                return;
                            }
                            yield AgentEvent::Message(
                                Message::assistant().with_system_notification(
                                    SystemNotificationType::InlineMessage,
                                    crate::context_mgmt::auto_compaction_skipped_message(),
                                )
                            );
                            conversation
                        }
                        Err(e) => {
                            if is_token_cancelled(&cancel_token) {
                                Self::ensure_turn_not_revoked(&cancel_token, &caller_cancel_token)?;
                                return;
                            }
                            yield AgentEvent::Message(
                                Message::assistant()
                                    .with_text(crate::context_mgmt::auto_compaction_failure_message(&e))
                                    .with_terminal_error(e.to_string())
                            );
                            return;
                        }
                    }
                } else {
                    conversation
                }
            } else {
                conversation
            };

            let mut reply_stream = self
                .reply_internal(ReplyInvocation {
                    conversation: final_conversation,
                    session_config,
                    session,
                    pending_handoff_snapshot_id,
                    cancel_token: cancel_token.clone(),
                    implementation_reference,
                    interaction_policy,
                })
                .await?;
            loop {
                let event = tokio::select! {
                    biased;
                    _ = Self::turn_revoked(&cancel_token, &caller_cancel_token) => break,
                    event = reply_stream.next() => event,
                };
                let Some(event) = event else {
                    break;
                };
                yield event?;
            }
            // A revoked turn stops here, not when the provider or a tool next
            // returns: whatever they were still doing is abandoned with it.
            drop(reply_stream);
            Self::ensure_turn_not_revoked(&cancel_token, &caller_cancel_token)?;
        }))
    }

    /// Resolves once the turn's lease has been revoked (another process took
    /// the session over): the turn's token is cancelled but the caller's is
    /// not. A cancel by the caller never resolves it; the caller stops reading.
    pub(super) async fn turn_revoked(
        turn_cancel_token: &Option<CancellationToken>,
        caller_cancel_token: &Option<CancellationToken>,
    ) {
        match turn_cancel_token {
            Some(token) => token.cancelled().await,
            None => std::future::pending().await,
        }
        if is_token_cancelled(caller_cancel_token) {
            std::future::pending::<()>().await;
        }
    }

    pub(super) fn ensure_turn_not_revoked(
        turn_cancel_token: &Option<CancellationToken>,
        caller_cancel_token: &Option<CancellationToken>,
    ) -> Result<()> {
        // Lease loss cancels only the child token. Callers cannot observe it as a user cancel.
        anyhow::ensure!(
            !is_token_cancelled(turn_cancel_token) || is_token_cancelled(caller_cancel_token),
            "Session turn lease was lost; this turn stopped before completion. Reload the session before retrying."
        );
        Ok(())
    }

    /// System prompt and tool definitions the turn's requests will carry,
    /// which the conversation estimate leaves out.
    async fn request_overhead_tokens(
        &self,
        session: &crate::session::Session,
        interaction_policy: &crate::session::InteractionPolicy,
    ) -> Result<usize> {
        let (tools, _, system_prompt, _) = self
            .prepare_tools_and_prompt_for_policy(
                &session.id,
                &session.working_dir,
                &session.additional_working_dirs,
                interaction_policy,
            )
            .await?;
        let system_prompt = match self.load_project_instructions(session).await {
            Some(addendum) => format!("{system_prompt}\n\n{addendum}"),
            None => system_prompt,
        };
        crate::context_mgmt::request_overhead_tokens(&system_prompt, &tools).await
    }

    /// Ends a turn whose request cannot fit the context window before it
    /// reaches the provider. With `withdraw_newest_prompt`, the prompt that
    /// could not be compacted is kept for the user but hidden from the model,
    /// otherwise every later request would carry it and fail the same way.
    pub(super) async fn close_oversized_turn(
        &self,
        session_id: &str,
        reason: String,
        withdraw_newest_prompt: bool,
    ) -> Result<Message> {
        let session_manager = &self.config.session_manager;
        if withdraw_newest_prompt {
            self.withdraw_newest_prompt(session_id).await?;
        }
        let notice = if withdraw_newest_prompt {
            OVERSIZED_TURN_NOTICE
        } else {
            OVERSIZED_MID_TURN_NOTICE
        };
        let failure_message = Message::assistant()
            .with_text(&reason)
            .with_terminal_error(reason);
        session_manager
            .add_message(session_id, &failure_message.clone().user_only())
            .await?;
        session_manager
            .add_message(
                session_id,
                &Message::assistant()
                    .with_text(notice)
                    .with_generated_id()
                    .agent_only(),
            )
            .await?;
        Ok(failure_message)
    }

    pub(super) async fn withdraw_newest_prompt(&self, session_id: &str) -> Result<()> {
        let manager = &self.config.session_manager;
        let conversation = manager
            .get_session(session_id, true)
            .await?
            .conversation
            .unwrap_or_default();
        if let Some(prompt) = conversation
            .messages()
            .iter()
            .rev()
            .find(|message| crate::context_mgmt::is_turn_start(message))
        {
            manager
                .upsert_message(
                    session_id,
                    &prompt
                        .clone()
                        .with_visibility(prompt.metadata.user_visible, false),
                )
                .await?;
        }
        Ok(())
    }

    pub(super) async fn perform_compact(
        &self,
        model_config: &gosling_providers::model::ModelConfig,
        session_config: &SessionConfig,
        conversation: &Conversation,
        tokens_to_remove: Option<usize>,
        cancel_token: Option<&CancellationToken>,
    ) -> Result<Conversation> {
        self.perform_compact_with_provider(
            self.provider().await?,
            model_config,
            session_config,
            conversation,
            tokens_to_remove,
            cancel_token,
        )
        .await
    }

    pub(super) async fn perform_compact_with_provider(
        &self,
        provider: Arc<dyn Provider>,
        model_config: &gosling_providers::model::ModelConfig,
        session_config: &SessionConfig,
        conversation: &Conversation,
        tokens_to_remove: Option<usize>,
        cancel_token: Option<&CancellationToken>,
    ) -> Result<Conversation> {
        let cancellation = cancel_token.cloned().unwrap_or_default();
        let result = tokio::select! {
            biased;
            _ = cancellation.cancelled() => anyhow::bail!("Compaction canceled before saving"),
            result = compact_messages(
            provider.as_ref(),
            model_config,
            &session_config.id,
            conversation,
            false,
            tokens_to_remove,
        )
        => result?,
        };
        anyhow::ensure!(
            !cancellation.is_cancelled(),
            "Compaction canceled before saving"
        );
        // A compacted resume contains only a tail: its context may be folded in memory,
        // but replacing durable history would delete messages that were never loaded.
        if session_config.compacted_context {
            self.commit_compaction(&session_config.id, result, true)
                .await
        } else {
            // Atomic: a crash between a committed conversation replacement and a
            // separate usage update used to leave `sessions.total_tokens` stale-high
            // relative to the now-compacted conversation, which could spuriously
            // re-trigger auto-compaction on the very next turn (the stale-high
            // stored value wins `resolve_context_usage`'s undercounting guard).
            // Failure here now means neither write landed — the plain
            // `compaction_failure_message` ("original session is intact") applies.
            self.commit_compaction(&session_config.id, result, false)
                .await
        }
    }

    /// Runs the Context Manager (`GOSLING_CONTEXT_MANAGER`) ahead of a provider
    /// call and decides what to actually send. `off` skips packet assembly
    /// entirely so behavior and cost are unchanged; `shadow` builds and logs
    /// the packet but still returns the pre-existing prompt/messages; `on`
    /// returns the packet's own prompt/messages. Falls back to the
    /// pre-existing prompt/messages on any build error so this can never make
    /// a turn fail that would otherwise have succeeded.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn apply_context_manager(
        &self,
        provider: &dyn Provider,
        session_id: &str,
        base_system_prompt: &str,
        project_addendum: Option<&str>,
        merged_system_prompt: &str,
        conversation: &Conversation,
        model_config: &gosling_providers::model::ModelConfig,
        working_dir: &std::path::Path,
    ) -> (String, Vec<Message>) {
        let mode = context_manager_mode();
        let fallback = || {
            (
                merged_system_prompt.to_string(),
                conversation.messages().clone(),
            )
        };

        if mode == ContextManagerMode::Off {
            return fallback();
        }

        // A self-managing backend (Claude Code, Codex/ACP, Gemini CLI) runs
        // its own agent loop and compaction, so a Gosling-curated packet
        // driving its input is wasted or counterproductive. Cap `on` to
        // shadow — still build and log the packet, but hand the backend its
        // own prompt/messages — and route the summarizer's extracted facts to
        // the backend's durable file instead of the (unused) packet.
        let self_managing = provider.capabilities().context_ownership
            != crate::providers::base::ContextOwnership::Gosling;
        let summarizer_target = summarizer::target_for_provider(provider, working_dir);
        let effective_mode = if self_managing && mode == ContextManagerMode::On {
            debug!(
                "Context Manager capped to shadow: provider manages its own context; skipping packet takeover"
            );
            ContextManagerMode::Shadow
        } else {
            mode
        };

        let context_limit = provider
            .get_context_limit(model_config)
            .await
            .unwrap_or_else(|_| model_config.context_limit());
        let reserved_response_tokens = model_config
            .max_tokens
            .filter(|tokens| *tokens > 0)
            .map(|tokens| tokens as usize)
            .unwrap_or(crate::context_mgmt::budget::DEFAULT_RESERVED_RESPONSE_TOKENS);

        // This is the memory retrieval point: FileMemorySource recalls from
        // the local memories.jsonl (GOSLING_MEMORY_FILE to override); with no
        // file present it recalls nothing. Swap the source here to back the
        // RetrievedMemory slot with something richer.
        let memory_query = MemoryQuery {
            session_id,
            messages: conversation.messages(),
            reserved_tokens: crate::context_mgmt::ContextBudgetPolicy::new(
                context_limit,
                reserved_response_tokens,
            )
            .retrieved_memory_reserved_tokens(),
        };
        let retrieved_memory = FileMemorySource::from_config().retrieve(&memory_query);

        let request = ContextBuildRequest {
            system_prompt: base_system_prompt.to_string(),
            project_instructions: project_addendum.map(|s| s.to_string()),
            conversation_messages: conversation.messages().clone(),
            context_limit,
            reserved_response_tokens,
            retrieved_memory,
        };

        match ContextManager::build(request).await {
            Ok(packet) => {
                crate::context_mgmt::telemetry::log_context_packet(effective_mode, &packet);
                self.maybe_dispatch_summarizer(session_id, &packet, summarizer_target);
                resolve_provider_input(
                    effective_mode,
                    &packet,
                    merged_system_prompt,
                    conversation.messages(),
                )
            }
            Err(e) => {
                warn!("Context Manager failed to build context packet, falling back to existing behavior: {e}");
                fallback()
            }
        }
    }

    /// Fires the local-LLM summarizer worker (`GOSLING_SUMMARIZER`) over any
    /// blocks the packet just rendered with the naive truncation stub.
    /// Spawned rather than awaited so it never sits on the critical path to
    /// the provider call. `target` (chosen from the current provider) decides
    /// where the output lands: a raw API provider caches a better digest for
    /// the *next* turn's packet (see `summarize_group` in
    /// `context_mgmt::packet`) and appends facts to `memories.jsonl`; a
    /// self-managing backend takes no digest handoff and routes facts to its
    /// durable file (`CLAUDE.md` / `AGENTS.md`). In `shadow` mode it only
    /// logs; a no-op in `off` mode and whenever nothing needed summarizing.
    pub(super) fn maybe_dispatch_summarizer(
        &self,
        session_id: &str,
        packet: &crate::context_mgmt::ContextPacket,
        target: summarizer::SummarizerTarget,
    ) {
        let mode = summarizer::summarizer_mode();
        if mode == SummarizerMode::Off || packet.metadata.pending_summaries.is_empty() {
            return;
        }

        let session_id = session_id.to_string();
        let pending = packet.metadata.pending_summaries.clone();
        tokio::spawn(async move {
            summarizer::run_pending(mode, &session_id, pending, target).await;
        });
    }
}
