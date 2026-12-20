use serde::{Deserialize, Serialize};

use crate::conversation::token_usage::Usage;

/// Modality types for model input/output
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Modality {
    Text,
    Image,
    Audio,
    Video,
    Pdf,
}

fn deserialize_modalities<'de, D>(deserializer: D) -> Result<Vec<Modality>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let strings: Vec<String> = Vec::deserialize(deserializer)?;
    Ok(strings
        .into_iter()
        .filter_map(|s| serde_json::from_value(serde_json::Value::String(s)).ok())
        .collect())
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Modalities {
    /// Input modalities (e.g., [Text, Image, Pdf])
    #[serde(default, deserialize_with = "deserialize_modalities")]
    pub input: Vec<Modality>,

    /// Output modalities (e.g., [Text])
    #[serde(default, deserialize_with = "deserialize_modalities")]
    pub output: Vec<Modality>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextPricingTier {
    pub above_tokens: usize,
    pub input: f64,
    pub output: f64,
    pub cache_read: Option<f64>,
    pub cache_write: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Pricing {
    /// Cost in USD per million input tokens
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<f64>,

    /// Cost in USD per million output tokens
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<f64>,

    /// Cost per million cached read tokens
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<f64>,

    /// Cost per million cached write tokens
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<f64>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tiers: Vec<ContextPricingTier>,
}

impl Pricing {
    pub fn from_models_dev(cost: &serde_json::Value) -> Self {
        fn rate(value: &serde_json::Value) -> Option<f64> {
            value
                .as_f64()
                .filter(|v| v.is_finite() && (0.0..=1_000_000_000.0).contains(v))
        }
        fn tier(value: &serde_json::Value, above_tokens: usize) -> Option<ContextPricingTier> {
            Some(ContextPricingTier {
                above_tokens,
                input: rate(&value["input"])?,
                output: rate(&value["output"])?,
                cache_read: rate(&value["cache_read"]),
                cache_write: rate(&value["cache_write"]),
            })
        }
        let mut tiers: Vec<_> = cost["tiers"]
            .as_array()
            .into_iter()
            .flatten()
            .take(32)
            .filter_map(|value| {
                let threshold = &value["tier"];
                if threshold["type"] != "context" {
                    return None;
                }
                let size = threshold["size"].as_u64().filter(|size| *size > 0)?;
                tier(value, usize::try_from(size).ok()?)
            })
            .collect();
        if tiers.is_empty() {
            tiers.extend(tier(&cost["context_over_200k"], 200_000));
        }
        Self {
            input: rate(&cost["input"]),
            output: rate(&cost["output"]),
            cache_read: rate(&cost["cache_read"]),
            cache_write: rate(&cost["cache_write"]),
            tiers,
        }
    }

    pub fn estimate_cost(&self, usage: &Usage) -> Option<f64> {
        let input = usage.input_tokens.unwrap_or(0).max(0) as usize;
        let tier = self
            .tiers
            .iter()
            .filter(|tier| input > tier.above_tokens)
            .max_by_key(|tier| tier.above_tokens);
        let (input_price, output_price, read, write) = match tier {
            Some(tier) => (tier.input, tier.output, tier.cache_read, tier.cache_write),
            None => (self.input?, self.output?, self.cache_read, self.cache_write),
        };
        let cache_read_price = read.unwrap_or(input_price);
        let cache_write_price = write.unwrap_or(input_price);

        let input_tokens = usage.input_tokens.unwrap_or(0).max(0) as f64;
        let output_tokens = usage.output_tokens.unwrap_or(0).max(0) as f64;
        let cache_read_tokens = usage.cache_read_input_tokens.unwrap_or(0).max(0) as f64;
        let cache_write_tokens = usage.cache_write_input_tokens.unwrap_or(0).max(0) as f64;
        let uncached_input_tokens =
            (input_tokens - cache_read_tokens - cache_write_tokens).max(0.0);

        Some(
            (uncached_input_tokens * input_price
                + cache_read_tokens * cache_read_price
                + cache_write_tokens * cache_write_price
                + output_tokens * output_price)
                / 1_000_000.0,
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Limit {
    /// Maximum context window size in tokens
    pub context: usize,

    /// Maximum output/completion tokens
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThinkingMode {
    Enabled,
    Adaptive,
    AlwaysOnAdaptive,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CanonicalModel {
    /// Model identifier (e.g., "anthropic/claude-3-5-sonnet")
    pub id: String,

    /// Human-readable name (e.g., "Claude Sonnet 3.5 v2")
    pub name: String,

    /// Model family (e.g., "claude-sonnet", "gpt")
    #[serde(skip_serializing_if = "Option::is_none")]
    pub family: Option<String>,

    /// Whether the model supports attachments
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attachment: Option<bool>,

    /// Whether the model supports reasoning/thinking
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<bool>,

    /// Request shape to use when enabling thinking/reasoning.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking_mode: Option<ThinkingMode>,

    /// Whether the model supports tool calling
    #[serde(default)]
    pub tool_call: bool,

    /// Whether the model supports temperature parameter
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<bool>,

    /// Knowledge cutoff date (e.g., "2024-04-30")
    #[serde(skip_serializing_if = "Option::is_none")]
    pub knowledge: Option<String>,

    /// Release date (e.g., "2024-10-22")
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_date: Option<String>,

    /// Last updated date (e.g., "2024-10-22")
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_updated: Option<String>,

    /// Input and output modalities
    #[serde(default)]
    pub modalities: Modalities,

    /// Whether the model has open weights
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_weights: Option<bool>,

    /// Pricing information
    #[serde(default)]
    pub cost: Pricing,

    /// Token limits
    #[serde(default)]
    pub limit: Limit,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pricing(
        input: Option<f64>,
        output: Option<f64>,
        cache_read: Option<f64>,
        cache_write: Option<f64>,
    ) -> Pricing {
        Pricing {
            input,
            output,
            cache_read,
            cache_write,
            tiers: vec![],
        }
    }

    #[test]
    fn models_dev_uses_the_highest_applicable_context_tier() {
        let cost = Pricing::from_models_dev(&serde_json::json!({
            "input": 1, "output": 2, "tiers": [
                {"tier": {"type":"context", "size": 200000}, "input": 5, "output": 8, "cache_read": 1},
                {"tier": {"type":"context", "size": 100000}, "input": 3, "output": 4}
            ]
        }));
        assert_eq!(
            cost.estimate_cost(&Usage::new(Some(100_000), Some(0), None)),
            Some(0.1)
        );
        assert_eq!(
            cost.estimate_cost(&Usage::new(Some(200_000), Some(0), None)),
            Some(0.6)
        );
        let usage =
            Usage::new(Some(300_000), Some(1_000), None).with_cache_tokens(Some(100_000), None);
        assert_eq!(cost.estimate_cost(&usage), Some(1.108));
    }

    #[test]
    fn estimate_cost_prices_cache_tokens_at_cache_rates() {
        let pricing = pricing(Some(5.0), Some(25.0), Some(0.5), Some(6.25));
        let usage =
            Usage::new(Some(10_000), Some(1_000), None).with_cache_tokens(Some(8_000), Some(1_000));

        let cost = pricing.estimate_cost(&usage).unwrap();
        let expected =
            (1_000.0 * 5.0 + 8_000.0 * 0.5 + 1_000.0 * 6.25 + 1_000.0 * 25.0) / 1_000_000.0;
        assert!((cost - expected).abs() < f64::EPSILON);
    }

    #[test]
    fn estimate_cost_handles_missing_prices() {
        let usage =
            Usage::new(Some(1_000), Some(100), None).with_cache_tokens(Some(600), Some(200));

        // Unpriced cache tokens fall back to the input rate.
        let cost = pricing(Some(2.0), Some(10.0), None, None)
            .estimate_cost(&usage)
            .unwrap();
        assert_eq!(cost, (1_000.0 * 2.0 + 100.0 * 10.0) / 1_000_000.0);

        // Missing input or output pricing means no estimate at all.
        assert!(pricing(None, Some(10.0), None, None)
            .estimate_cost(&usage)
            .is_none());
        assert!(pricing(Some(2.0), None, None, None)
            .estimate_cost(&usage)
            .is_none());
    }

    #[test]
    fn estimate_cost_clamps_cache_tokens_exceeding_input() {
        let pricing = pricing(Some(5.0), Some(25.0), Some(0.5), Some(6.25));
        let usage = Usage::new(Some(100), Some(10), None).with_cache_tokens(Some(150), Some(50));

        let cost = pricing.estimate_cost(&usage).unwrap();
        let expected = (150.0 * 0.5 + 50.0 * 6.25 + 10.0 * 25.0) / 1_000_000.0;
        assert!((cost - expected).abs() < f64::EPSILON);
    }
}
