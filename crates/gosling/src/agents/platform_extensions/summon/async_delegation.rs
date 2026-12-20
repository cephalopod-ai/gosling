// Owns background delegation startup, progress counters, and task registration.
// Extracted from `summon.rs` in a behavior-preserving modularization.
// The `summon` compatibility facade exposes this behavior through MCP delegation only.

use super::delegate_config::{delegate_mode_notice, PreparedDelegate};
use super::*;

impl SummonClient {
    pub(super) async fn handle_async_delegate(
        &self,
        session_id: &str,
        params: DelegateParams,
    ) -> Result<(Vec<Content>, String), String> {
        let task_slot = Arc::new(self.try_reserve_background_task_slot()?);

        let session = self
            .context
            .session_manager
            .get_session(session_id, false)
            .await
            .map_err(|e| format!("Failed to get session: {}", e))?;

        let description = safe_truncate(&Self::get_task_description(&params), TASK_LABEL_BUDGET);

        let task_token = CancellationToken::new();
        let PreparedDelegate {
            slot,
            lease,
            spec,
            task_config,
            subagent_mode,
            agent_config,
            subagent_session,
        } = self
            .prepare_delegate(
                session_id,
                &params,
                &session,
                description.clone(),
                &task_token,
            )
            .await?;
        let authority_summary = delegate_authority_summary(&task_config.extensions);

        let task_id = subagent_session.id.clone();

        let turns = Arc::new(AtomicU32::new(0));
        let last_activity = Arc::new(AtomicU64::new(current_epoch_millis()));

        let turns_clone = Arc::clone(&turns);
        let last_activity_clone = Arc::clone(&last_activity);

        let on_message: OnMessageCallback = Arc::new(move |_msg| {
            turns_clone.fetch_add(1, Ordering::Relaxed);
            last_activity_clone.store(current_epoch_millis(), Ordering::Relaxed);
        });

        let task_token_clone = task_token.clone();

        let notification_buffer = Arc::new(Mutex::new(Vec::new()));

        let (notif_tx, notif_rx) = tokio::sync::mpsc::unbounded_channel::<ServerNotification>();
        Self::spawn_notification_bridge(
            notif_rx,
            Arc::clone(&self.notification_subscribers),
            Arc::clone(&notification_buffer),
        );

        let mut background_tasks = self.background_tasks.lock().await;
        let task_slot_guard = Arc::clone(&task_slot);
        let handle = tokio::spawn(Paths::bind_current_future(async move {
            // Keep admission occupied until cancellation actually drops the child future.
            let _task_slot = task_slot_guard;
            run_subagent_task(SubagentRunParams {
                slot,
                lease,
                config: agent_config,
                task: SubagentTask {
                    instructions: spec.instructions.clone(),
                    prompt: spec.prompt.clone(),
                },
                task_config,
                return_last_only: true,
                session_id: subagent_session.id,
                cancellation_token: Some(task_token_clone),
                on_message: Some(on_message),
                notification_tx: Some(notif_tx),
                parent_tool_request_id: None,
            })
            .await
        }));

        let task = BackgroundTask {
            parent_id: session_id.to_string(),
            id: task_id.clone(),
            description: description.clone(),
            started_at: Instant::now(),
            turns,
            last_activity,
            handle,
            cancellation_token: task_token,
            notification_buffer,
            _slot: task_slot,
        };

        background_tasks.insert(task_id.clone(), task);

        let content = vec![Content::text(format!(
            "Task {} started in background: \"{}\"\n\
             Resolved delegate authority: extensions = {}.{}\n\
             Continue with other work. When you need the result, use load(source: \"{}\").\n\n[resume_id: {task_id}]",
            task_id,
            description,
            authority_summary,
            delegate_mode_notice(subagent_mode),
            task_id
        ))];
        Ok((content, task_id))
    }
}
