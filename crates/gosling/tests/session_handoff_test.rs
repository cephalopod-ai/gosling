use gosling::config::GoslingMode;
use gosling::conversation::message::{Message, MessageContent};
use gosling::conversation::Conversation;
use gosling::providers::base::{CapabilitySupport, ContextOwnership, ProviderCapabilities};
use gosling::session::handoff::SessionHandoffBuilder;
use gosling::session::{SessionManager, SessionType};
use gosling_providers::model::ModelConfig;
use gosling_sdk_types::session_handoff::{SessionHandoffStatusDto, SessionHandoffTriggerDto};
use rmcp::model::{CallToolRequestParams, CallToolResult, Content};

async fn source_session(manager: &SessionManager) -> String {
    let session = manager
        .create_session(
            std::path::PathBuf::from("/tmp/handoff-workspace"),
            "Continuity source".to_string(),
            SessionType::User,
            GoslingMode::Approve,
        )
        .await
        .unwrap();
    manager
        .update(&session.id)
        .provider_name("openai")
        .model_config(ModelConfig::new("gpt-4o"))
        .apply()
        .await
        .unwrap();
    session.id
}

#[tokio::test]
async fn deterministic_checkpoint_is_bounded_redacted_and_provider_independent() {
    let temp_dir = tempfile::tempdir().unwrap();
    let manager = SessionManager::new(temp_dir.path().to_path_buf());
    let session_id = source_session(&manager).await;
    manager
        .add_message(
            &session_id,
            &Message::user().with_text(
                "Finish continuity support. Authorization: Bearer sk-super-secret-token",
            ),
        )
        .await
        .unwrap();
    let call = CallToolRequestParams::new("developer__shell").with_arguments(rmcp::object!({
        "cmd": "cargo test",
        "env": { "API_KEY": "secret-value" }
    }));
    manager
        .add_message(
            &session_id,
            &Message::assistant()
                .with_generated_id()
                .with_tool_request("tool-1", Ok(call)),
        )
        .await
        .unwrap();
    manager
        .add_message(
            &session_id,
            &Message::user().with_tool_response(
                "tool-1",
                Ok(CallToolResult::success(vec![Content::text(
                    "tests passed; password=hunter2",
                )])),
            ),
        )
        .await
        .unwrap();

    let mut session = manager.get_session(&session_id, false).await.unwrap();
    session.extension_data.set_extension_state(
        "acp_prompt_run",
        "v1",
        serde_json::json!("completed"),
    );
    session.extension_data.set_extension_state(
        "enabled_extensions",
        "v0",
        serde_json::json!({"names": ["developer"]}),
    );
    manager
        .update(&session_id)
        .extension_data(session.extension_data)
        .apply()
        .await
        .unwrap();

    let builder = SessionHandoffBuilder::new(&manager);
    let first = builder
        .build(
            &session_id,
            "anthropic",
            "claude-sonnet",
            128_000,
            ProviderCapabilities::gosling_managed(),
            SessionHandoffTriggerDto::ProviderFailure,
        )
        .await
        .unwrap();
    let second = builder
        .build(
            &session_id,
            "anthropic",
            "claude-sonnet",
            128_000,
            ProviderCapabilities::gosling_managed(),
            SessionHandoffTriggerDto::ProviderFailure,
        )
        .await
        .unwrap();

    assert_eq!(first.coverage.source_hash, second.coverage.source_hash);

    let mut changed_session = manager.get_session(&session_id, false).await.unwrap();
    changed_session.extension_data.set_extension_state(
        "enabled_extensions",
        "v0",
        serde_json::json!({"names": ["developer", "memory"]}),
    );
    manager
        .update(&session_id)
        .extension_data(changed_session.extension_data)
        .apply()
        .await
        .unwrap();
    let changed = builder
        .build(
            &session_id,
            "anthropic",
            "claude-sonnet",
            128_000,
            ProviderCapabilities::gosling_managed(),
            SessionHandoffTriggerDto::ProviderFailure,
        )
        .await
        .unwrap();
    assert_ne!(first.coverage.source_hash, changed.coverage.source_hash);

    assert!(first.coverage.estimated_tokens <= 12_800);
    assert_eq!(
        first
            .latest_user_intent
            .as_ref()
            .map(|item| item.content.as_str()),
        Some("Finish continuity support. [REDACTED]")
    );
    assert!(first
        .commands_and_checks
        .iter()
        .any(|item| item.content == "cargo test — succeeded"));
    let persisted = serde_json::to_string(&first).unwrap();
    assert!(!persisted.contains("super-secret"));
    assert!(!persisted.contains("hunter2"));
    assert!(!persisted.contains("secret-value"));
    assert!(first.redaction_report.redaction_count >= 2);
}

#[tokio::test]
async fn checkpoint_retains_context_that_resolves_latest_user_references() {
    let temp_dir = tempfile::tempdir().unwrap();
    let manager = SessionManager::new(temp_dir.path().to_path_buf());
    let session_id = source_session(&manager).await;
    manager
        .add_message(
            &session_id,
            &Message::assistant().with_text(format!(
                "{}\n\nHuman-facing playtest: verify PLAYTEST-DETAIL through the Desktop; password=hunter2.\n\nSanta Claus scenario: preserve SANTA-DETAIL as belief evolution, not correction.",
                "Earlier analysis that should not consume the relevant excerpt. ".repeat(80)
            )),
        )
        .await
        .unwrap();
    manager
        .add_message(
            &session_id,
            &Message::user().with_text(
                "Produce a plan for the next step followed by the playtest or the Santa Claus scenario",
            ),
        )
        .await
        .unwrap();

    let snapshot = SessionHandoffBuilder::new(&manager)
        .build(
            &session_id,
            "anthropic",
            "claude-sonnet",
            128_000,
            ProviderCapabilities::gosling_managed(),
            SessionHandoffTriggerDto::UserRequestedSwitch,
        )
        .await
        .unwrap();
    let checkpoint = serde_json::to_string(&snapshot).unwrap();

    assert!(!snapshot.referenced_context.is_empty());
    assert!(checkpoint.contains("PLAYTEST-DETAIL"));
    assert!(checkpoint.contains("SANTA-DETAIL"));
    assert!(!checkpoint.contains("hunter2"));
    assert!(!snapshot.referenced_context.iter().any(|item| item
        .content
        .contains("Earlier analysis that should not consume")));
}

#[tokio::test]
async fn reference_retention_survives_a_prior_context_boundary() {
    let temp_dir = tempfile::tempdir().unwrap();
    let manager = SessionManager::new(temp_dir.path().to_path_buf());
    let session_id = source_session(&manager).await;
    manager
        .add_message(
            &session_id,
            &Message::assistant()
                .with_text("Human-facing playtest: preserve BOUNDARY-PLAYTEST-DETAIL")
                .with_visibility(true, false),
        )
        .await
        .unwrap();
    manager
        .add_message(
            &session_id,
            &Message::user().with_text("Run the human-facing playtest next"),
        )
        .await
        .unwrap();

    let snapshot = SessionHandoffBuilder::new(&manager)
        .build(
            &session_id,
            "anthropic",
            "claude-sonnet",
            128_000,
            ProviderCapabilities::gosling_managed(),
            SessionHandoffTriggerDto::UserRequestedSwitch,
        )
        .await
        .unwrap();

    assert!(snapshot
        .referenced_context
        .iter()
        .any(|item| item.content.contains("BOUNDARY-PLAYTEST-DETAIL")));
}

#[tokio::test]
async fn pronoun_request_retains_the_latest_assistant_antecedent() {
    let temp_dir = tempfile::tempdir().unwrap();
    let manager = SessionManager::new(temp_dir.path().to_path_buf());
    let session_id = source_session(&manager).await;
    manager
        .add_message(
            &session_id,
            &Message::assistant().with_text(format!(
                "{}ANTECEDENT-DETAIL",
                "A long response whose ending carries the final recommendation. ".repeat(60)
            )),
        )
        .await
        .unwrap();
    manager
        .add_message(&session_id, &Message::user().with_text("Do that next"))
        .await
        .unwrap();

    let snapshot = SessionHandoffBuilder::new(&manager)
        .build(
            &session_id,
            "anthropic",
            "claude-sonnet",
            128_000,
            ProviderCapabilities::gosling_managed(),
            SessionHandoffTriggerDto::UserRequestedSwitch,
        )
        .await
        .unwrap();

    assert!(snapshot
        .referenced_context
        .iter()
        .any(|item| item.content.contains("ANTECEDENT-DETAIL")));
}

#[tokio::test]
async fn handoff_creation_rechecks_source_and_cross_provider_authority() {
    use gosling::authentication::AuthenticationSettings;

    let temp = tempfile::tempdir().unwrap();
    let manager = SessionManager::new(temp.path().to_path_buf());
    let id = source_session(&manager).await;
    manager
        .add_message(&id, &Message::user().with_text("initial"))
        .await
        .unwrap();
    let snapshot = SessionHandoffBuilder::new(&manager)
        .build(
            &id,
            "other",
            "model",
            128_000,
            ProviderCapabilities::gosling_managed(),
            SessionHandoffTriggerDto::SessionFork,
        )
        .await
        .unwrap();
    let create = || {
        manager.create_handoff_session(
            &id,
            "target".into(),
            "other".into(),
            ModelConfig::new("model"),
            snapshot.clone(),
        )
    };
    manager
        .set_authentication_profile(&id, Some("pinned"), Some("Work"), &Default::default())
        .await
        .unwrap();
    assert!(create()
        .await
        .unwrap_err()
        .to_string()
        .contains("credentials"));
    manager
        .set_authentication_profile(
            &id,
            None,
            None,
            &AuthenticationSettings {
                provider_disconnected: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(create()
        .await
        .unwrap_err()
        .to_string()
        .contains("credentials"));

    manager
        .set_authentication_profile(&id, None, None, &Default::default())
        .await
        .unwrap();
    manager
        .add_message(&id, &Message::assistant().with_text("new turn"))
        .await
        .unwrap();
    assert!(create()
        .await
        .unwrap_err()
        .to_string()
        .contains("session changed"));
}

#[tokio::test]
async fn handoff_rejects_a_peer_mode_or_account_change_without_message_edits() {
    let temp = tempfile::tempdir().unwrap();
    let manager = SessionManager::new(temp.path().to_path_buf());
    let peer = SessionManager::new(temp.path().to_path_buf());
    let id = source_session(&manager).await;
    manager
        .add_message(&id, &Message::user().with_text("Continue safely."))
        .await
        .unwrap();
    let snapshot = SessionHandoffBuilder::new(&manager)
        .build(
            &id,
            "openai",
            "gpt-4o-mini",
            128_000,
            ProviderCapabilities::gosling_managed(),
            SessionHandoffTriggerDto::UserRequestedSwitch,
        )
        .await
        .unwrap();
    let prepared = manager
        .prepare_handoff_snapshot(snapshot.clone(), None)
        .await
        .unwrap();
    manager
        .update_handoff_status(
            &prepared.snapshot_id,
            SessionHandoffStatusDto::Activating,
            None,
        )
        .await
        .unwrap();
    let commit = || {
        manager.commit_provider_transition(
            &prepared.snapshot_id,
            "openai",
            ModelConfig::new("gpt-4o-mini"),
            GoslingMode::Approve,
        )
    };
    peer.update(&id)
        .gosling_mode(GoslingMode::Chat)
        .apply()
        .await
        .unwrap();
    assert!(commit()
        .await
        .unwrap_err()
        .to_string()
        .contains("session changed"));
    let unchanged = manager.get_session(&id, true).await.unwrap();
    assert_eq!(unchanged.gosling_mode, GoslingMode::Chat);
    assert_eq!(unchanged.model_config.unwrap().model_name, "gpt-4o");
    assert_eq!(
        unchanged
            .conversation
            .unwrap()
            .agent_visible_messages()
            .len(),
        1
    );

    peer.update(&id)
        .gosling_mode(GoslingMode::Approve)
        .apply()
        .await
        .unwrap();
    peer.set_authentication_profile(&id, Some("work"), Some("Work"), &Default::default())
        .await
        .unwrap();
    assert!(commit()
        .await
        .unwrap_err()
        .to_string()
        .contains("session changed"));
    let fork = |model| {
        manager.create_handoff_session(
            &id,
            "target".into(),
            "openai".into(),
            ModelConfig::new(model),
            snapshot.clone(),
        )
    };
    assert!(fork("gpt-4o-mini")
        .await
        .unwrap_err()
        .to_string()
        .contains("session changed"));
    assert_eq!(
        manager
            .get_session(&id, false)
            .await
            .unwrap()
            .credential_profile_id
            .as_deref(),
        Some("work"),
    );
}

#[tokio::test]
async fn handoff_rejects_a_target_model_different_from_the_reviewed_checkpoint() {
    let temp = tempfile::tempdir().unwrap();
    let manager = SessionManager::new(temp.path().to_path_buf());
    let id = source_session(&manager).await;
    let snapshot = SessionHandoffBuilder::new(&manager)
        .build(
            &id,
            "openai",
            "gpt-4o-mini",
            128_000,
            ProviderCapabilities::gosling_managed(),
            SessionHandoffTriggerDto::SessionFork,
        )
        .await
        .unwrap();
    let fork = |model| {
        manager.create_handoff_session(
            &id,
            "target".into(),
            "openai".into(),
            ModelConfig::new(model),
            snapshot.clone(),
        )
    };
    assert!(fork("other-model")
        .await
        .unwrap_err()
        .to_string()
        .contains("target"));
    assert!(fork("gpt-4o-mini").await.is_ok());
}

#[tokio::test]
async fn handoff_creation_commits_new_session_and_active_checkpoint_together() {
    let temp_dir = tempfile::tempdir().unwrap();
    let manager = SessionManager::new(temp_dir.path().to_path_buf());
    let source_session_id = source_session(&manager).await;
    manager
        .set_authentication_profile(
            &source_session_id,
            Some("fixture-profile"),
            Some("Work"),
            &Default::default(),
        )
        .await
        .unwrap();
    manager
        .add_message(
            &source_session_id,
            &Message::user().with_text("Finish the handoff implementation"),
        )
        .await
        .unwrap();
    let snapshot = SessionHandoffBuilder::new(&manager)
        .build(
            &source_session_id,
            "openai",
            "gpt-4o",
            128_000,
            ProviderCapabilities::gosling_managed(),
            SessionHandoffTriggerDto::SessionFork,
        )
        .await
        .unwrap();

    let (target, snapshot) = manager
        .create_handoff_session(
            &source_session_id,
            "Continuity target".to_string(),
            "openai".to_string(),
            ModelConfig::new("gpt-4o"),
            snapshot,
        )
        .await
        .unwrap();
    assert_eq!(snapshot.session_id, target.id);
    assert_eq!(
        target.credential_profile_id.as_deref(),
        Some("fixture-profile")
    );
    assert_eq!(
        manager
            .profile_session_count("fixture-profile")
            .await
            .unwrap(),
        2
    );
    assert_eq!(
        snapshot.source_session_id.as_deref(),
        Some(source_session_id.as_str())
    );
    assert_eq!(snapshot.status, SessionHandoffStatusDto::Active);
    assert_eq!(snapshot.generation, 1);
    let stored = manager
        .latest_handoff_snapshot(&target.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.snapshot_id, snapshot.snapshot_id);
    let conversation = target.conversation.unwrap();
    assert_eq!(conversation.messages().len(), 1);
    assert!(!conversation.messages()[0].metadata.user_visible);
    assert!(conversation.messages()[0].metadata.agent_visible);
    assert!(matches!(
        conversation.messages()[0].content.first(),
        Some(MessageContent::Text(_))
    ));
}

#[tokio::test]
async fn interrupted_handoff_recovery_requires_a_dead_owner() {
    let temp = tempfile::tempdir().unwrap();
    let manager = SessionManager::new(temp.path().to_path_buf());
    let id = source_session(&manager).await;
    let snapshot = SessionHandoffBuilder::new(&manager)
        .build(
            &id,
            "openai",
            "gpt-4o",
            128_000,
            ProviderCapabilities::gosling_managed(),
            SessionHandoffTriggerDto::UserRequestedSwitch,
        )
        .await
        .unwrap();
    let prepared = manager
        .prepare_handoff_snapshot(snapshot, None)
        .await
        .unwrap();
    let activating = manager
        .update_handoff_status(
            &prepared.snapshot_id,
            SessionHandoffStatusDto::Activating,
            None,
        )
        .await
        .unwrap();
    manager.update_handoff_snapshot(&activating).await.unwrap();
    manager
        .acknowledge_handoff_snapshot(&prepared.snapshot_id)
        .await
        .unwrap();
    let peer = SessionManager::new(temp.path().to_path_buf());
    peer.close_interrupted_turn(&id).await.unwrap();
    assert_eq!(
        peer.latest_handoff_snapshot(&id)
            .await
            .unwrap()
            .unwrap()
            .status,
        SessionHandoffStatusDto::Activating
    );

    let url = format!(
        "sqlite://{}",
        temp.path().join("sessions/sessions.db").display()
    );
    let pool = sqlx::SqlitePool::connect(&url).await.unwrap();
    let updated = sqlx::query(
        "UPDATE session_handoff_snapshots SET snapshot_json = json_set(snapshot_json, '$._activationOwnerPid', ?)
         WHERE snapshot_id = ? AND json_extract(snapshot_json, '$._activationOwnerPid') = ?",
    ).bind(i32::MAX).bind(&prepared.snapshot_id).bind(i64::from(std::process::id())).execute(&pool).await.unwrap();
    assert_eq!(updated.rows_affected(), 1);
    peer.close_interrupted_turn(&id).await.unwrap();
    let failed = manager.latest_handoff_snapshot(&id).await.unwrap().unwrap();
    assert_eq!(failed.status, SessionHandoffStatusDto::Failed);
    assert!(failed.failure.unwrap().contains("interrupted"));
}

#[tokio::test]
async fn stale_generation_is_rejected_and_failure_state_is_durable() {
    let temp_dir = tempfile::tempdir().unwrap();
    let manager = SessionManager::new(temp_dir.path().to_path_buf());
    let session_id = source_session(&manager).await;
    let snapshot = SessionHandoffBuilder::new(&manager)
        .build(
            &session_id,
            "openai",
            "gpt-4o",
            128_000,
            ProviderCapabilities::gosling_managed(),
            SessionHandoffTriggerDto::ManualCheckpoint,
        )
        .await
        .unwrap();
    let prepared = manager
        .prepare_handoff_snapshot(snapshot.clone(), Some(0))
        .await
        .unwrap();
    assert_eq!(prepared.generation, 1);
    assert!(manager
        .prepare_handoff_snapshot(snapshot, Some(0))
        .await
        .unwrap_err()
        .to_string()
        .contains("stale handoff generation"));

    manager
        .update_handoff_status(
            &prepared.snapshot_id,
            SessionHandoffStatusDto::Failed,
            Some("target initialization failed; Authorization: Bearer sk-hidden-secret-token"),
        )
        .await
        .unwrap();
    let latest = manager
        .latest_handoff_snapshot(&session_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(latest.status, SessionHandoffStatusDto::Failed);
    assert_eq!(
        latest.failure.as_deref(),
        Some("target initialization failed; [REDACTED]")
    );
    assert!(latest.redaction_report.redaction_count > 0);
    assert!(manager
        .update_handoff_status(
            &prepared.snapshot_id,
            SessionHandoffStatusDto::Activating,
            None
        )
        .await
        .is_err());
    assert_eq!(
        manager
            .latest_handoff_snapshot(&session_id)
            .await
            .unwrap()
            .unwrap()
            .status,
        SessionHandoffStatusDto::Failed
    );
}

#[tokio::test]
async fn large_history_is_hard_bounded_by_the_target_context() {
    let temp_dir = tempfile::tempdir().unwrap();
    let manager = SessionManager::new(temp_dir.path().to_path_buf());
    let session_id = source_session(&manager).await;
    for index in 0..100 {
        manager
            .add_message(
                &session_id,
                &Message::user().with_text(format!("message {index}: {}", "x".repeat(5_000))),
            )
            .await
            .unwrap();
    }

    let snapshot = SessionHandoffBuilder::new(&manager)
        .build(
            &session_id,
            "openai",
            "small-context-model",
            8_192,
            ProviderCapabilities::gosling_managed(),
            SessionHandoffTriggerDto::ManualCheckpoint,
        )
        .await
        .unwrap();

    assert!(snapshot.coverage.estimated_tokens <= 819);
    assert!(snapshot.coverage.recent_tail_message_count < 100);
    assert!(snapshot.redaction_report.truncated_item_count > 0);
}

#[tokio::test]
async fn large_context_models_receive_a_larger_reference_aware_checkpoint() {
    let temp_dir = tempfile::tempdir().unwrap();
    let manager = SessionManager::new(temp_dir.path().to_path_buf());
    let session_id = source_session(&manager).await;
    manager
        .add_message(
            &session_id,
            &Message::assistant().with_text(
                "MEGA-CONTEXT-PLAYTEST means exercise the saved multi-stage desktop workflow",
            ),
        )
        .await
        .unwrap();
    for index in 0..160 {
        manager
            .add_message(
                &session_id,
                &Message::assistant().with_text(format!(
                    "Intermediate analysis {index}: {}",
                    "evidence ".repeat(140)
                )),
            )
            .await
            .unwrap();
    }
    manager
        .add_message(
            &session_id,
            &Message::user().with_text("Continue the MEGA-CONTEXT-PLAYTEST plan"),
        )
        .await
        .unwrap();

    let snapshot = SessionHandoffBuilder::new(&manager)
        .build(
            &session_id,
            "openai",
            "large-context-model",
            1_000_000,
            ProviderCapabilities::gosling_managed(),
            SessionHandoffTriggerDto::ManualCheckpoint,
        )
        .await
        .unwrap();

    assert!(snapshot.coverage.estimated_tokens > 16_000);
    assert!(snapshot.coverage.estimated_tokens <= 64_000);
    assert!(snapshot.coverage.recent_tail_message_count > 80);
    assert!(snapshot
        .referenced_context
        .iter()
        .any(|item| item.content.contains("MEGA-CONTEXT-PLAYTEST means")));
}

#[tokio::test]
async fn pending_handoff_delivers_checkpoint_and_latest_user_once() {
    let temp_dir = tempfile::tempdir().unwrap();
    let manager = SessionManager::new(temp_dir.path().to_path_buf());
    let source_session_id = source_session(&manager).await;
    manager
        .add_message(
            &source_session_id,
            &Message::user().with_text("old raw history must not be replayed"),
        )
        .await
        .unwrap();
    let snapshot = SessionHandoffBuilder::new(&manager)
        .build(
            &source_session_id,
            "openai",
            "gpt-4o",
            128_000,
            ProviderCapabilities::gosling_managed(),
            SessionHandoffTriggerDto::SessionFork,
        )
        .await
        .unwrap();
    let (target, snapshot) = manager
        .create_handoff_session(
            &source_session_id,
            "Target".to_string(),
            "openai".to_string(),
            ModelConfig::new("gpt-4o"),
            snapshot,
        )
        .await
        .unwrap();
    let current_user = Message::user().with_text("continue the current task");
    manager
        .add_message(&target.id, &current_user)
        .await
        .unwrap();
    let stored = manager.get_session(&target.id, true).await.unwrap();
    let conversation = stored.conversation.unwrap_or_else(Conversation::default);

    let (delivered, pending_id) = gosling::session::handoff::conversation_for_pending_handoff(
        &manager,
        &target.id,
        &conversation,
    )
    .await
    .unwrap();

    assert_eq!(pending_id.as_deref(), Some(snapshot.snapshot_id.as_str()));
    assert_eq!(delivered.messages().len(), 2);
    assert!(!delivered
        .messages()
        .iter()
        .any(|message| message.as_concat_text() == "old raw history must not be replayed"));
    assert_eq!(
        delivered
            .messages()
            .iter()
            .filter(|message| message.as_concat_text() == "continue the current task")
            .count(),
        1
    );
}

#[tokio::test]
async fn provider_managed_bootstrap_combines_checkpoint_and_current_request_once() {
    let temp_dir = tempfile::tempdir().unwrap();
    let manager = SessionManager::new(temp_dir.path().to_path_buf());
    let source_session_id = source_session(&manager).await;
    manager
        .add_message(
            &source_session_id,
            &Message::user().with_text("preserve the provider-owned objective"),
        )
        .await
        .unwrap();
    let snapshot = SessionHandoffBuilder::new(&manager)
        .build(
            &source_session_id,
            "acp-provider",
            "managed-model",
            128_000,
            ProviderCapabilities::provider_managed(),
            SessionHandoffTriggerDto::SessionFork,
        )
        .await
        .unwrap();
    let (target, snapshot) = manager
        .create_handoff_session(
            &source_session_id,
            "Managed target".to_string(),
            "acp-provider".to_string(),
            ModelConfig::new("managed-model"),
            snapshot,
        )
        .await
        .unwrap();
    manager
        .add_message(
            &target.id,
            &Message::user().with_text("continue without replaying side effects"),
        )
        .await
        .unwrap();
    let conversation = manager
        .get_session(&target.id, true)
        .await
        .unwrap()
        .conversation
        .unwrap();

    let (delivered, pending_id) = gosling::session::handoff::conversation_for_pending_handoff(
        &manager,
        &target.id,
        &conversation,
    )
    .await
    .unwrap();

    assert_eq!(pending_id.as_deref(), Some(snapshot.snapshot_id.as_str()));
    assert_eq!(delivered.messages().len(), 1);
    let prompt = delivered.messages()[0].as_concat_text();
    assert!(prompt.contains("preserve the provider-owned objective"));
    assert_eq!(
        prompt
            .matches("continue without replaying side effects")
            .count(),
        1
    );
}

#[tokio::test]
async fn new_context_delivery_excludes_the_checkpoint() {
    let temp_dir = tempfile::tempdir().unwrap();
    let manager = SessionManager::new(temp_dir.path().to_path_buf());
    let source_session_id = source_session(&manager).await;
    manager
        .add_message(
            &source_session_id,
            &Message::user().with_text("history that must stay behind"),
        )
        .await
        .unwrap();
    let capabilities = ProviderCapabilities {
        context_ownership: ContextOwnership::Provider,
        bootstrap_handoff: CapabilitySupport::Unsupported,
        ..ProviderCapabilities::provider_managed()
    };
    let snapshot = SessionHandoffBuilder::new(&manager)
        .build(
            &source_session_id,
            "new-context-provider",
            "new-context-model",
            128_000,
            capabilities,
            SessionHandoffTriggerDto::SessionFork,
        )
        .await
        .unwrap();
    let (target, _) = manager
        .create_handoff_session(
            &source_session_id,
            "New context target".to_string(),
            "new-context-provider".to_string(),
            ModelConfig::new("new-context-model"),
            snapshot,
        )
        .await
        .unwrap();
    manager
        .add_message(
            &target.id,
            &Message::user().with_text("start clean from this request"),
        )
        .await
        .unwrap();
    let conversation = manager
        .get_session(&target.id, true)
        .await
        .unwrap()
        .conversation
        .unwrap();

    let (delivered, pending_id) = gosling::session::handoff::conversation_for_pending_handoff(
        &manager,
        &target.id,
        &conversation,
    )
    .await
    .unwrap();

    assert!(pending_id.is_none());
    assert_eq!(delivered.messages().len(), 1);
    assert_eq!(
        delivered.messages()[0].as_concat_text(),
        "start clean from this request"
    );
    assert!(!delivered.messages()[0]
        .as_concat_text()
        .contains("history that must stay behind"));
}

#[tokio::test]
async fn provider_transition_rebases_current_usage_and_preserves_accumulated_usage() {
    let temp_dir = tempfile::tempdir().unwrap();
    let manager = SessionManager::new(temp_dir.path().to_path_buf());
    let session_id = source_session(&manager).await;
    let accumulated = gosling_providers::conversation::token_usage::Usage::new(
        Some(1_000),
        Some(200),
        Some(1_200),
    );
    manager
        .update(&session_id)
        .usage(gosling_providers::conversation::token_usage::Usage::new(
            Some(900),
            Some(100),
            Some(1_000),
        ))
        .context_usage_estimated(false)
        .last_request_tokens(Some(1_000))
        .accumulated_usage(accumulated)
        .apply()
        .await
        .unwrap();
    manager
        .add_message(
            &session_id,
            &Message::user().with_text("continue with a fresh target context"),
        )
        .await
        .unwrap();
    let snapshot = SessionHandoffBuilder::new(&manager)
        .build(
            &session_id,
            "openai",
            "gpt-4o",
            128_000,
            ProviderCapabilities::gosling_managed(),
            SessionHandoffTriggerDto::UserRequestedSwitch,
        )
        .await
        .unwrap();
    let prepared = manager
        .prepare_handoff_snapshot(snapshot, None)
        .await
        .unwrap();
    manager
        .update_handoff_status(
            &prepared.snapshot_id,
            SessionHandoffStatusDto::Activating,
            None,
        )
        .await
        .unwrap();

    manager
        .commit_provider_transition(
            &prepared.snapshot_id,
            "openai",
            ModelConfig::new("gpt-4o"),
            GoslingMode::Approve,
        )
        .await
        .unwrap();

    let transitioned = manager.get_session(&session_id, false).await.unwrap();
    let checkpoint_tokens = prepared.coverage.estimated_tokens as i32;
    assert_eq!(
        transitioned.usage,
        gosling_providers::conversation::token_usage::Usage::new(
            Some(checkpoint_tokens),
            Some(0),
            Some(checkpoint_tokens),
        )
    );
    assert!(transitioned.context_usage_estimated);
    // The outgoing provider's last request says nothing about the incoming
    // model's window, so it must not survive the rebase and be published
    // against the new context limit.
    assert_eq!(transitioned.last_request_tokens, None);
    assert_eq!(transitioned.accumulated_usage, accumulated);
}

async fn switch_model_then_prompt(
    manager: &SessionManager,
    session_id: &str,
    prompt: &str,
) -> (Conversation, Option<String>) {
    let snapshot = SessionHandoffBuilder::new(manager)
        .build(
            session_id,
            "openai",
            "gpt-4o-mini",
            128_000,
            ProviderCapabilities::gosling_managed(),
            SessionHandoffTriggerDto::ModelChangeRequiresRecreation,
        )
        .await
        .unwrap();
    let prepared = manager
        .prepare_handoff_snapshot(snapshot, None)
        .await
        .unwrap();
    manager
        .update_handoff_status(
            &prepared.snapshot_id,
            SessionHandoffStatusDto::Activating,
            None,
        )
        .await
        .unwrap();
    manager
        .commit_provider_transition(
            &prepared.snapshot_id,
            "openai",
            ModelConfig::new("gpt-4o-mini"),
            GoslingMode::Approve,
        )
        .await
        .unwrap();
    manager
        .add_message(session_id, &Message::user().with_text(prompt))
        .await
        .unwrap();
    let conversation = manager
        .get_session(session_id, true)
        .await
        .unwrap()
        .conversation
        .unwrap();
    gosling::session::handoff::conversation_for_pending_handoff(manager, session_id, &conversation)
        .await
        .unwrap()
}

// GSL-PT-20260927-A13: `/model` on a fresh session prefixed the first prompt
// with a ~3 KB checkpoint that covered nothing.
#[tokio::test]
async fn model_switch_on_an_empty_session_sends_the_prompt_without_a_checkpoint() {
    let temp_dir = tempfile::tempdir().unwrap();
    let manager = SessionManager::new(temp_dir.path().to_path_buf());
    let session_id = source_session(&manager).await;

    let (delivered, pending_id) =
        switch_model_then_prompt(&manager, &session_id, "Say HELLO").await;

    assert!(pending_id.is_none());
    assert_eq!(delivered.messages().len(), 1);
    assert_eq!(delivered.messages()[0].as_concat_text(), "Say HELLO");
    let stored = manager.get_session(&session_id, true).await.unwrap();
    assert_eq!(stored.conversation.unwrap().messages().len(), 1);
    assert_eq!(stored.usage.total_tokens, Some(0));
}

#[tokio::test]
async fn model_switch_on_a_session_with_history_still_carries_its_checkpoint() {
    let temp_dir = tempfile::tempdir().unwrap();
    let manager = SessionManager::new(temp_dir.path().to_path_buf());
    let session_id = source_session(&manager).await;
    manager
        .add_message(
            &session_id,
            &Message::user().with_text("remember the MARKER-A13-KEEP objective"),
        )
        .await
        .unwrap();

    let (delivered, pending_id) =
        switch_model_then_prompt(&manager, &session_id, "Say HELLO").await;

    assert!(pending_id.is_some());
    assert_eq!(delivered.messages().len(), 2);
    let checkpoint = delivered.messages()[0].as_concat_text();
    assert!(checkpoint.starts_with("# Gosling session checkpoint"));
    assert!(checkpoint.contains("MARKER-A13-KEEP"));
    assert_eq!(delivered.messages()[1].as_concat_text(), "Say HELLO");
}

#[tokio::test]
async fn provider_transition_preserves_unknown_message_metadata() {
    let temp_dir = tempfile::tempdir().unwrap();
    let manager = SessionManager::new(temp_dir.path().to_path_buf());
    let session_id = source_session(&manager).await;
    manager
        .add_message(
            &session_id,
            &Message::user().with_text("preserve forward-compatible metadata"),
        )
        .await
        .unwrap();

    let database_url = format!(
        "sqlite://{}",
        temp_dir.path().join("sessions/sessions.db").display()
    );
    let pool = sqlx::SqlitePool::connect(&database_url).await.unwrap();
    sqlx::query(
        "UPDATE messages SET metadata_json = json_set(metadata_json, '$.futureField', 'preserve-me') WHERE session_id = ?",
    )
    .bind(&session_id)
    .execute(&pool)
    .await
    .unwrap();

    let snapshot = SessionHandoffBuilder::new(&manager)
        .build(
            &session_id,
            "openai",
            "gpt-4o",
            128_000,
            ProviderCapabilities::gosling_managed(),
            SessionHandoffTriggerDto::UserRequestedSwitch,
        )
        .await
        .unwrap();
    let prepared = manager
        .prepare_handoff_snapshot(snapshot, None)
        .await
        .unwrap();
    manager
        .update_handoff_status(
            &prepared.snapshot_id,
            SessionHandoffStatusDto::Activating,
            None,
        )
        .await
        .unwrap();
    manager
        .commit_provider_transition(
            &prepared.snapshot_id,
            "openai",
            ModelConfig::new("gpt-4o"),
            GoslingMode::Approve,
        )
        .await
        .unwrap();

    let metadata_json: String =
        sqlx::query_scalar("SELECT metadata_json FROM messages WHERE session_id = ?")
            .bind(&session_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    let metadata: serde_json::Value = serde_json::from_str(&metadata_json).unwrap();
    assert_eq!(
        metadata.get("agentVisible"),
        Some(&serde_json::json!(false))
    );
    assert_eq!(metadata.get("userVisible"), Some(&serde_json::json!(true)));
    assert_eq!(
        metadata.get("futureField"),
        Some(&serde_json::json!("preserve-me"))
    );
}

#[tokio::test]
async fn retention_and_session_delete_keep_checkpoint_storage_bounded() {
    let temp_dir = tempfile::tempdir().unwrap();
    let manager = SessionManager::new(temp_dir.path().to_path_buf());
    let session_id = source_session(&manager).await;
    let builder = SessionHandoffBuilder::new(&manager);

    for _ in 0..7 {
        let snapshot = builder
            .build(
                &session_id,
                "openai",
                "gpt-4o",
                128_000,
                ProviderCapabilities::gosling_managed(),
                SessionHandoffTriggerDto::ManualCheckpoint,
            )
            .await
            .unwrap();
        let prepared = manager
            .prepare_handoff_snapshot(snapshot, None)
            .await
            .unwrap();
        manager
            .update_handoff_status(
                &prepared.snapshot_id,
                SessionHandoffStatusDto::Failed,
                Some("injected failure"),
            )
            .await
            .unwrap();
    }
    let snapshot = builder
        .build(
            &session_id,
            "openai",
            "gpt-4o",
            128_000,
            ProviderCapabilities::gosling_managed(),
            SessionHandoffTriggerDto::ManualCheckpoint,
        )
        .await
        .unwrap();
    let prepared = manager
        .prepare_handoff_snapshot(snapshot, None)
        .await
        .unwrap();
    manager
        .update_handoff_status(
            &prepared.snapshot_id,
            SessionHandoffStatusDto::Activating,
            None,
        )
        .await
        .unwrap();
    manager
        .commit_provider_transition(
            &prepared.snapshot_id,
            "openai",
            ModelConfig::new("gpt-4o"),
            GoslingMode::Approve,
        )
        .await
        .unwrap();

    let database_url = format!(
        "sqlite://{}",
        temp_dir.path().join("sessions/sessions.db").display()
    );
    let pool = sqlx::SqlitePool::connect(&database_url).await.unwrap();
    let retained: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM session_handoff_snapshots WHERE session_id = ?")
            .bind(&session_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(retained, 5);

    manager.delete_session(&session_id).await.unwrap();
    let remaining: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM session_handoff_snapshots WHERE session_id = ?")
            .bind(&session_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(remaining, 0);
}

#[tokio::test]
async fn structured_failures_remain_current_until_the_same_check_succeeds() {
    let dir = tempfile::tempdir().unwrap();
    let manager = SessionManager::new(dir.path().to_path_buf());
    let session = source_session(&manager).await;
    for (id, cmd, code) in [
        ("first", "check", 7),
        ("other", "lint", 2),
        ("retry", "check", 0),
    ] {
        let call =
            CallToolRequestParams::new("shell").with_arguments(rmcp::object!({"command": cmd}));
        let mut result = CallToolResult::success(vec![Content::text("done")]);
        result.structured_content = Some(serde_json::json!({"exit_code":code}));
        for msg in [
            Message::assistant().with_tool_request(id, Ok(call)),
            Message::user().with_tool_response(id, Ok(result)),
        ] {
            manager
                .add_message(&session, &msg.with_generated_id())
                .await
                .unwrap();
        }
    }
    let snapshot = SessionHandoffBuilder::new(&manager)
        .build(
            &session,
            "anthropic",
            "claude-sonnet",
            128_000,
            ProviderCapabilities::gosling_managed(),
            SessionHandoffTriggerDto::ProviderFailure,
        )
        .await
        .unwrap();
    assert_eq!(snapshot.current_errors.len(), 1);
    assert!(snapshot.current_errors[0].content.contains("exit 2"));
    assert_eq!(snapshot.attempted_mitigations.len(), 1);
    assert!(snapshot.attempted_mitigations[0].content.contains("exit 7"));
    assert_eq!(snapshot.commands_and_checks.len(), 1);
    assert_eq!(snapshot.commands_and_checks[0].content, "check — succeeded");
}

#[tokio::test]
async fn paged_resume_and_handoff_keep_the_prior_workflow_and_failure_without_raw_replay() {
    let dir = tempfile::tempdir().unwrap();
    let manager = SessionManager::new(dir.path().to_path_buf());
    let id = source_session(&manager).await;
    let request = "Audit the MCP server, repair the accepted defect, then audit the patch.";
    let failed = Message::user().with_generated_id().with_tool_response(
        "attempt",
        Ok(CallToolResult::error(vec![Content::text(
            "E_PREVIOUS_TEST password=hunter2",
        )])),
    );
    for message in [
        Message::user().with_text(request),
        Message::assistant().with_tool_request(
            "attempt",
            Ok(CallToolRequestParams::new("developer__analyze")),
        ),
        failed.clone(),
        Message::assistant().with_tool_request(
            "legacy",
            Ok(CallToolRequestParams::new("developer__analyze")),
        ),
        Message::user().with_tool_response(
            "legacy",
            Ok(CallToolResult::success(vec![Content::text(
                "coverage unverified",
            )])),
        ),
    ] {
        manager.add_message(&id, &message).await.unwrap();
    }
    for i in 0..85 {
        manager
            .add_message(
                &id,
                &Message::assistant().with_text(format!("Intervening row {i}")),
            )
            .await
            .unwrap();
    }
    let mut unfinished = Message::assistant().with_text("audit UNFINISHED_LEAK");
    unfinished.metadata.incomplete = true;
    let mut undelivered = Message::user()
        .with_text("audit HIDDEN_STEER_LEAK")
        .with_visibility(true, false);
    undelivered.metadata.steer = true;
    for message in [
        unfinished,
        Message::user().with_text("continue the audit"),
        undelivered,
    ] {
        manager.add_message(&id, &message).await.unwrap();
    }
    let resumed = manager
        .get_session_for_compacted_resume(&id, 2)
        .await
        .unwrap()
        .conversation
        .unwrap();
    let text = resumed
        .agent_visible_messages()
        .iter()
        .map(Message::as_concat_text)
        .collect::<String>();
    assert_eq!(text.matches("continue the audit").count(), 1);
    for expected in [
        request,
        "E_PREVIOUS_TEST",
        "unknown",
        failed.id.as_deref().unwrap(),
    ] {
        assert!(text.contains(expected), "{text}");
    }
    assert!(!text.contains("hunter2") && !text.contains("Intervening row"));
    let snapshot = SessionHandoffBuilder::new(&manager)
        .build(
            &id,
            "mock",
            "target",
            128_000,
            ProviderCapabilities::gosling_managed(),
            SessionHandoffTriggerDto::UserRequestedSwitch,
        )
        .await
        .unwrap();
    assert!(snapshot.next_actions[0].content.contains(request));
    assert_eq!(
        snapshot.latest_user_intent.as_ref().unwrap().content,
        "continue the audit"
    );
    assert!(snapshot.current_errors.iter().any(
        |item| item.source_message_id == failed.id && item.content.contains("E_PREVIOUS_TEST")
    ));
    assert!(snapshot.completed_work.is_empty());
    let rendered = serde_json::to_string(&snapshot).unwrap();
    for excluded in ["UNFINISHED_LEAK", "HIDDEN_STEER_LEAK", "hunter2"] {
        assert!(!rendered.contains(excluded));
    }
}

#[tokio::test]
async fn activation_rejects_an_in_place_edit_after_preparation() {
    let dir = tempfile::tempdir().unwrap();
    let manager = SessionManager::new(dir.path().to_path_buf());
    let id = source_session(&manager).await;
    let message = Message::user()
        .with_generated_id()
        .with_text("Original request");
    manager.add_message(&id, &message).await.unwrap();
    let snapshot = SessionHandoffBuilder::new(&manager)
        .build(
            &id,
            "mock",
            "target",
            128_000,
            ProviderCapabilities::gosling_managed(),
            SessionHandoffTriggerDto::UserRequestedSwitch,
        )
        .await
        .unwrap();
    let prepared = manager
        .prepare_handoff_snapshot(snapshot, None)
        .await
        .unwrap();
    manager
        .update_handoff_status(
            &prepared.snapshot_id,
            SessionHandoffStatusDto::Activating,
            None,
        )
        .await
        .unwrap();
    let changed = message.with_text("Keep the extra review");
    manager.upsert_message(&id, &changed).await.unwrap();
    let error = manager
        .commit_provider_transition(
            &prepared.snapshot_id,
            "mock",
            ModelConfig::new("target"),
            GoslingMode::Approve,
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("session changed"), "{error}");
    let source = manager.get_session(&id, true).await.unwrap();
    assert_eq!(source.provider_name.as_deref(), Some("openai"));
    assert!(source.conversation.unwrap().agent_visible_messages()[0]
        .as_concat_text()
        .contains("extra review"));
}
