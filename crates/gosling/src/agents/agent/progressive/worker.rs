use super::*;
use gosling_providers::thinking::{split_think_blocks, ThinkingEffort};
use tokio::sync::Semaphore;

const QUICK_INSTRUCTIONS: &str = "Give a concise, useful preliminary answer now. State missing information and uncertainty. Do not promise future work, claim to have performed actions, reveal private reasoning, or request tools. No tools are available.";
static QUICK_SLOTS: Semaphore = Semaphore::const_new(4);

impl Coordinator {
    pub(super) async fn quick_answer(
        &self,
        agent: &Agent,
        snapshot: Snapshot,
    ) -> Result<(String, InferenceMetadata, bool)> {
        let _permit = QUICK_SLOTS.try_acquire()?;
        let settings = &self.settings;
        let route = agent
            .progressive_route(
                &self.session,
                &self.primary,
                settings.quick_provider.as_deref(),
                settings.quick_model.as_deref(),
            )
            .await?;
        let name = route.provider.get_name();
        let base = if settings.quick_model.is_none() {
            crate::model_config::get_fast_model(name, &route.model_config).await?
        } else {
            route.model_config
        };
        let (model, effort_supported) = settings::select_model(
            name,
            &base,
            settings.quick_model.as_deref(),
            settings.quick_effort,
            settings.quick_tokens,
        )
        .await?;
        let inference = InferenceMetadata {
            provider: name.to_string(),
            requested_model: model.model_name.clone(),
            resolved_model: None,
        };
        let prompt = format!("{}\n\n{QUICK_INSTRUCTIONS}", snapshot.system);
        let answer = self
            .tool_free(agent, route.provider, model, &prompt, &snapshot.messages)
            .await?;
        Ok((answer, inference, effort_supported))
    }

    pub(super) async fn review(
        &self,
        agent: &Agent,
        quick: &str,
        deep: &str,
    ) -> Result<Reconciliation> {
        if let Some(result) = comparison::compare(quick, deep) {
            return Ok(result);
        }
        let (model, _) = settings::select_model(
            self.deep.provider.get_name(),
            &self.deep.model_config,
            self.settings.reconciliation_model.as_deref(),
            ThinkingEffort::Low,
            1536,
        )
        .await?;
        let packet =
            serde_json::json!({"request":self.request,"preliminary":quick,"detailed":deep});
        let message = Message::user().with_text(packet.to_string());
        let answer = self
            .tool_free(
                agent,
                self.deep.provider.clone(),
                model,
                comparison::SYSTEM,
                &[message],
            )
            .await?;
        comparison::parse(&answer)
    }

    async fn tool_free(
        &self,
        agent: &Agent,
        provider: Arc<dyn Provider>,
        model: ModelConfig,
        system: &str,
        messages: &[Message],
    ) -> Result<String> {
        anyhow::ensure!(
            settings::host_managed(provider.as_ref()) && !model.toolshim,
            "A tool-free route is required"
        );
        self.budget
            .reserve(provider.get_name(), &model, system, messages, &[])
            .await?;
        let limit = usize::try_from(model.max_output_tokens())?;
        let mut response = Agent::stream_response_from_provider(
            provider.clone(),
            model,
            &self.session.id,
            system,
            messages,
            &[],
            &[],
            &crate::session::InteractionPolicy::Normal,
        )
        .await?;
        let mut text = String::new();
        while let Some(chunk) = response.next().await {
            let (message, usage) = chunk?;
            if let Some(usage) = usage {
                let cost = agent.estimate_usage_cost(&usage, provider.get_name());
                agent
                    .config
                    .session_manager
                    .record_auxiliary_usage(&self.session.id, usage.usage, cost)
                    .await?;
            }
            if let Some(message) = message {
                anyhow::ensure!(
                    message.role == rmcp::model::Role::Assistant
                        && message.metadata.terminal_error.is_none()
                        && message.metadata.turn_limit.is_none()
                        && !message.metadata.output_token_limit_reached
                        && !message.metadata.incomplete
                        && !message.is_tool_call(),
                    "Unexpected auxiliary response"
                );
                if !message.is_user_visible() {
                    continue;
                }
                for part in message
                    .content
                    .iter()
                    .filter_map(|part| part.filter_for_audience(rmcp::model::Role::User))
                {
                    let Some(part) = part.as_text() else { continue };
                    anyhow::ensure!(
                        text.len() + part.len() <= limit * 64,
                        "Oversized auxiliary answer"
                    );
                    text.push_str(part);
                }
            }
        }
        let (visible, _) = split_think_blocks(&text);
        let answer = visible.trim();
        let counter = crate::token_counter::shared_token_counter()
            .await
            .map_err(|e| anyhow!(e))?;
        anyhow::ensure!(
            !answer.is_empty() && counter.count_tokens(answer) <= limit,
            "Invalid auxiliary answer length"
        );
        Ok(answer.to_owned())
    }
}
