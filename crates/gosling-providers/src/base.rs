use async_trait::async_trait;
use futures::Stream;
use rmcp::model::Tool;
use serde::{Deserialize, Serialize};
use std::pin::Pin;
use utoipa::ToSchema;

use crate::{
    canonical::{map_to_canonical_model, CanonicalModelRegistry},
    conversation::{
        message::{Message, MessageContent},
        token_usage::{ProviderUsage, Usage},
    },
    errors::ProviderError,
    gosling_mode::GoslingMode,
    model::ModelConfig,
    permission::PermissionConfirmation,
    retry::RetryConfig,
};

/// Metadata about a provider's configuration requirements and capabilities
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ProviderMetadata {
    /// The unique identifier for this provider
    pub name: String,
    /// Display name for the provider in UIs
    pub display_name: String,
    /// Description of the provider's capabilities
    pub description: String,
    /// The default/recommended model for this provider
    pub default_model: String,
    /// A list of currently known models with their capabilities
    pub known_models: Vec<ModelInfo>,
    /// Link to the docs where models can be found
    pub model_doc_link: String,
    /// Required configuration keys
    pub config_keys: Vec<ConfigKey>,
    /// step-by-step instructions for set up providers eg: api key
    #[serde(default)]
    pub setup_steps: Vec<String>,
    /// Hint shown in the model picker when this provider manages its own model selection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_selection_hint: Option<String>,
    /// The name of a fast/cheap model to use for lightweight tasks (e.g. session naming,
    /// compaction). When set, fast-path callers prefer this model over the main model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast_model: Option<String>,
}

impl ProviderMetadata {
    pub fn new(
        name: &str,
        display_name: &str,
        description: &str,
        default_model: &str,
        model_names: Vec<&str>,
        model_doc_link: &str,
        config_keys: Vec<ConfigKey>,
    ) -> Self {
        Self {
            name: name.to_string(),
            display_name: display_name.to_string(),
            description: description.to_string(),
            default_model: default_model.to_string(),
            known_models: model_names
                .iter()
                .map(|&model_name| model_info_for_provider_model(name, model_name))
                .collect(),
            model_doc_link: model_doc_link.to_string(),
            config_keys,
            setup_steps: vec![],
            model_selection_hint: None,
            fast_model: None,
        }
    }

    pub fn with_models(
        name: &str,
        display_name: &str,
        description: &str,
        default_model: &str,
        models: Vec<ModelInfo>,
        model_doc_link: &str,
        config_keys: Vec<ConfigKey>,
    ) -> Self {
        Self {
            name: name.to_string(),
            display_name: display_name.to_string(),
            description: description.to_string(),
            default_model: default_model.to_string(),
            known_models: models,
            model_doc_link: model_doc_link.to_string(),
            config_keys,
            setup_steps: vec![],
            model_selection_hint: None,
            fast_model: None,
        }
    }

    pub fn empty() -> Self {
        Self {
            name: "".to_string(),
            display_name: "".to_string(),
            description: "".to_string(),
            default_model: "".to_string(),
            known_models: vec![],
            model_doc_link: "".to_string(),
            config_keys: vec![],
            setup_steps: vec![],
            model_selection_hint: None,
            fast_model: None,
        }
    }

    pub fn with_setup_steps(mut self, steps: Vec<&str>) -> Self {
        self.setup_steps = steps.into_iter().map(|s| s.to_string()).collect();
        self
    }

    pub fn with_model_selection_hint(mut self, hint: &str) -> Self {
        self.model_selection_hint = Some(hint.to_string());
        self
    }

    pub fn with_fast_model(mut self, fast_model: &str) -> Self {
        self.fast_model = Some(fast_model.to_string());
        self
    }
}

/// Configuration key metadata for provider setup
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ConfigKey {
    /// The name of the configuration key (e.g., "API_KEY")
    pub name: String,
    /// Whether this key is required for the provider to function
    pub required: bool,
    /// Whether this key should be stored securely (e.g., in keychain)
    pub secret: bool,
    /// Optional default value for the key
    pub default: Option<String>,
    /// Whether this key should be configured using an OAuth flow
    /// When true, the provider's configure_oauth() method will be called instead of prompting for manual input
    pub oauth_flow: bool,
    /// Whether this OAuth flow uses the device code grant (RFC 8628)
    /// When true, the user must enter a verification code in the browser
    #[serde(default)]
    pub device_code_flow: bool,
    /// Whether this key should be shown prominently during provider setup
    /// (onboarding, settings modal, CLI configure)
    #[serde(default)]
    pub primary: bool,
}

impl ConfigKey {
    /// Create a new ConfigKey
    pub fn new(
        name: &str,
        required: bool,
        secret: bool,
        default: Option<&str>,
        primary: bool,
    ) -> Self {
        Self {
            name: name.to_string(),
            required,
            secret,
            default: default.map(|s| s.to_string()),
            oauth_flow: false,
            device_code_flow: false,
            primary,
        }
    }

    /// Create a new ConfigKey that uses an OAuth flow for configuration
    ///
    /// This is used for providers that support OAuth authentication instead of manual API key entry.
    /// When oauth_flow is true, the configuration system will call the provider's configure_oauth() method.
    pub fn new_oauth(
        name: &str,
        required: bool,
        secret: bool,
        default: Option<&str>,
        primary: bool,
    ) -> Self {
        Self {
            name: name.to_string(),
            required,
            secret,
            default: default.map(|s| s.to_string()),
            oauth_flow: true,
            device_code_flow: false,
            primary,
        }
    }

    /// Create a new ConfigKey that uses OAuth device code flow (RFC 8628) for configuration
    ///
    /// Similar to new_oauth, but indicates the provider uses the device code grant where the user
    /// must enter a verification code in the browser.
    pub fn new_oauth_device_code(
        name: &str,
        required: bool,
        secret: bool,
        default: Option<&str>,
        primary: bool,
    ) -> Self {
        Self {
            name: name.to_string(),
            required,
            secret,
            default: default.map(|s| s.to_string()),
            oauth_flow: true,
            device_code_flow: true,
            primary,
        }
    }
}

/// Information about a model's capabilities
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq)]
pub struct ModelInfo {
    /// The name of the model
    pub name: String,
    /// The underlying model resolved from provider metadata, when the configured model is an alias or endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_model: Option<String>,
    /// The maximum context length this model supports, or 0 when unknown.
    pub context_limit: usize,
    /// Cost per token for input in USD (optional)
    pub input_token_cost: Option<f64>,
    /// Cost per token for output in USD (optional)
    pub output_token_cost: Option<f64>,
    /// Currency for the costs (default: "$")
    pub currency: Option<String>,
    /// Whether this model supports cache control
    pub supports_cache_control: Option<bool>,
    /// Whether this model supports reasoning/thinking controls
    #[serde(default)]
    pub reasoning: bool,
}

impl ModelInfo {
    /// Create a new ModelInfo with just name and context limit
    pub fn new(name: impl Into<String>, context_limit: usize) -> Self {
        Self {
            name: name.into(),
            resolved_model: None,
            context_limit,
            input_token_cost: None,
            output_token_cost: None,
            currency: None,
            supports_cache_control: None,
            reasoning: false,
        }
    }

    /// Create a new ModelInfo with cost information (per token)
    pub fn with_cost(
        name: impl Into<String>,
        context_limit: usize,
        input_cost: f64,
        output_cost: f64,
    ) -> Self {
        Self {
            name: name.into(),
            resolved_model: None,
            context_limit,
            input_token_cost: Some(input_cost),
            output_token_cost: Some(output_cost),
            currency: Some("$".to_string()),
            supports_cache_control: None,
            reasoning: false,
        }
    }
}

pub trait ProviderDescriptor {
    fn metadata() -> ProviderMetadata;
}

/// A message stream yields partial text content but complete tool calls, all within the Message object
/// So a message with text will contain potentially just a word of a longer response, but tool calls
/// messages will only be yielded once concatenated.
pub type MessageStream = Pin<
    Box<dyn Stream<Item = Result<(Option<Message>, Option<ProviderUsage>), ProviderError>> + Send>,
>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PermissionRouting {
    ActionRequired,
    Noop,
}

pub fn model_info_for_provider_model(provider_name: &str, model_name: &str) -> ModelInfo {
    let canonical = crate::canonical::maybe_get_canonical_model(provider_name, model_name);
    let input_token_cost = canonical
        .as_ref()
        .and_then(|model| model.cost.input)
        .map(|price| price / 1_000_000.0);
    let output_token_cost = canonical
        .as_ref()
        .and_then(|model| model.cost.output)
        .map(|price| price / 1_000_000.0);

    let reasoning = canonical
        .as_ref()
        .and_then(|model| model.reasoning)
        .unwrap_or_else(|| ModelConfig::new(model_name).is_reasoning_model());

    ModelInfo {
        name: model_name.to_string(),
        resolved_model: None,
        context_limit: ModelConfig::new(model_name)
            .with_canonical_limits(provider_name)
            .context_limit
            .unwrap_or(0),
        input_token_cost,
        output_token_cost,
        currency: (input_token_cost.is_some() || output_token_cost.is_some())
            .then(|| "$".to_string()),
        supports_cache_control: None,
        reasoning,
    }
}

pub fn heuristic_model_family(_provider_name: &str, model_name: &str) -> Option<String> {
    let model = model_name.to_ascii_lowercase();

    if is_non_text_model_name(&model) {
        return None;
    }

    if model.contains("claude") {
        for family in ["fable", "opus", "sonnet", "haiku"] {
            if model.contains(family) {
                return Some(format!("claude-{}", family));
            }
        }
        return Some("claude".to_string());
    }

    if contains_model_token(&model, "gpt-") || contains_model_token(&model, "chatgpt-") {
        if model.contains("-mini") || model.contains("-nano") {
            return Some("gpt-mini".to_string());
        }
        return Some("gpt".to_string());
    }

    if is_openai_o_series_model(&model) {
        return Some("gpt".to_string());
    }

    if contains_model_token(&model, "gemini-") {
        if model.contains("flash") {
            return Some("gemini-flash".to_string());
        }
        if model.contains("pro") {
            return Some("gemini-pro".to_string());
        }
        return Some("gemini".to_string());
    }

    if contains_model_token(&model, "gemma-") {
        return Some("gemma".to_string());
    }

    if contains_model_token(&model, "glm-") {
        return Some("glm".to_string());
    }

    if contains_model_token(&model, "muse-") {
        return Some("muse".to_string());
    }

    None
}

fn contains_model_token(model: &str, token: &str) -> bool {
    model.starts_with(token)
        || model.contains(&format!("/{token}"))
        || model.contains(&format!("-{token}"))
}

fn is_openai_o_series_model(model: &str) -> bool {
    let trimmed = model
        .rsplit(['/', ':'])
        .next()
        .unwrap_or(model)
        .trim_start_matches("openai-");
    let Some(rest) = trimmed.strip_prefix('o') else {
        return false;
    };
    rest.chars().next().is_some_and(|c| c.is_ascii_digit())
}

fn is_non_text_model_name(model: &str) -> bool {
    model.contains("embedding")
        || model.contains("moderation")
        || model.contains("whisper")
        || model.contains("transcribe")
        || model.contains("tts")
        || model.contains("realtime")
        || model.contains("image")
        || model.contains("dall-e")
        || model.contains("video")
}

fn is_likely_text_generation_model(provider_name: &str, model_name: &str) -> bool {
    let model = model_name.to_ascii_lowercase();

    if is_non_text_model_name(&model) {
        return false;
    }

    if heuristic_model_family(provider_name, model_name).is_some() {
        return true;
    }

    [
        "llama",
        "mistral",
        "mixtral",
        "codestral",
        "ministral",
        "pixtral",
        "devstral",
        "deepseek",
        "qwen",
        "grok",
        "command",
        "jamba",
    ]
    .iter()
    .any(|token| model.contains(token))
}

fn sort_recommended_candidates(mut models: Vec<(String, Option<String>, bool)>) -> Vec<String> {
    models.sort_by(|a, b| match (a.2, b.2) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => match (&a.1, &b.1) {
            (Some(date_a), Some(date_b)) => date_b.cmp(date_a),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => a.0.cmp(&b.0),
        },
    });

    models.into_iter().map(|(name, _, _)| name).collect()
}

struct RecommendedFilterResult {
    models: Vec<String>,
    excluded_compatibility: bool,
}

fn filter_recommended_models(
    provider_name: &str,
    all_models: &[String],
    toolshim: bool,
    registry: &CanonicalModelRegistry,
) -> RecommendedFilterResult {
    let mut excluded_compatibility = false;
    let models = all_models
        .iter()
        .filter_map(|model| {
            let canonical_id = map_to_canonical_model(provider_name, model, registry);

            let Some(canonical_id) = canonical_id else {
                return is_likely_text_generation_model(provider_name, model)
                    .then(|| (model.clone(), None, true));
            };

            let (provider, model_name) = canonical_id.split_once('/')?;
            let Some(canonical_model) = registry.get_active(provider, model_name) else {
                excluded_compatibility = true;
                return None;
            };

            // A local catalog entry carries limits only, so judge the model by
            // name, as if it were uncatalogued.
            if canonical_model.modalities.input.is_empty() {
                return is_likely_text_generation_model(provider_name, model)
                    .then(|| (model.clone(), None, true));
            }

            if !canonical_model
                .modalities
                .input
                .contains(&crate::canonical::Modality::Text)
            {
                return None;
            }

            if !canonical_model.tool_call && !toolshim {
                return None;
            }

            Some((model.clone(), canonical_model.release_date.clone(), false))
        })
        .collect();

    RecommendedFilterResult {
        models: sort_recommended_candidates(models),
        excluded_compatibility,
    }
}

/// Collect all chunks from a MessageStream into a single Message and ProviderUsage
pub async fn collect_stream(
    mut stream: MessageStream,
) -> Result<(Message, ProviderUsage), ProviderError> {
    use futures::StreamExt;

    let mut final_message: Option<Message> = None;
    let mut final_usage: Option<ProviderUsage> = None;

    while let Some(result) = stream.next().await {
        let (msg_opt, usage_opt) = result?;

        if let Some(msg) = msg_opt {
            final_message = Some(match final_message {
                Some(mut prev) => {
                    prev.metadata.output_token_limit_reached |=
                        msg.metadata.output_token_limit_reached;
                    for new_content in msg.content {
                        match (&mut prev.content.last_mut(), &new_content) {
                            // Coalesce consecutive text blocks
                            (
                                Some(MessageContent::Text(last_text)),
                                MessageContent::Text(new_text),
                            ) => {
                                last_text.text.push_str(&new_text.text);
                            }
                            _ => {
                                prev.content.push(new_content);
                            }
                        }
                    }
                    prev
                }
                None => msg,
            });
        }

        if let Some(usage) = usage_opt {
            final_usage = Some(usage);
        }
    }

    match final_message {
        // A message with no content at all (no text, thinking, or tool
        // calls) is the same anomaly as a stream that never yielded a
        // message — a 200 response that said and did nothing. Treat both
        // the same way rather than letting one silently pass as success:
        // callers of `complete()` already handle `ProviderError`, so this
        // reuses that existing path instead of going undetected.
        Some(msg) if msg.content.is_empty() && msg.metadata.output_token_limit_reached => Err(
            ProviderError::ExecutionError(
                "The model reached its output token limit before answering. Reduce reasoning effort or raise the output limit.".to_string(),
            ),
        ),
        Some(msg) if msg.content.is_empty() => Err(ProviderError::ExecutionError(
            "Stream yielded an empty message with no content".to_string(),
        )),
        Some(msg) => {
            let usage = final_usage
                .unwrap_or_else(|| ProviderUsage::new("unknown".to_string(), Usage::default()));
            Ok((msg, usage))
        }
        None => Err(ProviderError::ExecutionError(
            "Stream yielded no message".to_string(),
        )),
    }
}

pub fn stream_from_single_message(message: Message, usage: ProviderUsage) -> MessageStream {
    let stream = futures::stream::once(async move { Ok((Some(message), Some(usage))) });
    Box::pin(stream)
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextOwnership {
    #[default]
    Gosling,
    Provider,
    Hybrid,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilitySupport {
    #[default]
    Unsupported,
    Supported,
    Required,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NativeHandoffKind {
    Resume,
    HistoryImport,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeHandoffReceipt {
    pub provider_session_id: Option<String>,
    pub acknowledgement: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderCapabilities {
    pub context_ownership: ContextOwnership,
    pub native_resume: CapabilitySupport,
    pub history_import: CapabilitySupport,
    pub in_place_model_change: CapabilitySupport,
    pub session_fork: CapabilitySupport,
    pub bootstrap_handoff: CapabilitySupport,
    pub bootstrap_acknowledgement: CapabilitySupport,
}

impl ProviderCapabilities {
    pub const fn gosling_managed() -> Self {
        Self {
            context_ownership: ContextOwnership::Gosling,
            native_resume: CapabilitySupport::Unsupported,
            history_import: CapabilitySupport::Unsupported,
            in_place_model_change: CapabilitySupport::Supported,
            session_fork: CapabilitySupport::Supported,
            bootstrap_handoff: CapabilitySupport::Unsupported,
            bootstrap_acknowledgement: CapabilitySupport::Unsupported,
        }
    }

    pub const fn provider_managed() -> Self {
        Self {
            context_ownership: ContextOwnership::Provider,
            native_resume: CapabilitySupport::Unsupported,
            history_import: CapabilitySupport::Unsupported,
            in_place_model_change: CapabilitySupport::Unsupported,
            session_fork: CapabilitySupport::Unsupported,
            bootstrap_handoff: CapabilitySupport::Required,
            bootstrap_acknowledgement: CapabilitySupport::Required,
        }
    }

    pub const fn from_legacy_context_ownership(manages_own_context: bool) -> Self {
        if manages_own_context {
            Self::provider_managed()
        } else {
            Self::gosling_managed()
        }
    }
}

impl Default for ProviderCapabilities {
    fn default() -> Self {
        Self::gosling_managed()
    }
}

/// Await the stream's first item so a failure at stream start — e.g. an SSE
/// `error` event sent instead of any content — surfaces as an `Err` from this
/// call, where a `with_retry` wrapper can re-issue the whole request. On
/// success the item is reattached, so callers see an identical stream.
pub async fn await_stream_start(mut stream: MessageStream) -> Result<MessageStream, ProviderError> {
    use futures::StreamExt;
    match stream.next().await {
        Some(Err(error)) => Err(error),
        first => Ok(Box::pin(futures::stream::iter(first).chain(stream))),
    }
}

/// Durable-file convention for a self-managing backend (a provider whose
/// [`Provider::capabilities`] reports provider-owned context), keyed off its provider name:
/// Claude Code reads `CLAUDE.md`; other agent CLIs (Codex, Amp, Copilot,
/// Gemini, …) follow the cross-tool `AGENTS.md` convention. Extracted facts
/// are routed here — the seam that survives the backend's own compaction —
/// instead of into a prompt the backend would re-compact away.
pub fn durable_memory_file_for(provider_name: &str) -> &'static str {
    if provider_name.to_lowercase().contains("claude") {
        "CLAUDE.md"
    } else {
        "AGENTS.md"
    }
}

/// Base trait for AI providers (OpenAI, Anthropic, etc)
#[async_trait]
pub trait Provider: Send + Sync {
    /// Get the name of this provider instance
    fn get_name(&self) -> &str;

    /// Provider identity used for canonical model-catalog lookups.
    ///
    /// Defaults to [`get_name`](Self::get_name). Providers backed by a shared
    /// upstream catalog override this so canonical metadata and filtering
    /// resolve against the catalog id rather than the user-facing provider name
    /// — e.g. a custom OpenAI-compatible provider configured with
    /// `catalog_provider_id` (the user-chosen name is prefixed with `custom_`
    /// and would otherwise never match a catalog entry).
    fn canonical_provider_id(&self) -> &str {
        self.get_name()
    }

    /// Primary streaming method that all providers must implement.
    async fn stream(
        &self,
        model_config: &ModelConfig,
        system: &str,
        messages: &[Message],
        tools: &[Tool],
    ) -> Result<MessageStream, ProviderError>;

    async fn complete(
        &self,
        model_config: &ModelConfig,
        system: &str,
        messages: &[Message],
        tools: &[Tool],
    ) -> Result<(Message, ProviderUsage), ProviderError> {
        let stream = self.stream(model_config, system, messages, tools).await?;
        collect_stream(stream).await
    }

    /// Resolve the effective context limit for a model config.
    ///
    /// Providers may override this to enrich the limit with provider-specific
    /// metadata (e.g. cached model info or a value captured from a remote
    /// session). An automatic limit can change after a catalog refresh.
    async fn get_context_limit(&self, model_config: &ModelConfig) -> Result<usize, ProviderError> {
        Ok(model_config.context_limit_for_provider(self.canonical_provider_id()))
    }

    fn retry_config(&self) -> RetryConfig {
        RetryConfig::default()
    }

    async fn fetch_supported_models(&self) -> Result<Vec<String>, ProviderError> {
        Ok(vec![])
    }

    async fn fetch_supported_model_info(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        let names = self.fetch_supported_models().await?;
        let mut models = Vec::with_capacity(names.len());
        for name in names {
            models.push(self.fetch_model_info(&name).await?);
        }
        Ok(models)
    }

    async fn fetch_model_info(&self, model_name: &str) -> Result<ModelInfo, ProviderError> {
        Ok(model_info_for_provider_model(
            self.canonical_provider_id(),
            model_name,
        ))
    }

    fn skip_canonical_filtering(&self) -> bool {
        false
    }

    /// Fetch inventory models filtered by canonical registry and conservative name heuristics.
    ///
    /// When `toolshim` is true, models that lack native tool-call support are
    /// retained because the toolshim layer emulates tool calling.
    async fn fetch_recommended_models(&self, toolshim: bool) -> Result<Vec<String>, ProviderError> {
        let all_models = self.fetch_supported_models().await?;

        if self.skip_canonical_filtering() {
            return Ok(all_models);
        }

        let registry = CanonicalModelRegistry::current().map_err(|e| {
            ProviderError::ExecutionError(format!("Failed to load canonical registry: {}", e))
        })?;

        let provider_name = self.canonical_provider_id();

        let inventory = filter_recommended_models(provider_name, &all_models, toolshim, &registry);

        if inventory.models.is_empty() && !inventory.excluded_compatibility {
            Ok(all_models)
        } else {
            Ok(inventory.models)
        }
    }

    async fn fetch_recommended_model_info(
        &self,
        toolshim: bool,
    ) -> Result<Vec<ModelInfo>, ProviderError> {
        let names = self.fetch_recommended_models(toolshim).await?;
        let mut models = Vec::with_capacity(names.len());
        for name in names {
            models.push(self.fetch_model_info(&name).await?);
        }
        Ok(models)
    }

    async fn map_to_canonical_model(
        &self,
        provider_model: &str,
    ) -> Result<Option<String>, ProviderError> {
        let registry = CanonicalModelRegistry::current().map_err(|e| {
            ProviderError::ExecutionError(format!("Failed to load canonical registry: {}", e))
        })?;

        Ok(map_to_canonical_model(
            self.canonical_provider_id(),
            provider_model,
            &registry,
        ))
    }

    /// Declares how this provider owns context and which handoff mechanisms it supports.
    /// The conservative default describes a Gosling-managed API provider.
    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities::gosling_managed()
    }

    /// Compatibility projection for callers that have not migrated to
    /// [`Provider::capabilities`]. New continuity decisions must use the
    /// structured capability contract.
    fn manages_own_context(&self) -> bool {
        self.capabilities().context_ownership != ContextOwnership::Gosling
    }

    /// Deliver a redacted canonical checkpoint through a provider-native
    /// resume or history-import API. Providers must return either a provider
    /// session identity or an explicit acknowledgement before activation.
    async fn deliver_native_handoff(
        &self,
        _kind: NativeHandoffKind,
        _gosling_session_id: &str,
        _snapshot_json: &str,
    ) -> Result<NativeHandoffReceipt, ProviderError> {
        Err(ProviderError::NotImplemented(
            "native session handoff is not supported by this provider".to_string(),
        ))
    }

    /// Whether this provider invokes tools outside Gosling's inspection and
    /// permission pipeline. Callers must not run such providers in Auto mode
    /// or pass them Gosling-hosted tool definitions; implementations must
    /// reject a non-empty hosted tool list rather than silently discarding it.
    fn executes_tools_outside_gosling(&self) -> bool {
        false
    }

    /// Whether [`Self::deliver_mid_turn_message`] can hand a message to a
    /// stream that is still running.
    fn accepts_mid_turn_messages(&self) -> bool {
        false
    }

    /// Hands a message the user sent mid-turn to the running stream, which
    /// answers it before finishing. Returns false when no stream can take it,
    /// so the caller sends it as the next request's input instead.
    async fn deliver_mid_turn_message(&self, _message: &Message) -> bool {
        false
    }

    /// Configure OAuth authentication for this provider
    ///
    /// This method is called when a provider has configuration keys marked with oauth_flow = true.
    /// Providers that support OAuth should override this method to implement their specific OAuth flow.
    ///
    /// # Returns
    /// * `Ok(())` if OAuth configuration succeeds and credentials are saved
    /// * `Err(ProviderError)` if OAuth fails or is not supported by this provider
    ///
    /// # Default Implementation
    /// The default implementation returns an error indicating OAuth is not supported.
    async fn configure_oauth(&self) -> Result<(), ProviderError> {
        Err(ProviderError::ExecutionError(
            "OAuth configuration not supported by this provider".to_string(),
        ))
    }

    async fn refresh_credentials(&self) -> Result<(), ProviderError> {
        Err(ProviderError::NotImplemented(
            "credential refresh not supported by this provider".to_string(),
        ))
    }

    async fn update_mode(
        &self,
        _session_id: &str,
        _mode: GoslingMode,
    ) -> Result<(), ProviderError> {
        Ok(())
    }

    fn permission_routing(&self) -> PermissionRouting {
        PermissionRouting::Noop
    }

    async fn handle_permission_confirmation(
        &self,
        _request_id: &str,
        _confirmation: &PermissionConfirmation,
    ) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use test_case::test_case;

    #[tokio::test]
    async fn await_stream_start_surfaces_first_item_error() {
        use futures::stream;
        let stream: MessageStream = Box::pin(stream::once(async {
            Err(ProviderError::ServerError("boom".into()))
        }));
        let result = await_stream_start(stream).await;
        assert!(matches!(result, Err(ProviderError::ServerError(_))));
    }

    #[tokio::test]
    async fn await_stream_start_preserves_items_and_order() {
        use futures::{stream, StreamExt};
        let message = Message::new(
            rmcp::model::Role::Assistant,
            chrono::Utc::now().timestamp(),
            vec![MessageContent::text("hello")],
        );
        let stream: MessageStream = Box::pin(stream::iter(vec![
            Ok((Some(message), None)),
            Err(ProviderError::ServerError("late failure".into())),
        ]));
        let mut resumed = await_stream_start(stream).await.unwrap();

        let first = resumed.next().await.unwrap().unwrap();
        assert_eq!(first.0.unwrap().as_concat_text(), "hello");
        // Errors after the first item still flow through instead of retrying.
        assert!(matches!(
            resumed.next().await,
            Some(Err(ProviderError::ServerError(_)))
        ));
        assert!(resumed.next().await.is_none());
    }

    #[tokio::test]
    async fn await_stream_start_passes_through_empty_stream() {
        use futures::{stream, StreamExt};
        let stream: MessageStream = Box::pin(stream::empty());
        let mut resumed = await_stream_start(stream).await.unwrap();
        assert!(resumed.next().await.is_none());
    }

    #[test]
    fn durable_memory_file_maps_claude_to_claude_md_and_rest_to_agents_md() {
        assert_eq!(durable_memory_file_for("claude-acp"), "CLAUDE.md");
        assert_eq!(durable_memory_file_for("claude-code"), "CLAUDE.md");
        assert_eq!(durable_memory_file_for("codex-acp"), "AGENTS.md");
        assert_eq!(durable_memory_file_for("codex"), "AGENTS.md");
        assert_eq!(durable_memory_file_for("gemini-cli"), "AGENTS.md");
        assert_eq!(durable_memory_file_for("amp-acp"), "AGENTS.md");
    }

    fn content_from_str(s: String) -> MessageContent {
        if let Some(img_data) = s.strip_prefix("*img:") {
            MessageContent::image(format!("http://example.com/{}", img_data), "image/png")
        } else if let Some(tool_name) = s.strip_prefix("*tool:") {
            let tool_call = Ok(
                rmcp::model::CallToolRequestParams::new(tool_name.to_string())
                    .with_arguments(serde_json::Map::new()),
            );
            MessageContent::tool_request(format!("tool_{}", tool_name), tool_call)
        } else {
            MessageContent::text(s)
        }
    }

    fn create_test_stream(
        items: Vec<String>,
    ) -> impl Stream<Item = Result<(Option<Message>, Option<ProviderUsage>), ProviderError>> {
        use futures::stream;
        stream::iter(items.into_iter().map(|item| {
            let content = content_from_str(item);
            let message = Message::new(
                rmcp::model::Role::Assistant,
                chrono::Utc::now().timestamp(),
                vec![content],
            );
            Ok((Some(message), None))
        }))
    }

    fn content_to_strings(msg: &Message) -> Vec<String> {
        msg.content
            .iter()
            .map(|c| match c {
                MessageContent::Text(t) => t.text.clone(),
                MessageContent::Image(_) => "*img".to_string(),
                MessageContent::ToolRequest(tr) => {
                    if let Ok(call) = &tr.tool_call {
                        format!("*tool:{}", call.name)
                    } else {
                        "*tool:error".to_string()
                    }
                }
                _ => "*other".to_string(),
            })
            .collect()
    }

    #[test_case(
        vec!["Hello", " ", "world"],
        vec!["Hello world"]
        ; "consecutive text coalesces"
    )]
    #[test_case(
        vec!["Hello", "*img:pic1", "world"],
        vec!["Hello", "*img", "world"]
        ; "non-text breaks coalescing"
    )]
    #[test_case(
        vec!["A", "B", "*img:pic1", "C", "D", "*tool:read", "E", "F"],
        vec!["AB", "*img", "CD", "*tool:read", "EF"]
        ; "multiple text groups"
    )]
    #[test_case(
        vec!["Text1", "*img:pic", "Text2"],
        vec!["Text1", "*img", "Text2"]
        ; "mixed content in chunk"
    )]
    #[tokio::test]
    async fn test_collect_stream_coalescing(input_items: Vec<&str>, expected: Vec<&str>) {
        let items: Vec<String> = input_items.into_iter().map(|s| s.to_string()).collect();
        let stream = create_test_stream(items);
        let (msg, _) = collect_stream(Box::pin(stream)).await.unwrap();
        assert_eq!(content_to_strings(&msg), expected);
    }

    #[tokio::test]
    async fn test_collect_stream_defaults_usage() {
        let stream = create_test_stream(vec!["Hello".to_string()]);
        let (msg, usage) = collect_stream(Box::pin(stream)).await.unwrap();
        assert_eq!(content_to_strings(&msg), vec!["Hello"]);
        assert_eq!(usage.model, "unknown");
    }

    #[tokio::test]
    async fn test_collect_stream_keeps_output_limit_from_a_separate_chunk() {
        let stream = futures::stream::iter([
            Ok((Some(Message::assistant().with_text("partial")), None)),
            Ok((Some(Message::assistant().with_output_token_limit()), None)),
        ]);
        let (message, _) = collect_stream(Box::pin(stream)).await.unwrap();
        assert!(message.metadata.output_token_limit_reached);
        assert_eq!(message.as_concat_text(), "partial");
    }

    #[tokio::test]
    async fn test_collect_stream_no_message_is_error() {
        let stream = futures::stream::empty();
        let result = collect_stream(Box::pin(stream)).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_collect_stream_empty_content_message_is_error() {
        // DEP-002: a stream that yields a `Some(Message)` with no content at
        // all (no text, thinking, or tool calls) must be treated the same as
        // a stream that yielded no message — not silently accepted as a
        // normal completed turn.
        let message = Message::new(
            rmcp::model::Role::Assistant,
            chrono::Utc::now().timestamp(),
            vec![],
        );
        let stream = futures::stream::once(async move { Ok((Some(message), None)) });
        let result = collect_stream(Box::pin(stream)).await;
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("empty message"));
    }

    #[test]
    fn test_model_info_creation() {
        // Test direct ModelInfo creation
        let info = ModelInfo {
            name: "test-model".to_string(),
            resolved_model: None,
            context_limit: 1000,
            input_token_cost: None,
            output_token_cost: None,
            currency: None,
            supports_cache_control: None,
            reasoning: false,
        };
        assert_eq!(info.context_limit, 1000);

        // Test equality
        let info2 = ModelInfo {
            name: "test-model".to_string(),
            resolved_model: None,
            context_limit: 1000,
            input_token_cost: None,
            output_token_cost: None,
            currency: None,
            supports_cache_control: None,
            reasoning: false,
        };
        assert_eq!(info, info2);

        // Test inequality
        let info3 = ModelInfo {
            name: "test-model".to_string(),
            resolved_model: None,
            context_limit: 2000,
            input_token_cost: None,
            output_token_cost: None,
            currency: None,
            supports_cache_control: None,
            reasoning: false,
        };
        assert_ne!(info, info3);
    }

    #[test]
    fn recommended_filter_keeps_live_unknown_llms() {
        let registry = CanonicalModelRegistry::bundled().unwrap();
        let models = vec![
            "text-embedding-3-large".to_string(),
            "gpt-4o".to_string(),
            "gpt-5.5".to_string(),
        ];

        let recommended = filter_recommended_models("openai", &models, false, registry).models;

        assert_eq!(recommended.first().map(String::as_str), Some("gpt-5.5"));
        assert!(recommended.contains(&"gpt-4o".to_string()));
        assert!(!recommended.contains(&"text-embedding-3-large".to_string()));
    }

    #[test]
    fn recommended_filter_keeps_models_known_only_by_their_limits() {
        let mut registry = CanonicalModelRegistry::new();
        for name in ["claude-novel-9", "claude-novel-9-embedding"] {
            let model = serde_json::from_value(serde_json::json!({
                "id": format!("anthropic/{name}"), "name": name,
                "limit": {"context": 800, "output": 80}
            }))
            .unwrap();
            registry.register("anthropic", name, model);
        }
        let models = vec![
            "claude-novel-9".to_string(),
            "claude-novel-9-embedding".to_string(),
        ];

        let result = filter_recommended_models("anthropic", &models, false, &registry);

        assert_eq!(result.models, vec!["claude-novel-9"]);
    }

    #[test]
    fn recommended_filter_excludes_retired_live_models() {
        let registry = CanonicalModelRegistry::bundled().unwrap();
        let models = vec![
            "claude-3-5-sonnet-20241022".to_string(),
            "claude-3-7-sonnet".to_string(),
            "claude-sonnet-4".to_string(),
        ];

        let result = filter_recommended_models("anthropic", &models, false, registry);

        assert!(result.models.is_empty());
        assert!(result.excluded_compatibility);
    }

    #[test]
    fn recommended_filter_keeps_active_model_with_retired_inventory() {
        let registry = CanonicalModelRegistry::bundled().unwrap();
        let models = vec![
            "claude-3-5-sonnet-20241022".to_string(),
            "claude-sonnet-5".to_string(),
            "claude-3-7-sonnet".to_string(),
            "claude-sonnet-4".to_string(),
        ];

        let result = filter_recommended_models("anthropic", &models, false, registry);

        assert_eq!(result.models, vec!["claude-sonnet-5"]);
        assert!(result.excluded_compatibility);
    }

    #[test]
    fn heuristic_family_identifies_current_frontier_patterns() {
        assert_eq!(
            heuristic_model_family("openai", "gpt-5.5").as_deref(),
            Some("gpt")
        );
        assert_eq!(
            heuristic_model_family("anthropic", "claude-fable-5").as_deref(),
            Some("claude-fable")
        );
        assert_eq!(
            heuristic_model_family("google", "gemini-3-pro").as_deref(),
            Some("gemini-pro")
        );
        assert_eq!(heuristic_model_family("openai", "gpt-image-2"), None);
    }

    #[test]
    fn test_model_info_with_cost() {
        let info = ModelInfo::with_cost("gpt-4o", 128000, 0.0000025, 0.00001);
        assert_eq!(info.name, "gpt-4o");
        assert_eq!(info.context_limit, 128000);
        assert_eq!(info.input_token_cost, Some(0.0000025));
        assert_eq!(info.output_token_cost, Some(0.00001));
        assert_eq!(info.currency, Some("$".to_string()));
    }
}
