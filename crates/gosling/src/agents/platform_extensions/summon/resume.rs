//! Restore only an assignment created by this parent through Summon.
//! The conversation stays in the child session; no old prompt is replayed.

use super::*;
use crate::session::extension_data::{DelegateCheckpoint, ExtensionState};
use crate::session::session_manager::SessionTurnLease;
use crate::session::Session;

pub(super) struct Resume {
    pub(super) child: Session,
    pub(super) lease: Arc<SessionTurnLease>,
    pub(super) checkpoint: DelegateCheckpoint,
    pub(super) params: DelegateParams,
}

fn instructions_hash(spec: &DelegateSpec) -> String {
    blake3::hash(spec.instructions.as_deref().unwrap_or_default().as_bytes())
        .to_hex()
        .to_string()
}

pub(super) fn new_checkpoint(
    parent: &Session,
    child: &Session,
    params: &DelegateParams,
    spec: &DelegateSpec,
    max_turns: usize,
) -> Result<DelegateCheckpoint> {
    Ok(DelegateCheckpoint {
        parent_id: parent.id.clone(),
        parent_authority: DelegateCheckpoint::authority(parent)?,
        child_authority: DelegateCheckpoint::authority(child)?,
        source: params.source.clone(),
        context: params.context.clone(),
        instructions_hash: instructions_hash(spec),
        max_turns,
    })
}

impl Resume {
    pub(super) fn verify(
        &self,
        spec: &DelegateSpec,
        config: &TaskConfig,
        mode: GoslingMode,
        data: &crate::session::ExtensionData,
    ) -> Result<()> {
        anyhow::ensure!(
            self.checkpoint.instructions_hash == instructions_hash(spec)
                && config.parent_working_dir == self.child.working_dir
                && self.child.gosling_mode == mode
                && self.child.provider_name.as_deref() == Some(config.provider.get_name())
                && serde_json::to_value(&config.model_config)?
                    == serde_json::to_value(&self.child.model_config)?
                && data.extension_states.iter().all(|(key, value)| {
                    self.child.extension_data.extension_states.get(key) == Some(value)
                }),
            "The delegate's role, provider, directory or tools changed. Start a new delegate."
        );
        Ok(())
    }
}

impl SummonClient {
    pub(super) async fn resume_assignment(
        &self,
        parent: &Session,
        params: &DelegateParams,
        token: &CancellationToken,
    ) -> Result<Option<Resume>> {
        let Some(id) = params.resume_id.as_deref() else {
            return Ok(None);
        };
        let manager = &self.context.session_manager;
        let unavailable = "No resumable delegate with this ID belongs to the current session.";
        let child = manager
            .get_session_without_message_stats(id)
            .await
            .map_err(|error| {
                if error.is::<crate::session::SessionNotFound>() {
                    anyhow::anyhow!(unavailable)
                } else {
                    error
                }
            })?;
        let checkpoint = DelegateCheckpoint::from_extension_data(&child.extension_data)
            .filter(|record| record.parent_id == parent.id)
            .ok_or_else(|| anyhow::anyhow!(unavailable))?;
        anyhow::ensure!(
            checkpoint.matches(parent, &child)?,
            "The parent or delegate settings changed. Start a new delegate."
        );
        let lease = Arc::new(manager.acquire_session_turn_lease(id, Some(token)).await?);
        // A background task and its follow-up share an ID. Do not obscure
        // the earlier result or replace a join handle awaiting collection.
        self.cleanup_completed_tasks().await;
        anyhow::ensure!(
            !self.background_tasks.lock().await.contains_key(id)
                && !self.completed_tasks.lock().await.contains_key(id),
            "Collect the previous task with load(source: \"{id}\") before resuming."
        );
        let extensions =
            <EnabledExtensionsState as ExtensionState>::from_extension_data(&child.extension_data)
                .ok_or_else(|| anyhow::anyhow!(unavailable))?;
        let model = child
            .model_config
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!(unavailable))?;
        let restored = DelegateParams {
            instructions: params.instructions.clone(),
            source: checkpoint.source.clone(),
            context: checkpoint.context.clone(),
            extensions: Some(
                extensions
                    .extensions
                    .iter()
                    .map(crate::agents::ExtensionConfig::name)
                    .collect(),
            ),
            provider: child.provider_name.clone(),
            model: Some(model.model_name.clone()),
            temperature: model.temperature,
            max_turns: Some(checkpoint.max_turns),
            working_dir: (child.working_dir != parent.working_dir)
                .then(|| child.working_dir.to_string_lossy().into_owned()),
            ..Default::default()
        };
        // Re-read the named role and its current capability policy even if
        // this client's discovery cache still contains the original source.
        if restored.source.is_some() {
            *self.source_cache.lock().await = None;
        }
        Ok(Some(Resume {
            child,
            lease,
            checkpoint,
            params: restored,
        }))
    }
}
