use super::*;
use crate::config::ConfigError;
use gosling_providers::thinking::ThinkingEffort;
use serde::Deserialize;

#[derive(Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Settings {
    pub quick_provider: Option<String>,
    pub quick_model: Option<String>,
    pub quick_effort: ThinkingEffort,
    pub quick_tokens: i32,
    pub quick_seconds: u64,
    pub deep_provider: Option<String>,
    pub deep_model: Option<String>,
    pub deep_effort: ThinkingEffort,
    pub deep_tokens: i32,
    pub deep_seconds: u64,
    pub reconcile: bool,
    pub reconciliation_model: Option<String>,
    pub max_cost_usd: Option<f64>,
    pub automatic: bool,
    pub serial_providers: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            quick_provider: None,
            quick_model: None,
            quick_effort: ThinkingEffort::Low,
            quick_tokens: 256,
            quick_seconds: 12,
            deep_provider: None,
            deep_model: None,
            deep_effort: ThinkingEffort::High,
            deep_tokens: 8192,
            deep_seconds: 300,
            reconcile: true,
            reconciliation_model: None,
            max_cost_usd: None,
            automatic: false,
            serial_providers: vec!["ollama".into()],
        }
    }
}

impl Settings {
    pub(super) fn load() -> Result<Option<Self>> {
        let config = Config::global();
        if config
            .get_param::<String>("GOSLING_RESPONSE_MODE")
            .as_deref()
            .ok()
            != Some("progressive_dual_agent")
        {
            return Ok(None);
        }
        let settings = match config.get_param::<Self>("GOSLING_PROGRESSIVE_DUAL_AGENT") {
            Ok(settings) => settings,
            Err(ConfigError::NotFound(_)) => Self::default(),
            Err(_) => bail!("Invalid GOSLING_PROGRESSIVE_DUAL_AGENT settings"),
        };
        anyhow::ensure!(
            (1..=2048).contains(&settings.quick_tokens)
                && (1..=1_000_000).contains(&settings.deep_tokens)
                && (1..=300).contains(&settings.quick_seconds)
                && (1..=86400).contains(&settings.deep_seconds)
                && settings
                    .max_cost_usd
                    .is_none_or(|cost| cost.is_finite() && cost >= 0.0),
            "Invalid progressive token, time or cost budget"
        );
        Ok(Some(settings))
    }

    pub(super) fn eligible(&self, request: &str, primary: &str) -> bool {
        let quick = self.quick_provider.as_deref().unwrap_or(primary);
        let deep = self.deep_provider.as_deref().unwrap_or(primary);
        let text = request.trim();
        if text.is_empty()
            || text.starts_with('/')
            || (deep == quick && self.serial_providers.iter().any(|p| p == deep))
        {
            return false;
        }
        !self.automatic || text.contains('?') || text.split_whitespace().take(8).count() == 8
    }
}

pub(super) fn host_managed(provider: &dyn Provider) -> bool {
    !provider.executes_tools_outside_gosling()
        && provider.capabilities().context_ownership
            == crate::providers::base::ContextOwnership::Gosling
        && provider.permission_routing() == PermissionRouting::Noop
}

pub(super) async fn select_model(
    provider: &str,
    base: &ModelConfig,
    name: Option<&str>,
    effort: ThinkingEffort,
    tokens: i32,
) -> Result<(ModelConfig, bool)> {
    let mut model = match name {
        Some(name) if name != base.model_name => {
            let config = crate::model_config::model_config_from_user_config(provider, name)?;
            match crate::providers::get_from_registry(provider).await {
                Ok(entry) => entry.normalize_model_config(config)?,
                Err(_) => config,
            }
        }
        _ => base.clone(),
    };
    anyhow::ensure!(
        !model.toolshim,
        "Progressive responses require native tool handling"
    );
    model.normalize_effort_suffix();
    let supported = model.is_reasoning_model();
    if supported {
        model = model.with_thinking_effort(effort);
    }
    if let Some(params) = &mut model.request_params {
        for key in [
            "max_tokens",
            "max_completion_tokens",
            "max_output_tokens",
            "reasoning_effort",
        ] {
            params.remove(key);
        }
    }
    model.max_tokens = Some(tokens.min(model.max_tokens.unwrap_or(tokens)));
    Ok((model, supported))
}

pub(super) fn allows_provider_change(session: &Session) -> bool {
    session.credential_binding_id.is_none()
        && session.credential_profile_id.is_none()
        && crate::authentication::session_authentication(&session.extension_data).is_ok_and(
            |auth| {
                !auth.provider_disconnected
                    && auth.extensions.is_empty()
                    && auth.website_login_ids.is_empty()
            },
        )
}

impl Agent {
    pub(super) async fn progressive_route(
        &self,
        session: &Session,
        primary: &ProviderFailoverConfig,
        provider: Option<&str>,
        model: Option<&str>,
    ) -> Result<ProviderFailoverConfig> {
        let Some(name) = provider.filter(|name| *name != primary.provider.get_name()) else {
            return Ok(primary.clone());
        };
        anyhow::ensure!(
            allows_provider_change(session),
            "Cannot change progressive providers in an authentication-scoped session"
        );
        let target = ProviderFailoverTarget::Configured {
            provider_name: name.to_owned(),
            model_name: model
                .context("A different provider requires an explicit model")?
                .to_owned(),
        };
        self.resolve_provider_failover(
            target,
            session,
            primary.provider.as_ref(),
            &primary.model_config,
        )
        .await
    }
}
