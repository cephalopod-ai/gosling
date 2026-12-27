use crate::cli::StreamableHttpOptions;

use super::output;
use super::CliSession;
use console::style;
use gosling::agents::{Agent, AgentConfig, Container, ExtensionError, GoslingPlatform};
use gosling::config::extensions::name_to_key;
use gosling::config::{
    ignored_legacy_model, ignored_legacy_provider, CodeExecutionRuntime, Config, ConfigError,
    ExtensionConfig, GoslingMode, PermissionManager,
};
use gosling::config::{
    resolve_extensions_for_new_session, resolve_extensions_for_new_session_for_cwd,
};
use gosling::model_config::model_config_from_user_config;
use gosling::providers::{create, get_from_registry};
use gosling::session::session_manager::SessionType;
use gosling::session::{removed_from_config_message, EnabledExtensionsState, SessionNotFound};
use rustyline::EditMode;
use std::collections::{BTreeSet, HashSet};
use std::process;
use std::sync::Arc;
use tokio::task::JoinSet;

const EXTENSION_HINT_MAX_LEN: usize = 5;

fn truncate_with_ellipsis(s: &str, max_len: usize) -> String {
    let truncated: String = s.chars().take(max_len).collect();
    if s.chars().count() > max_len {
        format!("{}…", truncated)
    } else {
        truncated
    }
}

fn parse_cli_flag_extensions(
    extensions: &[String],
    streamable_http_extensions: &[StreamableHttpOptions],
    builtins: &[String],
) -> Vec<(String, ExtensionConfig)> {
    let mut extensions_to_load = Vec::new();

    for (idx, ext_str) in extensions.iter().enumerate() {
        match CliSession::parse_stdio_extension(ext_str) {
            Ok(config) => {
                let hint = truncate_with_ellipsis(ext_str, EXTENSION_HINT_MAX_LEN);
                let label = format!("stdio #{}({})", idx + 1, hint);
                extensions_to_load.push((label, config));
            }
            Err(e) => {
                eprintln!(
                    "{}",
                    style(format!(
                        "Warning: Invalid --extension value '{}' ({}); ignoring",
                        ext_str, e
                    ))
                    .yellow()
                );
            }
        }
    }

    for (idx, opts) in streamable_http_extensions.iter().enumerate() {
        let config = CliSession::parse_streamable_http_extension(&opts.url, opts.timeout);
        let hint = truncate_with_ellipsis(&opts.url, EXTENSION_HINT_MAX_LEN);
        let label = format!("http #{}({})", idx + 1, hint);
        extensions_to_load.push((label, config));
    }

    for builtin_str in builtins {
        let configs = CliSession::parse_builtin_extensions(builtin_str);
        for config in configs {
            extensions_to_load.push((config.name(), config));
        }
    }

    extensions_to_load
}

/// Configuration for building a new Gosling session
///
/// This struct contains all the parameters needed to create a new session,
/// including session identification, extension configuration, and debug settings.
#[derive(Clone, Debug)]
pub struct SessionBuilderConfig {
    /// Session id, optional need to deduce from context
    pub session_id: Option<String>,
    /// Whether to resume an existing session
    pub resume: bool,
    /// Whether to fork an existing session (creates a copy of the original/existing session then resumes the copy)
    pub fork: bool,
    /// Whether to run without a session file
    pub no_session: bool,
    /// List of stdio extension commands to add
    pub extensions: Vec<String>,
    /// List of streamable HTTP extension commands to add
    pub streamable_http_extensions: Vec<StreamableHttpOptions>,
    /// List of builtin extension commands to add
    pub builtins: Vec<String>,
    pub no_profile: bool,
    /// Any additional system prompt to append to the default
    pub additional_system_prompt: Option<String>,
    /// Provider override from CLI arguments
    pub provider: Option<String>,
    /// Model override from CLI arguments
    pub model: Option<String>,
    /// Enable debug printing
    pub debug: bool,
    /// Maximum number of consecutive identical tool calls allowed
    pub max_tool_repetitions: Option<u32>,
    /// Maximum number of turns (iterations) allowed without user input
    pub max_turns: Option<u32>,
    /// Whether this session will be used interactively (affects debugging prompts)
    pub interactive: bool,
    /// Quiet mode - suppress non-response output
    pub quiet: bool,
    /// Output format (text, json)
    pub output_format: String,
    /// Docker container to run stdio extensions inside
    pub container: Option<Container>,
    /// Print generation statistics after headless runs.
    pub stats: bool,
}

/// Manual implementation of Default to ensure proper initialization of output_format
/// This struct requires explicit default value for output_format field
impl Default for SessionBuilderConfig {
    fn default() -> Self {
        SessionBuilderConfig {
            session_id: None,
            resume: false,
            fork: false,
            no_session: false,
            extensions: Vec::new(),
            streamable_http_extensions: Vec::new(),
            builtins: Vec::new(),
            no_profile: false,
            additional_system_prompt: None,
            provider: None,
            model: None,
            debug: false,
            max_tool_repetitions: None,
            max_turns: None,
            interactive: false,
            quiet: false,
            output_format: "text".to_string(),
            container: None,
            stats: false,
        }
    }
}

async fn load_extensions(
    agent: Agent,
    extensions_to_load: Vec<(String, ExtensionConfig)>,
    session_id: &str,
    startup: &mut StartupGuard<'_>,
) -> Arc<Agent> {
    let set = &mut startup.pending_extensions;
    let agent_ptr = Arc::new(agent);

    let mut waiting_ids: BTreeSet<usize> = (0..extensions_to_load.len()).collect();
    for (id, (_label, extension)) in extensions_to_load.iter().enumerate() {
        let agent_ptr = agent_ptr.clone();
        let cfg = extension.clone();
        let sid = session_id.to_string();
        set.spawn(async move { (id, agent_ptr.start_extension(cfg, &sid).await) });
    }

    let get_message = |waiting_ids: &BTreeSet<usize>| {
        let labels: Vec<String> = waiting_ids
            .iter()
            .map(|id| {
                extensions_to_load
                    .get(*id)
                    .map(|e| e.0.clone())
                    .unwrap_or_default()
            })
            .collect();
        format!(
            "starting {} extensions: {}",
            waiting_ids.len(),
            labels.join(", ")
        )
    };

    let spinner = cliclack::spinner();
    spinner.start(get_message(&waiting_ids));

    let mut failed: Vec<(usize, anyhow::Error)> = Vec::new();
    let mut shutdown = crate::signal::shutdown_signal();
    while let Some(result) = tokio::select! {
        result = set.join_next() => result,
        _ = &mut shutdown, if !set.is_empty() => {
            spinner.clear();
            startup.discard_created_session().await;
            process::exit(130);
        }
    } {
        match result {
            Ok((id, Ok(_))) => {
                waiting_ids.remove(&id);
                spinner.set_message(get_message(&waiting_ids));
            }
            Ok((id, Err(e))) => failed.push((id, e.into())),
            Err(e) => tracing::error!("failed to add extension: {}", e),
        }
    }

    spinner.clear();

    for (id, err) in failed {
        let label = extensions_to_load
            .get(id)
            .map(|e| e.0.clone())
            .unwrap_or_default();
        eprintln!(
            "{}",
            style(format!(
                "Warning: Failed to start extension '{}' ({}), continuing without it",
                label, err
            ))
            .yellow()
        );
        eprintln!(
            "{}",
            style(format!(
                "  Hint: once the session starts, ask gosling to help debug the '{}' extension",
                label
            ))
            .dim()
        );
    }

    agent_ptr
}

/// Model lookup is keyed by provider name, so an unrecognised provider fails
/// resolution as a missing model; name the provider instead.
async fn unknown_provider_error(
    session_config: &SessionBuilderConfig,
    config: &Config,
    saved_provider: Option<String>,
) -> Option<String> {
    let (provider, source) = if let Some(provider) = session_config.provider.clone() {
        (provider, None)
    } else if let Some(provider) = saved_provider {
        (provider, Some("the resumed session"))
    } else if let Ok(provider) = std::env::var("GOSLING_PROVIDER") {
        (provider, Some("GOSLING_PROVIDER"))
    } else {
        (config.get_gosling_provider().ok()?, Some("the config file"))
    };
    get_from_registry(&provider).await.err()?;
    Some(match source {
        Some(source) => format!("Unknown provider '{provider}' (from {source})."),
        None => format!("Unknown provider '{provider}'."),
    })
}

fn missing_setting_error(config: &Config, setting: &str) -> String {
    match crate::commands::configure::unparsable_config_problem(config) {
        Some(problem) => format!("Cannot start a session: {problem}, then try again."),
        None => format!("No {setting} configured. Run 'gosling configure' first."),
    }
}

/// Matches the interactive `/model` rule, so `--model` and `GOSLING_MODEL`
/// can't send a blank or space-containing name to the provider verbatim.
fn validate_model_name(model_name: &str) -> Result<(), String> {
    if model_name.trim().is_empty() {
        return Err(
            "The model name is empty. Pass --model <name> or run 'gosling configure'.".to_string(),
        );
    }
    if model_name.contains(char::is_whitespace) {
        return Err(format!(
            "Model name '{model_name}' contains spaces or line breaks; model names cannot contain them."
        ));
    }
    Ok(())
}

struct ResolvedProviderConfig {
    provider_name: String,
    model_name: String,
    model_config: gosling_providers::model::ModelConfig,
}

fn resolve_provider_and_model(
    session_config: &SessionBuilderConfig,
    config: &Config,
    saved_provider: Option<String>,
    saved_model_config: Option<gosling_providers::model::ModelConfig>,
) -> Result<ResolvedProviderConfig, String> {
    let ignored_settings = [
        (session_config.provider.is_none() && saved_provider.is_none())
            .then(|| ignored_legacy_provider(config))
            .flatten(),
        (session_config.model.is_none() && saved_model_config.is_none())
            .then(|| ignored_legacy_model(config))
            .flatten(),
    ];
    for note in ignored_settings.into_iter().flatten() {
        eprintln!("{}", style(format!("Warning: {note}")).yellow());
    }

    let provider_name = session_config
        .provider
        .clone()
        .or(saved_provider)
        .or_else(|| config.get_gosling_provider().ok())
        .ok_or_else(|| missing_setting_error(config, "provider"))?;

    let model_name = session_config
        .model
        .clone()
        .or_else(|| saved_model_config.as_ref().map(|mc| mc.model_name.clone()))
        .or_else(|| config.get_gosling_model().ok())
        .ok_or_else(|| missing_setting_error(config, "model"))?;
    validate_model_name(&model_name)?;

    let model_config = if session_config.resume
        && saved_model_config
            .as_ref()
            .is_some_and(|mc| mc.model_name == model_name)
    {
        // The saved limit may itself have come from an earlier run's
        // GOSLING_CONTEXT_LIMIT, so a limit configured for this run replaces it.
        let context_limit = config
            .get_gosling_context_limit()
            .map_err(|e| format!("Failed to create model configuration: {e}"))?;
        let mut saved = saved_model_config
            .unwrap()
            .with_context_limit(context_limit);
        saved.normalize_effort_suffix();
        saved
    } else {
        gosling::model_config::model_config_from_user_config(&provider_name, &model_name)
            .map_err(|e| format!("Failed to create model configuration: {}", e))?
    };

    Ok(ResolvedProviderConfig {
        provider_name,
        model_name,
        model_config,
    })
}

/// The session `build_session` was handed that this start itself created —
/// a new session, or a fork — as opposed to one being resumed.
fn session_created_for_this_start(session_config: &SessionBuilderConfig) -> Option<String> {
    let created = session_config.fork || !(session_config.resume || session_config.no_session);
    created.then(|| session_config.session_id.clone()).flatten()
}

/// A new session or a fork created for this start becomes the user's only
/// once startup succeeds. A start that fails first removes it, so it cannot
/// linger empty (or as an orphaned copy) and be picked by a later `--resume`.
struct StartupGuard<'a> {
    session_manager: &'a gosling::session::SessionManager,
    created_session_id: Option<String>,
    pending_extensions: JoinSet<(usize, Result<(), ExtensionError>)>,
    ephemeral_state: Option<(
        tempfile::TempDir,
        gosling::providers::utils::LocalTranscriptSuppressionGuard,
    )>,
}

/// SQLite opens connections on their own threads. One that an interrupted start
/// abandoned can still create files here, which fails the first removal.
async fn remove_ephemeral_store(dir: tempfile::TempDir) -> std::io::Result<()> {
    let path = dir.keep();
    let give_up = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match std::fs::remove_dir_all(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(_) if tokio::time::Instant::now() < give_up => {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            result => return result,
        }
    }
}

impl StartupGuard<'_> {
    async fn discard_created_session(&mut self) {
        // Aborting and joining first drops extension processes still initializing
        // before an explicit exit could orphan them.
        self.pending_extensions.shutdown().await;
        // Explicit startup exits skip TempDir's destructor. Release SQLite's
        // file handles before removing a throwaway store, including on Windows.
        if self.ephemeral_state.is_some() {
            self.session_manager.shutdown().await;
        }
        if let Some((dir, _suppression)) = self.ephemeral_state.take() {
            if let Err(error) = remove_ephemeral_store(dir).await {
                output::render_error(&format!(
                    "Could not remove temporary session storage: {error}"
                ));
            }
        } else if let Some(session_id) = &self.created_session_id {
            let _ = self.session_manager.delete_session(session_id).await;
        }
    }

    async fn fail<T>(&mut self, message: &str) -> T {
        self.discard_created_session().await;
        output::render_error(message);
        process::exit(1)
    }
}

async fn resolve_session_id(
    session_config: &SessionBuilderConfig,
    startup: &mut StartupGuard<'_>,
    gosling_mode: GoslingMode,
) -> String {
    let session_manager = startup.session_manager;
    if session_config.no_session {
        let working_dir = match std::env::current_dir() {
            Ok(path) => path,
            Err(e) => {
                return startup
                    .fail(&format!("Could not get working directory: {e}"))
                    .await
            }
        };
        match session_manager
            .create_session(
                working_dir,
                "CLI Session".to_string(),
                SessionType::Hidden,
                gosling_mode,
            )
            .await
        {
            Ok(session) => session.id,
            Err(e) => {
                startup
                    .fail(&format!("Could not create session: {e}"))
                    .await
            }
        }
    } else if session_config.resume {
        if let Some(ref session_id) = session_config.session_id {
            match session_manager.get_session(session_id, false).await {
                Ok(session) if session.session_type == SessionType::Hidden => {
                    output::render_error(&format!(
                        "Cannot resume session {} - it is an internal session that is not resumable",
                        style(session_id).cyan()
                    ));
                    process::exit(1);
                }
                Ok(session) if session.archived_at.is_some() => {
                    restore_archived_session(session_manager, session_id).await;
                    session_id.clone()
                }
                Ok(_) => session_id.clone(),
                Err(error) if error.downcast_ref::<SessionNotFound>().is_some() => {
                    output::render_error(&format!(
                        "Cannot resume session {} - no such session exists",
                        style(session_id).cyan()
                    ));
                    process::exit(1);
                }
                Err(error) => {
                    output::render_error(&format!(
                        "Cannot resume session {}: {error}",
                        style(session_id).cyan()
                    ));
                    process::exit(1);
                }
            }
        } else {
            match session_manager.list_sessions().await {
                Ok(sessions) if !sessions.is_empty() => sessions[0].id.clone(),
                _ => {
                    output::render_error("Cannot resume - no previous sessions found");
                    process::exit(1);
                }
            }
        }
    } else {
        session_config.session_id.clone().unwrap()
    }
}

/// Archived sessions are hidden from `session list` and ACP refuses prompts to
/// them, so resuming one from the CLI restores it before the turn is appended.
async fn restore_archived_session(
    session_manager: &gosling::session::session_manager::SessionManager,
    session_id: &str,
) {
    if let Err(error) = session_manager
        .update(session_id)
        .archived_at(None)
        .apply()
        .await
    {
        output::render_error(&format!(
            "Cannot restore archived session {}: {error}",
            style(session_id).cyan()
        ));
        process::exit(1);
    }
    eprintln!("Session {session_id} was archived; restored it so you can continue.");
}

/// A turn that was killed mid-run is closed before the history is loaded, so
/// it is shown as interrupted and never merged into the next prompt.
async fn close_interrupted_turn(
    session_manager: &gosling::session::session_manager::SessionManager,
    session_id: &str,
) {
    let closed = match session_manager.recover_tool_operations(session_id).await {
        Ok(_) => session_manager.close_interrupted_turn(session_id).await,
        Err(e) => Err(e),
    };
    if let Err(e) = closed {
        output::render_error(&format!("Failed to close the interrupted turn: {}", e));
        process::exit(1);
    }
}

async fn handle_resumed_session_workdir(
    agent: &Agent,
    session_id: &str,
    interactive: bool,
    startup: &mut StartupGuard<'_>,
) {
    let session = match agent
        .config
        .session_manager
        .get_session(session_id, false)
        .await
    {
        Ok(session) => session,
        Err(e) => {
            startup
                .fail(&format!("Failed to read session metadata: {}", e))
                .await
        }
    };

    let current_workdir = match std::env::current_dir() {
        Ok(current_workdir) => current_workdir,
        Err(e) => {
            startup
                .fail(&format!("Failed to get current working directory: {}", e))
                .await
        }
    };
    if current_workdir == session.working_dir {
        return;
    }

    // The working directory of a session restricted to it (every imported
    // session) is the trust boundary its tools are held to, chosen when it
    // was created; resuming from somewhere else must not move that boundary.
    if session.restrict_tools_to_working_dirs {
        match std::env::set_current_dir(&session.working_dir) {
            Ok(()) => eprintln!(
                "{}",
                style(format!(
                    "This session is restricted to its working directory; switching to {}.",
                    session.working_dir.display()
                ))
                .yellow()
            ),
            Err(e) => eprintln!(
                "{}",
                style(format!(
                    "Warning: This session is restricted to its working directory {}, which \
                     cannot be entered ({e}); its tools stay limited to it.",
                    session.working_dir.display()
                ))
                .yellow()
            ),
        }
        return;
    }

    if interactive {
        let change_workdir = match cliclack::confirm(format!(
            "{} The original working directory of this session was set to {}. \
             Your current directory is {}. \
             Do you want to switch back to the original working directory?",
            style("WARNING:").yellow(),
            style(session.working_dir.display()).cyan(),
            style(current_workdir.display()).cyan(),
        ))
        .initial_value(true)
        .interact()
        {
            Ok(change_workdir) => change_workdir,
            Err(e) => {
                startup
                    .fail(&format!("Failed to get user input: {}", e))
                    .await
            }
        };

        if change_workdir {
            if !session.working_dir.exists() {
                output::render_error(&format!(
                    "Cannot switch to original working directory - {} no longer exists",
                    style(session.working_dir.display()).cyan()
                ));
            } else if let Err(e) = std::env::set_current_dir(&session.working_dir) {
                output::render_error(&format!(
                    "Failed to switch to original working directory: {}",
                    e
                ));
            }
        }
    } else {
        eprintln!(
            "{}",
            style(format!(
                "Warning: Working directory differs from session (current: {}, session: {}). \
                 Staying in current directory; the session's working directory is now {}.",
                current_workdir.display(),
                session.working_dir.display(),
                current_workdir.display()
            ))
            .yellow()
        );
    }

    // Tools resolve paths against the session's stored working_dir, not the
    // process cwd, so staying put must be persisted to take effect.
    let effective_workdir = std::env::current_dir().unwrap_or(current_workdir);
    if effective_workdir != session.working_dir {
        if let Err(e) = agent
            .config
            .session_manager
            .update(session_id)
            .working_dir(effective_workdir)
            .apply()
            .await
        {
            startup
                .fail(&format!(
                    "Failed to update session working directory: {}",
                    e
                ))
                .await
        }
    }
}

async fn collect_extension_configs(
    agent: &Agent,
    session_config: &SessionBuilderConfig,
    session_id: &str,
) -> Result<Vec<ExtensionConfig>, ExtensionError> {
    let (configured_extensions, mut config_keys): (Vec<ExtensionConfig>, HashSet<String>) =
        if session_config.resume {
            let resumed = EnabledExtensionsState::for_session(
                &agent.config.session_manager,
                session_id,
                Config::global(),
            )
            .await;
            for name in &resumed.removed_from_config {
                eprintln!(
                    "{}",
                    style(format!("Warning: {}", removed_from_config_message(name))).yellow()
                );
            }
            (
                resumed.extensions,
                resumed.config_keys.into_iter().collect(),
            )
        } else if session_config.no_profile {
            (Vec::new(), HashSet::new())
        } else {
            let configured = if let Ok(cwd) = std::env::current_dir() {
                resolve_extensions_for_new_session_for_cwd(None, &cwd)
            } else {
                // Can't determine the session's cwd (e.g. it was deleted out from under
                // the process) - fall back to the cwd-agnostic behavior rather than
                // guessing, so activation-scoped extensions just aren't excluded.
                resolve_extensions_for_new_session(None)
            };
            let config_keys = configured.iter().map(ExtensionConfig::key).collect();
            (configured, config_keys)
        };

    let cli_flag_extensions = parse_cli_flag_extensions(
        &session_config.extensions,
        &session_config.streamable_http_extensions,
        &session_config.builtins,
    );

    if !Config::global()
        .resolve_gosling_code_execution_runtime()
        .is_enabled()
    {
        for builtin_str in &session_config.builtins {
            if builtin_str
                .split(',')
                .any(|name| name_to_key(name.trim()) == "code_execution")
            {
                return Err(ExtensionError::ConfigError(code_mode_unavailable(
                    Config::global().get_gosling_code_execution_runtime(),
                )));
            }
        }
    }

    let mut session_scoped: Vec<ExtensionConfig> = Vec::new();
    if !session_config.no_profile && !session_config.resume {
        let project_root = std::env::current_dir().ok();
        session_scoped.extend(gosling::plugins::mcp_servers::enabled_plugin_mcp_servers(
            project_root.as_deref(),
        ));
    }
    session_scoped.extend(cli_flag_extensions.into_iter().map(|(_, cfg)| cfg));
    for extension in &session_scoped {
        config_keys.remove(&extension.key());
    }
    agent.set_config_extension_keys(config_keys).await;

    let mut all: Vec<ExtensionConfig> = configured_extensions;
    all.extend(session_scoped);
    Ok(all)
}

/// Why `--with-builtin code_execution` cannot start, given the runtime setting as read. The
/// runtime is disabled when the setting is absent or unreadable too, not only when it says so.
fn code_mode_unavailable(setting: Result<CodeExecutionRuntime, ConfigError>) -> String {
    let cause = match setting {
        Ok(_) => "the code execution runtime is disabled by GOSLING_CODE_EXECUTION_RUNTIME=disabled"
            .to_string(),
        Err(ConfigError::NotFound(_)) => {
            "the code execution runtime is off by default and GOSLING_CODE_EXECUTION_RUNTIME is not set"
                .to_string()
        }
        Err(error) => format!(
            "GOSLING_CODE_EXECUTION_RUNTIME is set to a value Gosling cannot use ({error}), so the \
             code execution runtime stays disabled"
        ),
    };
    format!(
        "Cannot start '--with-builtin code_execution': {cause}. Set \
         GOSLING_CODE_EXECUTION_RUNTIME=enabled and restart Gosling to use Code Mode."
    )
}

async fn resolve_and_load_extensions(
    agent: Agent,
    extensions: Vec<ExtensionConfig>,
    session_id: &str,
    startup: &mut StartupGuard<'_>,
) -> Arc<Agent> {
    for warning in gosling::config::get_warnings() {
        eprintln!("{}", style(format!("Warning: {}", warning)).yellow());
    }

    let extensions_to_load: Vec<(String, ExtensionConfig)> = extensions
        .into_iter()
        .map(|cfg| (cfg.name(), cfg))
        .collect();

    load_extensions(agent, extensions_to_load, session_id, startup).await
}

async fn configure_session_prompts(
    session: &CliSession,
    config: &Config,
    session_config: &SessionBuilderConfig,
    session_id: &str,
    startup: &mut StartupGuard<'_>,
) {
    if let Err(e) = session.agent.persist_extension_state(session_id).await {
        tracing::warn!("Failed to save extension state: {}", e);
    }

    if let Some(ref additional_prompt) = session_config.additional_system_prompt {
        session
            .agent
            .extend_system_prompt("additional".to_string(), additional_prompt.clone())
            .await;
    }

    let system_prompt_file: Option<String> =
        config.get_param("GOSLING_SYSTEM_PROMPT_FILE_PATH").ok();
    if let Some(ref path) = system_prompt_file {
        let override_prompt = match tokio::fs::read_to_string(path).await {
            Ok(override_prompt) => override_prompt,
            Err(e) => {
                startup
                    .fail(&format!(
                        "Failed to read system prompt file '{}': {}",
                        path, e
                    ))
                    .await
            }
        };
        session.agent.override_system_prompt(override_prompt).await;
    }
}

pub async fn build_session(session_config: SessionBuilderConfig) -> CliSession {
    #[cfg(feature = "telemetry")]
    gosling::posthog::set_session_context("cli", session_config.resume);

    let config = Config::global();
    // Tokio installs handlers on first poll. Register before creating a store
    // that a signal's default disposition would leave behind.
    let interactive = session_config.interactive;
    let mut interrupt = std::pin::pin!(async move {
        if interactive {
            let _ = tokio::signal::ctrl_c().await;
        } else {
            crate::signal::shutdown_signal().await;
        }
    });
    if session_config.no_session && futures::poll!(&mut interrupt).is_ready() {
        process::exit(130);
    }
    let (mut agent, ephemeral_state) = if session_config.no_session {
        let session_dir = tempfile::Builder::new()
            .prefix("gosling-no-session-")
            .tempdir()
            .unwrap_or_else(|e| {
                output::render_error(&format!("Could not create temporary session storage: {e}"));
                process::exit(1);
            });
        let transcript_suppression =
            gosling::providers::utils::suppress_local_transcript_persistence();
        let session_manager = Arc::new(gosling::session::SessionManager::new(
            session_dir.path().to_path_buf(),
        ));
        let agent_config = AgentConfig::new(
            session_manager,
            PermissionManager::instance(),
            config.effective_gosling_mode(),
            true,
            GoslingPlatform::GoslingCli,
        )
        .with_code_execution_runtime(config.resolve_gosling_code_execution_runtime());
        (
            Agent::with_config(agent_config),
            Some((session_dir, transcript_suppression)),
        )
    } else {
        (Agent::new(), None)
    };
    if let Some(problem) = agent.config.permission_manager.policy_problem() {
        eprintln!("Warning: {problem}");
    }
    if let Some(max_repetitions) = session_config.max_tool_repetitions {
        agent.set_max_tool_repetitions(max_repetitions);
    }

    let session_manager = agent.config.session_manager.clone();
    let mut startup = StartupGuard {
        session_manager: &session_manager,
        created_session_id: session_created_for_this_start(&session_config),
        ephemeral_state,
        pending_extensions: JoinSet::new(),
    };

    tokio::select! {
        biased;
        _ = &mut interrupt, if session_config.no_session => {
            startup.discard_created_session().await;
            process::exit(130)
        }
        session = finish_startup(session_config, agent, &mut startup) => session,
    }
}

async fn finish_startup(
    session_config: SessionBuilderConfig,
    agent: Agent,
    startup: &mut StartupGuard<'_>,
) -> CliSession {
    let config = Config::global();
    let session_manager = startup.session_manager;
    if session_config.container.is_some() {
        agent.set_container(session_config.container.clone()).await;
    }

    let (saved_provider, saved_model_config) = if session_config.resume {
        if let Some(ref session_id) = session_config.session_id {
            match session_manager.get_session(session_id, false).await {
                Ok(session_data) => (session_data.provider_name, session_data.model_config),
                Err(_) => (None, None),
            }
        } else {
            (None, None)
        }
    } else {
        (None, None)
    };

    let resolved = match resolve_provider_and_model(
        &session_config,
        config,
        saved_provider.clone(),
        saved_model_config,
    ) {
        Ok(resolved) => resolved,
        Err(message) => {
            let message = unknown_provider_error(&session_config, config, saved_provider)
                .await
                .unwrap_or(message);
            startup.fail(&message).await
        }
    };

    let session_id = resolve_session_id(&session_config, startup, agent.config.gosling_mode).await;

    if session_config.resume {
        close_interrupted_turn(session_manager, &session_id).await;
        handle_resumed_session_workdir(&agent, &session_id, session_config.interactive, startup)
            .await;
    }

    let extensions_for_provider =
        match collect_extension_configs(&agent, &session_config, &session_id).await {
            Ok(exts) => exts,
            Err(e) => {
                startup
                    .fail(&format!("Failed to collect extensions: {}", e))
                    .await
            }
        };

    let (new_provider, effective_provider_name, effective_model_name, effective_model_config) =
        match create(&resolved.provider_name, extensions_for_provider.clone()).await {
            Ok(provider) => (
                provider,
                resolved.provider_name.clone(),
                resolved.model_name.clone(),
                resolved.model_config.clone(),
            ),
            Err(e)
                if session_config.resume
                    && session_config.provider.is_none()
                    && is_provider_unavailable_error(&e) =>
            {
                let fallback_provider = match config.get_gosling_provider() {
                    Ok(fallback_provider) => fallback_provider,
                    Err(_) => {
                        startup
                            .fail(&missing_setting_error(config, "provider"))
                            .await
                    }
                };
                let fallback_model = match config.get_gosling_model() {
                    Ok(fallback_model) => fallback_model,
                    Err(_) => startup.fail(&missing_setting_error(config, "model")).await,
                };
                eprintln!(
                    "{}",
                    style(format!(
                        "Warning: Could not create the session's original provider '{}' ({}). \
                    Falling back to the default provider '{}'.",
                        resolved.provider_name, e, fallback_provider
                    ))
                    .yellow()
                );
                let fallback_model_config = match model_config_from_user_config(
                    fallback_provider.as_str(),
                    &fallback_model,
                ) {
                    Ok(fallback_model_config) => fallback_model_config,
                    Err(e) => {
                        startup
                            .fail(&format!("Failed to create model configuration: {}", e))
                            .await
                    }
                };
                match create(&fallback_provider, extensions_for_provider.clone()).await {
                    Ok(provider) => (
                        provider,
                        fallback_provider,
                        fallback_model,
                        fallback_model_config,
                    ),
                    Err(e2) => startup.fail(&format_provider_creation_error(&e2)).await,
                }
            }
            Err(e) => startup.fail(&format_provider_creation_error(&e)).await,
        };
    tracing::info!("🤖 Using model: {}", effective_model_name);

    if let Err(e) = agent
        .update_provider(new_provider, effective_model_config, &session_id)
        .await
    {
        startup
            .fail(&format!("Failed to initialize agent: {}", e))
            .await
    }

    let session_mode = if session_config.resume {
        match session_manager.get_session(&session_id, false).await {
            Ok(session) => session.gosling_mode,
            Err(e) => {
                startup
                    .fail(&format!("Failed to read session metadata: {}", e))
                    .await
            }
        }
    } else {
        agent.config.gosling_mode
    };
    if let Err(e) = agent.update_gosling_mode(session_mode, &session_id).await {
        startup
            .fail(&format!("Failed to set session mode: {}", e))
            .await
    }

    // Extensions are loaded after session creation because we may change directory when resuming
    let agent_ptr =
        resolve_and_load_extensions(agent, extensions_for_provider, &session_id, startup).await;

    let edit_mode = config
        .get_param::<String>("EDIT_MODE")
        .ok()
        .and_then(|edit_mode| match edit_mode.to_lowercase().as_str() {
            "emacs" => Some(EditMode::Emacs),
            "vi" => Some(EditMode::Vi),
            _ => {
                eprintln!("Invalid EDIT_MODE specified, defaulting to Emacs");
                None
            }
        });

    let debug_mode = session_config.debug || config.get_param("GOSLING_DEBUG").unwrap_or(false);

    let mut session = CliSession::new(
        Arc::try_unwrap(agent_ptr).unwrap_or_else(|_| panic!("There should be no more references")),
        session_id.clone(),
        debug_mode,
        session_config.max_turns,
        edit_mode,
        session_config.output_format.clone(),
        session_config.stats,
    )
    .await;
    session.quiet = session_config.quiet;

    configure_session_prompts(&session, config, &session_config, &session_id, startup).await;
    if let Some((session_dir, transcript_suppression)) = startup.ephemeral_state.take() {
        session.use_ephemeral_state(session_dir, transcript_suppression);
    }

    if !session_config.quiet && session_config.output_format == "text" {
        // A --no-session run lives in a throwaway store; its id can never be resumed.
        output::display_session_info(
            session_config.resume,
            session_config.fork,
            &effective_provider_name,
            &effective_model_name,
            &(!session_config.no_session).then_some(session_id),
        );
    }
    session
}

/// Whether a provider failed because Gosling could not read a stored secret, as
/// opposed to any of the other ways provider creation fails — a CLI that is not
/// installed, a session mode the agent does not offer, an unreachable endpoint.
/// Only the former is helped by the keychain guidance.
fn is_secret_storage_error(e: &anyhow::Error) -> bool {
    e.chain().any(|cause| {
        let msg = cause.to_string();
        msg.contains("keyring")
            || msg.contains("keychain")
            || msg.contains("secure storage")
            || msg.contains("Failed to fetch secret")
            || msg.contains("Configuration value not found")
    })
}

fn format_provider_creation_error(e: &anyhow::Error) -> String {
    if is_secret_storage_error(e) {
        format!(
            "{e}.\n\
             Please check your system keychain and run 'gosling configure' again.\n\
             If your system is unable to use the keyring, please try setting secret key(s) via environment variables.\n\
             For more info, see: https://gosling-docs.ai/docs/troubleshooting/#keychainkeyring-errors"
        )
    } else {
        format!("{e}.")
    }
}

fn is_provider_unavailable_error(e: &anyhow::Error) -> bool {
    let msg = e.to_string();
    msg.contains("is not set")
        || msg.contains("not configured")
        || msg.contains("Configuration value not found")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keychain_guidance_is_offered_only_for_secret_storage_failures() {
        let secret = anyhow::anyhow!(
            "invalid config: Failed to fetch secret 'MUNINN_MCP_BEARER_TOKEN' from config"
        );
        assert!(format_provider_creation_error(&secret).contains("system keychain"));

        // The failure that first surfaced this: codex-acp rejecting a session
        // mode has nothing to do with stored secrets.
        let unrelated = anyhow::anyhow!(
            "Requested mode 'full-access' not offered by agent. \
             Available modes: read-only, agent, agent-full-access"
        );
        let rendered = format_provider_creation_error(&unrelated);
        assert!(!rendered.contains("system keychain"));
        assert!(rendered.contains("not offered by agent"));
    }

    #[test]
    fn provider_creation_errors_carry_no_second_error_label() {
        assert_eq!(
            format_provider_creation_error(&anyhow::anyhow!("Unknown provider: bogus-prov")),
            "Unknown provider: bogus-prov."
        );
    }

    #[test]
    fn the_code_mode_gate_names_why_the_runtime_is_off() {
        let disabled = code_mode_unavailable(Ok(CodeExecutionRuntime::Disabled));
        assert!(disabled.contains("disabled by GOSLING_CODE_EXECUTION_RUNTIME=disabled"));

        let unset = code_mode_unavailable(Err(ConfigError::NotFound(
            "GOSLING_CODE_EXECUTION_RUNTIME".into(),
        )));
        assert!(unset.contains("off by default and GOSLING_CODE_EXECUTION_RUNTIME is not set"));
        assert!(!unset.contains("=disabled"));

        let invalid = code_mode_unavailable(Err(ConfigError::DeserializeError(
            "unknown variant `bogus`".into(),
        )));
        assert!(invalid.contains("unknown variant `bogus`"));
        assert!(!invalid.contains("=disabled"));

        for message in [disabled, unset, invalid] {
            assert!(message.contains("Set GOSLING_CODE_EXECUTION_RUNTIME=enabled"));
        }
    }

    #[test]
    fn keychain_guidance_follows_a_wrapped_cause() {
        let wrapped = anyhow::anyhow!("Failed to access keyring: entry not found")
            .context("could not create provider");
        assert!(format_provider_creation_error(&wrapped).contains("system keychain"));
    }

    #[test]
    fn test_session_builder_config_creation() {
        let config = SessionBuilderConfig {
            session_id: None,
            resume: false,
            fork: false,
            no_session: false,
            extensions: vec!["echo test".to_string()],
            streamable_http_extensions: vec![StreamableHttpOptions {
                url: "http://localhost:8080/mcp".to_string(),
                timeout: gosling::config::DEFAULT_EXTENSION_TIMEOUT,
            }],
            builtins: vec!["developer".to_string()],
            no_profile: false,
            additional_system_prompt: Some("Test prompt".to_string()),
            provider: None,
            model: None,
            debug: true,
            max_tool_repetitions: Some(5),
            max_turns: None,
            interactive: true,
            quiet: false,
            output_format: "text".to_string(),
            container: None,
            stats: false,
        };

        assert_eq!(config.extensions.len(), 1);
        assert_eq!(config.streamable_http_extensions.len(), 1);
        assert_eq!(config.builtins.len(), 1);
        assert!(config.debug);
        assert_eq!(config.max_tool_repetitions, Some(5));
        assert!(config.max_turns.is_none());
        assert!(config.interactive);
        assert!(!config.quiet);
    }

    #[test]
    fn test_session_builder_config_default() {
        let config = SessionBuilderConfig::default();

        assert!(config.session_id.is_none());
        assert!(!config.resume);
        assert!(!config.no_session);
        assert!(config.extensions.is_empty());
        assert!(config.streamable_http_extensions.is_empty());
        assert!(config.builtins.is_empty());
        assert!(!config.no_profile);
        assert!(config.additional_system_prompt.is_none());
        assert!(!config.debug);
        assert!(config.max_tool_repetitions.is_none());
        assert!(config.max_turns.is_none());
        assert!(!config.interactive);
        assert!(!config.quiet);
        assert!(!config.fork);
    }

    // GSL-PT-20260927-S04: the first GOSLING_CONTEXT_LIMIT used with a resumed
    // session was saved with it and every later value was ignored.
    #[test]
    fn resumed_session_uses_the_context_limit_configured_for_this_run() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.yaml");
        std::fs::write(
            &config_path,
            "GOSLING_PROVIDER: openai\nGOSLING_MODEL: playtest-model\n",
        )
        .unwrap();
        let config =
            Config::new_with_file_secrets(&config_path, dir.path().join("secrets.yaml")).unwrap();
        let resume = SessionBuilderConfig {
            resume: true,
            ..SessionBuilderConfig::default()
        };
        let saved = gosling_providers::model::ModelConfig::new("playtest-model")
            .with_context_limit(Some(10_000));
        let resolved_limit = |limit: Option<&str>| {
            let _env = env_lock::lock_env([("GOSLING_CONTEXT_LIMIT", limit)]);
            resolve_provider_and_model(
                &resume,
                &config,
                Some("openai".to_string()),
                Some(saved.clone()),
            )
            .expect("provider and model resolve")
            .model_config
            .context_limit
        };

        assert_eq!(resolved_limit(Some("50000")), Some(50_000));
        assert_eq!(resolved_limit(None), Some(10_000));
    }

    // GSL-PT-20260927-B13: an empty or space-containing --model / GOSLING_MODEL
    // was accepted and sent to the provider verbatim.
    #[test]
    fn blank_or_spaced_model_names_are_rejected_before_the_session_starts() {
        let dir = tempfile::tempdir().unwrap();
        let config_path = dir.path().join("config.yaml");
        std::fs::write(
            &config_path,
            "GOSLING_PROVIDER: openai\nGOSLING_MODEL: playtest-model\n",
        )
        .unwrap();
        let config =
            Config::new_with_file_secrets(&config_path, dir.path().join("secrets.yaml")).unwrap();
        let with_model = |model: Option<&str>| SessionBuilderConfig {
            model: model.map(str::to_string),
            ..SessionBuilderConfig::default()
        };
        let resolve = |session_config: &SessionBuilderConfig| {
            resolve_provider_and_model(session_config, &config, None, None)
        };

        let empty = resolve(&with_model(Some(""))).err().unwrap();
        assert!(empty.contains("model name is empty"), "{empty}");
        let spaced = resolve(&with_model(Some("bad model"))).err().unwrap();
        assert!(spaced.contains("spaces or line breaks"), "{spaced}");
        {
            let _env = env_lock::lock_env([("GOSLING_MODEL", Some(""))]);
            assert!(resolve(&with_model(None)).is_err());
        }

        assert_eq!(
            resolve(&with_model(Some("playtest-model-b")))
                .expect("a normal model name resolves")
                .model_name,
            "playtest-model-b"
        );
    }

    #[test]
    fn test_truncate_with_ellipsis() {
        assert_eq!(truncate_with_ellipsis("abc", 5), "abc");

        assert_eq!(truncate_with_ellipsis("abcde", 5), "abcde");

        assert_eq!(truncate_with_ellipsis("abcdef", 5), "abcde…");
        assert_eq!(truncate_with_ellipsis("hello world", 5), "hello…");

        assert_eq!(truncate_with_ellipsis("", 5), "");
    }

    #[test]
    fn only_new_sessions_and_forks_count_as_created_for_this_start() {
        let with_id = |resume: bool, fork: bool, no_session: bool| SessionBuilderConfig {
            session_id: Some("20260928_7".to_string()),
            resume,
            fork,
            no_session,
            ..SessionBuilderConfig::default()
        };

        let created = |config: SessionBuilderConfig| session_created_for_this_start(&config);
        assert_eq!(
            created(with_id(false, false, false)).as_deref(),
            Some("20260928_7")
        );
        assert_eq!(
            created(with_id(true, true, false)).as_deref(),
            Some("20260928_7")
        );
        assert_eq!(created(with_id(true, false, false)), None);
        assert_eq!(created(with_id(false, false, true)), None);
    }

    #[tokio::test]
    async fn a_failed_start_removes_an_open_ephemeral_store_before_exit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let manager = gosling::session::SessionManager::new(path.clone());
        manager.healthy().await.unwrap();
        let mut startup = StartupGuard {
            session_manager: &manager,
            pending_extensions: JoinSet::new(),
            created_session_id: None,
            ephemeral_state: Some((
                dir,
                gosling::providers::utils::suppress_local_transcript_persistence(),
            )),
        };

        startup.discard_created_session().await;

        assert!(!path.exists());
    }

    // An interrupted SQLite open finishes on its own thread and can add files
    // while the store is being deleted.
    #[tokio::test]
    async fn a_store_still_being_written_is_removed_once_the_writer_stops() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let manager = gosling::session::SessionManager::new(path.clone());
        let mut startup = StartupGuard {
            session_manager: &manager,
            pending_extensions: JoinSet::new(),
            created_session_id: None,
            ephemeral_state: Some((
                dir,
                gosling::providers::utils::suppress_local_transcript_persistence(),
            )),
        };
        let writer = std::thread::spawn({
            let path = path.clone();
            move || {
                let started = std::time::Instant::now();
                let mut index = 0;
                while started.elapsed() < std::time::Duration::from_millis(200)
                    && std::fs::write(path.join(format!("late-{index}")), "x").is_ok()
                {
                    index += 1;
                }
            }
        });
        std::thread::sleep(std::time::Duration::from_millis(20));

        startup.discard_created_session().await;
        writer.join().unwrap();

        assert!(!path.exists());
    }

    #[tokio::test]
    async fn a_failed_start_discards_only_the_session_it_created() {
        let temp = tempfile::tempdir().unwrap();
        let manager = gosling::session::SessionManager::new(temp.path().to_path_buf());
        let mut ids = Vec::new();
        for name in ["created", "resumed"] {
            ids.push(
                manager
                    .create_session(
                        temp.path().to_path_buf(),
                        name.to_string(),
                        SessionType::User,
                        GoslingMode::Auto,
                    )
                    .await
                    .unwrap()
                    .id,
            );
        }

        StartupGuard {
            session_manager: &manager,
            pending_extensions: JoinSet::new(),
            ephemeral_state: None,
            created_session_id: None,
        }
        .discard_created_session()
        .await;
        StartupGuard {
            session_manager: &manager,
            pending_extensions: JoinSet::new(),
            ephemeral_state: None,
            created_session_id: Some(ids[0].clone()),
        }
        .discard_created_session()
        .await;

        let remaining: Vec<String> = manager
            .list_all_sessions()
            .await
            .unwrap()
            .into_iter()
            .map(|session| session.id)
            .collect();
        assert_eq!(remaining, vec![ids[1].clone()]);
    }
}
