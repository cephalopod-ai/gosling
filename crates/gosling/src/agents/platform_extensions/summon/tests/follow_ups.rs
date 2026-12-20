use super::*;
use crate::session::extension_data::DelegateCheckpoint;
use crate::session::{ExtensionState, SessionImportOutcome, SessionManager};
use serde_json::json;
use wiremock::{matchers::method, Mock, MockServer, ResponseTemplate};

fn isolated_client(root: &Path) -> SummonClient {
    SummonClient::new(PlatformExtensionContext {
        session_manager: Arc::new(SessionManager::new(root.join("data"))),
        ..create_test_context()
    })
    .unwrap()
}

async fn delegate(
    client: &SummonClient,
    parent: &str,
    args: serde_json::Value,
) -> Result<CallToolResult, String> {
    client
        .handle_delegate(
            parent,
            None,
            args.as_object().cloned(),
            CancellationToken::new(),
        )
        .await
}

fn child_id(result: &CallToolResult) -> String {
    result.meta.as_ref().unwrap().0["subagent_session_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn respond(server: &MockServer, template: ResponseTemplate) {
    server.reset().await;
    Mock::given(method("POST"))
        .respond_with(template)
        .mount(server)
        .await;
}

// The provider may probe /models before sending the first prompt. Clear
// both kinds of traffic before checking a rejection for any network use.
async fn check_previous_turns(server: &MockServer, expected: usize) {
    let mut prompts = 0;
    for request in server.received_requests().await.unwrap() {
        match request.method.as_str() {
            "GET" => assert!(request.url.path().ends_with("/models") && request.body.is_empty()),
            "POST" => prompts += 1,
            other => panic!("unexpected request method {other}"),
        }
    }
    assert_eq!(prompts, expected);
    server.reset().await;
}

#[tokio::test]
#[serial]
async fn completed_and_failed_delegates_resume_in_place_after_reload() {
    let root = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let _env = openai_delegate_env(&server.uri(), "10");
    let client = isolated_client(root.path());
    let parent = autonomous_openai_session(&client, root.path()).await;
    let manager = &client.context.session_manager;
    for failed in [false, true] {
        let reply = if failed {
            ResponseTemplate::new(400).set_body_json(
                json!({"error": {"message": "invalid request", "type": "invalid_request_error"}}),
            )
        } else {
            successful_delegate_response()
        };
        respond(&server, reply).await;
        let first = delegate(
            &client,
            &parent,
            json!({"instructions": "INITIAL-TASK", "context": "RETAIN-ME"}),
        )
        .await
        .unwrap();
        let id = child_id(&first);
        assert_eq!(first.is_error == Some(true), failed, "{first:?}");
        assert!(extract_text(&first.content[0]).contains(&format!("resume_id: {id}")));

        respond(&server, successful_delegate_response()).await;
        let reloaded = SummonClient::new(client.context.clone()).unwrap();
        let answer = delegate(
            &reloaded,
            &parent,
            json!({"resume_id": id, "instructions": "NEW-FOLLOW-UP"}),
        )
        .await
        .unwrap();
        assert_ne!(answer.is_error, Some(true), "{answer:?}");
        assert_eq!(child_id(&answer), id);
        let requests = server.received_requests().await.unwrap();
        let body = String::from_utf8_lossy(&requests.last().unwrap().body);
        assert!(body.contains("RETAIN-ME"), "{body}");
        assert_eq!(body.matches("INITIAL-TASK").count(), 1, "{body}");
        assert_eq!(body.matches("NEW-FOLLOW-UP").count(), 1, "{body}");
        if !failed {
            assert!(body.contains("DELEGATE-DONE"), "{body}");
        }
    }
    assert_eq!(
        manager
            .list_sessions_by_types(&[SessionType::SubAgent])
            .await
            .unwrap()
            .len(),
        2
    );
}

#[tokio::test]
#[serial]
async fn cancelled_background_task_resumes_after_exclusive_lease_is_released() {
    let root = TempDir::new().unwrap();
    let server = MockServer::start().await;
    respond(
        &server,
        successful_delegate_response().set_delay(Duration::from_secs(30)),
    )
    .await;
    let _env = openai_delegate_env(&server.uri(), "10");
    let client = isolated_client(root.path());
    let parent = autonomous_openai_session(&client, root.path()).await;
    let peer = autonomous_openai_session(&client, root.path()).await;
    let started = delegate(
        &client,
        &parent,
        json!({"instructions": "BACKGROUND-TASK", "async":true}),
    )
    .await
    .unwrap();
    let id = child_id(&started);
    tokio::time::timeout(Duration::from_secs(5), async {
        while !server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .any(|r| r.method.as_str() == "POST")
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let follow_up = json!({"resume_id": id, "instructions":"CONTINUE-SAFELY"});
    let second_client = SummonClient::new(client.context.clone()).unwrap();
    assert!(delegate(&second_client, &parent, follow_up.clone())
        .await
        .unwrap_err()
        .contains("active turn"));
    assert!(delegate(&client, &peer, follow_up.clone()).await.is_err());
    assert!(client.get_moim(&peer).await.is_none());
    assert!(client
        .handle_load_task_result(&peer, &id, true, false)
        .await
        .is_err());
    let cancelled = client
        .handle_load_task_result(&parent, &id, true, false)
        .await
        .unwrap();
    assert_eq!(cancelled.status, "cancelled");
    let list = second_client.handle_load(&parent, None).await.unwrap();
    assert!(extract_text(&list.content[0]).contains(&id));
    let other = second_client.handle_load(&peer, None).await.unwrap();
    assert!(!extract_text(&other.content[0]).contains(&id));

    respond(&server, successful_delegate_response()).await;
    let result = delegate(&second_client, &parent, follow_up).await.unwrap();
    assert_ne!(result.is_error, Some(true), "{result:?}");
    assert_eq!(child_id(&result), id);
    let requests = server.received_requests().await.unwrap();
    let body = String::from_utf8_lossy(&requests.last().unwrap().body);
    assert!(
        body.contains("BACKGROUND-TASK") && body.contains("CONTINUE-SAFELY"),
        "{body}"
    );
}

#[tokio::test]
#[serial]
async fn resume_rejects_overrides_changed_authority_and_transferred_sessions() {
    let root = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let _env = openai_delegate_env(&server.uri(), "10");
    respond(&server, successful_delegate_response()).await;
    let client = isolated_client(root.path());
    let parent = autonomous_openai_session(&client, root.path()).await;
    let manager = &client.context.session_manager;
    let result = delegate(&client, &parent, json!({"instructions": "Original"}))
        .await
        .unwrap();
    let id = child_id(&result);
    check_previous_turns(&server, 1).await;
    for args in [
        json!({"resume_id":id}),
        json!({"resume_id":id, "instructions":"   "}),
        json!({"resume_id":null, "instructions":"New"}),
        json!({"resume_id":"", "instructions":"New"}),
        json!({"resume_id":id, "instructions":"New", "extensions":["developer"]}),
        json!({"resume_id":id, "instructions":"New", "provider":"other"}),
        json!({"resume_id":id, "instructions":"New", "working_dir":"."}),
        json!({"resume_id":parent, "instructions":"New"}),
    ] {
        assert!(delegate(&client, &parent, args).await.is_err());
    }
    let child = manager.get_session(&id, true).await.unwrap();
    assert!(DelegateCheckpoint::from_extension_data(&child.extension_data).is_some());
    assert!(!manager
        .export_session(&id)
        .await
        .unwrap()
        .contains("summon_delegate.v1"));
    let forged_import = serde_json::to_string(&child).unwrap();
    let SessionImportOutcome::Imported(imported) = manager
        .import_session(
            &forged_import,
            None,
            root.path().to_owned(),
            crate::session::import_formats::SessionImportTransport::Json,
        )
        .await
        .unwrap()
    else {
        panic!("expected new import")
    };
    let fork = manager
        .fork_session(&id, "fork".into(), None)
        .await
        .unwrap();
    let copy = manager.copy_session(&id, "copy".into()).await.unwrap();
    for transferred in [imported, fork, copy] {
        assert!(DelegateCheckpoint::from_extension_data(&transferred.extension_data).is_none());
        assert!(delegate(
            &client,
            &parent,
            json!({"resume_id":transferred.id,"instructions":"New"})
        )
        .await
        .is_err());
    }
    let resume = json!({"resume_id":id, "instructions":"New"});
    manager
        .update(&parent)
        .restrict_tools_to_working_dirs(true)
        .apply()
        .await
        .unwrap();
    assert!(delegate(&client, &parent, resume.clone()).await.is_err());
    manager
        .update(&parent)
        .restrict_tools_to_working_dirs(false)
        .apply()
        .await
        .unwrap();
    manager
        .update(&id)
        .gosling_mode(GoslingMode::Approve)
        .apply()
        .await
        .unwrap();
    assert!(delegate(&client, &parent, resume).await.is_err());
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
#[serial]
async fn resume_inherits_new_restrictions_and_refuses_active_plans() {
    use crate::skills::admission::{
        AdmissionChannel, SkillAdmission, SkillOrigin, SkillSourceKind,
    };
    let root = TempDir::new().unwrap();
    let server = MockServer::start().await;
    let _env = openai_delegate_env(&server.uri(), "10");
    respond(&server, successful_delegate_response()).await;
    let client = isolated_client(root.path());
    let parent = autonomous_openai_session(&client, root.path()).await;
    let manager = &client.context.session_manager;
    let result = delegate(&client, &parent, json!({"instructions":"Original"}))
        .await
        .unwrap();
    let id = child_id(&result);
    assert!(!manager
        .active_skill_ceiling(&id)
        .await
        .unwrap()
        .ceiling
        .is_restrictive());
    let lease = manager
        .acquire_session_turn_lease(&parent, None)
        .await
        .unwrap();
    let restriction = SkillAdmission::for_skill(
        "read-only",
        &SkillOrigin::new(SkillSourceKind::Project),
        Some("read_only"),
        b"Read only",
        AdmissionChannel::ModelToolLoad,
    )
    .unwrap();
    manager
        .record_skill_admission(&parent, &restriction, None)
        .await
        .unwrap();
    let follow_up = json!({"resume_id":id,"instructions":"Inspect"});
    let result = lease
        .scope(delegate(&client, &parent, follow_up.clone()))
        .await
        .unwrap();
    assert_ne!(result.is_error, Some(true), "{result:?}");
    lease.release().await.unwrap();
    let result = delegate(&client, &parent, follow_up.clone()).await.unwrap();
    assert_ne!(result.is_error, Some(true), "{result:?}");
    assert!(manager
        .active_skill_ceiling(&id)
        .await
        .unwrap()
        .ceiling
        .is_restrictive());
    let provider =
        crate::providers::create_with_working_dir("openai", vec![], root.path().to_owned())
            .await
            .unwrap();
    manager
        .plans()
        .start_or_resume(&parent, provider.as_ref(), None, None)
        .await
        .unwrap();
    check_previous_turns(&server, 3).await;
    assert!(delegate(&client, &parent, follow_up)
        .await
        .unwrap_err()
        .contains("Parent no longer permits"));
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
#[serial]
async fn shared_limit_covers_both_summon_paths_and_orchestrator_and_releases_on_cancel() {
    use crate::agents::platform_extensions::orchestrator::OrchestratorClient;
    let root = TempDir::new().unwrap();
    let server = MockServer::start().await;
    respond(
        &server,
        successful_delegate_response().set_delay(Duration::from_secs(30)),
    )
    .await;
    let _env = env_lock::lock_env([
        ("OPENAI_HOST", Some(server.uri())),
        ("OPENAI_API_KEY", Some("test-key".to_string())),
        ("OPENAI_BASE_PATH", None),
        ("GOSLING_SUBAGENT_MODEL", None),
        ("GOSLING_SUBAGENT_PROVIDER", None),
        ("GOSLING_MAX_CONCURRENT_SUBAGENTS", Some("1".to_string())),
    ]);
    let client = isolated_client(root.path());
    let peer = SummonClient::new(client.context.clone()).unwrap();
    let parent = autonomous_openai_session(&client, root.path()).await;
    let bad_setup = delegate(
        &client,
        &parent,
        json!({"instructions":"Invalid","working_dir":"absent"}),
    )
    .await;
    assert!(bad_setup.unwrap_err().contains("working_dir"));
    let result = delegate(
        &client,
        &parent,
        json!({"instructions":"Working","async":true}),
    )
    .await
    .unwrap();
    let id = child_id(&result);
    for args in [
        json!({"instructions":"Blocked"}),
        json!({"instructions":"Blocked", "async": true}),
        json!({"resume_id":id,"instructions":"Blocked"}),
    ] {
        let error = delegate(&peer, &parent, args).await.unwrap_err();
        assert!(
            error.contains("GOSLING_MAX_CONCURRENT_SUBAGENTS=1"),
            "{error}"
        );
    }
    let orchestrator = OrchestratorClient::new(client.context.clone()).unwrap();
    for (name, args) in [
        ("start_agent", json!({"working_dir":"."})),
        ("send_message", json!({"session_id":id,"message":"Blocked"})),
    ] {
        let result = orchestrator
            .call_tool(
                &ToolCallContext::new(parent.clone(), None, None),
                name,
                args.as_object().cloned(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(result.is_error, Some(true), "{result:?}");
        assert!(
            extract_text(&result.content[0]).contains("GOSLING_MAX_CONCURRENT_SUBAGENTS=1"),
            "{result:?}"
        );
    }
    assert_eq!(
        client
            .context
            .session_manager
            .list_sessions_by_types(&[SessionType::SubAgent])
            .await
            .unwrap()
            .len(),
        1
    );
    client
        .handle_load_task_result(&parent, &id, true, false)
        .await
        .unwrap();
    respond(&server, successful_delegate_response()).await;
    let resumed = delegate(
        &peer,
        &parent,
        json!({"resume_id":id, "instructions":"Continue","async":true}),
    )
    .await
    .unwrap();
    assert_eq!(child_id(&resumed), id);
    let completed = peer
        .handle_load_task_result(&parent, &id, false, false)
        .await
        .unwrap();
    assert_eq!(completed.status, "completed", "{completed:?}");
    assert!(SubagentSlot::reserve().is_ok());
}

#[tokio::test]
#[serial]
async fn follow_up_rechecks_named_role_before_sending_the_transcript() {
    let root = TempDir::new().unwrap();
    let roles = root.path().join(".gosling/agents");
    fs::create_dir_all(&roles).unwrap();
    let role = roles.join("reviewer.md");
    fs::write(&role, "---\nname: reviewer\n---\nReview code.").unwrap();
    let server = MockServer::start().await;
    let _env = openai_delegate_env(&server.uri(), "10");
    respond(&server, successful_delegate_response()).await;
    let client = isolated_client(root.path());
    let parent = autonomous_openai_session(&client, root.path()).await;
    let result = delegate(
        &client,
        &parent,
        json!({"source":"reviewer", "instructions":"Review", "max_turns":3}),
    )
    .await
    .unwrap();
    let id = child_id(&result);
    let follow_up = json!({"resume_id":id,"instructions":"Continue"});
    let resumed = delegate(&client, &parent, follow_up.clone()).await.unwrap();
    assert_ne!(resumed.is_error, Some(true), "{resumed:?}");
    check_previous_turns(&server, 2).await;
    fs::write(&role, "---\nname: reviewer\n---\nChanged instructions.").unwrap();
    assert!(delegate(&client, &parent, follow_up)
        .await
        .unwrap_err()
        .contains("role"));
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[test]
#[serial]
fn zero_disables_new_work_and_permits_are_released_on_drop() {
    let _env = env_lock::lock_env([("GOSLING_MAX_CONCURRENT_SUBAGENTS", Some("0"))]);
    assert!(SubagentSlot::reserve().is_err());
    drop(_env);
    let _env = env_lock::lock_env([("GOSLING_MAX_CONCURRENT_SUBAGENTS", Some("1"))]);
    let first = SubagentSlot::reserve().unwrap();
    assert!(SubagentSlot::reserve().is_err());
    drop(first);
    assert!(SubagentSlot::reserve().is_ok());
}
