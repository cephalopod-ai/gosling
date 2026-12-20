use super::{
    apply_curated_model_contracts, strip_version_suffix, CanonicalModel, CanonicalModelRegistry,
    Pricing,
};
use anyhow::{ensure, Result};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Deserialize)]
struct ProviderModels {
    #[serde(default)]
    models: BTreeMap<String, Value>,
}

fn safe_text(value: &str) -> bool {
    !value.trim().is_empty()
        && value.len() <= 512
        && !value.chars().any(|c| c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{e0000}'..='\u{e007f}'))
}

fn parse_model(
    provider: &str,
    key: &str,
    mut value: Value,
    previous: Option<&CanonicalModel>,
) -> Option<CanonicalModel> {
    let fields = value.as_object_mut()?;
    // Only the catalog keys identify the model. Remote provider URLs, auth
    // environment names and protocol overrides are never part of discovery.
    fields.insert("id".into(), Value::String(format!("{provider}/{key}")));
    fields.remove("thinking_mode");
    let cost = fields.remove("cost");
    let has_tools = fields.contains_key("tool_call");
    let has_modalities = fields.contains_key("modalities");
    let mut model = serde_json::from_value::<CanonicalModel>(value).ok()?;
    if !safe_text(&model.name)
        || model
            .family
            .as_deref()
            .is_some_and(|family| !safe_text(family))
        || !(1..=i32::MAX as usize).contains(&model.limit.context)
    {
        return None;
    }
    if let Some(cost) = cost {
        model.cost = Pricing::from_models_dev(&cost);
    }
    if let Some(previous) = previous {
        // Catalog rows can omit individual capabilities and pricing. Keep the
        // bundled defaults for absent fields while honoring explicit false/zero.
        model.family = model.family.or_else(|| previous.family.clone());
        model.attachment = model.attachment.or(previous.attachment);
        model.reasoning = model.reasoning.or(previous.reasoning);
        model.temperature = model.temperature.or(previous.temperature);
        model.thinking_mode = previous.thinking_mode;
        model.limit.output = model.limit.output.or(previous.limit.output);
        if !has_tools {
            model.tool_call = previous.tool_call;
        }
        if !has_modalities {
            model.modalities = previous.modalities.clone();
        }
        if model.cost.input.is_none() || model.cost.output.is_none() {
            model.cost = previous.cost.clone();
        }
    }
    model.limit.output = model
        .limit
        .output
        .filter(|limit| (1..=model.limit.context).contains(limit));
    Some(model)
}

impl CanonicalModelRegistry {
    pub const MAX_MODELS_DEV_BYTES: usize = 16 * 1024 * 1024;

    /// Enrich the offline snapshot without admitting remote provider definitions.
    pub fn from_models_dev(bytes: &[u8]) -> Result<Self> {
        ensure!(
            bytes.len() <= Self::MAX_MODELS_DEV_BYTES,
            "Model catalog exceeds 16 MiB"
        );
        let providers: BTreeMap<String, ProviderModels> = serde_json::from_slice(bytes)?;
        ensure!(providers.len() <= 1024, "Too many model providers");
        let mut registry = Self::bundled()?.clone();
        let mut accepted = 0;
        for (provider, data) in providers {
            if !safe_text(&provider) || provider.contains('/') {
                continue;
            }
            let provider = match provider.as_str() {
                "llama" => "meta-llama",
                "xai" => "x-ai",
                "mistral" => "mistralai",
                id => id,
            };
            // Prefer a short unversioned name, then the most current variant,
            // matching the maintainer's build_canonical_models tool.
            let mut variants: BTreeMap<String, (String, CanonicalModel)> = BTreeMap::new();
            for (id, value) in data.models {
                if !safe_text(&id) {
                    continue;
                }
                let key = strip_version_suffix(&id);
                let Some(model) = parse_model(provider, &key, value, registry.get(provider, &key))
                else {
                    continue;
                };
                accepted += 1;
                ensure!(accepted <= 50_000, "Too many catalog models");
                if let Some((previous, existing)) = variants.get(&key) {
                    if previous.len() < id.len()
                        || (previous.len() == id.len()
                            && (&existing.last_updated, &existing.release_date)
                                >= (&model.last_updated, &model.release_date))
                    {
                        continue;
                    }
                }
                variants.insert(key, (id, model));
            }
            for (key, (_, model)) in variants {
                registry.register(provider, &key, model);
            }
        }
        ensure!(accepted > 0, "No usable models in catalog");
        apply_curated_model_contracts(&mut registry);
        Ok(registry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::canonical::Modality;
    use serde_json::json;

    #[test]
    fn metadata_overlay_keeps_curated_limits_and_excludes_invalid_models() {
        let bytes = serde_json::to_vec(&json!({
            "openai": {
                "api": "https://invalid.example", "env": ["FORBIDDEN"],
                "models": {
                    "new-vision": {
                        "name":"New Vision", "id":"other/provider", "tool_call":true, "reasoning":true,
                        "modalities":{"input":["text","image"],"output":["text"]},
                        "limit":{"context":65536,"output":1024},
                        "cost":{"input":2.5,"output":12,"cache_read":0.2}
                    },
                    "invalid": {"name":"Invalid", "limit":{"context":0}},
                    "invalid-large": {"name":"Invalid", "limit":{"context":99999999999999u64}}
                }
            },
            "anthropic":{"models":{"claude-opus-4.6":{"name":"Opus", "limit":{"context":100}}}}
        })).unwrap();
        let catalog = CanonicalModelRegistry::from_models_dev(&bytes).unwrap();
        let model = catalog.get("openai", "new-vision").unwrap();
        assert_eq!(model.id, "openai/new-vision");
        assert!(model.modalities.input.contains(&Modality::Image));
        assert!(model.tool_call && model.reasoning == Some(true));
        assert_eq!(model.limit.context, 65536);
        assert_eq!(model.limit.output, Some(1024));
        assert_eq!(model.cost.input, Some(2.5));
        assert!(catalog.get("openai", "invalid").is_none());
        assert!(catalog.get("openai", "invalid-large").is_none());
        assert!(catalog.get("openai", "gpt-4o").is_some());
        assert_eq!(
            catalog
                .get("anthropic", "claude-opus-4.6")
                .unwrap()
                .limit
                .context,
            1_000_000
        );
    }

    #[test]
    fn partial_updates_keep_bundled_capabilities_and_explicit_false_values() {
        let bytes = serde_json::to_vec(&json!({"openai":{"models":{"gpt-4o":{
            "name":"GPT-4o", "limit":{"context":65432}, "reasoning":false,
            "thinking_mode":"adaptive"
        }}}}))
        .unwrap();
        let catalog = CanonicalModelRegistry::from_models_dev(&bytes).unwrap();
        let original = CanonicalModelRegistry::bundled()
            .unwrap()
            .get("openai", "gpt-4o")
            .unwrap();
        let model = catalog.get("openai", "gpt-4o").unwrap();
        assert_eq!(model.limit.context, 65432);
        assert_eq!(model.limit.output, original.limit.output);
        assert_eq!(model.reasoning, Some(false));
        assert_eq!(model.thinking_mode, original.thinking_mode);
        assert!(model.tool_call && model.modalities.input.contains(&Modality::Image));
        assert_eq!(model.cost.input, original.cost.input);
    }

    #[test]
    fn corrupted_or_empty_metadata_is_not_a_refresh() {
        for bytes in [
            b"invalid".as_slice(),
            b"{}",
            b"[]",
            br#"{"unknown":{"models":{}}}"#,
        ] {
            assert!(CanonicalModelRegistry::from_models_dev(bytes).is_err());
        }
    }
}
