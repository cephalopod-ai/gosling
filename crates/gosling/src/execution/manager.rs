use crate::agents::mcp_client::GoslingMcpHostInfo;
use crate::agents::{Agent, AgentConfig, ExtensionLoadResult, GoslingPlatform};
use crate::config::permission::PermissionManager;
use crate::config::Config;
use crate::session::{SessionManager, SessionNameUpdate};
use anyhow::Result;
use lru::LruCache;
use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::{Arc, Weak};
use tokio::sync::{mpsc, Mutex, OnceCell, RwLock};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info};

pub const DEFAULT_MAX_SESSION: usize = 5;

static AGENT_MANAGER: OnceCell<Arc<AgentManager>> = OnceCell::const_new();

#[derive(Clone, Default)]
pub struct RuntimeContext {
    pub mcp_host_info: Option<GoslingMcpHostInfo>,
    pub use_login_shell_path: Option<bool>,
    pub session_name_update_tx: Option<mpsc::UnboundedSender<SessionNameUpdate>>,
}

pub struct AgentManagerGetResult {
    pub agent: Arc<Agent>,
    pub agent_created: bool,
    pub extension_results: Vec<ExtensionLoadResult>,
}

struct CachedAgent {
    agent: Arc<Agent>,
    scope: Option<blake3::Hash>,
}

// Another window can replace credentials or authorized folders without
// changing a session's provider name. Never reuse that stale agent for a send.
fn managed_scope(session: &crate::session::Session) -> Result<blake3::Hash> {
    let states = &session.extension_data.extension_states;
    let scope = serde_json::to_vec(&(
        session.session_type,
        &session.working_dir,
        &session.additional_working_dirs,
        session.restrict_tools_to_working_dirs,
        &session.workspace_context,
        &session.credential_profile_id,
        &session.credential_binding_id,
        states.get(crate::authentication::SESSION_AUTHENTICATION_KEY),
        states.get(crate::session::client_tool_policy::KEY),
        session
            .extension_data
            .get_extension_state("enabled_extensions", "v0"),
    ))?;
    Ok(blake3::hash(&scope))
}

pub struct AgentManager {
    owner: Option<Weak<Self>>,
    sessions: Arc<RwLock<LruCache<String, CachedAgent>>>,
    agent_config: AgentConfig,
    default_provider: Arc<RwLock<Option<Arc<dyn crate::providers::base::Provider>>>>,
    cancel_tokens: Arc<RwLock<HashMap<String, CancellationToken>>>,
    /// Per-session creation locks.  When `get_or_create_agent` misses the
    /// `sessions` cache it acquires the per-session lock before doing the
    /// expensive work (provider restore, MCP extension initialization) so
    /// concurrent callers for the same session never race into doing the
    /// work twice.  Entries are inserted on demand and pruned when the
    /// session is removed *or* evicted by the LRU; the underlying
    /// `Arc<Mutex<()>>` stays alive as long as any caller still holds it,
    /// even after the HashMap entry is removed.
    creation_locks: Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>,
    initializing_agents: Arc<std::sync::Mutex<HashMap<String, Weak<Agent>>>>,
    shutting_down: Arc<RwLock<bool>>,
}

struct InitializingAgentGuard {
    agents: Arc<std::sync::Mutex<HashMap<String, Weak<Agent>>>>,
    session_id: String,
}

impl Drop for InitializingAgentGuard {
    fn drop(&mut self) {
        self.agents
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.session_id);
    }
}

impl AgentManager {
    pub async fn new(agent_config: AgentConfig, max_sessions: Option<usize>) -> Result<Self> {
        let capacity = NonZeroUsize::new(max_sessions.unwrap_or(DEFAULT_MAX_SESSION))
            .unwrap_or_else(|| NonZeroUsize::new(DEFAULT_MAX_SESSION).unwrap());

        let manager = Self {
            owner: None,
            sessions: Arc::new(RwLock::new(LruCache::new(capacity))),
            agent_config,
            default_provider: Arc::new(RwLock::new(None)),
            cancel_tokens: Arc::new(RwLock::new(HashMap::new())),
            creation_locks: Arc::new(Mutex::new(HashMap::new())),
            initializing_agents: Arc::new(std::sync::Mutex::new(HashMap::new())),
            shutting_down: Arc::new(RwLock::new(false)),
        };

        Ok(manager)
    }

    pub(crate) async fn shared(
        agent_config: AgentConfig,
        max_sessions: Option<usize>,
    ) -> Result<Arc<Self>> {
        let mut manager = Self::new(agent_config, max_sessions).await?;
        Ok(Arc::new_cyclic(move |owner| {
            manager.owner = Some(owner.clone());
            manager
        }))
    }

    pub async fn instance() -> Result<Arc<Self>> {
        AGENT_MANAGER
            .get_or_try_init(|| async {
                let config = Config::global();
                let max_sessions = config
                    .get_gosling_max_active_agents()
                    .unwrap_or(DEFAULT_MAX_SESSION);
                let default_mode = config.effective_gosling_mode();
                let session_manager = Arc::new(SessionManager::instance());
                // Workspace sessions pin a credential profile that provider
                // construction resolves through this service; without it any
                // workspace session reached through this manager fails hard.
                let default_working_folder = std::env::var_os("GOSLING_WORKING_DIR")
                    .map(std::path::PathBuf::from)
                    .filter(|path| path.is_absolute())
                    .or_else(|| std::env::current_dir().ok())
                    .unwrap_or_else(|| std::path::PathBuf::from("/"));
                let workspace_service = Arc::new(
                    crate::workspace::WorkspaceService::initialize(
                        &crate::config::paths::Paths::data_dir(),
                        &default_working_folder,
                    )
                    .await?,
                );
                let agent_config = AgentConfig::new(
                    session_manager,
                    PermissionManager::instance(),
                    default_mode,
                    config.get_gosling_disable_session_naming().unwrap_or(false),
                    GoslingPlatform::GoslingDesktop,
                )
                .with_code_execution_runtime(config.resolve_gosling_code_execution_runtime())
                .with_workspace_service(workspace_service);
                Self::shared(agent_config, Some(max_sessions)).await
            })
            .await
            .cloned()
    }

    /// Get the shared SessionManager for session-only operations
    pub fn session_manager(&self) -> &SessionManager {
        self.agent_config.session_manager.as_ref()
    }

    pub async fn set_default_provider(&self, provider: Arc<dyn crate::providers::base::Provider>) {
        debug!("Setting default provider on AgentManager");
        *self.default_provider.write().await = Some(provider);
    }

    pub async fn get_or_create_agent(&self, session_id: String) -> Result<Arc<Agent>> {
        Ok(self
            .get_or_create_agent_with_runtime_context(session_id, RuntimeContext::default())
            .await?
            .agent)
    }

    /// An orchestrated turn has no operator present to approve a provider
    /// transition. Neither the caller nor the app default may supply one.
    pub(crate) async fn get_managed_agent(&self, session_id: &str) -> Result<Arc<Agent>> {
        let session = self
            .session_manager()
            .get_session(session_id, false)
            .await?;
        let name = session
            .provider_name
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("Managed session has no saved provider"))?;
        anyhow::ensure!(
            session.model_config.is_some(),
            "Managed session has no saved model"
        );
        anyhow::ensure!(
            !crate::authentication::session_authentication(&session.extension_data)?
                .provider_disconnected,
            "Managed session provider authentication is disconnected"
        );
        let agent = self
            .get_or_create_agent_inner(session_id.to_string(), RuntimeContext::default(), false)
            .await?
            .agent;
        let current = self
            .session_manager()
            .get_session_without_message_stats(session_id)
            .await?;
        let scope = managed_scope(&current)?;
        anyhow::ensure!(
            scope == managed_scope(&session)?
                && self
                    .sessions
                    .read()
                    .await
                    .peek(session_id)
                    .is_some_and(|entry| {
                        Arc::ptr_eq(&entry.agent, &agent) && entry.scope == Some(scope)
                    }),
            "Managed session permissions changed. Reload the session before sending work."
        );
        anyhow::ensure!(
            current.provider_name.as_deref() == Some(name)
                && agent.provider().await?.get_name() == name
                && agent.gosling_mode().await == current.gosling_mode,
            "Managed agent does not match its saved provider and permission mode"
        );
        Ok(agent)
    }

    /// Finds an agent without waiting for its provider or MCP authentication.
    pub(crate) async fn get_agent_if_loaded_or_initializing(
        &self,
        session_id: &str,
    ) -> Option<Arc<Agent>> {
        let initializing = self
            .initializing_agents
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .and_then(Weak::upgrade);
        if initializing.is_some() {
            return initializing;
        }
        // Creation publishes to the cache before removing its initializing entry.
        self.sessions
            .read()
            .await
            .peek(session_id)
            .map(|entry| entry.agent.clone())
    }

    pub async fn get_or_create_agent_with_runtime_context(
        &self,
        session_id: String,
        runtime_context: RuntimeContext,
    ) -> Result<AgentManagerGetResult> {
        self.get_or_create_agent_inner(session_id, runtime_context, true)
            .await
    }

    async fn get_or_create_agent_inner(
        &self,
        session_id: String,
        runtime_context: RuntimeContext,
        allow_provider_fallback: bool,
    ) -> Result<AgentManagerGetResult> {
        // Keep the read guard for the whole creation path so shutdown's write
        // guard cannot drain the cache while a new agent is still being built.
        let shutting_down = self.shutting_down.read().await;
        if *shutting_down {
            anyhow::bail!("Agent manager is shutting down");
        }

        // Fast path: agent already cached.
        {
            let mut sessions = self.sessions.write().await;
            if let Some(existing) = sessions.get(&session_id) {
                return Ok(AgentManagerGetResult {
                    agent: Arc::clone(&existing.agent),
                    agent_created: false,
                    extension_results: Vec::new(),
                });
            }
        }

        // Slow path: serialize creation per session so concurrent callers
        // (e.g. start_agent's background extension-loading task and a
        // resume_agent request racing through the frontend) cannot each
        // construct their own Agent and independently send `initialize` to
        // every MCP server.  See issue #9031.
        let creation_lock = {
            let mut locks = self.creation_locks.lock().await;
            Arc::clone(
                locks
                    .entry(session_id.clone())
                    .or_insert_with(|| Arc::new(Mutex::new(()))),
            )
        };
        let creation_guard = creation_lock.lock().await;

        // Funnel the fallible work through a helper so we can prune the
        // per-session creation lock on every error exit.  Without this
        // the provider-setup path (update_provider / update_mode) could
        // bail out via `?`, leaving a permanent `creation_locks` entry
        // for a session that never made it into the LRU cache and that
        // no one will ever call `remove_session` on.
        let result = self
            .create_agent_locked(&session_id, runtime_context, allow_provider_fallback)
            .await;

        if result.is_err() {
            // Release BOTH the guard and our local Arc clone of the
            // creation lock before pruning.  `prune_creation_lock`
            // gates removal on `Arc::strong_count == 1`; if we kept
            // `creation_lock` alive the count would still be at least
            // two (HashMap + this local) and the failed session would
            // leak its lock entry forever.  In-flight waiters keep the
            // Arc alive on their own and prune correctly skips while
            // they hold it.
            drop(creation_guard);
            drop(creation_lock);
            self.prune_creation_lock(&session_id).await;
        }

        result
    }

    /// Slow-path body for `get_or_create_agent`.  Must be called with the
    /// per-session creation lock held by the caller.
    async fn create_agent_locked(
        &self,
        session_id: &str,
        runtime_context: RuntimeContext,
        allow_provider_fallback: bool,
    ) -> Result<AgentManagerGetResult> {
        // Re-check under the creation lock: another caller may have
        // finished creating the agent while we were waiting.
        {
            let mut sessions = self.sessions.write().await;
            if let Some(existing) = sessions.get(session_id) {
                return Ok(AgentManagerGetResult {
                    agent: Arc::clone(&existing.agent),
                    agent_created: false,
                    extension_results: Vec::new(),
                });
            }
        }

        let mut mode = self.agent_config.gosling_mode;
        if let Ok(session) = self
            .agent_config
            .session_manager
            .get_session(session_id, false)
            .await
        {
            mode = session.gosling_mode;
            info!(gosling_mode = %mode, session_id = %session_id, "Session loaded");
        }

        let mut config = self.agent_config.clone();
        config.gosling_mode = mode;
        config.mcp_host_info = runtime_context.mcp_host_info;
        config.use_login_shell_path = runtime_context.use_login_shell_path;
        config.session_name_update_tx = runtime_context.session_name_update_tx;
        let agent = Arc::new(Agent::with_manager(config, self.owner.clone()));
        self.initializing_agents
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(session_id.to_string(), Arc::downgrade(&agent));
        let _initializing = InitializingAgentGuard {
            agents: Arc::clone(&self.initializing_agents),
            session_id: session_id.to_string(),
        };
        let mut extension_results = Vec::new();
        let mut scope = None;

        if let Ok(session) = self
            .agent_config
            .session_manager
            .get_session(session_id, false)
            .await
        {
            scope = Some(managed_scope(&session)?);
            if session.provider_name.is_some() {
                info!(
                    "Restoring evicted session {} (provider: {:?})",
                    session_id, session.provider_name
                );
                if let Err(e) = agent
                    .restore_provider_with_fallback(&session, allow_provider_fallback)
                    .await
                {
                    if !allow_provider_fallback
                        || crate::session::client_tool_policy::is_bounded(&session)
                        || session.credential_profile_id.is_some()
                        || !crate::authentication::session_authentication(&session.extension_data)?
                            .extensions
                            .is_empty()
                    {
                        return Err(e);
                    }
                    tracing::warn!(
                        "Failed to restore provider for session {}: {}",
                        session_id,
                        e
                    );
                }
            }
            extension_results = agent.load_extensions_from_session(&session).await;
        }

        let session = self
            .agent_config
            .session_manager
            .get_session(session_id, false)
            .await?;
        let authentication =
            crate::authentication::session_authentication(&session.extension_data)?;
        if allow_provider_fallback
            && agent.provider().await.is_err()
            && !authentication.provider_disconnected
        {
            if let Some(provider) = &*self.default_provider.read().await {
                let config = crate::config::Config::global();
                let model_config = config
                    .get_gosling_provider()
                    .ok()
                    .zip(config.get_gosling_model().ok())
                    .and_then(|(provider_name, model_name)| {
                        crate::model_config::model_config_from_user_config(
                            &provider_name,
                            &model_name,
                        )
                        .ok()
                    })
                    .unwrap_or_else(|| gosling_providers::model::ModelConfig::new("unknown"));
                agent
                    .update_provider(Arc::clone(provider), model_config, session_id)
                    .await?;
            }
        }

        let mut sessions = self.sessions.write().await;
        if let Some(existing) = sessions.get(session_id) {
            return Ok(AgentManagerGetResult {
                agent: Arc::clone(&existing.agent),
                agent_created: false,
                extension_results: Vec::new(),
            });
        }
        // Don't let the LRU evict a session whose agent still has a turn in
        // flight: get_or_create_agent would then build a second agent for
        // that same session_id from its last-persisted (stale) state while
        // the evicted agent's turn is still running, and whichever one
        // persists extension_data last silently clobbers the other's
        // updates. Promote busy LRU-tail candidates (bounded by cache size,
        // so this can't loop forever) so an idle entry gets evicted instead.
        if sessions.len() >= sessions.cap().get() {
            let mut candidates_checked = 0;
            while candidates_checked < sessions.len() {
                let Some((candidate_id, _)) = sessions.peek_lru() else {
                    break;
                };
                let candidate_id = candidate_id.clone();
                if !self.is_session_busy(&candidate_id).await {
                    break;
                }
                sessions.promote(&candidate_id);
                candidates_checked += 1;
            }
        }

        // `push` returns the LRU-evicted entry when the cache is at
        // capacity, which `put` does not surface. We need the evicted entry
        // both to prune its creation lock and to await extension cleanup when
        // the cache owns the agent's final reference.
        let evicted = sessions.push(
            session_id.to_string(),
            CachedAgent {
                agent: agent.clone(),
                scope,
            },
        );
        drop(sessions);

        if let Some((evicted_id, evicted)) = evicted {
            self.prune_creation_lock(&evicted_id).await;
            if Arc::strong_count(&evicted.agent) == 1 {
                evicted.agent.shutdown().await;
            }
        }

        Ok(AgentManagerGetResult {
            agent,
            agent_created: true,
            extension_results,
        })
    }

    /// Drop the per-session creation lock for `session_id` if no other
    /// caller is currently holding a clone of its `Arc`.  Holding the
    /// `creation_locks` mutex while we both check `Arc::strong_count` and
    /// remove guarantees no new waiter can race in between the check and
    /// the removal: any new caller would need to acquire the outer mutex
    /// first to clone the inner `Arc`.
    ///
    /// If a waiter is still in flight (strong_count > 1) we leave the
    /// entry in place so the in-flight callers continue to serialize
    /// through the same lock; a later removal or eviction will sweep it.
    async fn prune_creation_lock(&self, session_id: &str) {
        let mut locks = self.creation_locks.lock().await;
        let in_use = locks
            .get(session_id)
            .is_some_and(|lock| Arc::strong_count(lock) > 1);
        if !in_use {
            locks.remove(session_id);
        }
    }

    pub async fn remove_session(&self, session_id: &str) -> Result<()> {
        if let Some(token) = self.cancel_tokens.write().await.remove(session_id) {
            token.cancel();
        }
        let mut sessions = self.sessions.write().await;
        let removed = sessions
            .pop(session_id)
            .ok_or_else(|| anyhow::anyhow!("Session {} not found", session_id))?;
        drop(sessions);
        removed.agent.shutdown().await;
        // Best-effort prune of the per-session creation lock so the
        // HashMap doesn't grow unbounded.  Any caller still holding a
        // clone of the Arc keeps the underlying Mutex alive until it
        // releases its guard.
        self.prune_creation_lock(session_id).await;
        info!("Removed session {}", session_id);
        Ok(())
    }

    pub async fn remove_session_if_loaded(&self, session_id: &str) -> Result<()> {
        if let Some(token) = self.cancel_tokens.write().await.remove(session_id) {
            token.cancel();
        }
        let mut sessions = self.sessions.write().await;
        let Some(removed) = sessions.pop(session_id) else {
            return Ok(());
        };
        drop(sessions);
        removed.agent.shutdown().await;
        self.prune_creation_lock(session_id).await;
        info!("Removed session {}", session_id);
        Ok(())
    }

    pub async fn shutdown(&self) {
        let mut shutting_down = self.shutting_down.write().await;
        if *shutting_down {
            return;
        }
        *shutting_down = true;

        let cancel_tokens = std::mem::take(&mut *self.cancel_tokens.write().await);
        for token in cancel_tokens.into_values() {
            token.cancel();
        }

        let agents = {
            let mut sessions = self.sessions.write().await;
            let mut agents = Vec::with_capacity(sessions.len());
            while let Some((_, entry)) = sessions.pop_lru() {
                agents.push(entry.agent);
            }
            agents
        };
        self.creation_locks.lock().await.clear();

        futures::future::join_all(agents.iter().map(|agent| agent.shutdown())).await;
    }

    pub async fn has_session(&self, session_id: &str) -> bool {
        self.sessions.read().await.contains(session_id)
    }

    pub async fn session_count(&self) -> usize {
        self.sessions.read().await.len()
    }

    /// Atomically check if busy and register a cancel token. Returns Err if already busy.
    pub async fn try_register_cancel_token(
        &self,
        session_id: &str,
        token: CancellationToken,
    ) -> Result<()> {
        let mut tokens = self.cancel_tokens.write().await;
        if tokens.contains_key(session_id) {
            anyhow::bail!("Session '{}' is currently busy", session_id);
        }
        tokens.insert(session_id.to_string(), token);
        Ok(())
    }

    /// Remove the cancellation token for a session (called when reply finishes)
    pub async fn unregister_cancel_token(&self, session_id: &str) {
        self.cancel_tokens.write().await.remove(session_id);
    }

    /// Cancel a running agent by triggering its cancellation token
    pub async fn cancel_session(&self, session_id: &str) -> Result<()> {
        let tokens = self.cancel_tokens.read().await;
        let token = tokens
            .get(session_id)
            .ok_or_else(|| anyhow::anyhow!("No active operation for session {}", session_id))?;
        token.cancel();
        Ok(())
    }

    /// Check if a session has an active reply in progress
    pub async fn is_session_busy(&self, session_id: &str) -> bool {
        let tokens = self.cancel_tokens.read().await;
        tokens.contains_key(session_id)
    }

    /// List session IDs that currently have active agents loaded
    pub async fn list_active_session_ids(&self) -> Vec<String> {
        self.sessions
            .read()
            .await
            .iter()
            .map(|(id, _)| id.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use tempfile::TempDir;
    use tokio_util::sync::CancellationToken;

    use test_case::test_case;

    use crate::agents::{AgentConfig, GoslingPlatform};
    use crate::config::permission::PermissionManager;
    use crate::config::GoslingMode;
    use crate::execution::SessionExecutionMode;
    use crate::session::SessionManager;

    use super::AgentManager;

    async fn create_test_manager(temp_dir: &TempDir) -> AgentManager {
        let session_manager = Arc::new(SessionManager::new(temp_dir.path().to_path_buf()));
        let agent_config = AgentConfig::new(
            session_manager,
            PermissionManager::instance(),
            GoslingMode::default(),
            false,
            GoslingPlatform::GoslingDesktop,
        );
        AgentManager::new(agent_config, Some(100)).await.unwrap()
    }

    /// An agent is only built for a saved session.
    async fn saved_session(manager: &AgentManager) -> String {
        manager
            .session_manager()
            .create_session(
                std::env::temp_dir(),
                "agent manager test".into(),
                crate::session::SessionType::Hidden,
                GoslingMode::default(),
            )
            .await
            .unwrap()
            .id
    }

    async fn saved_sessions(manager: &AgentManager, count: usize) -> Vec<String> {
        let mut ids = Vec::with_capacity(count);
        for _ in 0..count {
            ids.push(saved_session(manager).await);
        }
        ids
    }

    #[test]
    fn test_execution_mode_constructors() {
        assert_eq!(
            SessionExecutionMode::chat(),
            SessionExecutionMode::Interactive
        );
        assert_eq!(
            SessionExecutionMode::scheduled(),
            SessionExecutionMode::Background
        );

        let parent = "parent-123".to_string();
        assert_eq!(
            SessionExecutionMode::task(parent.clone()),
            SessionExecutionMode::SubTask {
                parent_session: parent
            }
        );
    }

    #[tokio::test]
    async fn managed_restore_does_not_adopt_defaults_or_change_an_unavailable_provider() {
        let temp_dir = TempDir::new().unwrap();
        let manager = create_test_manager(&temp_dir).await;
        let sessions = manager.session_manager();
        let target = sessions
            .create_session(
                temp_dir.path().to_path_buf(),
                "Managed target".into(),
                crate::session::SessionType::User,
                GoslingMode::Auto,
            )
            .await
            .unwrap();
        assert!(manager.get_managed_agent(&target.id).await.is_err());
        sessions
            .update(&target.id)
            .provider_name("missing-managed-provider")
            .model_config(gosling_providers::model::ModelConfig::new("original"))
            .apply()
            .await
            .unwrap();
        assert!(manager.get_managed_agent(&target.id).await.is_err());
        let saved = sessions.get_session(&target.id, false).await.unwrap();
        assert_eq!(
            saved.provider_name.as_deref(),
            Some("missing-managed-provider")
        );
        assert_eq!(saved.model_config.unwrap().model_name, "original");
        assert!(manager
            .get_agent_if_loaded_or_initializing(&target.id)
            .await
            .is_none());
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn managed_restore_reuses_only_the_loaded_credential_and_folder_scope() {
        use crate::session::extension_data::{
            EnabledExtensionsState, ExtensionData, ExtensionState,
        };
        let _env = env_lock::lock_env([
            ("OPENAI_API_KEY", Some("test-key")),
            ("OPENAI_HOST", Some("http://127.0.0.1:1")),
        ]);
        let temp_dir = TempDir::new().unwrap();
        let manager = create_test_manager(&temp_dir).await;
        let sessions = manager.session_manager();
        let target = sessions
            .create_session(
                temp_dir.path().to_path_buf(),
                "Managed target".into(),
                crate::session::SessionType::User,
                GoslingMode::Auto,
            )
            .await
            .unwrap();
        let mut data = ExtensionData::new();
        EnabledExtensionsState::new(vec![])
            .to_extension_data(&mut data)
            .unwrap();
        sessions
            .update(&target.id)
            .provider_name("openai")
            .model_config(gosling_providers::model::ModelConfig::new("gpt-4o"))
            .extension_data(data)
            .apply()
            .await
            .unwrap();
        let live = manager.get_managed_agent(&target.id).await.unwrap();
        assert!(Arc::ptr_eq(
            &live,
            &manager.get_managed_agent(&target.id).await.unwrap()
        ));
        sessions
            .update(&target.id)
            .restrict_tools_to_working_dirs(true)
            .apply()
            .await
            .unwrap();
        assert!(manager.get_managed_agent(&target.id).await.is_err());
        sessions
            .update(&target.id)
            .restrict_tools_to_working_dirs(false)
            .credential_profile_snapshot("new-profile".into(), "Changed".into())
            .apply()
            .await
            .unwrap();
        assert!(manager.get_managed_agent(&target.id).await.is_err());
        manager.shutdown().await;
    }

    #[tokio::test]
    async fn test_session_isolation() {
        let temp_dir = TempDir::new().unwrap();
        let manager = create_test_manager(&temp_dir).await;

        let session1 = saved_session(&manager).await;
        let session2 = saved_session(&manager).await;

        let agent1 = manager.get_or_create_agent(session1.clone()).await.unwrap();

        let agent2 = manager.get_or_create_agent(session2.clone()).await.unwrap();

        // Different sessions should have different agents
        assert!(!Arc::ptr_eq(&agent1, &agent2));

        // Getting the same session should return the same agent
        let agent1_again = manager.get_or_create_agent(session1).await.unwrap();

        assert!(Arc::ptr_eq(&agent1, &agent1_again));
    }

    #[tokio::test]
    async fn test_session_limit() {
        let temp_dir = TempDir::new().unwrap();
        let manager = create_test_manager(&temp_dir).await;

        let sessions = saved_sessions(&manager, 100).await;

        for session in &sessions {
            manager.get_or_create_agent(session.clone()).await.unwrap();
        }

        // Create a new session after cleanup
        let new_session = saved_session(&manager).await;
        let _new_agent = manager.get_or_create_agent(new_session).await.unwrap();

        assert_eq!(manager.session_count().await, 100);
    }

    #[tokio::test]
    async fn test_remove_session() {
        let temp_dir = TempDir::new().unwrap();
        let manager = create_test_manager(&temp_dir).await;
        let session = saved_session(&manager).await;

        manager.get_or_create_agent(session.clone()).await.unwrap();
        assert!(manager.has_session(&session).await);

        manager.remove_session(&session).await.unwrap();
        assert!(!manager.has_session(&session).await);

        assert!(manager.remove_session(&session).await.is_err());
    }

    #[tokio::test]
    async fn test_remove_session_if_loaded() {
        let temp_dir = TempDir::new().unwrap();
        let manager = create_test_manager(&temp_dir).await;
        let session = saved_session(&manager).await;

        manager.remove_session_if_loaded(&session).await.unwrap();

        manager.get_or_create_agent(session.clone()).await.unwrap();
        manager.remove_session_if_loaded(&session).await.unwrap();
        assert!(!manager.has_session(&session).await);
        manager.remove_session_if_loaded(&session).await.unwrap();
    }

    #[tokio::test]
    async fn test_shutdown_cancels_work_and_drains_agents() {
        let temp_dir = TempDir::new().unwrap();
        let manager = create_test_manager(&temp_dir).await;
        let session = saved_session(&manager).await;
        let token = CancellationToken::new();

        manager.get_or_create_agent(session.clone()).await.unwrap();
        manager
            .try_register_cancel_token(&session, token.clone())
            .await
            .unwrap();

        manager.shutdown().await;

        assert!(token.is_cancelled());
        assert_eq!(manager.session_count().await, 0);
        assert!(manager.cancel_tokens.read().await.is_empty());
        assert!(manager.creation_locks.lock().await.is_empty());
        assert!(manager
            .get_or_create_agent("late-session".to_string())
            .await
            .is_err());
    }

    #[tokio::test]
    async fn test_concurrent_access() {
        let temp_dir = TempDir::new().unwrap();
        let manager = Arc::new(create_test_manager(&temp_dir).await);
        let session = saved_session(&manager).await;

        let mut handles = vec![];
        for _ in 0..10 {
            let mgr = Arc::clone(&manager);
            let sess = session.clone();
            handles.push(tokio::spawn(async move {
                mgr.get_or_create_agent(sess).await.unwrap()
            }));
        }

        let agents: Vec<_> = futures::future::join_all(handles)
            .await
            .into_iter()
            .map(|r| r.unwrap())
            .collect();

        for agent in &agents[1..] {
            assert!(Arc::ptr_eq(&agents[0], agent));
        }

        assert_eq!(manager.session_count().await, 1);
    }

    #[tokio::test]
    async fn test_concurrent_session_creation_race_condition() {
        // Test that concurrent attempts to create the same new session ID
        // result in only one agent being created (tests double-check pattern)
        let temp_dir = TempDir::new().unwrap();
        let manager = Arc::new(create_test_manager(&temp_dir).await);
        let session_id = saved_session(&manager).await;

        // Spawn multiple tasks trying to create the same NEW session simultaneously
        let mut handles = vec![];
        for _ in 0..20 {
            let sess = session_id.clone();
            let mgr_clone = Arc::clone(&manager);
            handles.push(tokio::spawn(async move {
                mgr_clone.get_or_create_agent(sess).await.unwrap()
            }));
        }

        // Collect all agents
        let agents: Vec<_> = futures::future::join_all(handles)
            .await
            .into_iter()
            .map(|r| r.unwrap())
            .collect();

        for agent in &agents[1..] {
            assert!(
                Arc::ptr_eq(&agents[0], agent),
                "All concurrent requests should get the same agent"
            );
        }
        assert_eq!(manager.session_count().await, 1);
    }

    #[tokio::test]
    async fn test_eviction_updates_last_used() {
        // Test that accessing a session updates its last_used timestamp
        // and affects eviction order
        let temp_dir = TempDir::new().unwrap();
        let manager = create_test_manager(&temp_dir).await;

        let sessions = saved_sessions(&manager, 100).await;

        for session in &sessions {
            manager.get_or_create_agent(session.clone()).await.unwrap();
            // Small delay to ensure different timestamps
            tokio::time::sleep(tokio::time::Duration::from_millis(10)).await;
        }

        // Access the first session again to update its last_used
        tokio::time::sleep(tokio::time::Duration::from_millis(10)).await;
        manager
            .get_or_create_agent(sessions[0].clone())
            .await
            .unwrap();

        // Now create a 101st session - should evict session2 (least recently used)
        let session101 = saved_session(&manager).await;
        manager
            .get_or_create_agent(session101.clone())
            .await
            .unwrap();

        assert!(manager.has_session(&sessions[0]).await);
        assert!(!manager.has_session(&sessions[1]).await);
        assert!(manager.has_session(&session101).await);
    }

    #[tokio::test]
    async fn test_remove_nonexistent_session_error() {
        // Test that removing a nonexistent session returns an error
        let temp_dir = TempDir::new().unwrap();
        let manager = create_test_manager(&temp_dir).await;
        let session = String::from("never-created");

        let result = manager.remove_session(&session).await;
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("not found"));
    }

    #[tokio::test]
    async fn test_remove_session_prunes_creation_lock() {
        // remove_session must drop the per-session creation lock so the
        // HashMap doesn't grow unboundedly.
        let temp_dir = TempDir::new().unwrap();
        let manager = create_test_manager(&temp_dir).await;
        let session = saved_session(&manager).await;

        manager.get_or_create_agent(session.clone()).await.unwrap();
        assert_eq!(manager.creation_locks.lock().await.len(), 1);

        manager.remove_session(&session).await.unwrap();
        assert!(
            manager.creation_locks.lock().await.is_empty(),
            "remove_session must prune the creation lock for the removed session"
        );
    }

    #[tokio::test]
    async fn test_failed_creation_prunes_creation_lock() {
        // Regression test for the Codex review note on PR #9357: when the
        // provider-setup path in `create_agent_locked` returns Err, the
        // outer `get_or_create_agent` must also drop its local Arc clone
        // of the creation lock before pruning.  Otherwise
        // `Arc::strong_count` stays > 1 and the failed session leaks a
        // permanent entry in `creation_locks`.
        use async_trait::async_trait;
        use rmcp::model::Tool;

        use crate::conversation::message::Message;
        use crate::providers::base::{MessageStream, Provider};
        use gosling_providers::conversation::token_usage::{ProviderUsage, Usage};
        use gosling_providers::errors::ProviderError;
        use gosling_providers::model::ModelConfig;

        struct FailingProvider;

        #[async_trait]
        impl Provider for FailingProvider {
            fn get_name(&self) -> &str {
                "failing-test-provider"
            }

            async fn stream(
                &self,
                _model_config: &ModelConfig,
                _system: &str,
                _messages: &[Message],
                _tools: &[Tool],
            ) -> std::result::Result<MessageStream, ProviderError> {
                Ok(crate::providers::base::stream_from_single_message(
                    Message::assistant().with_text("unused"),
                    ProviderUsage::new("failing-test-provider".into(), Usage::default()),
                ))
            }

            async fn update_mode(
                &self,
                _session_id: &str,
                _mode: GoslingMode,
            ) -> std::result::Result<(), ProviderError> {
                Err(ProviderError::ExecutionError(
                    "intentional failure for test".into(),
                ))
            }
        }

        let temp_dir = TempDir::new().unwrap();
        let manager = create_test_manager(&temp_dir).await;
        manager
            .set_default_provider(Arc::new(FailingProvider))
            .await;

        let session_id = saved_session(&manager).await;
        let result = manager.get_or_create_agent(session_id.clone()).await;

        assert!(
            result.is_err(),
            "expected provider mode-update failure to propagate"
        );
        assert!(
            manager.creation_locks.lock().await.is_empty(),
            "creation_locks must be empty after a failed agent creation"
        );
        assert!(
            !manager.has_session(&session_id).await,
            "failed creation must not insert into the LRU cache"
        );
    }

    #[tokio::test]
    async fn test_lru_eviction_prunes_creation_lock() {
        // Sessions can disappear from the LRU cache without going through
        // remove_session.  When that happens the matching creation lock
        // must also be pruned, otherwise long-lived processes that churn
        // through many session IDs would accumulate stale lock entries
        // even though only `max_sessions` agents remain cached.
        let temp_dir = TempDir::new().unwrap();
        let session_manager = Arc::new(SessionManager::new(temp_dir.path().to_path_buf()));
        let agent_config = AgentConfig::new(
            session_manager,
            PermissionManager::instance(),
            GoslingMode::default(),
            false,
            GoslingPlatform::GoslingDesktop,
        );
        let manager = AgentManager::new(agent_config, Some(2)).await.unwrap();
        let [a, b, c]: [String; 3] = saved_sessions(&manager, 3).await.try_into().unwrap();

        manager.get_or_create_agent(a.clone()).await.unwrap();
        manager.get_or_create_agent(b.clone()).await.unwrap();
        assert_eq!(manager.creation_locks.lock().await.len(), 2);

        // Inserting a third session evicts the LRU entry ("a").
        manager.get_or_create_agent(c.clone()).await.unwrap();

        let locks = manager.creation_locks.lock().await;
        assert_eq!(
            locks.len(),
            2,
            "creation_locks must stay bounded by max_sessions after LRU eviction"
        );
        assert!(
            !locks.contains_key(&a),
            "LRU-evicted session's creation lock should be pruned"
        );
        assert!(locks.contains_key(&b));
        assert!(locks.contains_key(&c));
    }

    #[tokio::test]
    async fn test_lru_eviction_skips_a_busy_session() {
        // "a" is the actual LRU tail (oldest), but it has a turn in flight
        // (a registered cancel token). Evicting it here would let a later
        // get_or_create_agent("a") build a second agent from "a"'s
        // last-persisted state while the original is still running, and
        // whichever one persists extension_data last would silently
        // clobber the other's updates (CON-001). "a" must be promoted out
        // of eviction position and "b" (idle) evicted instead.
        let temp_dir = TempDir::new().unwrap();
        let session_manager = Arc::new(SessionManager::new(temp_dir.path().to_path_buf()));
        let agent_config = AgentConfig::new(
            session_manager,
            PermissionManager::instance(),
            GoslingMode::default(),
            false,
            GoslingPlatform::GoslingDesktop,
        );
        let manager = AgentManager::new(agent_config, Some(2)).await.unwrap();
        let [a, b, c]: [String; 3] = saved_sessions(&manager, 3).await.try_into().unwrap();

        manager.get_or_create_agent(a.clone()).await.unwrap();
        manager.get_or_create_agent(b.clone()).await.unwrap();
        manager
            .try_register_cancel_token(&a, CancellationToken::new())
            .await
            .unwrap();

        manager.get_or_create_agent(c.clone()).await.unwrap();

        assert!(
            manager.has_session(&a).await,
            "busy session 'a' must not be evicted while its turn is in flight"
        );
        assert!(
            !manager.has_session(&b).await,
            "idle session 'b' should be evicted instead of the busy one"
        );
        assert!(manager.has_session(&c).await);
    }

    #[test_case(GoslingMode::Approve ; "approve")]
    #[test_case(GoslingMode::Chat ; "chat")]
    #[test_case(GoslingMode::SmartApprove ; "smart_approve")]
    #[tokio::test]
    async fn test_agent_inherits_session_mode(mode: GoslingMode) {
        let temp_dir = TempDir::new().unwrap();
        let manager = create_test_manager(&temp_dir).await;

        let session = manager
            .session_manager()
            .create_session(
                temp_dir.path().to_path_buf(),
                "test".into(),
                crate::session::SessionType::User,
                mode,
            )
            .await
            .unwrap();

        let agent = manager.get_or_create_agent(session.id).await.unwrap();
        assert_eq!(agent.gosling_mode().await, mode);
    }

    #[tokio::test]
    async fn test_session_mode_isolation() {
        let temp_dir = TempDir::new().unwrap();
        let manager = create_test_manager(&temp_dir).await;
        let sm = manager.session_manager();

        let s1 = sm
            .create_session(
                temp_dir.path().to_path_buf(),
                "s1".into(),
                crate::session::SessionType::User,
                GoslingMode::Approve,
            )
            .await
            .unwrap();
        let s2 = sm
            .create_session(
                temp_dir.path().to_path_buf(),
                "s2".into(),
                crate::session::SessionType::User,
                GoslingMode::Auto,
            )
            .await
            .unwrap();

        let a1 = manager.get_or_create_agent(s1.id).await.unwrap();
        let a2 = manager.get_or_create_agent(s2.id).await.unwrap();

        assert_eq!(a1.gosling_mode().await, GoslingMode::Approve);
        assert_eq!(a2.gosling_mode().await, GoslingMode::Auto);
    }
}
