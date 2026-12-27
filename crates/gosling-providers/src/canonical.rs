pub mod catalog;
mod model;
mod models_dev;
mod name_builder;
mod overrides;
mod registry;
mod runtime;

pub use model::{
    CanonicalModel, ContextPricingTier, Limit, Modalities, Modality, Pricing, ThinkingMode,
};
pub use name_builder::{
    canonical_name, map_provider_name, map_to_canonical_model, strip_version_suffix,
};
pub use overrides::{
    apply_curated_model_contracts, claude_binds_thinking_to_prefix, claude_generation,
    claude_thinking_mode, claude_thinks_by_default,
};
pub use registry::CanonicalModelRegistry;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ModelMapping {
    pub provider_model: String,
    pub canonical_model: String,
}

impl ModelMapping {
    pub fn new(provider_model: impl Into<String>, canonical_model: impl Into<String>) -> Self {
        Self {
            provider_model: provider_model.into(),
            canonical_model: canonical_model.into(),
        }
    }
}

/// Providers that run models locally — their cost is always zero regardless
/// of what the canonical registry says for the underlying model architecture.
fn is_local_provider(provider: &str) -> bool {
    matches!(provider, "ollama")
}

pub fn maybe_get_canonical_model(provider: &str, model: &str) -> Option<CanonicalModel> {
    let registry = CanonicalModelRegistry::current().ok()?;

    let canonical_id = map_to_canonical_model(provider, model, &registry)?;
    let mut canonical = if let Some((canon_provider, canon_model)) = canonical_id.split_once('/') {
        registry.get(canon_provider, canon_model).cloned()?
    } else {
        return None;
    };

    // Local providers run models on the user's own hardware — zero out cloud
    // pricing so every consumer (CLI, server, etc.) sees the correct cost.
    if is_local_provider(provider) {
        canonical.cost = Pricing::default();
    }

    Some(canonical)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_retired_by_their_vendor_still_resolve_on_other_hosts() {
        for (provider, model, context) in [
            (
                "aws_bedrock",
                "us.anthropic.claude-sonnet-4-5-20250929-v1:0",
                200_000,
            ),
            ("databricks", "databricks-claude-sonnet-4-5", 200_000),
            ("litellm", "gpt-5", 400_000),
        ] {
            let canonical = maybe_get_canonical_model(provider, model)
                .unwrap_or_else(|| panic!("{provider}/{model} should resolve"));
            assert_eq!(canonical.limit.context, context, "{provider}/{model}");
        }

        let registry = CanonicalModelRegistry::bundled().unwrap();
        assert!(registry
            .get_active("anthropic", "claude-sonnet-4.5")
            .is_none());
        assert!(registry
            .get_active("anthropic", "claude-opus-5.6")
            .is_some());
    }

    #[test]
    fn ollama_models_have_zero_cost() {
        // "mistral-nemo" resolves to mistralai/mistral-nemo which has non-zero cloud pricing.
        // When accessed via ollama, cost must be zeroed out.
        let canonical = maybe_get_canonical_model("ollama", "mistral-nemo")
            .expect("mistral-nemo should resolve via ollama");
        assert_eq!(canonical.cost.input, None);
        assert_eq!(canonical.cost.output, None);
        assert!(
            canonical.limit.context > 0,
            "context limit should be preserved"
        );
    }

    #[test]
    fn cloud_provider_retains_cost() {
        let canonical = maybe_get_canonical_model("anthropic", "claude-3-5-sonnet-20241022")
            .expect("claude-3.5-sonnet should resolve");
        assert!(canonical.cost.input.is_some());
        assert!(canonical.cost.output.is_some());
    }
}
