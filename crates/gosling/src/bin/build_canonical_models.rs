/// Build canonical models from the models.dev API. Pass `--do-check` to also
/// check provider mappings against configured providers.
use anyhow::{Context, Result};
use clap::Parser;
use gosling::providers::create_with_named_model;
use gosling_providers::canonical::{
    apply_curated_model_contracts, canonical_name, claude_thinking_mode, CanonicalModel,
    CanonicalModelRegistry, Limit, Modalities, Modality, ModelMapping, Pricing, ThinkingMode,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ProviderMetadata {
    pub id: String,
    pub display_name: String,
    pub npm: Option<String>,
    pub api: Option<String>,
    pub doc: Option<String>,
    pub env: Vec<String>,
    pub model_count: usize,
}

const MODELS_DEV_API_URL: &str = "https://models.dev/api.json";
const DEFAULT_CONTEXT_LIMIT: usize = 128_000;
const SEPARATOR: &str =
    "================================================================================";
const SUBSEPARATOR: &str =
    "--------------------------------------------------------------------------------";

fn is_compatible_provider(npm: &str) -> bool {
    npm.contains("openai") || npm.contains("anthropic") || npm.contains("ollama")
}

fn normalize_provider_name(provider: &str) -> &str {
    match provider {
        "llama" => "meta-llama",
        "xai" => "x-ai",
        "mistral" => "mistralai",
        _ => provider,
    }
}

#[derive(Parser, Debug)]
#[command(author, version, about, long_about = None)]
struct Args {
    /// Check provider mappings after rebuilding the snapshot
    #[arg(long)]
    do_check: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
struct ProviderModelPair {
    provider: String,
    model: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MappingEntry {
    provider: String,
    model: String,
    canonical: String,
    recommended: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct MappingReport {
    timestamp: String,
    unmapped_models: Vec<ProviderModelPair>,
    all_mappings: BTreeMap<String, Vec<ModelMapping>>,
    mapped_models: Vec<MappingEntry>,
    model_counts: BTreeMap<String, usize>,
    canonical_models_used: BTreeSet<String>,
    /// Providers that could not be queried; their entries are from an earlier run.
    #[serde(default)]
    unchecked_providers: BTreeSet<String>,
}

impl MappingReport {
    fn new() -> Self {
        Self {
            timestamp: chrono::Utc::now().to_rfc3339(),
            unmapped_models: Vec::new(),
            all_mappings: BTreeMap::new(),
            mapped_models: Vec::new(),
            model_counts: BTreeMap::new(),
            canonical_models_used: BTreeSet::new(),
            unchecked_providers: BTreeSet::new(),
        }
    }

    /// A failed query says nothing about the provider's models, so the last
    /// known results stand instead of becoming an empty baseline.
    fn keep_previous_results(&mut self, provider_name: &str, previous: Option<&MappingReport>) {
        self.unchecked_providers.insert(provider_name.to_string());
        let Some(previous) = previous else {
            return;
        };
        let unmapped = previous.unmapped_models.iter();
        self.unmapped_models
            .extend(unmapped.filter(|m| m.provider == provider_name).cloned());
        for entry in &previous.mapped_models {
            if entry.provider == provider_name {
                self.canonical_models_used.insert(entry.canonical.clone());
                self.mapped_models.push(entry.clone());
            }
        }
        if let Some(mappings) = previous.all_mappings.get(provider_name) {
            self.all_mappings
                .insert(provider_name.to_string(), mappings.clone());
        }
        if let Some(count) = previous.model_counts.get(provider_name) {
            self.model_counts.insert(provider_name.to_string(), *count);
        }
    }

    fn add_provider_results(
        &mut self,
        provider_name: &str,
        fetched_models: Vec<String>,
        mappings: Vec<ModelMapping>,
        recommended_models: Vec<String>,
    ) {
        let mapping_map: HashMap<&str, &str> = mappings
            .iter()
            .map(|m| (m.provider_model.as_str(), m.canonical_model.as_str()))
            .collect();

        let recommended_set: std::collections::HashSet<&str> =
            recommended_models.iter().map(|s| s.as_str()).collect();

        for model in &fetched_models {
            if !mapping_map.contains_key(model.as_str()) {
                self.unmapped_models.push(ProviderModelPair {
                    provider: provider_name.to_string(),
                    model: model.clone(),
                });
            }
        }

        for mapping in &mappings {
            self.canonical_models_used
                .insert(mapping.canonical_model.clone());
            self.mapped_models.push(MappingEntry {
                provider: provider_name.to_string(),
                model: mapping.provider_model.clone(),
                canonical: mapping.canonical_model.clone(),
                recommended: recommended_set.contains(mapping.provider_model.as_str()),
            });
        }

        self.all_mappings
            .insert(provider_name.to_string(), mappings);
        self.model_counts
            .insert(provider_name.to_string(), fetched_models.len());
    }

    fn print_summary(&self) {
        println!("\n{SEPARATOR}");
        println!("CANONICAL MODEL MAPPING REPORT");
        println!("{SEPARATOR}");
        println!("\nGenerated: {}\n", self.timestamp);

        if !self.unchecked_providers.is_empty() {
            let names: Vec<_> = self
                .unchecked_providers
                .iter()
                .map(String::as_str)
                .collect();
            println!("⚠ Partial report. Not checked: {}", names.join(", "));
            println!("  Any figures shown for these come from an earlier run.\n");
        }

        println!("Models Checked Per Provider:");
        println!("{SUBSEPARATOR}");
        let mut providers: Vec<_> = self.model_counts.iter().collect();
        providers.sort_by_key(|(name, _)| *name);
        for (provider, count) in providers {
            let mapped = self
                .all_mappings
                .get(provider)
                .map(|m| m.len())
                .unwrap_or(0);
            let unmapped = count - mapped;
            println!(
                "  {:<20} Total: {:>3}  Mapped: {:>3}  Unmapped: {:>3}",
                provider, count, mapped, unmapped
            );
        }

        println!("\n{SEPARATOR}");
        println!("UNMAPPED MODELS ({})", self.unmapped_models.len());
        println!("{SEPARATOR}");

        if self.unmapped_models.is_empty() {
            println!("✓ All models are mapped to canonical models!");
        } else {
            let mut unmapped_by_provider: HashMap<&str, Vec<&str>> = HashMap::new();
            for pair in &self.unmapped_models {
                unmapped_by_provider
                    .entry(pair.provider.as_str())
                    .or_default()
                    .push(pair.model.as_str());
            }

            let mut providers: Vec<_> = unmapped_by_provider.keys().collect();
            providers.sort();

            for provider in providers {
                println!("\n{}:", provider);
                let mut models = unmapped_by_provider[provider].to_vec();
                models.sort();
                for model in models {
                    println!("  - {}", model);
                }
            }
        }

        println!("\n{SEPARATOR}");
        println!(
            "CANONICAL MODELS REFERENCED ({})",
            self.canonical_models_used.len()
        );
        println!("{SEPARATOR}");
        if self.canonical_models_used.is_empty() {
            println!("  (none yet)");
        } else {
            let mut canonical: Vec<_> = self.canonical_models_used.iter().collect();
            canonical.sort();
            for model in canonical {
                println!("  - {}", model);
            }
        }

        println!("\n{SEPARATOR}");
    }

    fn compare_with_previous(&self, previous: &MappingReport) {
        println!("\n{SEPARATOR}");
        println!("CHANGES SINCE PREVIOUS RUN");
        println!("{SEPARATOR}");

        let prev_map: HashMap<(&str, &str), &str> = previous
            .mapped_models
            .iter()
            .map(|e| {
                (
                    (e.provider.as_str(), e.model.as_str()),
                    e.canonical.as_str(),
                )
            })
            .collect();

        let curr_map: HashMap<(&str, &str), &str> = self
            .mapped_models
            .iter()
            .map(|e| {
                (
                    (e.provider.as_str(), e.model.as_str()),
                    e.canonical.as_str(),
                )
            })
            .collect();

        let mut changed_mappings = Vec::new();
        let mut added_mappings = Vec::new();
        let mut removed_mappings = Vec::new();

        for (&key @ (provider, model), &canonical) in &curr_map {
            match prev_map.get(&key) {
                Some(&prev_canonical) if prev_canonical != canonical => {
                    changed_mappings.push((provider, model, prev_canonical, canonical));
                }
                None => {
                    added_mappings.push((provider, model, canonical));
                }
                _ => {}
            }
        }

        for (&key @ (provider, model), &canonical) in &prev_map {
            if !curr_map.contains_key(&key) {
                removed_mappings.push((provider, model, canonical));
            }
        }

        if changed_mappings.is_empty() && added_mappings.is_empty() && removed_mappings.is_empty() {
            println!("\nNo changes in model mappings.");
        } else {
            if !changed_mappings.is_empty() {
                println!("\n⚠ Changed Mappings ({}):", changed_mappings.len());
                println!("  (Models that now map to a different canonical model)");
                for (provider, model, old_canonical, new_canonical) in changed_mappings {
                    println!("  {} / {}", provider, model);
                    println!("    WAS: {}", old_canonical);
                    println!("    NOW: {}", new_canonical);
                }
            }

            if !added_mappings.is_empty() {
                println!("\n✓ Added Mappings ({}):", added_mappings.len());
                println!("  (Models that gained a canonical mapping)");
                for (provider, model, canonical) in added_mappings {
                    println!("  {} / {} -> {}", provider, model, canonical);
                }
            }

            if !removed_mappings.is_empty() {
                println!("\n✗ Removed Mappings ({}):", removed_mappings.len());
                println!("  (Models that lost their canonical mapping)");
                for (provider, model, canonical) in removed_mappings {
                    println!("  {} / {} (was: {})", provider, model, canonical);
                }
            }
        }

        println!("\n{SEPARATOR}");
    }

    fn save_to_file(&self, path: &PathBuf) -> Result<()> {
        let mut report = self.clone();

        report.unmapped_models.sort_by(|a, b| {
            a.provider
                .cmp(&b.provider)
                .then_with(|| a.model.cmp(&b.model))
        });

        report.mapped_models.sort_by(|a, b| {
            a.provider
                .cmp(&b.provider)
                .then_with(|| a.model.cmp(&b.model))
        });

        for mappings in report.all_mappings.values_mut() {
            mappings.sort_by(|a, b| a.provider_model.cmp(&b.provider_model));
        }

        let json = serde_json::to_string_pretty(&report).context("Failed to serialize report")?;
        std::fs::write(path, json).context("Failed to write report file")?;
        Ok(())
    }

    fn load_from_file(path: &PathBuf) -> Result<Self> {
        let content = std::fs::read_to_string(path).context("Failed to read report file")?;
        let report: MappingReport =
            serde_json::from_str(&content).context("Failed to parse report file")?;
        Ok(report)
    }
}

fn data_file_path(filename: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../gosling-providers/src/canonical/data")
        .join(filename)
}

async fn fetch_models_dev() -> Result<Value> {
    println!("Fetching models from models.dev API...");

    let client = reqwest::Client::new();
    let response = client
        .get(MODELS_DEV_API_URL)
        .header("User-Agent", "gosling/canonical-builder")
        .send()
        .await
        .context("Failed to fetch from models.dev API")?;

    response
        .json()
        .await
        .context("Failed to parse models.dev response")
}

fn get_string(value: &Value, field: &str) -> Option<String> {
    value.get(field).and_then(|v| v.as_str()).map(String::from)
}

fn get_thinking_mode(canonical_id: &str, value: &Value) -> Option<ThinkingMode> {
    value
        .get("thinking_mode")
        .and_then(|v| v.as_str())
        .and_then(|mode| serde_json::from_value(Value::String(mode.to_string())).ok())
        .or_else(|| inferred_thinking_mode(canonical_id))
}

fn inferred_thinking_mode(canonical_id: &str) -> Option<ThinkingMode> {
    canonical_id
        .strip_prefix("anthropic/")
        .and_then(claude_thinking_mode)
}

fn parse_modalities(model_data: &Value, field: &str) -> Vec<Modality> {
    model_data
        .get("modalities")
        .and_then(|m| m.get(field))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .filter_map(|s| {
                    serde_json::from_value(serde_json::Value::String(s.to_string())).ok()
                })
                .collect()
        })
        .unwrap_or_else(|| vec![Modality::Text])
}

fn process_model(
    model_id: &str,
    model_data: &Value,
    normalized_provider: &str,
) -> Result<(String, CanonicalModel)> {
    let name = model_data["name"]
        .as_str()
        .with_context(|| format!("Model {} missing name", model_id))?;

    let canonical_id = canonical_name(normalized_provider, model_id);

    let modalities = Modalities {
        input: parse_modalities(model_data, "input"),
        output: parse_modalities(model_data, "output"),
    };

    let cost = Pricing::from_models_dev(&model_data["cost"]);

    let limit = Limit {
        context: model_data
            .get("limit")
            .and_then(|l| l.get("context"))
            .and_then(|v| v.as_u64())
            .unwrap_or(DEFAULT_CONTEXT_LIMIT as u64) as usize,
        output: model_data
            .get("limit")
            .and_then(|l| l.get("output"))
            .and_then(|v| v.as_u64())
            .map(|v| v as usize),
    };

    let canonical_model = CanonicalModel {
        id: canonical_id.clone(),
        name: name.to_string(),
        family: get_string(model_data, "family"),
        attachment: model_data.get("attachment").and_then(|v| v.as_bool()),
        reasoning: model_data.get("reasoning").and_then(|v| v.as_bool()),
        thinking_mode: get_thinking_mode(&canonical_id, model_data),
        tool_call: model_data
            .get("tool_call")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        temperature: model_data.get("temperature").and_then(|v| v.as_bool()),
        knowledge: get_string(model_data, "knowledge"),
        release_date: get_string(model_data, "release_date"),
        last_updated: get_string(model_data, "last_updated"),
        modalities,
        open_weights: model_data.get("open_weights").and_then(|v| v.as_bool()),
        cost,
        limit,
    };

    let model_name = canonical_id
        .strip_prefix(&format!("{}/", normalized_provider))
        .unwrap_or(model_id)
        .to_string();

    Ok((model_name, canonical_model))
}

fn collect_provider_metadata(
    providers_obj: &serde_json::Map<String, Value>,
) -> Vec<ProviderMetadata> {
    let mut metadata_list = Vec::new();

    for (provider_id, provider_data) in providers_obj {
        let npm = match provider_data.get("npm").and_then(|v| v.as_str()) {
            Some(n) if !n.is_empty() => n,
            _ => continue,
        };

        if !is_compatible_provider(npm) {
            continue;
        }

        let api = provider_data
            .get("api")
            .and_then(|v| v.as_str())
            .map(String::from);

        if api.is_none() {
            continue;
        }

        let normalized_provider = normalize_provider_name(provider_id).to_string();
        let doc = provider_data
            .get("doc")
            .and_then(|v| v.as_str())
            .map(String::from);
        let env = provider_data
            .get("env")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str())
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        let display_name = provider_data
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or(provider_id)
            .to_string();
        let model_count = provider_data
            .get("models")
            .and_then(|v| v.as_object())
            .map(|models| models.len())
            .unwrap_or(0);

        metadata_list.push(ProviderMetadata {
            id: normalized_provider,
            display_name,
            npm: Some(npm.to_string()),
            api,
            doc,
            env,
            model_count,
        });

        println!("  Added {} ({}) - {} models", provider_id, npm, model_count);
    }

    metadata_list.sort_by(|a, b| a.id.cmp(&b.id));
    metadata_list
}

fn pick_winning_variant(variants: &[(String, CanonicalModel)]) -> usize {
    variants
        .iter()
        .enumerate()
        .min_by(|(_, (id_a, a)), (_, (id_b, b))| {
            id_a.len()
                .cmp(&id_b.len())
                .then_with(|| b.last_updated.cmp(&a.last_updated))
                .then_with(|| b.release_date.cmp(&a.release_date))
                .then_with(|| id_a.cmp(id_b))
        })
        .map(|(idx, _)| idx)
        .unwrap_or(0)
}
async fn build_canonical_models() -> Result<()> {
    let json = fetch_models_dev().await?;

    let providers_obj = json
        .as_object()
        .context("Expected object in models.dev response")?;

    let mut registry = CanonicalModelRegistry::new();
    let mut total_models = 0;

    for (provider_key, provider_data) in providers_obj {
        let models = match provider_data.get("models").and_then(|v| v.as_object()) {
            Some(m) => m,
            None => continue,
        };

        let normalized_provider = normalize_provider_name(provider_key);

        println!(
            "\nProcessing {} ({} models)...",
            normalized_provider,
            models.len()
        );

        let mut candidates: BTreeMap<String, Vec<(String, CanonicalModel)>> = BTreeMap::new();
        for (model_id, model_data) in models {
            let (model_name, canonical_model) =
                process_model(model_id, model_data, normalized_provider)?;
            candidates
                .entry(model_name)
                .or_default()
                .push((model_id.clone(), canonical_model));
        }

        for (canonical_key, mut variants) in candidates {
            let winner = if variants.len() == 1 {
                variants.pop().unwrap().1
            } else {
                let chosen_idx = pick_winning_variant(&variants);
                let chosen_id = variants[chosen_idx].0.clone();
                println!(
                    "  ⚠ {} variants collide on key '{}/{}': [{}] — keeping '{}'",
                    variants.len(),
                    normalized_provider,
                    canonical_key,
                    variants
                        .iter()
                        .map(|(id, _)| id.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                    chosen_id,
                );
                variants.swap_remove(chosen_idx).1
            };
            registry.register(normalized_provider, &canonical_key, winner);
            total_models += 1;
        }
    }

    apply_curated_model_contracts(&mut registry);

    let output_path = data_file_path("canonical_models.json");
    registry.to_file(&output_path)?;
    println!(
        "\n✓ Wrote {} models to {}",
        total_models,
        output_path.display()
    );

    println!("\n\nCollecting provider metadata from models.dev...");
    let provider_metadata_list = collect_provider_metadata(providers_obj);

    let provider_metadata_path = data_file_path("provider_metadata.json");
    let provider_metadata_json = serde_json::to_string_pretty(&provider_metadata_list)?;
    std::fs::write(&provider_metadata_path, provider_metadata_json)?;
    println!(
        "✓ Wrote {} providers metadata to {}",
        provider_metadata_list.len(),
        provider_metadata_path.display()
    );

    Ok(())
}

async fn check_provider(
    provider_name: &str,
    _model_for_init: &str,
) -> Result<Option<(Vec<String>, Vec<ModelMapping>, Vec<String>)>> {
    println!("Checking provider: {}", provider_name);

    let provider = match create_with_named_model(provider_name, Vec::new()).await {
        Ok(p) => p,
        Err(e) => {
            println!("  ⚠ Failed to create provider: {}", e);
            println!("  This is expected if credentials are not configured.");
            return Ok(None);
        }
    };

    let fetched_models = match provider.fetch_supported_models().await {
        Ok(models) => {
            println!("  ✓ Fetched {} models", models.len());
            models
        }
        Err(e) => {
            println!("  ⚠ Failed to fetch models: {}", e);
            println!("  This is expected if credentials are not configured.");
            return Ok(None);
        }
    };

    let recommended_models = match provider.fetch_recommended_models(false).await {
        Ok(models) => {
            println!("  ✓ Found {} recommended models", models.len());
            models
        }
        Err(e) => {
            println!("  ⚠ Failed to fetch recommended models: {}", e);
            return Ok(None);
        }
    };

    let mut mappings = Vec::new();
    for model in &fetched_models {
        match provider.map_to_canonical_model(model).await {
            Ok(Some(canonical)) => {
                mappings.push(ModelMapping::new(model.clone(), canonical));
            }
            Ok(None) => {
                // No mapping found for this model
            }
            Err(e) => {
                println!("  ⚠ Failed to map model '{}': {}", model, e);
            }
        }
    }
    println!("  ✓ Found {} mappings", mappings.len());

    Ok(Some((fetched_models, mappings, recommended_models)))
}

async fn check_canonical_mappings() -> Result<()> {
    println!("\n{SEPARATOR}");
    println!("Canonical Model Checker");
    println!("Checking model mappings for top providers...\n");

    let providers = vec![
        ("anthropic", "claude-3-5-sonnet-20241022"),
        ("openai", "gpt-4"),
        ("openrouter", "anthropic/claude-3.5-sonnet"),
        ("google", "gemini-1.5-pro-002"),
        ("databricks", "claude-3-5-sonnet-20241022"),
        ("tetrate", "claude-3-5-sonnet-computer-use"),
        ("xai", "grok-code-fast-1"),
        ("azure_openai", "gpt-4o"),
        ("aws_bedrock", "anthropic.claude-3-5-sonnet-20241022-v2:0"),
        ("venice", "llama-3.3-70b"),
        ("gcp_vertex_ai", "gemini-1.5-pro-002"),
    ];

    let output_path = data_file_path("canonical_mapping_report.json");
    let previous = if output_path.exists() {
        Some(MappingReport::load_from_file(&output_path)?)
    } else {
        None
    };
    let mut report = MappingReport::new();

    for (provider_name, default_model) in providers {
        match check_provider(provider_name, default_model).await? {
            Some((fetched, mappings, recommended)) => {
                report.add_provider_results(provider_name, fetched, mappings, recommended)
            }
            None => report.keep_previous_results(provider_name, previous.as_ref()),
        }
        println!();
    }

    report.print_summary();

    if let Some(previous) = &previous {
        report.compare_with_previous(previous);
    }

    report.save_to_file(&output_path)?;
    println!("\n✓ Report saved to: {}", output_path.display());

    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();

    build_canonical_models().await?;

    if args.do_check {
        check_canonical_mappings().await?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unreachable_provider_keeps_its_last_known_mappings() {
        let mapping = || ModelMapping::new("live-1".to_string(), "openai/one".to_string());
        let mut previous = MappingReport::new();
        for provider in ["openai", "google"] {
            previous.add_provider_results(
                provider,
                vec!["live-1".to_string(), "odd".to_string()],
                vec![mapping()],
                vec!["live-1".to_string()],
            );
        }

        let mut report = MappingReport::new();
        report.add_provider_results("openai", vec![], vec![], vec![]);
        report.keep_previous_results("google", Some(&previous));

        let providers = |entries: &[MappingEntry]| {
            entries
                .iter()
                .map(|entry| entry.provider.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(providers(&report.mapped_models), ["google"]);
        assert_eq!(report.unmapped_models.len(), 1);
        assert_eq!(report.model_counts["google"], 2);
        assert_eq!(report.model_counts["openai"], 0);
        assert!(report.unchecked_providers.contains("google"));
        assert!(!report.unchecked_providers.contains("openai"));
    }

    fn variant(id: &str, release: Option<&str>, updated: Option<&str>) -> (String, CanonicalModel) {
        (
            id.to_string(),
            CanonicalModel {
                id: format!("openai/{}", id),
                name: id.to_string(),
                family: None,
                attachment: None,
                reasoning: None,
                thinking_mode: None,
                tool_call: false,
                temperature: None,
                knowledge: None,
                release_date: release.map(String::from),
                last_updated: updated.map(String::from),
                modalities: Modalities::default(),
                open_weights: None,
                cost: Pricing::default(),
                limit: Limit::default(),
            },
        )
    }

    #[test]
    fn shortest_variant_wins() {
        let variants = vec![
            variant("gpt-4o-2024-08-06", Some("2024-08-06"), Some("2024-08-06")),
            variant("gpt-4o", Some("2024-05-13"), Some("2024-08-06")),
            variant("gpt-4o-2024-11-20", Some("2024-11-20"), Some("2024-11-20")),
            variant("gpt-4o-2024-05-13", Some("2024-05-13"), Some("2024-05-13")),
        ];
        let idx = pick_winning_variant(&variants);
        assert_eq!(variants[idx].0, "gpt-4o");

        let variants = vec![
            variant(
                "claude-haiku-4-5-20251001",
                Some("2025-10-16"),
                Some("2025-10-16"),
            ),
            variant("claude-haiku-4-5", Some("2025-10-16"), Some("2025-10-16")),
        ];
        let idx = pick_winning_variant(&variants);
        assert_eq!(variants[idx].0, "claude-haiku-4-5");
    }
}
