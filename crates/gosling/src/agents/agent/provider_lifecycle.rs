//! Per-agent provider ownership. A transition may construct a candidate without
//! blocking readers. Only publication, or a mode negotiation on the live
//! instance itself, needs exclusive access to the provider.

use crate::agents::extension::ExtensionConfig;
use crate::agents::types::SharedProvider;
use crate::config::{Config, GoslingMode};
use crate::providers::base::Provider;
use crate::session::extension_data::EnabledExtensionsState;
use crate::session::{Session, SessionManager};
use crate::workspace::{CredentialProfile, WorkspaceService};
use anyhow::{anyhow, bail, Context, Result};
use gosling_providers::model::ModelConfig;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{watch, Mutex, MutexGuard};

#[derive(Default)]
pub(super) struct ProviderLifecycle {
    active: SharedProvider,
    transition: Mutex<()>,
}

pub(super) struct ProviderTransition<'a> {
    _exclusive: MutexGuard<'a, ()>,
    active: &'a SharedProvider,
    sessions: &'a SessionManager,
    workspace: Option<&'a WorkspaceService>,
    current_mode: &'a Mutex<GoslingMode>,
    mode_changes: &'a watch::Sender<GoslingMode>,
}

impl ProviderLifecycle {
    pub(super) fn shared(&self) -> SharedProvider {
        Arc::clone(&self.active)
    }

    pub(super) async fn current(&self) -> Option<Arc<dyn Provider>> {
        self.active.lock().await.clone()
    }

    pub(super) async fn begin<'a>(
        &'a self,
        sessions: &'a SessionManager,
        workspace: Option<&'a WorkspaceService>,
        current_mode: &'a Mutex<GoslingMode>,
        mode_changes: &'a watch::Sender<GoslingMode>,
    ) -> ProviderTransition<'a> {
        ProviderTransition {
            _exclusive: self.transition.lock().await,
            active: &self.active,
            sessions,
            workspace,
            current_mode,
            mode_changes,
        }
    }
}

const PROVIDER_MODE_UPDATE_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) async fn request_provider_mode(
    provider: &Arc<dyn Provider>,
    session_id: &str,
    mode: GoslingMode,
) -> Result<()> {
    tokio::time::timeout(
        PROVIDER_MODE_UPDATE_TIMEOUT,
        provider.update_mode(session_id, mode),
    )
    .await
    .map_err(|_| anyhow!("Provider mode update timed out"))?
    .map_err(|error| anyhow!("Provider rejected mode update: {error}"))
}

impl ProviderTransition<'_> {
    pub(super) async fn detach(&self) {
        *self.active.lock().await = None;
    }

    // Take the slot before polling persistence. A cancelled waiter must not
    // have already changed the saved account. After success there is no
    // suspension point between storage confirmation and the live swap.
    async fn publish<T>(
        &self,
        candidate: Option<Arc<dyn Provider>>,
        persist: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        let mut active = self.active.lock().await;
        let stored = persist.await?;
        *active = candidate;
        Ok(stored)
    }

    pub(super) async fn activate<T>(
        &self,
        candidate: Arc<dyn Provider>,
        mode: GoslingMode,
        persist: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        let mut current = self.current_mode.lock().await;
        self.publish(Some(candidate), async {
            let stored = persist.await?;
            *current = mode;
            Ok(stored)
        })
        .await
    }

    pub(super) async fn install(
        &self,
        provider: Arc<dyn Provider>,
        model_config: ModelConfig,
        session_id: &str,
        mode: GoslingMode,
    ) -> Result<()> {
        let provider_name = provider.get_name().to_string();

        // Normalize against the provider entry so custom/declarative providers
        // backfill `context_limit` from their known models before the config is
        // persisted as the session source of truth; otherwise auto-compaction
        // would fall back to DEFAULT_CONTEXT_LIMIT.
        let model_config = match crate::providers::get_from_registry(&provider_name).await {
            Ok(entry) => entry
                .normalize_model_config(model_config.clone())
                .unwrap_or(model_config),
            Err(_) => model_config,
        };

        request_provider_mode(&provider, session_id, mode).await?;

        self.activate(provider, mode, async {
            self.sessions
                .update(session_id)
                .provider_name(&provider_name)
                .model_config(model_config)
                .apply()
                .await
                .context("Failed to persist provider config to session")
        })
        .await
    }

    pub(super) async fn update_mode(&self, mode: GoslingMode, session_id: &str) -> Result<()> {
        let mut current_mode = self.current_mode.lock().await;
        let manager = self.sessions;
        let provider = self.active.lock().await.clone();
        if let Some(provider) = provider {
            let update = manager.prepare_mode_update(session_id, mode).await?;
            // Readers (including pending permission replies) must wait for
            // the bounded switch instead of observing a spurious disconnect.
            // Cancellation still drops the slot empty if the RPC was accepted
            // but the database did not confirm it.
            let mut slot = self.active.lock().await;
            *slot = None;
            *current_mode = GoslingMode::Chat;
            let result = async {
                request_provider_mode(&provider, session_id, mode).await?;
                tokio::time::timeout(PROVIDER_MODE_UPDATE_TIMEOUT, update.apply())
                    .await
                    .context("Timed out saving the session mode")?
                    .context("Failed to persist gosling_mode to session")
            }
            .await;
            if let Err(error) = result {
                let stored = tokio::time::timeout(
                    PROVIDER_MODE_UPDATE_TIMEOUT,
                    manager.get_session_without_message_stats(session_id),
                )
                .await
                .context("Timed out reading the session mode")?
                .with_context(|| {
                    format!("{error}. Unable to confirm the stored mode. Reload this session.")
                })?;
                request_provider_mode(&provider, session_id, stored.gosling_mode)
                    .await
                    .with_context(|| {
                        format!(
                            "{error}. Provider rollback failed. Reload this session to reconnect."
                        )
                    })?;
                *slot = Some(provider);
                *current_mode = stored.gosling_mode;
                let _ = self.mode_changes.send(*current_mode);
                return Err(error);
            }
            *slot = Some(provider);
        } else {
            manager
                .update(session_id)
                .gosling_mode(mode)
                .apply()
                .await?;
        }

        *current_mode = mode;
        let _ = self.mode_changes.send(mode);
        Ok(())
    }

    pub(super) async fn create(
        &self,
        session: &Session,
        provider_name: &str,
        mut extensions: Vec<ExtensionConfig>,
    ) -> Result<Arc<dyn Provider>> {
        self.validate_scope(session, provider_name)?;
        let entry = crate::providers::get_from_registry(provider_name).await?;
        let authentication =
            crate::authentication::session_authentication(&session.extension_data)?;
        extensions.retain(|extension| {
            !authentication
                .extensions
                .get(&extension.key())
                .is_some_and(|binding| binding.disconnected)
        });
        if entry.executes_tools_outside_gosling()
            && authentication
                .extensions
                .values()
                .any(|binding| !binding.disconnected && binding.credential_namespace.is_some())
        {
            bail!("Scoped MCP sign-ins require a provider whose tools run through gosling. Disconnect the scoped extension or choose a gosling-managed provider.");
        }
        let extensions = if entry.executes_tools_outside_gosling() {
            let executable = std::env::current_exe()
                .context("Could not locate Gosling for the session history bridge")?;
            let data_dir = self.sessions.data_dir();
            extensions
                .into_iter()
                .map(|extension| {
                    crate::agents::platform_extensions::session_history::bridge_for_provider_owned_tools(
                        extension,
                        &executable,
                        &data_dir,
                        &session.id,
                    )
                    .map_err(anyhow::Error::msg)
                })
                .collect::<Result<Vec<_>>>()?
        } else {
            extensions
        };
        let Some(profile_id) = session.credential_profile_id.as_deref() else {
            return entry
                .create_with_working_dir(extensions, session.working_dir.clone())
                .await;
        };
        let service = self
            .workspace
            .ok_or_else(|| anyhow!("Workspace credential service is unavailable"))?;
        let scope = service.config_scope(profile_id).await?;
        Config::with_resolution_scope(scope, async {
            entry
                .create_with_working_dir(extensions, session.working_dir.clone())
                .await
        })
        .await
    }

    pub(super) fn validate_scope(&self, session: &Session, provider_name: &str) -> Result<()> {
        if crate::authentication::session_authentication(&session.extension_data)?
            .provider_disconnected
        {
            bail!("Provider authentication is disconnected for this chat. Connect a credential profile to continue.");
        }
        let Some(profile_id) = session.credential_profile_id.as_deref() else {
            return Ok(());
        };
        let service = self
            .workspace
            .ok_or_else(|| anyhow!("Workspace credential service is unavailable"))?;
        let resolution = service.profile_resolution(profile_id)?;
        if resolution.provider != provider_name {
            // The pinned profile's scope covers only its own provider. Allowing
            // a mismatch would silently use global credentials while the UI
            // still claims that the session is isolated by the pinned profile.
            bail!(
                "credential profile is pinned to provider '{}', not '{provider_name}'",
                resolution.provider
            );
        }
        Ok(())
    }

    pub(super) async fn rebind_profile(
        &self,
        session_id: &str,
        profile: Option<CredentialProfile>,
        use_app_default: bool,
    ) -> Result<()> {
        let mut session = self.sessions.get_session(session_id, false).await?;
        let mut settings = crate::authentication::session_authentication(&session.extension_data)?;
        settings.provider_disconnected = profile.is_none() && !use_app_default;
        session.credential_profile_id = profile.as_ref().map(|profile| profile.id.clone());
        session.credential_profile_name = profile.as_ref().map(|profile| profile.name.clone());
        session.extension_data.extension_states.insert(
            crate::authentication::SESSION_AUTHENTICATION_KEY.into(),
            serde_json::to_value(&settings)?,
        );
        let candidate = if !settings.provider_disconnected {
            let provider_name = session
                .provider_name
                .as_deref()
                .ok_or_else(|| anyhow!("Session provider is missing"))?;
            let extensions = EnabledExtensionsState::extensions_or_default(
                Some(&session.extension_data),
                Config::global(),
            );
            let candidate = self.create(&session, provider_name, extensions).await?;
            request_provider_mode(&candidate, session_id, session.gosling_mode).await?;
            Some(candidate)
        } else {
            None
        };
        self.publish(
            candidate,
            self.sessions.set_authentication_profile(
                session_id,
                session.credential_profile_id.as_deref(),
                session.credential_profile_name.as_deref(),
                &settings,
            ),
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::SessionType;
    use crate::workspace::CredentialAuthKind;
    use futures::FutureExt;

    #[tokio::test]
    async fn waiting_for_a_reader_never_polls_persistence_or_admits_a_second_writer() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        let sessions = SessionManager::new(dir.path().into());
        let lifecycle = ProviderLifecycle::default();
        let mode = Mutex::new(GoslingMode::Auto);
        let (changes, _) = watch::channel(GoslingMode::Auto);
        let begin = || lifecycle.begin(&sessions, None, &mode, &changes);
        let transition = begin().await;
        assert!(begin().now_or_never().is_none());

        let shared = lifecycle.shared();
        let reader = shared.lock().await;
        let mut polled = false;
        assert!(transition
            .publish(None, async {
                polled = true;
                Ok(())
            })
            .now_or_never()
            .is_none());
        assert!(!polled);
        drop(reader);
        drop(transition);
        assert!(begin().now_or_never().is_some());
        Ok(())
    }

    #[tokio::test]
    async fn profile_rebind_replaces_the_instance_only_after_the_account_is_saved() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let sessions = SessionManager::new(dir.path().join("sessions"));
        let root = tempfile::tempdir()?;
        let workspace =
            WorkspaceService::initialize(&dir.path().join("workspace"), root.path()).await?;
        let profile = workspace
            .create_profile(
                "Local Ollama".into(),
                "ollama".into(),
                CredentialAuthKind::Local,
                Default::default(),
                Vec::new(),
            )
            .await?;
        let session = sessions
            .create_session(
                root.path().into(),
                "profile switch".into(),
                SessionType::Hidden,
                GoslingMode::Auto,
            )
            .await?;
        sessions
            .update(&session.id)
            .provider_name("ollama")
            .model_config(ModelConfig::new("local-model"))
            .apply()
            .await?;
        let lifecycle = ProviderLifecycle::default();
        let mode = Mutex::new(GoslingMode::Auto);
        let (changes, _) = watch::channel(GoslingMode::Auto);
        let transition = lifecycle
            .begin(&sessions, Some(&workspace), &mode, &changes)
            .await;
        transition
            .rebind_profile(&session.id, Some(profile.clone()), false)
            .await?;
        let pinned = lifecycle.current().await.unwrap();
        assert_eq!(pinned.get_name(), "ollama");
        let pool = sessions.storage().pool().await?;
        sqlx::query("CREATE TRIGGER fail_rebind BEFORE UPDATE ON sessions BEGIN SELECT RAISE(FAIL, 'rebind failed'); END")
            .execute(pool).await?;
        let error = transition
            .rebind_profile(&session.id, None, true)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("rebind failed"));
        assert!(Arc::ptr_eq(&pinned, &lifecycle.current().await.unwrap()));
        let saved = sessions.get_session(&session.id, false).await?;
        assert_eq!(
            saved.credential_profile_id.as_deref(),
            Some(profile.id.as_str())
        );

        sqlx::query("DROP TRIGGER fail_rebind")
            .execute(pool)
            .await?;
        transition.rebind_profile(&session.id, None, true).await?;
        assert!(!Arc::ptr_eq(&pinned, &lifecycle.current().await.unwrap()));
        let saved = sessions.get_session(&session.id, false).await?;
        assert!(saved.credential_profile_id.is_none());
        assert_eq!(saved.model_config.unwrap().model_name, "local-model");
        Ok(())
    }
}
