use super::*;
use gosling_providers::conversation::token_usage::Usage;
use std::sync::Mutex as StdMutex;

#[derive(Debug, thiserror::Error)]
#[error("Progressive cost limit exceeded or pricing unavailable")]
pub(super) struct CostLimit;

/// Reserve the full output allowance before dispatch. Abandoned requests retain
/// their reservation because the remote provider may still charge for them.
#[derive(Clone)]
pub(super) struct Budget(Option<Arc<StdMutex<f64>>>);

impl Budget {
    pub(super) fn new(limit: Option<f64>) -> Self {
        Self(limit.map(|value| Arc::new(StdMutex::new(value))))
    }

    pub(super) async fn reserve(
        &self,
        provider: &str,
        model: &ModelConfig,
        system: &str,
        messages: &[Message],
        tools: &[Tool],
    ) -> Result<()> {
        let Some(remaining) = &self.0 else {
            return Ok(());
        };
        let counter = crate::token_counter::shared_token_counter()
            .await
            .map_err(|e| anyhow!(e))?;
        let input = counter.count_chat_tokens(system, messages, tools);
        let usage = Usage::new(Some(i32::try_from(input)?), model.max_tokens, None);
        let prices =
            crate::providers::canonical::maybe_get_canonical_model(provider, &model.model_name)
                .ok_or(CostLimit)?
                .cost;
        let estimate = prices.estimate_cost(&usage).ok_or(CostLimit)?;
        let mut funds = remaining
            .lock()
            .map_err(|_| anyhow!("Cost ledger unavailable"))?;
        anyhow::ensure!(estimate >= 0.0 && estimate <= *funds, CostLimit);
        *funds -= estimate;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn progressive_cost_reservations_share_the_same_ceiling() {
        let provider = "anthropic";
        let model = ModelConfig::new("claude-3-5-sonnet-20241022").with_max_tokens(Some(1000));
        let input = crate::token_counter::REPLY_PRIMER_TOKENS as i32;
        let cost =
            crate::providers::canonical::maybe_get_canonical_model(provider, &model.model_name)
                .unwrap()
                .cost
                .estimate_cost(&Usage::new(Some(input), model.max_tokens, None))
                .unwrap();
        assert!(cost > 0.0);
        let budget = Budget::new(Some(cost * 1.5));
        let quick = budget.clone();
        let (first, second) = tokio::join!(
            budget.reserve(provider, &model, "", &[], &[]),
            quick.reserve(provider, &model, "", &[], &[]),
        );
        assert_ne!(first.is_ok(), second.is_ok());
    }
}
