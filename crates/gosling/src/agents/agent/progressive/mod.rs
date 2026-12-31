//! One leased, tool-capable reply and two scoped, tool-free provider calls.
//! All futures are owned by the reply stream so dropping it also stops pending I/O.
mod budget;
mod comparison;
mod settings;
mod worker;

use super::*;
use crate::conversation::progressive::{
    AgentRole, ProgressiveEvent, Reconciliation, Segment, Status, Worker,
};
use budget::Budget;
use settings::Settings;
use tokio::sync::oneshot;
use tokio::time::timeout;

struct Snapshot {
    system: String,
    messages: Arc<Vec<Message>>,
}

struct Coordinator {
    settings: Settings,
    primary: ProviderFailoverConfig,
    deep: ProviderFailoverConfig,
    session: Session,
    request: String,
    budget: Budget,
    progress: Progress,
    effort_supported: bool,
    cancel: CancellationToken,
}

#[derive(Clone)]
struct Progress(Arc<std::sync::Mutex<ProgressiveEvent>>);

impl Progress {
    fn new(parent_turn_id: String) -> Self {
        Self(Arc::new(std::sync::Mutex::new(ProgressiveEvent {
            parent_turn_id,
            sequence: 0,
            role: AgentRole::Coordinator,
            segment: Segment::Progress,
            status: Status::Started,
            quick: Worker::Pending,
            deep: Worker::Pending,
            error: None,
            reconciliation: None,
            effort_unsupported: false,
            section_start: false,
        })))
    }

    fn event(&self, status: Status) -> Box<ProgressiveEvent> {
        let mut state = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if status == Status::Cancelled {
            *state = state.cancelled();
            return Box::new(state.clone());
        }
        state.status = status;
        state.sequence += 1;
        state.role = match status {
            Status::QuickRunning | Status::QuickComplete | Status::QuickFailed => AgentRole::Quick,
            Status::DeepRunning
            | Status::DeepStreaming
            | Status::DeepComplete
            | Status::DeepFailed => AgentRole::Deep,
            Status::Reconciling => AgentRole::Reviewer,
            _ => AgentRole::Coordinator,
        };
        match status {
            Status::QuickRunning => state.quick = Worker::Running,
            Status::QuickComplete => state.quick = Worker::Complete,
            Status::QuickFailed => state.quick = Worker::Failed,
            Status::DeepRunning => state.deep = Worker::Running,
            Status::DeepStreaming => state.deep = Worker::Streaming,
            Status::DeepComplete | Status::DeepFailed => {
                state.deep = if status == Status::DeepComplete {
                    Worker::Complete
                } else {
                    Worker::Failed
                };
                if state.quick == Worker::Running {
                    state.quick = Worker::Suppressed;
                }
            }
            _ => {}
        }
        let mut event = state.clone();
        event.segment = match status {
            Status::QuickComplete => Segment::QuickAnswer,
            Status::DeepStreaming => Segment::DetailedAnswer,
            _ => Segment::Progress,
        };
        Box::new(event)
    }

    fn message(&self, status: Status, text: &str, error: Option<&str>) -> Message {
        let mut event = self.event(status);
        event.error = error.map(str::to_owned);
        let mut message = Message::assistant().with_generated_id().user_only();
        if !text.is_empty() {
            message = message.with_text(text);
            if event.segment == Segment::Progress {
                event.segment = Segment::Notice;
            }
        }
        message.metadata.progressive = Some(event);
        message
    }
}

pub(super) struct DeepControl {
    snapshot: Option<oneshot::Sender<Snapshot>>,
    pub(super) answer: oneshot::Sender<String>,
    progress: Progress,
    budget: Budget,
    remaining: i32,
    request_limit: i32,
    reported: i32,
    section_started: bool,
    effort_supported: bool,
}

impl DeepControl {
    pub(super) async fn prepare_request(
        &mut self,
        provider: &str,
        model: &ModelConfig,
        system: &str,
        messages: Arc<Vec<Message>>,
        tools: &[Tool],
    ) -> Result<ModelConfig> {
        anyhow::ensure!(self.remaining > 0, "Detailed answer token budget exhausted");
        let mut request = model.clone();
        self.request_limit = self
            .remaining
            .min(model.max_tokens.unwrap_or(self.remaining));
        anyhow::ensure!(self.request_limit > 0, "Invalid model output allowance");
        request.max_tokens = Some(self.request_limit);
        self.budget
            .reserve(provider, &request, system, &messages, tools)
            .await?;
        if let Some(start) = self.snapshot.take() {
            let _ = start.send(Snapshot {
                system: system.to_owned(),
                messages,
            });
        }
        self.reported = 0;
        self.section_started = false;
        Ok(request)
    }

    /// Keep inline thought tags out of the transcript even when they straddle
    /// transport chunks. Provider-native signed blocks remain available for tools.
    pub(super) async fn guard_stream(
        &self,
        mut stream: crate::providers::base::MessageStream,
    ) -> Result<crate::providers::base::MessageStream> {
        use gosling_providers::thinking::ThinkFilter;
        let counter = crate::token_counter::shared_token_counter()
            .await
            .map_err(|e| anyhow!(e))?;
        let limit = usize::try_from(self.request_limit)?;
        Ok(Box::pin(async_stream::try_stream! {
            let mut filter = ThinkFilter::new();
            let mut text = String::new();
            let mut next_check = limit;
            while let Some(chunk) = stream.next().await {
                let (mut message, usage) = chunk?;
                if let Some(reply) = message.as_mut() {
                    if reply.metadata.terminal_error.is_some() {
                        if usage.is_some() {
                            yield (None, usage);
                        }
                        Err(ProviderError::ExecutionError("Detailed response interrupted.".into()))?;
                        return;
                    }
                    // Filter before merging deltas. A hidden first delta otherwise
                    // supplies the visibility and audience for the entire row.
                    let visible = reply.is_user_visible();
                    let had_content = !reply.content.is_empty();
                    reply.content.retain(|part| match part {
                        MessageContent::Text(text) => visible && text.audience().is_none_or(|a| a.contains(&rmcp::model::Role::User)),
                        MessageContent::Image(image) => visible && image.audience().is_none_or(|a| a.contains(&rmcp::model::Role::User)),
                        _ => true,
                    });
                    if had_content && reply.content.is_empty() && !reply.metadata.output_token_limit_reached && reply.metadata.turn_limit.is_none() {
                        yield (None, usage);
                        continue;
                    }
                    for content in &mut reply.content {
                        if let MessageContent::Text(part) = content {
                            part.text = filter.push(&part.text).content;
                            text.push_str(&part.text);
                        }
                    }
                    // Recount only when enough bytes arrived to exhaust the
                    // available tokens. Most deltas do not require tokenization.
                    if text.len() > next_check {
                        let used = counter.count_tokens(&text);
                        if used > limit {
                            yield (Some(Message::assistant().with_output_token_limit()), usage);
                            return;
                        }
                        next_check = text.len() + limit - used;
                    }
                }
                yield (message, usage);
            }
            let trailing = filter.finish().content;
            if !trailing.is_empty() {
                text.push_str(&trailing);
                let response = if counter.count_tokens(&text) <= limit {
                    Message::assistant().with_text(trailing)
                } else {
                    Message::assistant().with_output_token_limit()
                };
                yield (Some(response), None);
            }
        }))
    }

    pub(super) fn observe_usage(&mut self, tokens: Option<i32>) {
        self.reported = self
            .reported
            .saturating_add(tokens.unwrap_or_default().max(0));
    }

    pub(super) async fn finish_request(&mut self, text: &str) -> Result<()> {
        let counter = crate::token_counter::shared_token_counter()
            .await
            .map_err(|e| anyhow!(e))?;
        let visible = i32::try_from(counter.count_tokens(text))?;
        self.remaining = self.remaining.saturating_sub(self.reported.max(visible));
        Ok(())
    }

    pub(super) fn mark(&mut self, response: &mut Message, filtered: &mut Message) {
        if response.role != rmcp::model::Role::Assistant {
            return;
        }
        let mut event = self.progress.event(Status::DeepStreaming);
        if !self.section_started
            && filtered
                .content
                .iter()
                .any(|c| c.as_text().is_some_and(|s| !s.is_empty()))
        {
            event.section_start = true;
            self.section_started = true;
        }
        event.effort_unsupported = !self.effort_supported;
        response.metadata.progressive = Some(event.clone());
        filtered.metadata.progressive = Some(event);
        filtered.metadata.turn_limit = response.metadata.turn_limit;
        filtered.content.retain(|part| {
            !matches!(
                part,
                MessageContent::Thinking(_) | MessageContent::RedactedThinking(_)
            )
        });
    }
}

pub(super) struct Turn {
    coordinator: Coordinator,
    input: oneshot::Receiver<Snapshot>,
    answer: oneshot::Receiver<String>,
}

impl Turn {
    pub(super) async fn prepare(
        agent: &Agent,
        session: &Session,
        request: Option<&str>,
        provider: &Arc<dyn Provider>,
        model_config: &ModelConfig,
        cancel: &Option<CancellationToken>,
    ) -> Result<Option<(Self, DeepControl)>> {
        let Some(request) = request else {
            return Ok(None);
        };
        if !matches!(
            session.session_type,
            SessionType::User | SessionType::Acp | SessionType::Terminal
        ) || model_config.toolshim
            || !settings::host_managed(provider.as_ref())
        {
            return Ok(None);
        }
        let Some(settings) = Settings::load()? else {
            return Ok(None);
        };
        if !settings.eligible(request, provider.get_name()) {
            return Ok(None);
        }
        let parent = session
            .conversation
            .as_ref()
            .and_then(Conversation::last)
            .and_then(|m| m.id.clone())
            .context("Progressive request has no saved message ID")?;
        let primary = ProviderFailoverConfig::new(provider.clone(), model_config.clone());
        let mut deep = agent
            .progressive_route(
                session,
                &primary,
                settings.deep_provider.as_deref(),
                settings.deep_model.as_deref(),
            )
            .await?;
        let (model, effort_supported) = settings::select_model(
            deep.provider.get_name(),
            &deep.model_config,
            settings.deep_model.as_deref(),
            settings.deep_effort,
            settings.deep_tokens,
        )
        .await?;
        deep.model_config = model;
        let (start, input) = oneshot::channel();
        let (finish, answer) = oneshot::channel();
        let budget = Budget::new(settings.max_cost_usd);
        let progress = Progress::new(parent);
        let control = DeepControl {
            snapshot: Some(start),
            answer: finish,
            progress: progress.clone(),
            budget: budget.clone(),
            remaining: settings.deep_tokens,
            request_limit: settings.deep_tokens,
            reported: 0,
            section_started: false,
            effort_supported,
        };
        let coordinator = Coordinator {
            session: agent
                .config
                .session_manager
                .get_session_without_message_stats(&session.id)
                .await?,
            request: request.to_owned(),
            primary,
            deep,
            progress,
            settings,
            effort_supported,
            budget,
            cancel: cancel.clone().unwrap_or_default(),
        };
        Ok(Some((
            Self {
                coordinator,
                input,
                answer,
            },
            control,
        )))
    }

    pub(super) fn allows_failover(&self) -> bool {
        settings::allows_provider_change(&self.coordinator.session)
    }

    pub(super) fn route(&self) -> ProviderFailoverConfig {
        self.coordinator.deep.clone()
    }

    pub(super) fn run<'a>(
        self,
        agent: &'a Agent,
        mut deep: BoxStream<'a, Result<AgentEvent>>,
    ) -> BoxStream<'a, Result<AgentEvent>> {
        Box::pin(async_stream::try_stream! {
            let Self { coordinator: turn, input, answer } = self;
            let manager = &agent.config.session_manager;
            let id = &turn.session.id;
            let progress = &turn.progress;
            yield AgentEvent::Message(progress.message(Status::Started, "", None));
            // Reserve the quick row ahead of the first deep checkpoint. This also
            // keeps it outside the range rolled back by a deep stream retry.
            let slot = format!("msg_{}", Uuid::new_v4());
            let running = progress.message(Status::QuickRunning, "", None).with_id(&slot);
            manager.add_message(id, &running).await?;
            yield AgentEvent::Message(running);
            let mut started = progress.message(Status::DeepRunning, "", None);
            if let Some(event) = started.metadata.progressive.as_mut() {
                event.effort_unsupported = !turn.effort_supported;
            }
            yield AgentEvent::Message(started);
            let deadline = tokio::time::sleep(Duration::from_secs(turn.settings.deep_seconds));
            tokio::pin!(deadline);
            let mut quick = Box::pin(turn.run_quick(agent, input, &slot));
            let mut quick_done = false;
            let mut preliminary = None;
            let mut quick_row = None;
            let mut failed = None;
            let mut terminal = None;
            let mut cancelled = false;
            loop {
                let item = tokio::select! {
                    biased;
                    _ = turn.cancel.cancelled() => { cancelled = true; break; }
                    _ = &mut deadline => { failed = Some("Detailed answer timed out."); break; }
                    result = &mut quick, if !quick_done => {
                        quick_done = true;
                        Some(result.map(|(message, text)| {
                            preliminary = text;
                            quick_row = Some(message.clone());
                            AgentEvent::Message(message)
                        }))
                    }
                    item = deep.next() => item,
                };
                match item {
                        Some(Ok(AgentEvent::Message(message))) => {
                            if message.metadata.terminal_error.is_some() || message.metadata.turn_limit.is_some()
                                || message.metadata.output_token_limit_reached {
                                failed = Some("Detailed answer incomplete.");
                                terminal = Some(message);
                            } else if !message.content.is_empty() {
                                yield AgentEvent::Message(message);
                            }
                        }
                        Some(Ok(AgentEvent::HistoryReplaced(mut conversation))) => {
                            if let Some(row) = &quick_row {
                                manager.upsert_message(id, row).await?;
                                conversation.push(row.clone());
                            }
                            yield AgentEvent::HistoryReplaced(conversation);
                        }
                        Some(Ok(event)) => yield event,
                        Some(Err(error)) => {
                            failed = Some(if error.is::<budget::CostLimit>() {
                                "Detailed answer stopped. The cost limit was exceeded or model pricing is unavailable."
                            } else { "Detailed answer failed." });
                            break;
                        }
                        None => break,
                }
            }
            drop(quick);
            drop(deep);
            let detailed = answer.await.unwrap_or_default();
            let cancelled = cancelled || turn.cancel.is_cancelled();
            let mut ending = if cancelled {
                let notice = if preliminary.is_some() { "Response cancelled. The quick answer is unverified." } else { "Response cancelled." };
                progress.message(Status::Cancelled, notice, None)
            } else if failed.is_some() || detailed.trim().is_empty() {
                let reason = *failed.get_or_insert("No detailed answer was returned.");
                let mut failure = progress.message(Status::DeepFailed, "", Some(reason));
                if let Some(original) = terminal.as_mut() {
                    // ACP stops on terminal errors. Send the provider's explanation
                    // first and keep the stop signal on the final turn event.
                    if !original.content.iter().any(|part| matches!(part,
                        MessageContent::SystemNotification(note) if note.notification_type == SystemNotificationType::CreditsExhausted
                    )) {
                        failure.content = std::mem::take(&mut original.content);
                        if let Some(event) = &mut failure.metadata.progressive {
                            event.segment = Segment::Notice;
                        }
                    }
                }
                yield AgentEvent::Message(failure);
                let notice = if preliminary.is_some() {
                    format!("{reason} The quick answer is unverified.")
                } else { reason.to_owned() };
                progress.message(Status::PartialFailure, &notice, Some(reason))
            } else {
                let complete = progress.message(Status::DeepComplete, "", None);
                manager.add_message(id, &complete).await?;
                yield AgentEvent::Message(complete);
                if let Some(text) = preliminary.as_ref().filter(|_| turn.settings.reconcile) {
                    let comparing = progress.message(Status::Reconciling, "", None);
                    manager.add_message(id, &comparing).await?;
                    yield AgentEvent::Message(comparing);
                    tokio::select! {
                        biased;
                        _ = turn.cancel.cancelled() => progress.message(Status::Cancelled, "Comparison cancelled.", None),
                        result = timeout(Duration::from_secs(30), turn.review(agent, text, &detailed)) => {
                            match result {
                                Ok(Ok(report)) => {
                                    let mut message = progress.message(Status::Completed, &comparison::render(&report), None);
                                    if let Some(event) = &mut message.metadata.progressive {
                                        event.segment = Segment::Reconciliation;
                                        event.role = AgentRole::Reviewer;
                                        event.reconciliation = Some(report);
                                    }
                                    message
                                }
                                _ => progress.message(Status::PartialFailure, "Comparison unavailable. The detailed answer is unchanged.", Some("comparison_unavailable")),
                            }
                        }
                    }
                } else if quick_done && preliminary.is_none() {
                    progress.message(Status::PartialFailure, "", Some("quick_unavailable"))
                } else {
                    progress.message(Status::Completed, "", None)
                }
            };
            if let Some(reason) = failed.filter(|_| !cancelled) {
                if let Some(original) = &terminal {
                    ending.metadata.turn_limit = original.metadata.turn_limit;
                    ending.metadata.output_token_limit_reached = original.metadata.output_token_limit_reached;
                }
                if ending.metadata.turn_limit.is_none() {
                    ending = ending.with_terminal_error(reason);
                }
            }
            manager.add_message(id, &ending).await?;
            if let Some(original) = terminal.filter(|_| !cancelled) {
                // The failure checkpoint already stores the native notification.
                ending.content.extend(original.content);
                if original.metadata.terminal_error.is_some() {
                    ending.metadata.terminal_error = original.metadata.terminal_error;
                }
            }
            yield AgentEvent::Message(ending);
        })
    }
}

impl Coordinator {
    async fn run_quick(
        &self,
        agent: &Agent,
        input: oneshot::Receiver<Snapshot>,
        slot: &str,
    ) -> Result<(Message, Option<String>)> {
        let Ok(snapshot) = input.await else {
            // The deep loop exited during preparation, before either request.
            return std::future::pending().await;
        };
        let result = timeout(
            Duration::from_secs(self.settings.quick_seconds),
            self.quick_answer(agent, snapshot),
        )
        .await;
        let (message, answer, supported) = match result {
            Ok(Ok((answer, inference, supported))) => (
                self.progress
                    .message(Status::QuickComplete, &answer, None)
                    .with_inference(inference),
                Some(answer),
                supported,
            ),
            other => {
                let reason = if other.is_err() {
                    "Quick answer timed out."
                } else {
                    "Quick answer unavailable."
                };
                (
                    self.progress
                        .message(Status::QuickFailed, reason, Some(reason)),
                    None,
                    true,
                )
            }
        };
        let mut message = message.with_id(slot);
        if let Some(event) = message.metadata.progressive.as_mut() {
            event.effort_unsupported = !supported;
        }
        agent
            .config
            .session_manager
            .upsert_message(&self.session.id, &message)
            .await?;
        Ok((message, answer))
    }
}
