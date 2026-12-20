use super::{HandoffToolOperation, SessionManager, SessionStorage};
use anyhow::Result;
use chrono::Utc;
use gosling_providers::conversation::token_usage::Usage;
use gosling_providers::model::ModelConfig;
use gosling_sdk_types::session_handoff::{
    HandoffDeliveryStrategyDto, SessionHandoffSnapshotV1Dto, SessionHandoffStatusDto,
};
use sqlx::{Sqlite, Transaction};

const DEFAULT_HANDOFF_RETENTION_GENERATIONS: i64 = 5;

fn handoff_retention_generations() -> i64 {
    std::env::var("GOSLING_HANDOFF_RETENTION_GENERATIONS")
        .ok()
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(DEFAULT_HANDOFF_RETENTION_GENERATIONS)
        .clamp(1, 100)
}

fn status_name(status: SessionHandoffStatusDto) -> &'static str {
    match status {
        SessionHandoffStatusDto::Prepared => "prepared",
        SessionHandoffStatusDto::Activating => "activating",
        SessionHandoffStatusDto::Active => "active",
        SessionHandoffStatusDto::Failed => "failed",
        SessionHandoffStatusDto::RolledBack => "rolled_back",
        SessionHandoffStatusDto::Superseded => "superseded",
    }
}

// This field is private to the in-flight row. It is never sent to a
// provider or client and disappears with the next status transition.
fn stored_snapshot_json(snapshot: &SessionHandoffSnapshotV1Dto) -> Result<String> {
    if snapshot.status == SessionHandoffStatusDto::Activating {
        let mut json = serde_json::to_value(snapshot)?;
        json["_activationOwnerPid"] = serde_json::json!(std::process::id());
        return Ok(serde_json::to_string(&json)?);
    }
    Ok(serde_json::to_string(snapshot)?)
}

impl SessionStorage {
    pub(super) async fn recover_interrupted_handoffs(
        pool: &sqlx::SqlitePool,
        session_id: Option<&str>,
    ) -> Result<()> {
        // Age and the absence of a prompt lease cannot establish that
        // another window stopped switching providers. Leave legacy rows
        // without an owner untouched.
        let rows = sqlx::query_as::<_, (String, Option<i64>)>(
            "SELECT snapshot_id, json_extract(snapshot_json, '$._activationOwnerPid')
             FROM session_handoff_snapshots
             WHERE status = 'activating' AND (? IS NULL OR session_id = ?)",
        )
        .bind(session_id)
        .bind(session_id)
        .fetch_all(pool)
        .await?;
        for (snapshot_id, pid) in rows {
            let Some(pid) = pid.and_then(|pid| u32::try_from(pid).ok()) else {
                continue;
            };
            if crate::subprocess::process_is_alive(pid).await {
                continue;
            }
            let message =
                "Provider activation was interrupted. Review the checkpoint before retrying.";
            sqlx::query(
                "UPDATE session_handoff_snapshots SET status = 'failed', failure = ?,
                     snapshot_json = json_remove(json_set(snapshot_json, '$.status', 'failed', '$.failure', ?), '$._activationOwnerPid')
                 WHERE snapshot_id = ? AND status = 'activating'
                       AND json_extract(snapshot_json, '$._activationOwnerPid') = ?",
            )
            .bind(message)
            .bind(message)
            .bind(snapshot_id)
            .bind(i64::from(pid))
            .execute(pool)
            .await?;
        }
        Ok(())
    }

    pub(crate) async fn recover_session_handoffs(&self, session_id: &str) -> Result<()> {
        let pool = self.pool().await?;
        let _guard = self.acquire_write_guard().await;
        Self::recover_interrupted_handoffs(pool, Some(session_id)).await
    }

    pub(super) async fn insert_handoff_snapshot_in_tx(
        tx: &mut Transaction<'_, Sqlite>,
        snapshot: &SessionHandoffSnapshotV1Dto,
    ) -> Result<()> {
        let snapshot_json = serde_json::to_string(snapshot)?;
        sqlx::query(
            r#"
            INSERT INTO session_handoff_snapshots (
                snapshot_id, session_id, generation, schema_version, trigger, status,
                from_provider, from_model, to_provider, to_model, covered_through_row_id,
                source_hash, estimated_tokens, snapshot_json, failure, created_at,
                activated_at, acknowledged_at
            ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&snapshot.snapshot_id)
        .bind(&snapshot.session_id)
        .bind(snapshot.generation as i64)
        .bind(snapshot.schema_version as i64)
        .bind(
            serde_json::to_value(snapshot.trigger)?
                .as_str()
                .unwrap_or_default(),
        )
        .bind(status_name(snapshot.status))
        .bind(&snapshot.source.provider_id)
        .bind(&snapshot.source.requested_model)
        .bind(snapshot.target.provider_id.as_deref().unwrap_or_default())
        .bind(
            snapshot
                .target
                .requested_model
                .as_deref()
                .unwrap_or_default(),
        )
        .bind(snapshot.coverage.covered_through_row_id)
        .bind(&snapshot.coverage.source_hash)
        .bind(snapshot.coverage.estimated_tokens as i64)
        .bind(snapshot_json)
        .bind(&snapshot.failure)
        .bind(&snapshot.created_at)
        .bind(&snapshot.activated_at)
        .bind(&snapshot.acknowledged_at)
        .execute(&mut **tx)
        .await?;
        Ok(())
    }

    pub(super) async fn prepare_handoff_snapshot(
        &self,
        mut snapshot: SessionHandoffSnapshotV1Dto,
        expected_current_generation: Option<u64>,
    ) -> Result<SessionHandoffSnapshotV1Dto> {
        let _write_guard = self.acquire_write_guard().await;
        let pool = self.pool().await?;
        let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
        let changes_provider_or_model = snapshot.source.provider_id != snapshot.target.provider_id
            || snapshot.source.requested_model != snapshot.target.requested_model;
        anyhow::ensure!(
            !changes_provider_or_model
                || !Self::has_open_plan_in_tx(&mut tx, &snapshot.session_id).await?,
            "provider or model transitions are blocked while session {} has an open plan",
            snapshot.session_id
        );
        let current_generation = sqlx::query_scalar::<_, Option<i64>>(
            "SELECT MAX(generation) FROM session_handoff_snapshots WHERE session_id = ?",
        )
        .bind(&snapshot.session_id)
        .fetch_one(&mut *tx)
        .await?
        .unwrap_or(0) as u64;
        if let Some(expected) = expected_current_generation {
            anyhow::ensure!(
                current_generation == expected,
                "stale handoff generation: expected {expected}, current {current_generation}"
            );
        }

        snapshot.generation = current_generation + 1;
        snapshot.status = SessionHandoffStatusDto::Prepared;
        Self::insert_handoff_snapshot_in_tx(&mut tx, &snapshot).await?;
        tx.commit().await?;
        Ok(snapshot)
    }

    pub(super) async fn update_handoff_status(
        &self,
        snapshot_id: &str,
        status: SessionHandoffStatusDto,
        failure: Option<&str>,
    ) -> Result<SessionHandoffSnapshotV1Dto> {
        let _write_guard = self.acquire_write_guard().await;
        let pool = self.pool().await?;
        let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
        let snapshot_json = sqlx::query_scalar::<_, String>(
            "SELECT snapshot_json FROM session_handoff_snapshots WHERE snapshot_id = ?",
        )
        .bind(snapshot_id)
        .fetch_one(&mut *tx)
        .await?;
        let mut snapshot: SessionHandoffSnapshotV1Dto = serde_json::from_str(&snapshot_json)?;
        let previous_status = snapshot.status;
        use SessionHandoffStatusDto::{
            Activating, Active, Failed, Prepared, RolledBack, Superseded,
        };
        anyhow::ensure!(
            matches!(
                (previous_status, status),
                (Prepared, Activating | Failed | Superseded)
                    | (Activating, Active | Failed | RolledBack | Superseded)
                    | (Active, RolledBack | Superseded)
            ),
            "Invalid handoff status transition: {} to {}",
            status_name(previous_status),
            status_name(status)
        );
        snapshot.status = status;
        snapshot.failure = None;
        if let Some(failure) = failure {
            crate::session::handoff::set_redacted_failure(&mut snapshot, failure);
        }
        if status == SessionHandoffStatusDto::Active {
            snapshot.activated_at = Some(Utc::now().to_rfc3339());
        }
        let snapshot_json = stored_snapshot_json(&snapshot)?;
        let updated = sqlx::query(
            "UPDATE session_handoff_snapshots SET status = ?, failure = ?, activated_at = ?, snapshot_json = ? WHERE snapshot_id = ? AND status = ?",
        )
        .bind(status_name(status))
        .bind(&snapshot.failure)
        .bind(&snapshot.activated_at)
        .bind(snapshot_json)
        .bind(snapshot_id)
        .bind(status_name(previous_status))
        .execute(&mut *tx)
        .await?;
        anyhow::ensure!(
            updated.rows_affected() == 1,
            "Handoff status changed before transition"
        );
        tx.commit().await?;
        Ok(snapshot)
    }

    pub(super) async fn update_handoff_snapshot(
        &self,
        snapshot: &SessionHandoffSnapshotV1Dto,
    ) -> Result<()> {
        let _write_guard = self.acquire_write_guard().await;
        let pool = self.pool().await?;
        let updated = sqlx::query(
            "UPDATE session_handoff_snapshots SET snapshot_json = ?, acknowledged_at = ? WHERE snapshot_id = ? AND status = 'activating'",
        )
        .bind(stored_snapshot_json(snapshot)?)
        .bind(&snapshot.acknowledged_at)
        .bind(&snapshot.snapshot_id)
        .execute(pool)
        .await?;
        anyhow::ensure!(
            updated.rows_affected() == 1,
            "handoff snapshot is no longer activating"
        );
        Ok(())
    }

    pub(super) async fn ensure_handoff_source_in_tx(
        tx: &mut Transaction<'_, Sqlite>,
        snapshot: &SessionHandoffSnapshotV1Dto,
        session: &super::Session,
    ) -> Result<()> {
        let latest_message_row = sqlx::query_scalar::<_, Option<i64>>(
            "SELECT MAX(id) FROM messages WHERE session_id = ?",
        )
        .bind(&snapshot.session_id)
        .fetch_one(&mut **tx)
        .await?;
        anyhow::ensure!(
            latest_message_row == snapshot.coverage.covered_through_row_id,
            "session changed after the handoff checkpoint was prepared"
        );

        // Older snapshots retain their high-water and v2 revision checks.
        // V3 also fences mode, credential, provider and tool-policy changes.
        let hash = &snapshot.coverage.source_hash;
        if hash.starts_with("v2:") || hash.starts_with("v3:") {
            let source = super::SummarySource::read(tx, &snapshot.session_id).await?;
            let authority = if hash.starts_with("v3:") {
                Some(crate::session::handoff::source_authority(session)?)
            } else {
                None
            };
            let content = hash.rsplit(':').next().unwrap_or_default();
            anyhow::ensure!(
                source.handoff_hash(authority, content)? == *hash,
                "session changed after the handoff checkpoint was prepared"
            );
        }

        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn commit_provider_transition(
        &self,
        session_manager: &SessionManager,
        snapshot_id: &str,
        provider_name: &str,
        model_config: ModelConfig,
        mode: crate::config::GoslingMode,
        account: Option<&crate::authentication::AccountChange>,
    ) -> Result<SessionHandoffSnapshotV1Dto> {
        let _write_guard = self.acquire_write_guard().await;
        let pool = self.pool().await?;
        let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
        let snapshot_json = sqlx::query_scalar::<_, String>(
            "SELECT snapshot_json FROM session_handoff_snapshots WHERE snapshot_id = ? AND status = 'activating'",
        )
        .bind(snapshot_id)
        .fetch_one(&mut *tx)
        .await?;
        let mut snapshot: SessionHandoffSnapshotV1Dto = serde_json::from_str(&snapshot_json)?;
        let latest_generation = sqlx::query_scalar::<_, i64>(
            "SELECT MAX(generation) FROM session_handoff_snapshots WHERE session_id = ?",
        )
        .bind(&snapshot.session_id)
        .fetch_one(&mut *tx)
        .await?;
        anyhow::ensure!(
            latest_generation == snapshot.generation as i64,
            "handoff snapshot was superseded before activation"
        );
        self.ensure_turn_write_in_tx(&mut tx, &snapshot.session_id)
            .await?;
        let session = Self::fetch_session_row(&mut *tx, &snapshot.session_id).await?;
        Self::ensure_handoff_source_in_tx(&mut tx, &snapshot, &session).await?;
        anyhow::ensure!(
            snapshot.target.provider_id.as_deref() == Some(provider_name)
                && snapshot.target.requested_model.as_deref()
                    == Some(model_config.model_name.as_str()),
            "The handoff checkpoint does not match the target provider and model"
        );

        let current_context_tokens =
            if snapshot.delivery_strategy == HandoffDeliveryStrategyDto::NewContext {
                0
            } else {
                i32::try_from(snapshot.coverage.estimated_tokens).unwrap_or(i32::MAX)
            };
        let mut builder = session_manager
            .update(&snapshot.session_id)
            .provider_name(provider_name)
            .model_config(model_config)
            .usage(Usage::new(
                Some(current_context_tokens),
                Some(0),
                Some(current_context_tokens),
            ))
            .context_usage_estimated(true)
            // The outgoing provider's figure would otherwise be published
            // against the incoming model's context limit.
            .last_request_tokens(None)
            .gosling_mode(mode);
        if let Some(account) = account {
            let (id, name) = account.profile();
            builder.credential_profile_id = Some(id);
            builder.credential_profile_name = Some(name);
            builder.credential_binding_id = Some(None);
        }
        Self::apply_update_in_tx(&mut tx, builder).await?;

        let superseded_at = Utc::now().to_rfc3339();
        let prior_active = sqlx::query_as::<_, (String, String)>(
            "SELECT snapshot_id, snapshot_json FROM session_handoff_snapshots WHERE session_id = ? AND status IN ('prepared', 'activating', 'active') AND snapshot_id <> ?",
        )
        .bind(&snapshot.session_id)
        .bind(snapshot_id)
        .fetch_all(&mut *tx)
        .await?;
        for (prior_snapshot_id, prior_snapshot_json) in prior_active {
            let mut prior_snapshot: SessionHandoffSnapshotV1Dto =
                serde_json::from_str(&prior_snapshot_json)?;
            prior_snapshot.status = SessionHandoffStatusDto::Superseded;
            sqlx::query(
                "UPDATE session_handoff_snapshots SET status = 'superseded', superseded_at = ?, snapshot_json = ? WHERE snapshot_id = ?",
            )
            .bind(&superseded_at)
            .bind(serde_json::to_string(&prior_snapshot)?)
            .bind(prior_snapshot_id)
            .execute(&mut *tx)
            .await?;
        }
        snapshot.status = SessionHandoffStatusDto::Active;
        snapshot.activated_at = Some(Utc::now().to_rfc3339());

        if let Some(covered_through_row_id) = snapshot.coverage.covered_through_row_id {
            let metadata_rows = sqlx::query_scalar::<_, String>(
                "SELECT metadata_json FROM messages WHERE session_id = ? AND id <= ?",
            )
            .bind(&snapshot.session_id)
            .bind(covered_through_row_id)
            .fetch_all(&mut *tx)
            .await?;
            for metadata_json in metadata_rows {
                let _: crate::conversation::message::MessageMetadata =
                    serde_json::from_str(&metadata_json)?;
            }
            sqlx::query(
                "UPDATE messages SET metadata_json = json_set(metadata_json, '$.agentVisible', json('false')) WHERE session_id = ? AND id <= ?",
            )
            .bind(&snapshot.session_id)
            .bind(covered_through_row_id)
            .execute(&mut *tx)
            .await?;
            // The approved checkpoint owns continuity across this visibility
            // boundary. A prior rollup must not reintroduce the hidden prefix.
            Self::invalidate_edited_summary(&mut tx, &snapshot.session_id, 0).await?;
        }
        if snapshot.delivery_strategy
            != gosling_sdk_types::session_handoff::HandoffDeliveryStrategyDto::NewContext
        {
            let checkpoint = crate::session::handoff::handoff_bootstrap_message(&snapshot)?;
            sqlx::query(
                "INSERT INTO messages (message_id, session_id, role, content_json, created_timestamp, metadata_json) VALUES (?, ?, ?, ?, ?, ?)",
            )
            .bind(checkpoint.id.as_deref())
            .bind(&snapshot.session_id)
            .bind(super::role_to_string(&checkpoint.role))
            .bind(serde_json::to_string(&checkpoint.content)?)
            .bind(checkpoint.created)
            .bind(serde_json::to_string(&checkpoint.metadata)?)
            .execute(&mut *tx)
            .await?;
        }
        let snapshot_json = serde_json::to_string(&snapshot)?;
        sqlx::query(
            "UPDATE session_handoff_snapshots SET status = 'active', activated_at = ?, snapshot_json = ? WHERE snapshot_id = ?",
        )
        .bind(&snapshot.activated_at)
        .bind(snapshot_json)
        .bind(snapshot_id)
        .execute(&mut *tx)
        .await?;

        let retention_floor = snapshot.generation as i64 - handoff_retention_generations() + 1;
        if retention_floor > 1 {
            sqlx::query(
                "DELETE FROM session_handoff_snapshots WHERE session_id = ? AND generation < ? AND status IN ('failed', 'rolled_back', 'superseded')",
            )
            .bind(&snapshot.session_id)
            .bind(retention_floor)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(snapshot)
    }

    pub(super) async fn latest_handoff_snapshot(
        &self,
        session_id: &str,
    ) -> Result<Option<SessionHandoffSnapshotV1Dto>> {
        let snapshot_json = sqlx::query_scalar::<_, String>(
            "SELECT snapshot_json FROM session_handoff_snapshots WHERE session_id = ? ORDER BY generation DESC LIMIT 1",
        )
        .bind(session_id)
        .fetch_optional(self.pool().await?)
        .await?;
        snapshot_json
            .map(|json| serde_json::from_str(&json).map_err(Into::into))
            .transpose()
    }

    pub(super) async fn latest_handoff_generation(&self, session_id: &str) -> Result<u64> {
        Ok(sqlx::query_scalar::<_, Option<i64>>(
            "SELECT MAX(generation) FROM session_handoff_snapshots WHERE session_id = ?",
        )
        .bind(session_id)
        .fetch_one(self.pool().await?)
        .await?
        .unwrap_or(0) as u64)
    }

    pub(super) async fn acknowledge_handoff_snapshot(&self, snapshot_id: &str) -> Result<()> {
        let _write_guard = self.acquire_write_guard().await;
        let pool = self.pool().await?;
        let mut tx = pool.begin_with("BEGIN IMMEDIATE").await?;
        let snapshot_json = sqlx::query_scalar::<_, String>(
            "SELECT snapshot_json FROM session_handoff_snapshots WHERE snapshot_id = ? AND status IN ('activating', 'active')",
        )
        .bind(snapshot_id)
        .fetch_one(&mut *tx)
        .await?;
        let mut snapshot: SessionHandoffSnapshotV1Dto = serde_json::from_str(&snapshot_json)?;
        self.ensure_turn_write_in_tx(&mut tx, &snapshot.session_id)
            .await?;
        if snapshot.acknowledged_at.is_none() {
            snapshot.acknowledged_at = Some(Utc::now().to_rfc3339());
        }
        sqlx::query(
            "UPDATE session_handoff_snapshots SET acknowledged_at = ?, snapshot_json = ? WHERE snapshot_id = ?",
        )
        .bind(&snapshot.acknowledged_at)
        .bind(stored_snapshot_json(&snapshot)?)
        .bind(snapshot_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub(super) async fn handoff_tool_operations(
        &self,
        session_id: &str,
        limit: usize,
    ) -> Result<Vec<HandoffToolOperation>> {
        let rows = sqlx::query_as::<_, (String, String, String, String)>(
            "SELECT operation_id, tool_request_id, tool_name, state FROM tool_operations WHERE session_id = ? ORDER BY updated_at DESC, operation_id DESC LIMIT ?",
        )
        .bind(session_id)
        .bind(limit.clamp(1, 100) as i64)
        .fetch_all(self.pool().await?)
        .await?;
        Ok(rows
            .into_iter()
            .map(
                |(operation_id, tool_request_id, tool_name, state)| HandoffToolOperation {
                    operation_id,
                    tool_request_id,
                    tool_name,
                    state,
                },
            )
            .collect())
    }
}
