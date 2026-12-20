// Owns delegate task, provider, model, turn-limit, and working-directory configuration.
// Extracted from `summon.rs` in a behavior-preserving modularization.
// The `summon` compatibility facade keeps these details behind `SummonClient`.

use super::*;
use crate::agents::ExtensionConfig;
use crate::session::client_tool_policy;
use crate::session::extension_data::{ExtensionData, ExtensionState};
use crate::session::Session;
use crate::workspace::WorkspaceService;

/// How long a synchronous `delegate` may run before the parent turn reclaims
/// its tool call (REL-GSL-004).
///
/// An async delegate is already bounded: `load` waits five minutes and then
/// hands the model an explicit "still running, wait again or cancel" result. A
/// synchronous delegate had no bound at all, so a delegate that never returned
/// held its parent's tool call -- and therefore the parent's turn and session
/// turn lease -- open indefinitely.
///
/// Thirty minutes is deliberately far above any delegate that is making
/// progress and far below "forever". It bounds the failure, it does not pace
/// the work: a delegate is already limited by `max_turns`, so the only tasks
/// this ends are ones that are stuck rather than slow.
const DEFAULT_SYNC_DELEGATE_TIMEOUT_SECS: u64 = 1800;

/// The wall-clock budget for a synchronous delegate, or `None` when the
/// operator has set the budget to `0` to opt out of the bound entirely.
pub(super) fn sync_delegate_timeout() -> Option<Duration> {
    sync_delegate_timeout_from(Config::global())
}

/// Split out from [`sync_delegate_timeout`] so tests can resolve the budget
/// against an isolated config instead of the operator's real one.
pub(super) fn sync_delegate_timeout_from(config: &Config) -> Option<Duration> {
    let secs = config
        .get_param::<u64>("GOSLING_SYNC_DELEGATE_TIMEOUT_SECS")
        .unwrap_or(DEFAULT_SYNC_DELEGATE_TIMEOUT_SECS);
    (secs > 0).then(|| Duration::from_secs(secs))
}

pub(crate) fn delegate_mode(executes_tools_outside_gosling: bool) -> GoslingMode {
    if executes_tools_outside_gosling {
        GoslingMode::Chat
    } else {
        GoslingMode::Auto
    }
}

pub(super) fn delegate_mode_notice(mode: GoslingMode) -> &'static str {
    if mode == GoslingMode::Chat {
        " Delegate mode: Chat; this provider executes tools outside Gosling's inspection pipeline, so delegated tool calls are disabled."
    } else {
        ""
    }
}

/// A delegate answers no approval prompts, so it may only be started by a
/// parent whose operator already runs tools without approval.
pub(crate) fn ensure_parent_allows_delegation(parent_mode: GoslingMode) -> Result<(), String> {
    if parent_mode == GoslingMode::Auto {
        return Ok(());
    }
    Err(format!(
        "Delegation is only available in Autonomous (auto) mode. This session is in \
         {parent_mode} mode, and a subagent would run its tools without asking for approval, \
         so no subagent was started. Do the task in this session, or switch the session to \
         Autonomous (CLI: /mode auto; Desktop: the mode selector) and ask again."
    ))
}

pub(crate) fn delegatable_extensions(parent: &Session) -> Result<Vec<ExtensionConfig>> {
    let authentication = crate::authentication::session_authentication(&parent.extension_data)?;
    anyhow::ensure!(
        !authentication.provider_disconnected,
        "Parent provider authentication is disconnected"
    );
    let mut extensions = EnabledExtensionsState::extensions_or_default(
        Some(&parent.extension_data),
        Config::global(),
    );
    extensions.retain(|extension| {
        let key = extension.key();
        key != super::super::orchestrator::EXTENSION_NAME
            && (!client_tool_policy::is_bounded(parent)
                || client_tool_policy::allows_extension(parent, &key))
            && !authentication
                .extensions
                .get(&key)
                .is_some_and(|binding| binding.disconnected)
    });
    Ok(extensions)
}

pub(crate) fn delegate_extension_data(
    parent: &Session,
    working_dir: &Path,
    extensions: &[ExtensionConfig],
    name: Option<&str>,
    external_tools: bool,
) -> Result<ExtensionData> {
    let authentication = crate::authentication::session_authentication(&parent.extension_data)?;
    if external_tools
        && authentication
            .extensions
            .values()
            .any(|binding| !binding.disconnected && binding.credential_namespace.is_some())
    {
        anyhow::bail!("Scoped MCP sign-ins require a provider whose tools run through gosling");
    }
    for extension in extensions {
        if let Some(binding) = authentication.extensions.get(&extension.key()) {
            if binding.credential_namespace.is_some() && !binding.disconnected {
                let destination =
                    crate::authentication::extension_destination(extension, working_dir)?;
                anyhow::ensure!(
                    binding.destination.as_deref() == Some(&destination),
                    "Scoped authentication for {} does not authorize the child directory",
                    extension.key(),
                );
            }
        }
    }

    let mut data = ExtensionData::new();
    for key in [
        client_tool_policy::KEY,
        crate::authentication::SESSION_AUTHENTICATION_KEY,
    ] {
        if let Some(value) = parent.extension_data.extension_states.get(key) {
            data.extension_states.insert(key.to_string(), value.clone());
        }
    }
    let mut config_keys =
        EnabledExtensionsState::resume(Some(&parent.extension_data), Config::global()).config_keys;
    config_keys.retain(|key| extensions.iter().any(|extension| extension.key() == *key));
    EnabledExtensionsState::new(extensions.to_vec())
        .with_config_keys(config_keys)
        .to_extension_data(&mut data)?;
    data.set_extension_state(
        "output_agent",
        "v1",
        serde_json::json!({
            "name": name, "parentSessionId": parent.id,
        }),
    );
    Ok(data)
}

/// The pieces shared by the synchronous and background delegate paths, which
/// differ only in how they run the resulting task and report progress.
pub(super) struct PreparedDelegate {
    pub(super) slot: SubagentSlot,
    pub(super) lease: Arc<crate::session::session_manager::SessionTurnLease>,
    pub(super) spec: DelegateSpec,
    pub(super) task_config: TaskConfig,
    pub(super) subagent_mode: GoslingMode,
    pub(super) agent_config: AgentConfig,
    pub(super) subagent_session: crate::session::Session,
}

impl SummonClient {
    /// Resolve and claim a new or existing assignment before either the
    /// foreground or background runner starts loading extensions.
    pub(super) async fn prepare_delegate(
        &self,
        session_id: &str,
        params: &DelegateParams,
        session: &crate::session::Session,
        subagent_session_name: String,
        token: &CancellationToken,
    ) -> Result<PreparedDelegate, String> {
        if session.session_type == SessionType::SubAgent || session.id != session_id {
            return Err("Subagents cannot delegate further tasks".to_string());
        }
        ensure_parent_allows_delegation(session.gosling_mode)?;
        let slot = SubagentSlot::reserve()?;
        let resume = self
            .resume_assignment(session, params, token)
            .await
            .map_err(|e| e.to_string())?;
        let params = resume.as_ref().map(|saved| &saved.params).unwrap_or(params);
        let working_dir = session.working_dir.clone();
        let spec = self.build_delegate_spec(params, &working_dir).await?;

        let services = self
            .context
            .extension_manager
            .as_ref()
            .map(|weak| weak.upgrade().ok_or("Extension manager not available"))
            .transpose()?
            .and_then(|manager| manager.delegation_services.clone());
        let permission_manager = services
            .as_ref()
            .map(|services| services.permissions.clone())
            .unwrap_or_else(crate::config::permission::PermissionManager::instance);
        let workspace_service = services.and_then(|services| services.workspace);
        let task_config = self
            .build_task_config(params, &spec, session, workspace_service.as_deref())
            .await
            .map_err(|e| format!("Failed to build task config: {}", e))?;
        let subagent_mode = delegate_mode(task_config.provider.executes_tools_outside_gosling());

        // Hosted-tool subagents use Auto because no UI is attached to answer
        // approval prompts; `handle_delegate` therefore only gets here from an
        // Autonomous parent. External-tool providers cannot safely use Auto;
        // Chat mode keeps those providers available for bounded text work while
        // rejecting their delegated tool calls at the ACP boundary.
        let mut agent_config = AgentConfig::new(
            self.context.session_manager.clone(),
            permission_manager,
            subagent_mode,
            true, // disable session naming for subagents
            crate::agents::GoslingPlatform::GoslingCli,
        )
        .with_code_execution_runtime(self.context.code_execution_runtime)
        .with_use_login_shell_path(self.context.use_login_shell_path);

        if let Some(service) = workspace_service {
            agent_config = agent_config.with_workspace_service(service);
        }
        let extension_data = delegate_extension_data(
            session,
            &task_config.parent_working_dir,
            &task_config.extensions,
            params.source.as_deref(),
            task_config.provider.executes_tools_outside_gosling(),
        )
        .map_err(|e| e.to_string())?;
        let manager = &self.context.session_manager;
        let resuming = resume.is_some();
        let (subagent_session, lease, checkpoint) = if let Some(saved) = resume {
            saved
                .verify(&spec, &task_config, subagent_mode, &extension_data)
                .map_err(|e| e.to_string())?;
            (saved.child, saved.lease, saved.checkpoint)
        } else {
            let child = manager
                .create_subagent_session(
                    session,
                    task_config.parent_working_dir.clone(),
                    subagent_session_name,
                    subagent_mode,
                    extension_data,
                    (task_config.provider.get_name(), &task_config.model_config),
                )
                .await
                .map_err(|e| format!("Failed to create subagent session: {e}"))?;
            let lease = manager
                .acquire_session_turn_lease(&child.id, Some(token))
                .await
                .map_err(|e| e.to_string())?;
            let checkpoint = resume::new_checkpoint(
                session,
                &child,
                params,
                &spec,
                task_config
                    .max_turns
                    .expect("TaskConfig always sets max_turns"),
            )
            .map_err(|e| e.to_string())?;
            (child, Arc::new(lease), checkpoint)
        };
        manager
            .authorize_delegate_run(session, &subagent_session.id, &lease, &checkpoint, resuming)
            .await
            .map_err(|e| e.to_string())?;

        Ok(PreparedDelegate {
            slot,
            lease,
            spec,
            task_config,
            subagent_mode,
            agent_config,
            subagent_session,
        })
    }
}

impl SummonClient {
    async fn build_task_config(
        &self,
        params: &DelegateParams,
        spec: &DelegateSpec,
        session: &Session,
        workspace_service: Option<&WorkspaceService>,
    ) -> Result<TaskConfig, anyhow::Error> {
        let parent_extensions = delegatable_extensions(session)?;
        let extensions =
            resolve_delegate_extensions(parent_extensions, spec, params.extensions.as_deref())
                .map_err(anyhow::Error::msg)?;

        let max_turns = params.max_turns.unwrap_or_else(|| self.resolve_max_turns());

        if max_turns == 0 || max_turns > u32::MAX as usize {
            anyhow::bail!(
                "max_turns must be between 1 and {} (got {})",
                u32::MAX,
                max_turns
            );
        }

        let effective_working_dir = match &params.working_dir {
            Some(dir) => resolve_working_dir(&session.working_dir, dir)?,
            None => session.working_dir.clone(),
        };

        let (provider, model_config) = self
            .resolve_provider(
                params,
                spec,
                session,
                &effective_working_dir,
                workspace_service,
            )
            .await?;
        let task_config = TaskConfig::new(
            provider,
            model_config,
            &session.id,
            &effective_working_dir,
            extensions,
        )
        .with_max_turns(Some(max_turns));

        Ok(task_config)
    }

    pub(super) fn resolve_model_config(
        &self,
        params: &DelegateParams,
        spec: &DelegateSpec,
        session: &crate::session::Session,
        provider_name: &str,
    ) -> Result<gosling_providers::model::ModelConfig, anyhow::Error> {
        let mut model_config = session.model_config.clone().map(Ok).unwrap_or_else(|| {
            crate::model_config::model_config_from_user_config(provider_name, "default")
        })?;

        let override_model = params
            .model
            .clone()
            .or_else(|| spec.model.clone())
            .or_else(|| {
                Config::global()
                    .get_param::<String>("GOSLING_SUBAGENT_MODEL")
                    .ok()
            });

        if let Some(model) = override_model {
            if model != model_config.model_name {
                // Build the new config from scratch so canonical fields
                // (context_limit, max_tokens, reasoning) and env-derived
                // overrides (GOSLING_CONTEXT_LIMIT, GOSLING_MAX_TOKENS) match the
                // overridden model, then preserve session-level state that is
                // not model-specific from the parent.
                let parent = model_config;
                let mut cfg =
                    crate::model_config::model_config_from_user_config(provider_name, &model)?;
                cfg.toolshim = parent.toolshim;
                cfg.toolshim_model = parent.toolshim_model;
                cfg.temperature = cfg.temperature.or(parent.temperature);
                if let Some(parent_params) = parent.request_params {
                    let merged = cfg.request_params.get_or_insert_with(Default::default);
                    for (k, v) in parent_params {
                        merged.insert(k, v);
                    }
                }
                model_config = cfg;
            }
        }

        if let Some(temp) = params.temperature {
            model_config = model_config.with_temperature(Some(temp));
        }

        Ok(model_config)
    }

    async fn resolve_provider(
        &self,
        params: &DelegateParams,
        spec: &DelegateSpec,
        session: &Session,
        working_dir: &Path,
        workspace_service: Option<&WorkspaceService>,
    ) -> Result<
        (
            Arc<dyn crate::providers::base::Provider>,
            gosling_providers::model::ModelConfig,
        ),
        anyhow::Error,
    > {
        let provider_name = params
            .provider
            .clone()
            .or_else(|| {
                Config::global()
                    .get_param::<String>("GOSLING_SUBAGENT_PROVIDER")
                    .ok()
            })
            .or_else(|| session.provider_name.clone())
            .ok_or_else(|| anyhow::anyhow!("No provider configured"))?;

        let model_config = self.resolve_model_config(params, spec, session, &provider_name)?;
        // Match Agent::update_provider's persisted model before binding the
        // checkpoint, including limits inferred for custom providers.
        let model_config = match providers::get_from_registry(&provider_name).await {
            Ok(entry) => entry
                .normalize_model_config(model_config.clone())
                .unwrap_or(model_config),
            Err(_) => model_config,
        };
        let create = providers::create_with_working_dir(
            &provider_name,
            Vec::new(),
            working_dir.to_path_buf(),
        );
        let provider = if let Some(profile_id) = &session.credential_profile_id {
            let service = workspace_service
                .ok_or_else(|| anyhow::anyhow!("Workspace credential service unavailable"))?;
            let resolution = service.profile_resolution(profile_id)?;
            anyhow::ensure!(
                resolution.provider == provider_name,
                "Credential profile is pinned to provider '{}', not '{provider_name}'",
                resolution.provider,
            );
            let scope = service.config_scope(profile_id).await?;
            Config::with_resolution_scope(scope, create).await?
        } else {
            create.await?
        };
        anyhow::ensure!(
            provider.get_name() == provider_name,
            "Delegate provider identity changed during setup"
        );
        Ok((provider, model_config))
    }

    pub(super) fn resolve_max_turns(&self) -> usize {
        std::env::var("GOSLING_SUBAGENT_MAX_TURNS")
            .ok()
            .and_then(|v| v.parse().ok())
            .or_else(|| {
                Config::global()
                    .get_param::<usize>("GOSLING_SUBAGENT_MAX_TURNS")
                    .ok()
            })
            .unwrap_or(DEFAULT_SUBAGENT_MAX_TURNS)
    }
}

/// Resolve a requested `working_dir` override against the parent session
/// directory. Relative paths are joined to the parent dir; the result must
/// canonicalize to an existing directory contained within the parent dir.
pub(crate) fn resolve_working_dir(
    parent_dir: &Path,
    requested: &str,
) -> Result<PathBuf, anyhow::Error> {
    let requested_path = PathBuf::from(requested);
    let resolved = if requested_path.is_absolute() {
        requested_path
    } else {
        parent_dir.join(&requested_path)
    };
    let canonical = resolved
        .canonicalize()
        .map_err(|e| anyhow::anyhow!("working_dir '{}' could not be resolved: {}", requested, e))?;
    let parent_canonical = parent_dir
        .canonicalize()
        .unwrap_or_else(|_| parent_dir.to_path_buf());
    if !canonical.starts_with(&parent_canonical) {
        anyhow::bail!(
            "working_dir '{}' is outside the parent session directory",
            requested
        );
    }
    if !canonical.is_dir() {
        anyhow::bail!("working_dir '{}' is not a directory", requested);
    }
    Ok(canonical)
}
