use std::sync::LazyLock;

use regex::Regex;

use super::{
    CanonicalModel, CanonicalModelRegistry, Limit, Modalities, Modality, Pricing, ThinkingMode,
};

struct AnthropicContract {
    model: &'static str,
    context: usize,
    output: usize,
}

const ANTHROPIC_CONTRACTS: &[AnthropicContract] = &[
    AnthropicContract {
        model: "claude-fable-5",
        context: 1_000_000,
        output: 128_000,
    },
    AnthropicContract {
        model: "claude-fable-5.1",
        context: 1_000_000,
        output: 128_000,
    },
    AnthropicContract {
        model: "claude-fable-5.2",
        context: 1_000_000,
        output: 128_000,
    },
    AnthropicContract {
        model: "claude-haiku-4.5",
        context: 200_000,
        output: 64_000,
    },
    AnthropicContract {
        model: "claude-haiku-5.5",
        context: 1_000_000,
        output: 128_000,
    },
    AnthropicContract {
        model: "claude-opus-4.1",
        context: 200_000,
        output: 32_000,
    },
    AnthropicContract {
        model: "claude-opus-4.5",
        context: 200_000,
        output: 64_000,
    },
    AnthropicContract {
        model: "claude-opus-4.6",
        context: 1_000_000,
        output: 128_000,
    },
    AnthropicContract {
        model: "claude-opus-4.7",
        context: 1_000_000,
        output: 128_000,
    },
    AnthropicContract {
        model: "claude-opus-4.8",
        context: 1_000_000,
        output: 128_000,
    },
    AnthropicContract {
        model: "claude-opus-5",
        context: 1_000_000,
        output: 128_000,
    },
    AnthropicContract {
        model: "claude-opus-5.5",
        context: 1_000_000,
        output: 128_000,
    },
    AnthropicContract {
        model: "claude-opus-5.6",
        context: 1_000_000,
        output: 128_000,
    },
    AnthropicContract {
        model: "claude-sonnet-4.5",
        context: 200_000,
        output: 64_000,
    },
    AnthropicContract {
        model: "claude-sonnet-4.6",
        context: 1_000_000,
        output: 128_000,
    },
    AnthropicContract {
        model: "claude-sonnet-5",
        context: 1_000_000,
        output: 128_000,
    },
    AnthropicContract {
        model: "claude-sonnet-5.5",
        context: 1_000_000,
        output: 128_000,
    },
    AnthropicContract {
        model: "claude-sonnet-5.6",
        context: 1_000_000,
        output: 128_000,
    },
];

static CLAUDE_GENERATION_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"claude-(opus|sonnet|haiku|fable|mythos)-(\d{1,2})(?:[.-](\d{1,2}))?(?:\D|$)")
        .unwrap()
});

/// Tier and generation of a Claude model under any provider's spelling, e.g.
/// `("opus", (5, 6))` for `us.anthropic.claude-opus-5-6`. Pre-4 names, which
/// put the version before the tier, return `None`.
fn claude_tier_and_generation(model_name: &str) -> Option<(&str, (u32, u32))> {
    let captures = CLAUDE_GENERATION_RE.captures(model_name)?;
    let tier = captures.get(1)?.as_str();
    let major = captures.get(2)?.as_str().parse().ok()?;
    let minor = captures
        .get(3)
        .map_or(Some(0), |minor| minor.as_str().parse().ok())?;
    Some((tier, (major, minor)))
}

/// The `(major, minor)` version in a Claude model name, in any provider's spelling.
pub fn claude_generation(model_name: &str) -> Option<(u32, u32)> {
    claude_tier_and_generation(model_name).map(|(_, generation)| generation)
}

/// Derived from the generation rather than listed per model, because a model
/// missing from a list would be sent `budget_tokens`, which every Claude model
/// after 4.6 rejects. A newer generation defaults to `AlwaysOnAdaptive`, whose
/// request shape all of them accept.
/// <https://platform.claude.com/docs/en/build-with-claude/thinking/reference/configuration>
pub fn claude_thinking_mode(model_name: &str) -> Option<ThinkingMode> {
    let (tier, generation) = claude_tier_and_generation(model_name)?;
    match tier {
        "fable" | "mythos" => Some(ThinkingMode::AlwaysOnAdaptive),
        _ if generation < (4, 6) => None,
        _ if generation <= (5, 0) => Some(ThinkingMode::Adaptive),
        "haiku" if generation == (5, 5) => Some(ThinkingMode::Adaptive),
        _ => Some(ThinkingMode::AlwaysOnAdaptive),
    }
}

/// Models that think when the request has no `thinking` field, so turning
/// thinking off takes an explicit `disabled`.
pub fn claude_thinks_by_default(model_name: &str) -> bool {
    claude_tier_and_generation(model_name).is_some_and(|(_, generation)| generation >= (5, 0))
}

/// Models whose thinking blocks are only valid behind the exact system prompt,
/// tools and messages that produced them.
/// <https://platform.claude.com/docs/en/build-with-claude/preserved-thinking/prefix-checks>
pub fn claude_binds_thinking_to_prefix(model_name: &str) -> bool {
    claude_tier_and_generation(model_name).is_some_and(|(_, generation)| generation > (5, 0))
}

fn pending_openai_models() -> Vec<(&'static str, CanonicalModel)> {
    vec![
        (
            "gpt-6-astra",
            CanonicalModel {
                id: "openai/gpt-6-astra".to_string(),
                name: "GPT-6 Astra".to_string(),
                family: Some("gpt".to_string()),
                attachment: Some(true),
                reasoning: Some(true),
                thinking_mode: None,
                tool_call: true,
                temperature: Some(false),
                knowledge: Some("2026-04-30".to_string()),
                release_date: Some("2026-09-04".to_string()),
                last_updated: Some("2026-09-04".to_string()),
                modalities: Modalities {
                    input: vec![Modality::Text, Modality::Image],
                    output: vec![Modality::Text],
                },
                open_weights: Some(false),
                cost: Pricing {
                    input: Some(10.0),
                    output: Some(50.0),
                    cache_read: Some(1.0),
                    cache_write: Some(12.5),
                    tiers: vec![],
                },
                limit: Limit {
                    context: 1_050_000,
                    output: Some(128_000),
                },
            },
        ),
        (
            "gpt-6.1-sol",
            CanonicalModel {
                id: "openai/gpt-6.1-sol".to_string(),
                name: "GPT-6.1 Sol".to_string(),
                family: Some("gpt".to_string()),
                attachment: Some(true),
                reasoning: Some(true),
                thinking_mode: None,
                tool_call: true,
                temperature: Some(false),
                knowledge: Some("2026-04-30".to_string()),
                release_date: Some("2026-09-29".to_string()),
                last_updated: Some("2026-09-29".to_string()),
                modalities: Modalities {
                    input: vec![Modality::Text, Modality::Image],
                    output: vec![Modality::Text],
                },
                open_weights: Some(false),
                cost: Pricing {
                    input: Some(2.0),
                    output: Some(10.0),
                    cache_read: Some(0.1),
                    cache_write: Some(2.5),
                    tiers: vec![],
                },
                limit: Limit {
                    context: 1_050_000,
                    output: Some(128_000),
                },
            },
        ),
    ]
}

/// Models Anthropic ships that the upstream catalog snapshot may not carry yet.
/// Registered only when absent, so a refreshed snapshot always wins; the
/// contract loop below then applies the curated limits and thinking mode.
/// Without this a just-released model resolves to no canonical entry at all and
/// silently falls back to the generic context limit.
fn pending_anthropic_models() -> Vec<(&'static str, CanonicalModel)> {
    vec![(
        "claude-opus-5",
        frontier_opus("claude-opus-5", "Claude Opus 5", "2026-05-31", "2026-07-15"),
    )]
}

/// Models Mistral ships that the upstream catalog snapshot may not carry yet.
/// Registered only when absent, so a refreshed snapshot always wins. The
/// mistral-large-4 contract mirrors Mistral Large 3 (the bundled
/// `mistralai/mistral-large` entry); pricing and dates stay empty until the
/// snapshot publishes them.
fn pending_mistral_models() -> Vec<(&'static str, CanonicalModel)> {
    vec![(
        "mistral-large-4",
        CanonicalModel {
            id: "mistralai/mistral-large-4".to_string(),
            name: "Mistral Large 4".to_string(),
            family: Some("mistral-large".to_string()),
            attachment: Some(true),
            reasoning: Some(false),
            thinking_mode: None,
            tool_call: true,
            temperature: Some(true),
            knowledge: None,
            release_date: None,
            last_updated: None,
            modalities: Modalities {
                input: vec![Modality::Text, Modality::Image],
                output: vec![Modality::Text],
            },
            open_weights: Some(true),
            cost: Pricing::default(),
            limit: Limit {
                context: 262_144,
                output: Some(262_144),
            },
        },
    )]
}

/// Shape of a current-generation Opus entry: `temperature` is rejected by the
/// API for this tier (a non-default value earns a 400), and pricing follows the
/// 5/25 per-Mtok Opus rates that 4.6 through 4.8 already carry.
fn frontier_opus(id: &str, name: &str, knowledge: &str, release_date: &str) -> CanonicalModel {
    CanonicalModel {
        id: format!("anthropic/{id}"),
        name: name.to_string(),
        family: Some("claude-opus".to_string()),
        attachment: Some(true),
        reasoning: Some(true),
        thinking_mode: Some(ThinkingMode::Adaptive),
        tool_call: true,
        temperature: Some(false),
        knowledge: Some(knowledge.to_string()),
        release_date: Some(release_date.to_string()),
        last_updated: Some(release_date.to_string()),
        modalities: Modalities {
            input: vec![Modality::Text, Modality::Image, Modality::Pdf],
            output: vec![Modality::Text],
        },
        open_weights: Some(false),
        cost: Pricing {
            input: Some(5.0),
            output: Some(25.0),
            cache_read: Some(0.5),
            cache_write: Some(6.25),
            tiers: vec![],
        },
        limit: Limit {
            context: 1_000_000,
            output: Some(128_000),
        },
    }
}

pub fn apply_curated_model_contracts(registry: &mut CanonicalModelRegistry) {
    for (model_name, model) in pending_openai_models() {
        if registry.get("openai", model_name).is_none() {
            registry.register("openai", model_name, model);
        }
    }

    for (model_name, model) in pending_anthropic_models() {
        if registry.get("anthropic", model_name).is_none() {
            registry.register("anthropic", model_name, model);
        }
    }

    for (model_name, model) in pending_mistral_models() {
        if registry.get("mistralai", model_name).is_none() {
            registry.register("mistralai", model_name, model);
        }
    }

    for contract in ANTHROPIC_CONTRACTS {
        if let Some(model) = registry.get_mut("anthropic", contract.model) {
            model.reasoning = Some(true);
            model.limit = Limit {
                context: contract.context,
                output: Some(contract.output),
            };
        }
    }

    for model in registry.provider_models_mut("anthropic") {
        model.thinking_mode = claude_thinking_mode(&model.id);
        if model.thinking_mode.is_some() {
            model.reasoning = Some(true);
        }
    }

    for model in retired_anthropic_models() {
        let model_name = model
            .id
            .strip_prefix("anthropic/")
            .expect("retired Anthropic model id must use the Anthropic prefix")
            .to_string();
        registry.register_compatibility("anthropic", &model_name, model);
    }
}

fn retired_anthropic_models() -> Vec<CanonicalModel> {
    vec![
        retired_sonnet(
            "claude-3.5-sonnet",
            "Claude Sonnet 3.5 v2",
            false,
            "2024-04-30",
            "2024-10-22",
            8_192,
        ),
        retired_sonnet(
            "claude-3.7-sonnet",
            "Claude Sonnet 3.7",
            true,
            "2024-10-31",
            "2025-02-19",
            64_000,
        ),
        retired_sonnet(
            "claude-sonnet-4",
            "Claude Sonnet 4",
            true,
            "2025-03-31",
            "2025-05-22",
            64_000,
        ),
    ]
}

fn retired_sonnet(
    id: &str,
    name: &str,
    reasoning: bool,
    knowledge: &str,
    release_date: &str,
    output: usize,
) -> CanonicalModel {
    CanonicalModel {
        id: format!("anthropic/{id}"),
        name: name.to_string(),
        family: Some("claude-sonnet".to_string()),
        attachment: Some(true),
        reasoning: Some(reasoning),
        thinking_mode: None,
        tool_call: true,
        temperature: Some(true),
        knowledge: Some(knowledge.to_string()),
        release_date: Some(release_date.to_string()),
        last_updated: Some(release_date.to_string()),
        modalities: Modalities {
            input: vec![Modality::Text, Modality::Image, Modality::Pdf],
            output: vec![Modality::Text],
        },
        open_weights: Some(false),
        cost: Pricing {
            input: Some(3.0),
            output: Some(15.0),
            cache_read: Some(0.3),
            cache_write: Some(3.75),
            tiers: vec![],
        },
        limit: Limit {
            context: 200_000,
            output: Some(output),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn current_model(id: &str) -> CanonicalModel {
        CanonicalModel {
            id: format!("anthropic/{id}"),
            name: id.to_string(),
            family: None,
            attachment: None,
            reasoning: None,
            thinking_mode: None,
            tool_call: false,
            temperature: None,
            knowledge: None,
            release_date: None,
            last_updated: None,
            modalities: Modalities::default(),
            open_weights: None,
            cost: Pricing::default(),
            limit: Limit {
                context: 123,
                output: Some(456),
            },
        }
    }

    #[test]
    fn corrects_current_anthropic_contracts() {
        let mut registry = CanonicalModelRegistry::new();
        registry.register(
            "anthropic",
            "claude-sonnet-4.5",
            current_model("claude-sonnet-4.5"),
        );
        registry.register(
            "anthropic",
            "claude-sonnet-5",
            current_model("claude-sonnet-5"),
        );

        apply_curated_model_contracts(&mut registry);

        let sonnet_45 = registry.get("anthropic", "claude-sonnet-4.5").unwrap();
        assert_eq!(sonnet_45.limit.context, 200_000);
        assert_eq!(sonnet_45.limit.output, Some(64_000));
        assert_eq!(sonnet_45.thinking_mode, None);

        let sonnet_5 = registry.get("anthropic", "claude-sonnet-5").unwrap();
        assert_eq!(sonnet_5.limit.context, 1_000_000);
        assert_eq!(sonnet_5.limit.output, Some(128_000));
        assert_eq!(sonnet_5.thinking_mode, Some(ThinkingMode::Adaptive));
    }

    #[test]
    fn claude_contracts_follow_the_generation_under_any_spelling() {
        use ThinkingMode::{Adaptive, AlwaysOnAdaptive};
        for (name, mode, thinks_by_default, binds_to_prefix) in [
            ("claude-opus-5-6", Some(AlwaysOnAdaptive), true, true),
            (
                "anthropic/claude-opus-5.6",
                Some(AlwaysOnAdaptive),
                true,
                true,
            ),
            (
                "global.anthropic.claude-sonnet-5-6",
                Some(AlwaysOnAdaptive),
                true,
                true,
            ),
            (
                "databricks-claude-opus-5-5",
                Some(AlwaysOnAdaptive),
                true,
                true,
            ),
            ("claude-fable-5-2", Some(AlwaysOnAdaptive), true, true),
            ("claude-haiku-5-5", Some(Adaptive), true, true),
            ("claude-opus-9", Some(AlwaysOnAdaptive), true, true),
            ("claude-fable-5", Some(AlwaysOnAdaptive), true, false),
            ("claude-opus-5", Some(Adaptive), true, false),
            ("claude-sonnet-5", Some(Adaptive), true, false),
            ("claude-opus-4-8", Some(Adaptive), false, false),
            ("claude-sonnet-4-6", Some(Adaptive), false, false),
            ("claude-haiku-4-5-20251001", None, false, false),
            ("claude-opus-4-5@20251101", None, false, false),
            ("claude-sonnet-4-20250514", None, false, false),
            ("claude-3-7-sonnet-20250219", None, false, false),
            ("gpt-6.2-sol", None, false, false),
        ] {
            assert_eq!(claude_thinking_mode(name), mode, "{name}");
            assert_eq!(claude_thinks_by_default(name), thinks_by_default, "{name}");
            assert_eq!(
                claude_binds_thinking_to_prefix(name),
                binds_to_prefix,
                "{name}"
            );
        }
    }

    #[test]
    fn a_published_claude_model_without_a_contract_gets_a_thinking_mode() {
        let mut registry = CanonicalModelRegistry::new();
        registry.register(
            "anthropic",
            "claude-sonnet-6.1",
            current_model("claude-sonnet-6.1"),
        );
        apply_curated_model_contracts(&mut registry);

        let model = registry.get("anthropic", "claude-sonnet-6.1").unwrap();
        assert_eq!(model.thinking_mode, Some(ThinkingMode::AlwaysOnAdaptive));
        assert_eq!(model.reasoning, Some(true));
        assert_eq!(model.limit.context, 123);
    }

    #[test]
    fn registers_models_the_upstream_snapshot_has_not_published() {
        let mut registry = CanonicalModelRegistry::new();
        apply_curated_model_contracts(&mut registry);

        let astra = registry.get_active("openai", "gpt-6-astra").unwrap();
        assert_eq!(astra.limit.context, 1_050_000);
        assert_eq!(astra.limit.output, Some(128_000));
        assert_eq!(astra.cost.input, Some(10.0));
        assert_eq!(astra.cost.output, Some(50.0));
        assert_eq!(astra.reasoning, Some(true));

        let sol = registry.get_active("openai", "gpt-6.1-sol").unwrap();
        assert_eq!(sol.limit.context, 1_050_000);
        assert_eq!(sol.limit.output, Some(128_000));
        assert_eq!(sol.cost.input, Some(2.0));
        assert_eq!(sol.cost.output, Some(10.0));
        assert_eq!(sol.reasoning, Some(true));

        let opus_5 = registry.get_active("anthropic", "claude-opus-5").unwrap();
        assert_eq!(opus_5.limit.context, 1_000_000);
        assert_eq!(opus_5.limit.output, Some(128_000));
        assert_eq!(opus_5.thinking_mode, Some(ThinkingMode::Adaptive));
        // The API rejects a non-default temperature for this tier, and Opus
        // prices at 5/25 per Mtok — not the retired 15/75 of claude-opus-4.
        assert_eq!(opus_5.temperature, Some(false));
        assert_eq!(opus_5.cost.input, Some(5.0));
        assert_eq!(opus_5.cost.output, Some(25.0));
        assert_eq!(opus_5.cost.cache_read, Some(0.5));
        assert_eq!(opus_5.cost.cache_write, Some(6.25));
    }

    #[test]
    fn registers_pending_mistral_models_the_snapshot_has_not_published() {
        let mut registry = CanonicalModelRegistry::new();
        apply_curated_model_contracts(&mut registry);

        let large_4 = registry.get_active("mistralai", "mistral-large-4").unwrap();
        assert_eq!(large_4.name, "Mistral Large 4");
        assert_eq!(large_4.family.as_deref(), Some("mistral-large"));
        assert_eq!(large_4.limit.context, 262_144);
        assert_eq!(large_4.limit.output, Some(262_144));
        assert!(large_4.tool_call);
        assert_eq!(large_4.reasoning, Some(false));
    }

    #[test]
    fn a_published_snapshot_entry_wins_over_the_pending_mistral_stub() {
        let mut registry = CanonicalModelRegistry::new();
        let mut published = current_model("mistral-large-4");
        published.name = "Mistral Large 4 (from snapshot)".to_string();
        registry.register("mistralai", "mistral-large-4", published);

        apply_curated_model_contracts(&mut registry);

        let large_4 = registry.get_active("mistralai", "mistral-large-4").unwrap();
        assert_eq!(large_4.name, "Mistral Large 4 (from snapshot)");
    }

    /// The stub must not drift from the shipped entries of the same tier.
    #[test]
    fn pending_opus_matches_the_bundled_opus_4_8_contract() {
        let bundled = CanonicalModelRegistry::bundled().unwrap();
        let opus_4_8 = bundled.get("anthropic", "claude-opus-4.8").unwrap();
        let stub = frontier_opus("claude-opus-5", "Claude Opus 5", "2026-05-31", "2026-07-15");

        assert_eq!(stub.temperature, opus_4_8.temperature);
        assert_eq!(stub.cost.input, opus_4_8.cost.input);
        assert_eq!(stub.cost.output, opus_4_8.cost.output);
        assert_eq!(stub.cost.cache_read, opus_4_8.cost.cache_read);
        assert_eq!(stub.cost.cache_write, opus_4_8.cost.cache_write);
    }

    #[test]
    fn a_published_snapshot_entry_wins_over_the_pending_stub() {
        let mut registry = CanonicalModelRegistry::new();
        let mut published = current_model("claude-opus-5");
        published.name = "Claude Opus 5 (from snapshot)".to_string();
        registry.register("anthropic", "claude-opus-5", published);

        apply_curated_model_contracts(&mut registry);

        let opus_5 = registry.get_active("anthropic", "claude-opus-5").unwrap();
        assert_eq!(opus_5.name, "Claude Opus 5 (from snapshot)");
        // The contract loop still corrects limits on the snapshot entry.
        assert_eq!(opus_5.limit.context, 1_000_000);
    }

    #[test]
    fn retired_models_resolve_without_becoming_recommendations() {
        let mut registry = CanonicalModelRegistry::new();
        registry.register(
            "anthropic",
            "claude-3.5-sonnet",
            retired_sonnet(
                "claude-3.5-sonnet",
                "stale active entry",
                false,
                "2024-04-30",
                "2024-10-22",
                8_192,
            ),
        );
        apply_curated_model_contracts(&mut registry);

        assert!(registry.get("anthropic", "claude-3.5-sonnet").is_some());
        assert!(registry.get("anthropic", "claude-3.7-sonnet").is_some());
        assert!(registry.get("anthropic", "claude-sonnet-4").is_some());
        assert!(registry
            .get_active("anthropic", "claude-3.5-sonnet")
            .is_none());
        // Retiring a model removes it from the active set entirely; the only
        // active entries left are the pending frontier models registered above.
        let active: Vec<String> = registry
            .get_all_models_for_provider("anthropic")
            .into_iter()
            .map(|model| model.id)
            .collect();
        assert_eq!(active, vec!["anthropic/claude-opus-5".to_string()]);

        let file = tempfile::NamedTempFile::new().unwrap();
        registry.to_file(file.path()).unwrap();
        let serialized = std::fs::read_to_string(file.path()).unwrap();
        assert!(!serialized.contains("claude-3.5-sonnet"));
    }
}
