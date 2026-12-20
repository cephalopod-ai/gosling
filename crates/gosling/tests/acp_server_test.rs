#[allow(dead_code)]
#[path = "acp_common_tests/mod.rs"]
mod common_tests;
use agent_client_protocol::schema::v1::{
    ContentBlock, ListSessionsRequest, ListSessionsResponse, McpServer, McpServerHttp,
    NewSessionRequest, PromptRequest, SessionConfigKind, SessionConfigOptionCategory,
    SessionConfigOptionValue, SessionInfo, SessionUpdate, SetSessionConfigOptionRequest,
    StopReason, TextContent,
};
use agent_client_protocol::ErrorCode;
use common_tests::fixtures::server::AcpServerConnection;
use common_tests::fixtures::{
    run_test, Connection, OpenAiFixture, PermissionDecision, Session, SessionData,
    TestConnectionConfig,
};
#[cfg(feature = "code-mode")]
use common_tests::run_prompt_codemode;
use common_tests::{
    run_close_session, run_config_mcp, run_config_option_mode_set, run_config_option_model_set,
    run_delete_session, run_fs_read_text_file_true, run_fs_write_text_file_false,
    run_fs_write_text_file_true, run_initialize_doesnt_hit_provider, run_list_sessions,
    run_load_mode, run_load_model, run_load_session_error, run_load_session_mcp,
    run_load_session_replays_image_attachment, run_mode_set, run_model_list, run_model_set,
    run_model_set_error_session_not_found, run_new_session_returns_initial_config,
    run_new_session_uses_current_config_mode, run_permission_persistence, run_prompt_basic,
    run_prompt_error, run_prompt_image, run_prompt_image_attachment, run_prompt_mcp,
    run_prompt_model_mismatch, run_prompt_skill, run_session_name_update_notification,
    run_shell_terminal_false, run_shell_terminal_true,
};
use gosling::config::GoslingMode;
use gosling::conversation::message::{Message, MessageMetadata};
use gosling::custom_requests::{GetSessionInfoRequest, GetSessionInfoResponse};
use gosling::session::{SessionManager, SessionType};
use gosling_test_support::{IgnoreSessionId, McpFixture, TEST_MODEL};
use std::path::Path;
use std::sync::Arc;

tests_config_option_set_error!(AcpServerConnection);
tests_mode_set_error!(AcpServerConnection);

async fn seed_list_sessions(data_root: &Path, working_dir: &Path, count: usize) {
    let session_manager = SessionManager::new(data_root.to_path_buf());
    for index in 0..count {
        let session = session_manager
            .create_session(
                working_dir.to_path_buf(),
                format!("Seed session {index}"),
                SessionType::Acp,
                GoslingMode::default(),
            )
            .await
            .unwrap();
        session_manager
            .add_message(&session.id, &Message::user().with_text("hello"))
            .await
            .unwrap();
    }
}

async fn seed_list_session_with_message(
    data_root: &Path,
    working_dir: &Path,
    name: &str,
    session_type: SessionType,
    message: &str,
) {
    let session_manager = SessionManager::new(data_root.to_path_buf());
    let session = session_manager
        .create_session(
            working_dir.to_path_buf(),
            name.to_string(),
            session_type,
            GoslingMode::default(),
        )
        .await
        .unwrap();
    session_manager
        .add_message(&session.id, &Message::user().with_text(message))
        .await
        .unwrap();
}

async fn new_connection(data_root: &Path) -> AcpServerConnection {
    let openai = OpenAiFixture::new(
        vec![],
        <AcpServerConnection as Connection>::expected_session_id(),
    )
    .await;
    <AcpServerConnection as Connection>::new(
        TestConnectionConfig {
            data_root: data_root.to_path_buf(),
            ..Default::default()
        },
        openai,
    )
    .await
}

async fn list_sessions_request(
    conn: &AcpServerConnection,
    request: ListSessionsRequest,
) -> anyhow::Result<ListSessionsResponse> {
    conn.cx()
        .send_request(request)
        .block_task()
        .await
        .map_err(Into::into)
}

async fn get_session_info_request(
    conn: &AcpServerConnection,
    request: GetSessionInfoRequest,
) -> anyhow::Result<GetSessionInfoResponse> {
    conn.cx()
        .send_request(request)
        .block_task()
        .await
        .map_err(Into::into)
}

#[test]
fn test_added_working_directory_is_saved_for_reopen_and_future_workspace_chats() {
    run_test(async {
        use gosling::custom_requests::AddSessionWorkingDirRequest;
        use gosling::workspace::WorkspaceService;

        let data_root = tempfile::tempdir().unwrap();
        let work_dir = tempfile::tempdir().unwrap();
        let added_dir = tempfile::tempdir().unwrap();
        let conn = new_connection(data_root.path()).await;
        let service = WorkspaceService::initialize(data_root.path(), work_dir.path())
            .await
            .unwrap();
        let (_, workspace_id, _) = service.list().unwrap();
        let mut workspace =
            gosling::workspace::WorkspaceMutation::from(&service.get(&workspace_id).unwrap());
        workspace.working_folder = work_dir.path().to_string_lossy().to_string();
        for output in &mut workspace.product_output_folders {
            output.path = work_dir
                .path()
                .join("Outputs")
                .to_string_lossy()
                .to_string();
        }
        service.update(&workspace_id, workspace).await.unwrap();
        let request = || {
            NewSessionRequest::new(work_dir.path()).meta(serde_json::Map::from_iter([(
                "workspaceId".into(),
                serde_json::json!(workspace_id),
            )]))
        };
        let original = conn
            .cx()
            .send_request(request())
            .block_task()
            .await
            .unwrap();
        let sibling = conn
            .cx()
            .send_request(request())
            .block_task()
            .await
            .unwrap();
        let addition = conn
            .cx()
            .send_request(AddSessionWorkingDirRequest {
                session_id: original.session_id.0.to_string(),
                working_dir: added_dir.path().to_string_lossy().to_string(),
            })
            .block_task()
            .await
            .unwrap();
        let canonical = std::fs::canonicalize(added_dir.path()).unwrap();
        assert!(addition
            .additional_working_dirs
            .contains(&canonical.to_string_lossy().to_string()));

        let manager = SessionManager::new(data_root.path().to_path_buf());
        let original_snapshot = manager
            .get_session(&original.session_id.0, false)
            .await
            .unwrap();
        assert!(original_snapshot
            .additional_working_dirs
            .contains(&canonical));
        let sibling_snapshot = manager
            .get_session(&sibling.session_id.0, false)
            .await
            .unwrap();
        assert!(!sibling_snapshot
            .additional_working_dirs
            .contains(&canonical));

        let future = conn
            .cx()
            .send_request(request())
            .block_task()
            .await
            .unwrap();
        let future_snapshot = manager
            .get_session(&future.session_id.0, false)
            .await
            .unwrap();
        assert!(future_snapshot.additional_working_dirs.contains(&canonical));

        let reopened = new_connection(data_root.path()).await;
        reopened
            .cx()
            .send_request(agent_client_protocol::schema::v1::LoadSessionRequest::new(
                original.session_id,
                work_dir.path(),
            ))
            .block_task()
            .await
            .unwrap();
        let reloaded = manager
            .get_session(&original_snapshot.id, false)
            .await
            .unwrap();
        assert!(reloaded.additional_working_dirs.contains(&canonical));
        assert_eq!(
            reloaded.workspace_context,
            original_snapshot.workspace_context
        );
    });
}

fn assert_invalid_params(error: anyhow::Error) {
    let acp_error = error.downcast::<agent_client_protocol::Error>().unwrap();
    assert_eq!(acp_error.code, ErrorCode::InvalidParams);
}

fn include_last_message_snippet_meta(
    value: serde_json::Value,
) -> serde_json::Map<String, serde_json::Value> {
    gosling_meta([("includeLastMessageSnippet", value)])
}

fn archive_state_meta(value: serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
    gosling_meta([("archiveState", value)])
}

fn gosling_meta<const N: usize>(
    entries: [(&str, serde_json::Value); N],
) -> serde_json::Map<String, serde_json::Value> {
    let mut gosling = serde_json::Map::new();
    for (key, value) in entries {
        gosling.insert(key.to_string(), value);
    }

    let mut meta = serde_json::Map::new();
    meta.insert("gosling".to_string(), serde_json::Value::Object(gosling));
    meta
}

fn last_message_snippet(session: &SessionInfo) -> Option<&str> {
    session
        .meta
        .as_ref()
        .and_then(|meta| meta.get("lastMessageSnippet"))
        .and_then(serde_json::Value::as_str)
}

#[test]
fn test_config_mcp() {
    run_test(async { run_config_mcp::<AcpServerConnection>().await });
}

#[test]
fn test_prompt_repeating_a_failing_tool_call_stops_with_max_turn_requests() {
    run_test(async {
        let prompt = "Keep calling get_code until it works.";
        // One tool call that fails (no such tool), then three repetition denials. A fifth
        // provider request would find no exchange and fail the prompt instead.
        let exchanges = (0..4)
            .map(|_| {
                (
                    prompt.to_string(),
                    include_str!("acp_test_data/openai_tool_call.txt"),
                )
            })
            .collect();
        let openai = OpenAiFixture::new(
            exchanges,
            <AcpServerConnection as Connection>::expected_session_id(),
        )
        .await;
        let mut conn = <AcpServerConnection as Connection>::new(
            TestConnectionConfig {
                gosling_mode: GoslingMode::Auto,
                ..Default::default()
            },
            openai,
        )
        .await;
        let SessionData { session, .. } = conn.new_session().await.unwrap();

        let response = conn
            .cx()
            .send_request(PromptRequest::new(
                session.session_id().clone(),
                vec![ContentBlock::Text(TextContent::new(prompt))],
            ))
            .block_task()
            .await
            .unwrap();

        assert_eq!(response.stop_reason, StopReason::MaxTurnRequests);
    });
}

// GSL-PT-20260927-F08: an empty prompt reached the provider as a placeholder
// "Hello" turn instead of being rejected.
#[test]
fn test_prompt_without_content_is_rejected_before_the_provider_is_called() {
    run_test(async {
        let openai = OpenAiFixture::new(
            Vec::new(),
            <AcpServerConnection as Connection>::expected_session_id(),
        )
        .await;
        let mut conn =
            <AcpServerConnection as Connection>::new(TestConnectionConfig::default(), openai).await;
        let SessionData { session, .. } = conn.new_session().await.unwrap();

        let error = conn
            .cx()
            .send_request(PromptRequest::new(session.session_id().clone(), Vec::new()))
            .block_task()
            .await
            .expect_err("an empty prompt must be rejected");

        assert_eq!(
            error.code,
            agent_client_protocol::Error::invalid_params().code,
            "{error:?}"
        );
    });
}

#[test]
fn test_config_option_mode_set() {
    run_test(async { run_config_option_mode_set::<AcpServerConnection>().await });
}

#[test]
fn test_list_sessions() {
    run_test(async { run_list_sessions::<AcpServerConnection>().await });
}

#[test]
fn test_list_sessions_emits_computed_snippet() {
    run_test(async {
        let data_root = tempfile::tempdir().unwrap();
        let cwd = Path::new("/tmp/acp-session-list-snippet");
        let session_manager = SessionManager::new(data_root.path().to_path_buf());
        let session = session_manager
            .create_session(
                cwd.to_path_buf(),
                "Live subtitle".to_string(),
                SessionType::Acp,
                GoslingMode::default(),
            )
            .await
            .unwrap();
        session_manager
            .add_message(
                &session.id,
                &Message::user().with_text("**raw** _markdown_ subtitle"),
            )
            .await
            .unwrap();
        session_manager
            .add_message(
                &session.id,
                &Message::assistant()
                    .with_text("hidden newer text")
                    .with_metadata(MessageMetadata::agent_only()),
            )
            .await
            .unwrap();

        let conn = new_connection(data_root.path()).await;
        let response = list_sessions_request(
            &conn,
            ListSessionsRequest::new()
                .meta(include_last_message_snippet_meta(serde_json::Value::Null)),
        )
        .await
        .unwrap();

        assert_eq!(response.sessions.len(), 1);
        assert_eq!(last_message_snippet(&response.sessions[0]), None);

        let response = list_sessions_request(
            &conn,
            ListSessionsRequest::new().meta(include_last_message_snippet_meta(
                serde_json::Value::Bool(false),
            )),
        )
        .await
        .unwrap();

        assert_eq!(response.sessions.len(), 1);
        assert_eq!(last_message_snippet(&response.sessions[0]), None);

        let response = list_sessions_request(
            &conn,
            ListSessionsRequest::new().meta(include_last_message_snippet_meta(
                serde_json::Value::Bool(true),
            )),
        )
        .await
        .unwrap();

        assert_eq!(response.sessions.len(), 1);
        assert_eq!(
            last_message_snippet(&response.sessions[0]),
            Some("**raw** _markdown_ subtitle")
        );
    });
}

#[test]
fn test_list_sessions_pagination() {
    run_test(async {
        let data_root = tempfile::tempdir().unwrap();
        seed_list_sessions(data_root.path(), Path::new("/tmp/acp-session-list"), 51).await;
        let conn = new_connection(data_root.path()).await;

        let first = list_sessions_request(&conn, ListSessionsRequest::new())
            .await
            .unwrap();
        assert_eq!(first.sessions.len(), 50);
        assert!(first
            .sessions
            .iter()
            .all(|session| last_message_snippet(session).is_none()));

        let second = list_sessions_request(
            &conn,
            ListSessionsRequest::new()
                .cursor(first.next_cursor.clone().unwrap())
                .meta(include_last_message_snippet_meta(serde_json::Value::Bool(
                    true,
                ))),
        )
        .await
        .unwrap();
        assert_eq!(second.sessions.len(), 1);
        assert!(second.next_cursor.is_none());
        assert_eq!(last_message_snippet(&second.sessions[0]), Some("hello"));

        let second_id = &second.sessions[0].session_id;
        assert!(first
            .sessions
            .iter()
            .all(|session| session.session_id != *second_id));
    });
}

#[test]
fn test_list_sessions_query_filters_results() {
    run_test(async {
        let data_root = tempfile::tempdir().unwrap();
        let cwd = Path::new("/tmp/acp-session-list");
        seed_list_session_with_message(
            data_root.path(),
            cwd,
            "Postgres session",
            SessionType::Acp,
            "Discuss Postgres migrations",
        )
        .await;
        seed_list_session_with_message(
            data_root.path(),
            cwd,
            "Mobile session",
            SessionType::Acp,
            "Plan the mobile release",
        )
        .await;
        let conn = new_connection(data_root.path()).await;

        let mut meta = serde_json::Map::new();
        meta.insert(
            "query".to_string(),
            serde_json::Value::String("postgres".to_string()),
        );
        let response = list_sessions_request(&conn, ListSessionsRequest::new().meta(meta))
            .await
            .unwrap();

        assert_eq!(response.sessions.len(), 1);
        assert_eq!(
            response.sessions[0].title.as_deref(),
            Some("Postgres session")
        );
        assert!(response.next_cursor.is_none());
    });
}

#[test]
fn test_list_sessions_types_override_filters_results() {
    run_test(async {
        let data_root = tempfile::tempdir().unwrap();
        let cwd = Path::new("/tmp/acp-session-list");
        seed_list_session_with_message(
            data_root.path(),
            cwd,
            "ACP session",
            SessionType::Acp,
            "ACP message",
        )
        .await;
        seed_list_session_with_message(
            data_root.path(),
            cwd,
            "User session",
            SessionType::User,
            "User message",
        )
        .await;
        let conn = new_connection(data_root.path()).await;

        let mut meta = serde_json::Map::new();
        meta.insert(
            "types".to_string(),
            serde_json::Value::Array(vec![serde_json::Value::String("user".to_string())]),
        );
        let response = list_sessions_request(&conn, ListSessionsRequest::new().meta(meta))
            .await
            .unwrap();

        assert_eq!(response.sessions.len(), 1);
        assert_eq!(response.sessions[0].title.as_deref(), Some("User session"));
        assert!(response.next_cursor.is_none());
    });
}

#[test]
fn test_list_sessions_types_rejects_internal_session_types() {
    run_test(async {
        let data_root = tempfile::tempdir().unwrap();
        let conn = new_connection(data_root.path()).await;

        for session_type in ["hidden", "sub_agent"] {
            let mut meta = serde_json::Map::new();
            meta.insert(
                "types".to_string(),
                serde_json::Value::Array(vec![serde_json::Value::String(session_type.to_string())]),
            );

            let error = list_sessions_request(&conn, ListSessionsRequest::new().meta(meta))
                .await
                .unwrap_err();
            assert_invalid_params(error);
        }
    });
}

#[test]
fn test_list_sessions_archive_state_filters_results() {
    run_test(async {
        let data_root = tempfile::tempdir().unwrap();
        let cwd = Path::new("/tmp/acp-session-list-archive");
        let session_manager = SessionManager::new(data_root.path().to_path_buf());

        let active_session = session_manager
            .create_session(
                cwd.to_path_buf(),
                "Active session".to_string(),
                SessionType::Acp,
                GoslingMode::default(),
            )
            .await
            .unwrap();
        session_manager
            .add_message(
                &active_session.id,
                &Message::user().with_text("hello active"),
            )
            .await
            .unwrap();

        let archived_session = session_manager
            .create_session(
                cwd.to_path_buf(),
                "Archived session".to_string(),
                SessionType::Acp,
                GoslingMode::default(),
            )
            .await
            .unwrap();
        session_manager
            .add_message(
                &archived_session.id,
                &Message::user().with_text("hello archived"),
            )
            .await
            .unwrap();
        session_manager
            .update(&archived_session.id)
            .archived_at(Some(chrono::Utc::now()))
            .apply()
            .await
            .unwrap();

        let conn = new_connection(data_root.path()).await;

        let active = list_sessions_request(
            &conn,
            ListSessionsRequest::new().meta(archive_state_meta(serde_json::Value::String(
                "active".to_string(),
            ))),
        )
        .await
        .unwrap();
        assert_eq!(active.sessions.len(), 1);
        assert_eq!(active.sessions[0].title.as_deref(), Some("Active session"));

        let archived = list_sessions_request(
            &conn,
            ListSessionsRequest::new().meta(archive_state_meta(serde_json::Value::String(
                "archived".to_string(),
            ))),
        )
        .await
        .unwrap();
        assert_eq!(archived.sessions.len(), 1);
        assert_eq!(
            archived.sessions[0].title.as_deref(),
            Some("Archived session")
        );

        let all = list_sessions_request(
            &conn,
            ListSessionsRequest::new().meta(archive_state_meta(serde_json::Value::String(
                "all".to_string(),
            ))),
        )
        .await
        .unwrap();
        assert_eq!(all.sessions.len(), 2);
    });
}

#[test]
fn test_list_sessions_invalid_params() {
    run_test(async {
        let data_root = tempfile::tempdir().unwrap();
        let cwd = tempfile::tempdir().unwrap();
        let other_cwd = tempfile::tempdir().unwrap();
        seed_list_sessions(data_root.path(), cwd.path(), 51).await;
        let conn = new_connection(data_root.path()).await;

        let error =
            list_sessions_request(&conn, ListSessionsRequest::new().cursor("*".to_string()))
                .await
                .unwrap_err();
        assert_invalid_params(error);

        let error = list_sessions_request(
            &conn,
            ListSessionsRequest::new().cwd(std::path::PathBuf::from("relative/path")),
        )
        .await
        .unwrap_err();
        assert_invalid_params(error);

        let first = list_sessions_request(&conn, ListSessionsRequest::new().cwd(cwd.path()))
            .await
            .unwrap();

        let error = list_sessions_request(
            &conn,
            ListSessionsRequest::new()
                .cwd(other_cwd.path())
                .cursor(first.next_cursor.unwrap()),
        )
        .await
        .unwrap_err();
        assert_invalid_params(error);

        let error = list_sessions_request(
            &conn,
            ListSessionsRequest::new().meta(include_last_message_snippet_meta(
                serde_json::Value::String("true".to_string()),
            )),
        )
        .await
        .unwrap_err();
        assert_invalid_params(error);

        let error = list_sessions_request(
            &conn,
            ListSessionsRequest::new().meta(archive_state_meta(serde_json::Value::String(
                "later".to_string(),
            ))),
        )
        .await
        .unwrap_err();
        assert_invalid_params(error);
    });
}

#[test]
fn test_get_session_info() {
    run_test(async {
        let data_root = tempfile::tempdir().unwrap();
        let cwd = Path::new("/tmp/acp-session-info");
        let session_manager = SessionManager::new(data_root.path().to_path_buf());
        let session = session_manager
            .create_session(
                cwd.to_path_buf(),
                "Session info".to_string(),
                SessionType::Acp,
                GoslingMode::default(),
            )
            .await
            .unwrap();
        session_manager
            .add_message(&session.id, &Message::user().with_text("hello"))
            .await
            .unwrap();
        let conn = new_connection(data_root.path()).await;

        let response = get_session_info_request(
            &conn,
            GetSessionInfoRequest {
                session_id: session.id.clone(),
            },
        )
        .await
        .unwrap();

        assert_eq!(
            response.session.session_id,
            agent_client_protocol::schema::v1::SessionId::new(session.id)
        );
        assert_eq!(response.session.cwd, cwd.to_path_buf());
        assert_eq!(response.session.title.as_deref(), Some("Session info"));
        assert!(response.session.updated_at.is_some());

        let meta = response
            .session
            .meta
            .expect("session info should include meta");
        assert!(meta.get("createdAt").and_then(|v| v.as_str()).is_some());
        assert_eq!(meta.get("messageCount"), Some(&serde_json::json!(1)));
        assert_eq!(meta.get("userSetName"), Some(&serde_json::json!(false)));
        assert_eq!(meta.get("sessionType"), Some(&serde_json::json!("acp")));
    });
}

#[test]
#[ignore = "ACP server session naming updates are not emitted in this harness path"]
fn test_session_name_update_notification() {
    run_test(async { run_session_name_update_notification::<AcpServerConnection>().await });
}

#[test]
fn test_close_session() {
    run_test(async { run_close_session::<AcpServerConnection>().await });
}

#[test]
fn test_config_option_model_set() {
    run_test(async { run_config_option_model_set::<AcpServerConnection>().await });
}

#[test]
fn test_config_option_reselecting_the_current_model_keeps_the_session_as_is() {
    run_test(async {
        let data_root = tempfile::tempdir().unwrap();
        let mut conn = new_connection(data_root.path()).await;
        let session_manager = SessionManager::new(data_root.path().to_path_buf());
        let data = conn.new_session().await.unwrap();
        let session_id = data.session.session_id().0.to_string();
        let generation = || async {
            session_manager
                .latest_handoff_generation(&session_id)
                .await
                .unwrap()
        };
        let initial = generation().await;

        conn.set_config_option(&session_id, "model", TEST_MODEL)
            .await
            .unwrap();
        let after_reselecting_the_initial_model = generation().await;
        conn.set_config_option(&session_id, "model", "gpt-4o")
            .await
            .unwrap();
        let after_switch = generation().await;
        conn.set_config_option(&session_id, "model", "gpt-4o")
            .await
            .unwrap();
        let after_reselect = generation().await;

        assert_eq!(after_reselecting_the_initial_model, initial);
        assert_eq!(after_switch, initial + 1);
        assert_eq!(after_reselect, after_switch);
    });
}

#[test]
fn test_config_option_thinking_effort_set() {
    run_test(async {
        let data_root = tempfile::tempdir().unwrap();
        std::fs::write(
            data_root
                .path()
                .join(gosling::config::base::CONFIG_YAML_NAME),
            "GOSLING_MODEL: gpt-5.1\nGOSLING_PROVIDER: openai\n",
        )
        .unwrap();
        let openai = OpenAiFixture::new(
            vec![],
            <AcpServerConnection as Connection>::expected_session_id(),
        )
        .await;
        let mut conn = <AcpServerConnection as Connection>::new(
            TestConnectionConfig {
                current_model: "gpt-5.1".to_string(),
                data_root: data_root.path().to_path_buf(),
                ..Default::default()
            },
            openai,
        )
        .await;
        let data = conn.new_session().await.unwrap();

        let response = conn
            .cx()
            .send_request(SetSessionConfigOptionRequest::new(
                data.session.session_id().clone(),
                "thinking_effort".to_string(),
                SessionConfigOptionValue::value_id("high".to_string()),
            ))
            .block_task()
            .await
            .unwrap();

        let option = response
            .config_options
            .iter()
            .find(|option| option.id.0.as_ref() == "thinking_effort")
            .expect("thinking_effort option");
        assert_eq!(
            option.category,
            Some(SessionConfigOptionCategory::ThoughtLevel)
        );
        let select = match &option.kind {
            SessionConfigKind::Select(select) => select,
            _ => panic!("thinking_effort should be a select option"),
        };

        assert_eq!(select.current_value.0.as_ref(), "high");
    });
}

#[test]
fn test_delete_session() {
    run_test(async { run_delete_session::<AcpServerConnection>().await });
}

#[test]
fn test_fs_read_text_file_true() {
    run_test(async { run_fs_read_text_file_true::<AcpServerConnection>().await });
}

#[test]
fn test_fs_write_text_file_false() {
    run_test(async { run_fs_write_text_file_false::<AcpServerConnection>().await });
}

#[test]
fn test_fs_write_text_file_true() {
    run_test(async { run_fs_write_text_file_true::<AcpServerConnection>().await });
}

#[test]
fn test_initialize_doesnt_hit_provider() {
    run_test(async { run_initialize_doesnt_hit_provider::<AcpServerConnection>().await });
}

#[test]
fn test_load_mode() {
    run_test(async { run_load_mode::<AcpServerConnection>().await });
}

#[test]
fn test_load_model() {
    run_test(async { run_load_model::<AcpServerConnection>().await });
}

#[test]
fn test_load_session_error_session_not_found() {
    run_test(async { run_load_session_error::<AcpServerConnection>().await });
}

#[test]
fn test_load_session_names_a_working_folder_that_was_moved_away() {
    run_test(async {
        let data_root = tempfile::tempdir().unwrap();
        let parent = tempfile::tempdir().unwrap();
        let working_dir = parent.path().join("playtest-primary");
        std::fs::create_dir(&working_dir).unwrap();
        seed_list_sessions(data_root.path(), &working_dir, 1).await;
        let session_id = SessionManager::new(data_root.path().to_path_buf())
            .list_all_sessions()
            .await
            .unwrap()
            .remove(0)
            .id;
        std::fs::rename(&working_dir, parent.path().join("playtest-primary-moved")).unwrap();
        let conn = new_connection(data_root.path()).await;
        let load = |cwd: std::path::PathBuf| {
            conn.cx()
                .send_request(agent_client_protocol::schema::v1::LoadSessionRequest::new(
                    agent_client_protocol::schema::v1::SessionId::new(session_id.clone()),
                    cwd,
                ))
        };

        let error: anyhow::Error = load(working_dir.clone())
            .block_task()
            .await
            .unwrap_err()
            .into();
        let error = error.downcast::<agent_client_protocol::Error>().unwrap();
        assert_eq!(error.code, ErrorCode::InvalidParams);
        let reason = error.data.as_ref().and_then(|data| data.as_str()).unwrap();
        assert!(
            reason.contains(&working_dir.display().to_string()),
            "{reason}"
        );

        let error: anyhow::Error = load("relative/folder".into())
            .block_task()
            .await
            .unwrap_err()
            .into();
        let error = error.downcast::<agent_client_protocol::Error>().unwrap();
        assert_eq!(
            error.data.as_ref().and_then(|data| data.as_str()),
            Some("cwd must be an absolute path")
        );
    });
}

#[test]
fn test_load_session_mcp() {
    run_test(async { run_load_session_mcp::<AcpServerConnection>().await });
}

#[test]
fn test_load_session_replays_image_attachment() {
    run_test(async { run_load_session_replays_image_attachment::<AcpServerConnection>().await });
}

#[test]
fn test_mode_set() {
    run_test(async { run_mode_set::<AcpServerConnection>().await });
}

#[test]
fn test_model_list() {
    run_test(async { run_model_list::<AcpServerConnection>().await });
}

#[test]
fn test_new_session_returns_initial_config() {
    run_test(async { run_new_session_returns_initial_config::<AcpServerConnection>().await });
}

#[test]
fn test_new_session_uses_current_config_mode() {
    run_test(async { run_new_session_uses_current_config_mode::<AcpServerConnection>().await });
}

#[test]
fn test_new_session_cleans_up_when_config_fails() {
    run_test(async {
        let data_root = tempfile::tempdir().unwrap();
        let conn = new_connection(data_root.path()).await;
        let work_dir = tempfile::tempdir().unwrap();
        let mut meta = serde_json::Map::new();
        meta.insert(
            "enabledExtensions".to_string(),
            serde_json::Value::String("invalid".to_string()),
        );

        let error: anyhow::Error = conn
            .cx()
            .send_request(NewSessionRequest::new(work_dir.path()).meta(meta))
            .block_task()
            .await
            .unwrap_err()
            .into();

        assert_invalid_params(error);

        let sessions = SessionManager::new(data_root.path().to_path_buf())
            .list_all_sessions()
            .await
            .unwrap();
        assert!(sessions.is_empty());
    });
}

#[test]
fn test_workspace_rejects_model_from_another_provider_before_session_activation() {
    run_test(async {
        let data_root = tempfile::tempdir().unwrap();
        let work_dir = tempfile::tempdir().unwrap();
        let workspace_dir = data_root.path().join("workspaces");
        std::fs::create_dir_all(&workspace_dir).unwrap();
        std::fs::write(
            workspace_dir.join("workspaces.json"),
            serde_json::to_vec(&serde_json::json!({
                "schema_version": 1,
                "active_workspace_id": "workspace-1",
                "default_workspace_id": "workspace-1",
                "migration_completed": true,
                "templates_materialized": true,
                "workspaces": [{
                    "id": "workspace-1",
                    "schemaVersion": 1,
                    "name": "Invalid provider model pair",
                    "workingFolder": work_dir.path(),
                    "productOutputFolders": [{
                        "id": "output",
                        "label": "Outputs",
                        "path": work_dir.path(),
                        "productTypes": ["document"],
                        "isDefault": true,
                        "createIfMissing": false
                    }],
                    "credentialBindings": [],
                    "defaultProvider": "chatgpt_codex",
                    "defaultModel": "claude-opus-4-8",
                    "createdAt": "2026-07-20T00:00:00Z",
                    "updatedAt": "2026-07-20T00:00:00Z",
                    "lastOpenedAt": "2026-07-20T00:00:00Z"
                }],
                "credential_profiles": [],
                "distribution_profile_secret_fields": {},
                "workspace_profile_required_secret_fields": {},
                "pending_secret_deletions": []
            }))
            .unwrap(),
        )
        .unwrap();
        let conn = new_connection(data_root.path()).await;
        let mut meta = serde_json::Map::new();
        meta.insert(
            "workspaceId".to_string(),
            serde_json::Value::String("workspace-1".to_string()),
        );

        let error: anyhow::Error = conn
            .cx()
            .send_request(NewSessionRequest::new(work_dir.path()).meta(meta))
            .block_task()
            .await
            .unwrap_err()
            .into();

        assert_invalid_params(error);
        let sessions = SessionManager::new(data_root.path().to_path_buf())
            .list_all_sessions()
            .await
            .unwrap();
        assert!(sessions.is_empty());
    });
}

fn workspace_record(id: &str, name: &str, folder: &Path) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "schemaVersion": 1,
        "name": name,
        "workingFolder": folder,
        "productOutputFolders": [{
            "id": format!("{id}-outputs"),
            "label": "Outputs",
            "path": folder,
            "productTypes": ["document"],
            "isDefault": true,
            "createIfMissing": false
        }],
        "createdAt": "2026-09-27T00:00:00Z",
        "updatedAt": "2026-09-27T00:00:00Z",
        "lastOpenedAt": "2026-09-27T00:00:00Z"
    })
}

async fn seed_workspace_session(
    data_root: &Path,
    folder: &Path,
    workspace_id: &str,
    snapshot: &str,
) -> String {
    let session_manager = SessionManager::new(data_root.to_path_buf());
    let session = session_manager
        .create_session(
            folder.to_path_buf(),
            format!("chat in {workspace_id}"),
            SessionType::Acp,
            GoslingMode::default(),
        )
        .await
        .unwrap();
    session_manager
        .update(&session.id)
        .workspace_snapshot(
            workspace_id.to_string(),
            snapshot.to_string(),
            None,
            None,
            None,
            gosling::workspace::WorkspaceSessionContext {
                workspace_id: workspace_id.to_string(),
                workspace_name: snapshot.to_string(),
                primary_working_folder: folder.to_string_lossy().to_string(),
                ..Default::default()
            },
        )
        .apply()
        .await
        .unwrap();
    session_manager
        .add_message(&session.id, &Message::user().with_text("hello"))
        .await
        .unwrap();
    session.id
}

fn meta_workspace_name(meta: Option<&serde_json::Map<String, serde_json::Value>>) -> &str {
    meta.and_then(|meta| meta.get("workspaceName"))
        .and_then(|name| name.as_str())
        .unwrap()
}

#[test]
fn test_session_workspace_name_follows_rename_and_ignores_reused_label() {
    run_test(async {
        let data_root = tempfile::tempdir().unwrap();
        let work_dir = tempfile::tempdir().unwrap();
        let workspace_dir = data_root.path().join("workspaces");
        std::fs::create_dir_all(&workspace_dir).unwrap();
        std::fs::write(
            workspace_dir.join("workspaces.json"),
            serde_json::to_vec(&serde_json::json!({
                "schema_version": 1,
                "active_workspace_id": "default",
                "default_workspace_id": "default",
                "migration_completed": true,
                "templates_materialized": true,
                "workspaces": [
                    workspace_record("default", "Default", work_dir.path()),
                    workspace_record("renamed", "Alpha Renamed", work_dir.path()),
                    workspace_record("reused", "Alpha", work_dir.path()),
                ],
                "credential_profiles": [],
                "distribution_profile_secret_fields": {},
                "workspace_profile_required_secret_fields": {},
                "pending_secret_deletions": []
            }))
            .unwrap(),
        )
        .unwrap();
        let renamed =
            seed_workspace_session(data_root.path(), work_dir.path(), "renamed", "Alpha").await;
        let deleted =
            seed_workspace_session(data_root.path(), work_dir.path(), "deleted", "Gamma").await;
        let conn = new_connection(data_root.path()).await;

        let listed = list_sessions_request(&conn, ListSessionsRequest::new())
            .await
            .unwrap();
        let listed_name = |id: &str| {
            let info = listed
                .sessions
                .iter()
                .find(|info| info.session_id.0.as_ref() == id)
                .unwrap();
            meta_workspace_name(info.meta.as_ref()).to_string()
        };
        assert_eq!(listed_name(&renamed), "Alpha Renamed");
        assert_eq!(listed_name(&deleted), "Gamma (removed)");

        let info = get_session_info_request(
            &conn,
            GetSessionInfoRequest {
                session_id: renamed.clone(),
            },
        )
        .await
        .unwrap();
        assert_eq!(
            meta_workspace_name(info.session.meta.as_ref()),
            "Alpha Renamed"
        );
    });
}

#[test]
fn test_model_set() {
    run_test(async { run_model_set::<AcpServerConnection>().await });
}

#[test]
fn test_model_set_error_session_not_found() {
    run_test(async { run_model_set_error_session_not_found::<AcpServerConnection>().await });
}

#[test]
fn test_permission_persistence() {
    run_test(async { run_permission_persistence::<AcpServerConnection>().await });
}

#[test]
fn test_prompt_basic() {
    run_test(async { run_prompt_basic::<AcpServerConnection>().await });
}

#[test]
#[cfg(feature = "code-mode")]
fn test_prompt_codemode() {
    run_test(async { run_prompt_codemode::<AcpServerConnection>().await });
}

#[test]
fn test_prompt_error_session_not_found() {
    run_test(async { run_prompt_error::<AcpServerConnection>().await });
}

#[test]
fn test_prompt_image() {
    run_test(async { run_prompt_image::<AcpServerConnection>().await });
}

#[test]
fn test_prompt_image_attachment() {
    run_test(async { run_prompt_image_attachment::<AcpServerConnection>().await });
}

#[test]
fn test_prompt_mcp() {
    run_test(async { run_prompt_mcp::<AcpServerConnection>().await });
}

#[test]
fn test_prompt_model_mismatch() {
    run_test(async { run_prompt_model_mismatch::<AcpServerConnection>().await });
}

#[test]
fn test_prompt_skill() {
    run_test(async { run_prompt_skill::<AcpServerConnection>().await });
}

#[test]
fn test_shell_terminal_false() {
    run_test(async { run_shell_terminal_false::<AcpServerConnection>().await });
}

#[test]
fn test_shell_terminal_true() {
    run_test(async { run_shell_terminal_true::<AcpServerConnection>().await });
}

// GSL-PT-20260927-B10: the usage update sent when a prompt ended reused the
// context snapshot taken before the turn's provider call, so the gauge showed
// a local message estimate instead of the request the provider had just measured.
#[test]
fn test_prompt_end_usage_update_reports_the_last_provider_request() {
    run_test(async {
        let expected_session_id = AcpServerConnection::expected_session_id();
        let openai = OpenAiFixture::new(
            vec![(
                "what is 1+1".to_string(),
                include_str!("acp_test_data/openai_basic.txt"),
            )],
            expected_session_id.clone(),
        )
        .await;
        let mut conn = AcpServerConnection::new(TestConnectionConfig::default(), openai).await;
        let SessionData { mut session, .. } = conn.new_session().await.unwrap();
        expected_session_id.set(&session.session_id().0);

        session
            .prompt("what is 1+1", PermissionDecision::Cancel)
            .await
            .unwrap();

        let last_used = session
            .session_updates()
            .into_iter()
            .filter_map(|update| match update {
                SessionUpdate::UsageUpdate(usage) => Some(usage.used),
                _ => None,
            })
            .last();
        assert_eq!(last_used, Some(110));
    });
}

#[test]
fn test_load_session_leaves_out_a_config_extension_disabled_while_cached() {
    run_test(async {
        let server = McpFixture::new(Arc::new(IgnoreSessionId)).await;
        let root = tempfile::tempdir().unwrap();
        write_configured_extensions(
            root.path(),
            &format!("{CONFIGURED_DEVELOPER_YAML}  optional:\n    enabled: true\n    type: streamable_http\n    name: optional\n    uri: \"{}\"\n",server.url),
        );
        let mut conn = new_connection(root.path()).await;
        let SessionData { session, .. } = conn.new_session().await.unwrap();
        let id = session.session_id().0.to_string();
        assert!(session_extension_names(&conn, &id)
            .await
            .contains("optional"));
        common_tests::fixtures::send_custom(
            conn.cx(),
            "_gosling/unstable/config/extensions/set-enabled",
            serde_json::json!({"configKey":"optional", "enabled": false}),
        )
        .await
        .unwrap();

        let manager = SessionManager::new(root.path().to_path_buf());
        let stored = manager.get_session(&id, false).await.unwrap();
        conn.cx()
            .send_request(agent_client_protocol::schema::v1::LoadSessionRequest::new(
                agent_client_protocol::schema::v1::SessionId::new(id.clone()),
                stored.working_dir,
            ))
            .block_task()
            .await
            .unwrap();
        let reloaded = manager.get_session(&id, false).await.unwrap();
        let state =
            gosling::session::EnabledExtensionsState::from_extension_data(&reloaded.extension_data)
                .unwrap();
        assert!(!state.extensions.iter().any(|ext| ext.name() == "optional"));
        assert!(!state.config_keys.iter().any(|key| key == "optional"));
        assert!(state.extensions.iter().any(|ext| ext.name() == "developer"));
    });
}

// GSL-PT-20260927-C03: an extension removed from the config came back when a
// session created before the removal was loaded.
#[test]
fn test_load_session_leaves_out_a_config_extension_removed_since_the_session_was_created() {
    run_test(async {
        let configured_server = McpFixture::new(Arc::new(IgnoreSessionId)).await;
        let client_server = McpFixture::new(Arc::new(IgnoreSessionId)).await;
        let data_root = tempfile::tempdir().unwrap();
        let removable_yaml = format!(
            "  removable:\n    enabled: true\n    type: streamable_http\n    name: removable\n    description: Removable\n    uri: \"{}\"\n",
            configured_server.url
        );
        write_configured_extensions(
            data_root.path(),
            &format!("{CONFIGURED_DEVELOPER_YAML}{removable_yaml}"),
        );
        let openai = OpenAiFixture::new(vec![], AcpServerConnection::expected_session_id()).await;
        let mut creating_conn = AcpServerConnection::new(
            TestConnectionConfig {
                data_root: data_root.path().to_path_buf(),
                mcp_servers: vec![McpServer::Http(McpServerHttp::new(
                    "client-server",
                    &client_server.url,
                ))],
                ..Default::default()
            },
            openai,
        )
        .await;
        let SessionData {
            session: _created_session,
            ..
        } = creating_conn.new_session().await.unwrap();
        let stored = SessionManager::new(data_root.path().to_path_buf())
            .list_all_sessions()
            .await
            .unwrap()
            .remove(0);
        let created = session_extension_names(&creating_conn, &stored.id).await;
        assert!(
            created.contains("removable") && created.contains("client-server"),
            "{created:?}"
        );

        write_configured_extensions(data_root.path(), CONFIGURED_DEVELOPER_YAML);
        let conn = new_connection(data_root.path()).await;
        let response = conn
            .cx()
            .send_request(agent_client_protocol::schema::v1::LoadSessionRequest::new(
                agent_client_protocol::schema::v1::SessionId::new(stored.id.clone()),
                stored.working_dir.clone(),
            ))
            .block_task()
            .await
            .unwrap();

        let results = response
            .meta
            .as_ref()
            .and_then(|meta| meta.get("extensionResults"))
            .and_then(|results| results.as_array())
            .cloned()
            .expect("load reports extension results");
        let result = |name: &str| {
            results
                .iter()
                .find(|result| result["name"] == name)
                .cloned()
                .unwrap_or_else(|| panic!("no result for {name}: {results:?}"))
        };
        assert_eq!(result("removable")["success"], false);
        assert_eq!(
            result("removable")["error"],
            "Extension 'removable' was removed from your configuration and was not loaded for this session."
        );
        assert_eq!(result("client-server")["success"], true);
        assert_eq!(result("developer")["success"], true);

        let loaded = session_extension_names(&conn, &stored.id).await;
        assert!(!loaded.contains("removable"), "{loaded:?}");
        assert!(loaded.contains("client-server"), "{loaded:?}");
        assert!(loaded.contains("developer"), "{loaded:?}");
    });
}

fn extension_name(extension: &serde_json::Value) -> &str {
    extension["name"]
        .as_str()
        .or_else(|| extension["server"]["name"].as_str())
        .unwrap_or_default()
}

async fn session_extensions(
    conn: &AcpServerConnection,
    session_id: &str,
) -> Vec<serde_json::Value> {
    let response = common_tests::fixtures::send_custom(
        conn.cx(),
        "_gosling/unstable/session/extensions/list",
        serde_json::json!({ "sessionId": session_id }),
    )
    .await
    .unwrap();
    response["extensions"].as_array().unwrap().clone()
}

async fn session_extension_names(
    conn: &AcpServerConnection,
    session_id: &str,
) -> std::collections::BTreeSet<String> {
    session_extensions(conn, session_id)
        .await
        .iter()
        .map(|extension| extension_name(extension).to_string())
        .collect()
}

fn write_configured_extensions(data_root: &Path, extensions_yaml: &str) {
    std::fs::write(
        data_root.join(gosling::config::base::CONFIG_YAML_NAME),
        format!(
            "GOSLING_MODEL: {TEST_MODEL}\nGOSLING_PROVIDER: openai\nextensions:\n{extensions_yaml}"
        ),
    )
    .unwrap();
}

const CONFIGURED_DEVELOPER_YAML: &str = "  developer:\n    enabled: true\n    type: platform\n    name: developer\n    description: Developer\n    display_name: Developer\n    bundled: true\n    available_tools: []\n";

#[test]
fn test_new_session_loads_client_mcp_servers_alongside_configured_extensions() {
    run_test(async {
        let client_server = McpFixture::new(Arc::new(IgnoreSessionId)).await;
        let data_root = tempfile::tempdir().unwrap();
        write_configured_extensions(data_root.path(), CONFIGURED_DEVELOPER_YAML);
        let openai = OpenAiFixture::new(vec![], AcpServerConnection::expected_session_id()).await;
        let mut conn = AcpServerConnection::new(
            TestConnectionConfig {
                data_root: data_root.path().to_path_buf(),
                mcp_servers: vec![McpServer::Http(McpServerHttp::new(
                    "client-server",
                    &client_server.url,
                ))],
                ..Default::default()
            },
            openai,
        )
        .await;

        let SessionData { session, .. } = conn.new_session().await.unwrap();
        let with_client = session_extension_names(&conn, &session.session_id().0).await;

        let SessionData { session, .. } = conn.new_session().await.unwrap();
        let without_client = session_extension_names(&conn, &session.session_id().0).await;

        assert!(without_client.contains("developer"), "{without_client:?}");
        assert!(
            !without_client.contains("client-server"),
            "{without_client:?}"
        );
        let mut expected = without_client.clone();
        expected.insert("client-server".to_string());
        assert_eq!(with_client, expected);
    });
}

#[test]
fn test_new_session_keeps_configured_extension_when_client_mcp_server_shares_its_name() {
    run_test(async {
        let configured_server = McpFixture::new(Arc::new(IgnoreSessionId)).await;
        let client_server = McpFixture::new(Arc::new(IgnoreSessionId)).await;
        let data_root = tempfile::tempdir().unwrap();
        write_configured_extensions(
            data_root.path(),
            &format!(
                "{CONFIGURED_DEVELOPER_YAML}  shared:\n    enabled: true\n    type: streamable_http\n    name: shared\n    description: Configured\n    uri: \"{}\"\n",
                configured_server.url
            ),
        );
        let openai = OpenAiFixture::new(vec![], AcpServerConnection::expected_session_id()).await;
        let mut conn = AcpServerConnection::new(
            TestConnectionConfig {
                data_root: data_root.path().to_path_buf(),
                mcp_servers: vec![McpServer::Http(McpServerHttp::new(
                    "shared",
                    &client_server.url,
                ))],
                ..Default::default()
            },
            openai,
        )
        .await;

        let SessionData { session, .. } = conn.new_session().await.unwrap();
        let extensions = session_extensions(&conn, &session.session_id().0).await;
        let shared: Vec<&serde_json::Value> = extensions
            .iter()
            .filter(|extension| extension_name(extension) == "shared")
            .collect();
        assert_eq!(shared.len(), 1, "{extensions:?}");
        assert_eq!(
            shared[0]["server"]["url"].as_str(),
            Some(configured_server.url.as_str())
        );
        assert!(extensions
            .iter()
            .any(|extension| extension_name(extension) == "developer"));
    });
}
