// Exercises the extension_manager compatibility facade and responsibility modules.
// These tests preserve lifecycle, transport, catalog, metadata, and dispatch behavior.
// Production callers remain unaware of this test-only sibling module.

use super::*;
use rmcp::model::CallToolResult;
use rmcp::model::{AnnotateAble, RawResource};
use rmcp::model::{InitializeResult, JsonObject};
use rmcp::{object, ServiceError as Error};
use tempfile::tempdir;

use rmcp::model::ListPromptsResult;
use rmcp::model::ListResourcesResult;
use rmcp::model::ListToolsResult;
use rmcp::model::ReadResourceResult;
use rmcp::model::ResourceContents;
use rmcp::model::ServerNotification;

use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
use tokio::sync::mpsc;

#[tokio::test]
async fn streamable_http_client_keeps_idle_response_streams_open() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let timeout_duration = Duration::from_millis(100);
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        let mut byte = [0u8; 1];
        while !request.ends_with(b"\r\n\r\n") {
            socket.read_exact(&mut byte).await.unwrap();
            request.extend_from_slice(&byte);
        }
        socket
            .write_all(
                b"HTTP/1.1 200 OK\r\n\
                  Content-Type: text/event-stream\r\n\
                  Transfer-Encoding: chunked\r\n\r\n",
            )
            .await
            .unwrap();
        socket.flush().await.unwrap();
        tokio::time::sleep(timeout_duration * 5).await;
        socket.write_all(b"6\r\n: ping\r\n0\r\n\r\n").await.unwrap();
        socket.flush().await.unwrap();
    });

    let client = build_streamable_http_client(HeaderMap::new(), timeout_duration).unwrap();
    let body = client
        .get(format!("http://{address}"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();

    assert_eq!(body, ": ping");
    server.await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn minimal_child_environment_drops_inherited_secrets() {
    let mut command = Command::new("sh");
    command.env("GOSLING_INHERITED_SECRET", "secret");
    apply_minimal_child_environment(&mut command);
    let output = command
        .arg("-c")
        .arg("printf %s \"${GOSLING_INHERITED_SECRET-unset}\"")
        .output()
        .await
        .unwrap();

    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout), "unset");
}

#[test]
fn docker_env_file_is_deterministic_and_rejects_line_injection() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("extension.env");
    let envs = HashMap::from([
        ("TOKEN".to_string(), "secret".to_string()),
        ("ALPHA".to_string(), "first".to_string()),
    ]);

    write_docker_env_file(&path, &envs).unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "ALPHA=first\nTOKEN=secret\n"
    );

    for invalid in [
        HashMap::from([("INJECTED\nOTHER".to_string(), "value".to_string())]),
        HashMap::from([("TOKEN".to_string(), "secret\nOTHER=value".to_string())]),
        HashMap::from([("BAD=NAME".to_string(), "value".to_string())]),
    ] {
        assert_eq!(
            write_docker_env_file(&path, &invalid).unwrap_err().kind(),
            std::io::ErrorKind::InvalidInput
        );
    }
}

impl ExtensionManager {
    async fn add_mock_extension(&self, name: String, client: McpClientBox) {
        self.add_mock_extension_with_tools(name, client, vec![])
            .await;
    }

    async fn add_mock_extension_with_tools(
        &self,
        name: String,
        client: McpClientBox,
        available_tools: Vec<String>,
    ) {
        self.add_mock_extension_with_docker_process(name, client, available_tools, None)
            .await;
    }

    async fn add_mock_extension_with_docker_process(
        &self,
        name: String,
        client: McpClientBox,
        available_tools: Vec<String>,
        docker_process: Option<DockerExecProcess>,
    ) {
        let _lifecycle_guard = self.lifecycle_lock.lock().await;
        let sanitized_name = name_to_key(&name);
        let config = ExtensionConfig::Builtin {
            name: name.clone(),
            display_name: Some(name.clone()),
            description: "built-in".to_string(),
            timeout: None,
            bundled: None,
            available_tools,
        };
        let extension = Extension::new(
            config.clone(),
            Some(config),
            client,
            None,
            None,
            docker_process,
        );
        let replaced = self.extensions.lock().await.remove(&sanitized_name);
        if let Some(replaced) = replaced {
            replaced.shutdown().await;
        }
        self.extensions
            .lock()
            .await
            .insert(sanitized_name, extension);
        self.invalidate_tools_cache_and_bump_version().await;
    }
}

async fn docker_available() -> bool {
    tokio::process::Command::new("docker")
        .arg("info")
        .kill_on_drop(true)
        .output()
        .await
        .map(|output| output.status.success())
        .unwrap_or(false)
}

async fn start_detached_container_process(container_name: &str, argv: &[String], label: &str) {
    let mut last_error = String::new();
    for attempt in 1..=3 {
        let output = tokio::process::Command::new("docker")
            .arg("exec")
            .arg("-d")
            .arg(container_name)
            .args(argv)
            .kill_on_drop(true)
            .output()
            .await
            .expect("failed to invoke docker exec");
        if output.status.success() {
            return;
        }
        last_error = String::from_utf8_lossy(&output.stderr).into_owned();
        if attempt < 3 {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    panic!("failed to start {label} in container after retries: {last_error}");
}

struct MockClient {}

struct FailingListToolsClient;

struct ListToolsSentinelClient {
    calls: Arc<AtomicUsize>,
}

struct PlanningTestProvider;

#[async_trait::async_trait]
impl crate::providers::base::Provider for PlanningTestProvider {
    fn get_name(&self) -> &str {
        "planning-test"
    }

    async fn stream(
        &self,
        _model_config: &gosling_providers::model::ModelConfig,
        _system: &str,
        _messages: &[crate::conversation::message::Message],
        _tools: &[Tool],
    ) -> Result<crate::providers::base::MessageStream, gosling_providers::errors::ProviderError>
    {
        unreachable!("the dispatch-boundary test never invokes the provider")
    }
}

struct PaginatedDiscoveryClient {
    repeat_tool_cursor: bool,
}

#[async_trait::async_trait]
impl McpClientTrait for PaginatedDiscoveryClient {
    fn get_info(&self) -> Option<&InitializeResult> {
        None
    }

    async fn list_resources(
        &self,
        _session_id: &str,
        next_cursor: Option<String>,
        _cancellation_token: CancellationToken,
    ) -> Result<ListResourcesResult, Error> {
        let (name, next_cursor) = match next_cursor.as_deref() {
            None => ("resource-one", Some("resources-page-two".to_string())),
            Some("resources-page-two") => ("resource-two", None),
            _ => return Err(Error::UnexpectedResponse),
        };
        Ok(ListResourcesResult {
            resources: vec![RawResource::new(format!("ui://{name}"), name).no_annotation()],
            next_cursor,
            meta: None,
        })
    }

    async fn list_tools(
        &self,
        _session_id: &str,
        next_cursor: Option<String>,
        _cancellation_token: CancellationToken,
    ) -> Result<ListToolsResult, Error> {
        let (name, next_cursor) = match next_cursor.as_deref() {
            None => ("tool-one", Some("tools-page-two".to_string())),
            Some("tools-page-two") => (
                "tool-two",
                self.repeat_tool_cursor
                    .then(|| "tools-page-two".to_string()),
            ),
            _ => return Err(Error::UnexpectedResponse),
        };
        Ok(ListToolsResult {
            tools: vec![Tool::new(
                name,
                format!("{name} description"),
                Arc::new(JsonObject::new()),
            )],
            next_cursor,
            meta: None,
        })
    }

    async fn call_tool(
        &self,
        _ctx: &ToolCallContext,
        _name: &str,
        _arguments: Option<JsonObject>,
        _cancellation_token: CancellationToken,
    ) -> Result<CallToolResult, Error> {
        Err(Error::UnexpectedResponse)
    }

    async fn list_prompts(
        &self,
        _session_id: &str,
        next_cursor: Option<String>,
        _cancellation_token: CancellationToken,
    ) -> Result<ListPromptsResult, Error> {
        let (name, next_cursor) = match next_cursor.as_deref() {
            None => ("prompt-one", Some("prompts-page-two".to_string())),
            Some("prompts-page-two") => ("prompt-two", None),
            _ => return Err(Error::UnexpectedResponse),
        };
        Ok(ListPromptsResult {
            prompts: vec![Prompt::new(name, Some(format!("{name} description")), None)],
            next_cursor,
            meta: None,
        })
    }
}

#[tokio::test]
async fn paginated_discovery_collects_all_pages() {
    let client: McpClientBox = Arc::new(PaginatedDiscoveryClient {
        repeat_tool_cursor: false,
    });

    let tools = collect_paginated_tools(&client, "session", CancellationToken::new())
        .await
        .unwrap();
    let resources = collect_paginated_resources(&client, "session", CancellationToken::new())
        .await
        .unwrap();
    let prompts = collect_paginated_prompts(&client, "session", CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(
        tools
            .into_iter()
            .map(|tool| tool.name.to_string())
            .collect::<Vec<_>>(),
        vec!["tool-one".to_string(), "tool-two".to_string()]
    );
    assert_eq!(
        resources
            .into_iter()
            .map(|resource| resource.name.clone())
            .collect::<Vec<_>>(),
        vec!["resource-one".to_string(), "resource-two".to_string()]
    );
    assert_eq!(
        prompts
            .into_iter()
            .map(|prompt| prompt.name)
            .collect::<Vec<_>>(),
        vec!["prompt-one".to_string(), "prompt-two".to_string()]
    );
}

#[tokio::test]
async fn paginated_discovery_rejects_repeated_cursor() {
    let client: McpClientBox = Arc::new(PaginatedDiscoveryClient {
        repeat_tool_cursor: true,
    });

    let error = collect_paginated_tools(&client, "session", CancellationToken::new())
        .await
        .unwrap_err();

    assert!(error.contains("repeated cursor"));
}

#[test]
fn pagination_guard_enforces_page_and_item_limits() {
    let mut page_guard = PaginationGuard::default();
    for _ in 0..MAX_MCP_LIST_PAGES {
        page_guard.record_page("tool", 0, None).unwrap();
    }
    assert!(page_guard.record_page("tool", 0, None).is_err());

    let mut item_guard = PaginationGuard::default();
    assert!(item_guard
        .record_page("tool", MAX_MCP_LIST_ITEMS + 1, None)
        .is_err());
}

#[async_trait::async_trait]
impl McpClientTrait for MockClient {
    fn get_info(&self) -> Option<&InitializeResult> {
        None
    }

    async fn list_resources(
        &self,
        _session_id: &str,
        _next_cursor: Option<String>,
        _cancellation_token: CancellationToken,
    ) -> Result<ListResourcesResult, Error> {
        Err(Error::TransportClosed)
    }

    async fn read_resource(
        &self,
        _session_id: &str,
        _uri: &str,
        _cancellation_token: CancellationToken,
    ) -> Result<ReadResourceResult, Error> {
        Err(Error::TransportClosed)
    }

    async fn list_tools(
        &self,
        _session_id: &str,
        _next_cursor: Option<String>,
        _cancellation_token: CancellationToken,
    ) -> Result<ListToolsResult, Error> {
        use serde_json::json;
        use std::sync::Arc;
        Ok(ListToolsResult {
            tools: vec![
                Tool::new(
                    "tool".to_string(),
                    "A basic tool".to_string(),
                    Arc::new(json!({}).as_object().unwrap().clone()),
                ),
                Tool::new(
                    "available_tool".to_string(),
                    "An available tool".to_string(),
                    Arc::new(json!({}).as_object().unwrap().clone()),
                ),
                Tool::new(
                    "hidden_tool".to_string(),
                    "hidden tool".to_string(),
                    Arc::new(json!({}).as_object().unwrap().clone()),
                ),
            ],
            next_cursor: None,
            meta: None,
        })
    }

    async fn call_tool(
        &self,
        _ctx: &ToolCallContext,
        name: &str,
        _arguments: Option<JsonObject>,
        _cancellation_token: CancellationToken,
    ) -> Result<CallToolResult, Error> {
        match name {
            "tool" | "test__tool" | "available_tool" | "hidden_tool" => {
                Ok(CallToolResult::success(vec![]))
            }
            _ => Err(Error::TransportClosed),
        }
    }

    async fn list_prompts(
        &self,
        _session_id: &str,
        _next_cursor: Option<String>,
        _cancellation_token: CancellationToken,
    ) -> Result<ListPromptsResult, Error> {
        Err(Error::TransportClosed)
    }

    async fn get_prompt(
        &self,
        _session_id: &str,
        _name: &str,
        _arguments: Value,
        _cancellation_token: CancellationToken,
    ) -> Result<GetPromptResult, Error> {
        Err(Error::TransportClosed)
    }

    async fn subscribe(&self) -> mpsc::Receiver<ServerNotification> {
        mpsc::channel(1).1
    }
}

#[async_trait::async_trait]
impl McpClientTrait for FailingListToolsClient {
    fn get_info(&self) -> Option<&InitializeResult> {
        None
    }

    async fn list_resources(
        &self,
        _session_id: &str,
        _next_cursor: Option<String>,
        _cancellation_token: CancellationToken,
    ) -> Result<ListResourcesResult, Error> {
        Err(Error::TransportClosed)
    }

    async fn read_resource(
        &self,
        _session_id: &str,
        _uri: &str,
        _cancellation_token: CancellationToken,
    ) -> Result<ReadResourceResult, Error> {
        Err(Error::TransportClosed)
    }

    async fn list_tools(
        &self,
        _session_id: &str,
        _next_cursor: Option<String>,
        _cancellation_token: CancellationToken,
    ) -> Result<ListToolsResult, Error> {
        Err(Error::TransportClosed)
    }

    async fn call_tool(
        &self,
        _ctx: &ToolCallContext,
        _name: &str,
        _arguments: Option<JsonObject>,
        _cancellation_token: CancellationToken,
    ) -> Result<CallToolResult, Error> {
        Err(Error::TransportClosed)
    }

    async fn list_prompts(
        &self,
        _session_id: &str,
        _next_cursor: Option<String>,
        _cancellation_token: CancellationToken,
    ) -> Result<ListPromptsResult, Error> {
        Err(Error::TransportClosed)
    }

    async fn get_prompt(
        &self,
        _session_id: &str,
        _name: &str,
        _arguments: Value,
        _cancellation_token: CancellationToken,
    ) -> Result<GetPromptResult, Error> {
        Err(Error::TransportClosed)
    }

    async fn subscribe(&self) -> mpsc::Receiver<ServerNotification> {
        mpsc::channel(1).1
    }
}

#[async_trait::async_trait]
impl McpClientTrait for ListToolsSentinelClient {
    fn get_info(&self) -> Option<&InitializeResult> {
        None
    }

    async fn list_resources(
        &self,
        _session_id: &str,
        _next_cursor: Option<String>,
        _cancellation_token: CancellationToken,
    ) -> Result<ListResourcesResult, Error> {
        Err(Error::TransportClosed)
    }

    async fn read_resource(
        &self,
        _session_id: &str,
        _uri: &str,
        _cancellation_token: CancellationToken,
    ) -> Result<ReadResourceResult, Error> {
        Err(Error::TransportClosed)
    }

    async fn list_tools(
        &self,
        _session_id: &str,
        _next_cursor: Option<String>,
        _cancellation_token: CancellationToken,
    ) -> Result<ListToolsResult, Error> {
        self.calls.fetch_add(1, AtomicOrdering::SeqCst);
        Err(Error::TransportClosed)
    }

    async fn call_tool(
        &self,
        _ctx: &ToolCallContext,
        _name: &str,
        _arguments: Option<JsonObject>,
        _cancellation_token: CancellationToken,
    ) -> Result<CallToolResult, Error> {
        Err(Error::TransportClosed)
    }

    async fn list_prompts(
        &self,
        _session_id: &str,
        _next_cursor: Option<String>,
        _cancellation_token: CancellationToken,
    ) -> Result<ListPromptsResult, Error> {
        Err(Error::TransportClosed)
    }

    async fn get_prompt(
        &self,
        _session_id: &str,
        _name: &str,
        _arguments: Value,
        _cancellation_token: CancellationToken,
    ) -> Result<GetPromptResult, Error> {
        Err(Error::TransportClosed)
    }

    async fn subscribe(&self) -> mpsc::Receiver<ServerNotification> {
        mpsc::channel(1).1
    }
}

fn extension_manager_with_runtime(
    data_dir: std::path::PathBuf,
    runtime: CodeExecutionRuntime,
) -> ExtensionManager {
    let session_manager = Arc::new(crate::session::SessionManager::new(data_dir));
    ExtensionManager::new(
        Arc::new(tokio::sync::Mutex::new(None)),
        session_manager,
        "gosling-cli".to_string(),
        ExtensionManagerCapabilities {
            mcpui: false,
            host_info: None,
        },
        false,
        runtime,
    )
}

fn platform_extension_config(name: &str) -> ExtensionConfig {
    ExtensionConfig::Platform {
        name: name.to_string(),
        description: name.to_string(),
        display_name: Some(name.to_string()),
        bundled: Some(true),
        available_tools: vec![],
    }
}

/// Dispatch reads the session's saved policy, so the session must exist.
async fn saved_session_id(manager: &ExtensionManager, working_dir: &std::path::Path) -> String {
    manager
        .get_context()
        .session_manager
        .create_session(
            working_dir.to_path_buf(),
            "dispatch".to_string(),
            crate::session::SessionType::Hidden,
            crate::config::GoslingMode::Auto,
        )
        .await
        .unwrap()
        .id
}

#[tokio::test]
async fn test_dispatch_tool_call() {
    use super::super::tool_execution::ToolCallContext;

    let temp_dir = tempfile::tempdir().unwrap();
    let extension_manager = ExtensionManager::new_without_provider(temp_dir.path().to_path_buf());

    // Add some mock clients using the helper method
    extension_manager
        .add_mock_extension("test_client".to_string(), Arc::new(MockClient {}))
        .await;

    extension_manager
        .add_mock_extension("__cli__ent__".to_string(), Arc::new(MockClient {}))
        .await;

    extension_manager
        .add_mock_extension("client 🚀".to_string(), Arc::new(MockClient {}))
        .await;

    let ctx = ToolCallContext::new(
        saved_session_id(&extension_manager, temp_dir.path()).await,
        None,
        Some("test-req-id".to_string()),
    );

    let tool_call =
        CallToolRequestParams::new("test_client__tool".to_string()).with_arguments(object!({}));

    let result = extension_manager
        .dispatch_tool_call(&ctx, tool_call, CancellationToken::default())
        .await;
    assert!(result.is_ok());

    let tool_call = CallToolRequestParams::new("test_client__available_tool".to_string())
        .with_arguments(object!({}));

    let result = extension_manager
        .dispatch_tool_call(&ctx, tool_call, CancellationToken::default())
        .await;
    assert!(result.is_ok());

    let tool_call =
        CallToolRequestParams::new("__cli__ent____tool".to_string()).with_arguments(object!({}));

    let result = extension_manager
        .dispatch_tool_call(&ctx, tool_call, CancellationToken::default())
        .await;
    assert!(result.is_ok());

    let tool_call =
        CallToolRequestParams::new("client___tool".to_string()).with_arguments(object!({}));

    let result = extension_manager
        .dispatch_tool_call(&ctx, tool_call, CancellationToken::default())
        .await;
    assert!(result.is_ok());

    let invalid_tool_call =
        CallToolRequestParams::new("client___tools".to_string()).with_arguments(object!({}));

    let result = extension_manager
        .dispatch_tool_call(&ctx, invalid_tool_call, CancellationToken::default())
        .await;
    if let Err(err) = result {
        let tool_err = err.downcast_ref::<ErrorData>().expect("Expected ErrorData");
        assert_eq!(tool_err.code, ErrorCode::RESOURCE_NOT_FOUND);
    } else {
        panic!("Expected ErrorData with ErrorCode::RESOURCE_NOT_FOUND");
    }

    let invalid_tool_call =
        CallToolRequestParams::new("_client__tools".to_string()).with_arguments(object!({}));

    let result = extension_manager
        .dispatch_tool_call(&ctx, invalid_tool_call, CancellationToken::default())
        .await;
    if let Err(err) = result {
        let tool_err = err.downcast_ref::<ErrorData>().expect("Expected ErrorData");
        assert_eq!(tool_err.code, ErrorCode::RESOURCE_NOT_FOUND);
    } else {
        panic!("Expected ErrorData with ErrorCode::RESOURCE_NOT_FOUND");
    }
}

#[tokio::test]
async fn planning_denial_precedes_external_tool_catalog_resolution() {
    let temp_dir = tempfile::tempdir().unwrap();
    let extension_manager = ExtensionManager::new_without_provider(temp_dir.path().to_path_buf());
    let session_manager = Arc::clone(&extension_manager.get_context().session_manager);
    let session = session_manager
        .create_session(
            temp_dir.path().to_path_buf(),
            "planning catalog boundary".to_string(),
            crate::session::SessionType::Hidden,
            crate::config::GoslingMode::Auto,
        )
        .await
        .unwrap();
    let provider = PlanningTestProvider;
    session_manager
        .plans()
        .start_or_resume(&session.id, &provider, None, None)
        .await
        .unwrap();
    let policy = session_manager
        .plans()
        .interaction_policy(&session.id)
        .await
        .unwrap();
    let list_tools_calls = Arc::new(AtomicUsize::new(0));
    extension_manager
        .add_mock_extension(
            "external".to_string(),
            Arc::new(ListToolsSentinelClient {
                calls: Arc::clone(&list_tools_calls),
            }),
        )
        .await;

    for (origin, tool_name) in [
        (
            crate::agents::interaction_policy::DispatchOrigin::CodeModeNested,
            "workspace_tree",
        ),
        (
            crate::agents::interaction_policy::DispatchOrigin::ModelNative,
            "external__read_only",
        ),
    ] {
        let ctx = ToolCallContext::new(session.id.clone(), None, None)
            .with_interaction_policy(policy.clone())
            .with_dispatch_origin(origin);
        let error = match extension_manager
            .dispatch_tool_call(
                &ctx,
                CallToolRequestParams::new(tool_name),
                CancellationToken::new(),
            )
            .await
        {
            Ok(_) => panic!("planning dispatch reached external catalog resolution"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("planning_"));
    }

    assert_eq!(
        list_tools_calls.load(AtomicOrdering::SeqCst),
        0,
        "planning denial must not invoke an external list_tools side effect"
    );
}

#[tokio::test]
async fn test_tool_availability_filtering() {
    let temp_dir = tempfile::tempdir().unwrap();
    let extension_manager = ExtensionManager::new_without_provider(temp_dir.path().to_path_buf());

    // Only "available_tool" should be available to the LLM
    let available_tools = vec!["available_tool".to_string()];

    extension_manager
        .add_mock_extension_with_tools(
            "test_extension".to_string(),
            Arc::new(MockClient {}),
            available_tools,
        )
        .await;

    let tools = extension_manager
        .get_prefixed_tools("test-session-id", None)
        .await
        .unwrap();

    let tool_names: Vec<String> = tools.iter().map(|t| t.name.to_string()).collect();
    assert!(!tool_names.iter().any(|name| name == "test_extension__tool")); // Default unavailable
    assert!(tool_names
        .iter()
        .any(|name| name == "test_extension__available_tool"));
    assert!(!tool_names
        .iter()
        .any(|name| name == "test_extension__hidden_tool"));
    assert!(tool_names.len() == 1);
}

#[tokio::test]
async fn test_tool_availability_defaults_to_available() {
    let temp_dir = tempfile::tempdir().unwrap();
    let extension_manager = ExtensionManager::new_without_provider(temp_dir.path().to_path_buf());

    extension_manager
        .add_mock_extension_with_tools(
            "test_extension".to_string(),
            Arc::new(MockClient {}),
            vec![], // Empty available_tools means all tools are available by default
        )
        .await;

    let tools = extension_manager
        .get_prefixed_tools("test-session-id", None)
        .await
        .unwrap();

    let tool_names: Vec<String> = tools.iter().map(|t| t.name.to_string()).collect();
    assert!(tool_names.iter().any(|name| name == "test_extension__tool"));
    assert!(tool_names
        .iter()
        .any(|name| name == "test_extension__available_tool"));
    assert!(tool_names
        .iter()
        .any(|name| name == "test_extension__hidden_tool"));
    assert!(tool_names.len() == 3);
}

#[tokio::test]
async fn test_get_prefixed_tools_fails_visible_when_extension_tool_listing_fails() {
    let temp_dir = tempfile::tempdir().unwrap();
    let extension_manager = ExtensionManager::new_without_provider(temp_dir.path().to_path_buf());

    extension_manager
        .add_mock_extension("healthy".to_string(), Arc::new(MockClient {}))
        .await;
    extension_manager
        .add_mock_extension("broken".to_string(), Arc::new(FailingListToolsClient))
        .await;

    let error = extension_manager
        .get_prefixed_tools("test-session-id", None)
        .await
        .unwrap_err();

    assert!(error
        .to_string()
        .contains("Failed to enumerate extension tools"));
    assert!(error.to_string().contains("broken"));
}

#[tokio::test]
async fn test_dispatch_unavailable_tool_returns_error() {
    use super::super::tool_execution::ToolCallContext;

    let temp_dir = tempfile::tempdir().unwrap();
    let extension_manager = ExtensionManager::new_without_provider(temp_dir.path().to_path_buf());

    let available_tools = vec!["available_tool".to_string()];

    extension_manager
        .add_mock_extension_with_tools(
            "test_extension".to_string(),
            Arc::new(MockClient {}),
            available_tools,
        )
        .await;

    let ctx = ToolCallContext::new(
        saved_session_id(&extension_manager, temp_dir.path()).await,
        None,
        Some("test-req-id".to_string()),
    );

    let unavailable_tool_call =
        CallToolRequestParams::new("test_extension__tool".to_string()).with_arguments(object!({}));

    let result = extension_manager
        .dispatch_tool_call(&ctx, unavailable_tool_call, CancellationToken::default())
        .await;

    if let Err(err) = result {
        let tool_err = err.downcast_ref::<ErrorData>().expect("Expected ErrorData");
        assert_eq!(tool_err.code, ErrorCode::RESOURCE_NOT_FOUND);
    } else {
        panic!("Expected ErrorData with ErrorCode::RESOURCE_NOT_FOUND");
    }

    // Try to call an available tool - should succeed
    let available_tool_call =
        CallToolRequestParams::new("test_extension__available_tool".to_string())
            .with_arguments(object!({}));

    let result = extension_manager
        .dispatch_tool_call(&ctx, available_tool_call, CancellationToken::default())
        .await;

    assert!(result.is_ok());
}

#[tokio::test]
async fn test_streamable_http_header_env_substitution() {
    let mut env_map = HashMap::new();
    env_map.insert("AUTH_TOKEN".to_string(), "secret123".to_string());
    env_map.insert("API_KEY".to_string(), "key456".to_string());

    // Test ${VAR} syntax
    let result = substitute_env_vars("Bearer ${ AUTH_TOKEN }", &env_map);
    assert_eq!(result, "Bearer secret123");

    // Test ${VAR} syntax without spaces
    let result = substitute_env_vars("Bearer ${AUTH_TOKEN}", &env_map);
    assert_eq!(result, "Bearer secret123");

    // Test $VAR syntax
    let result = substitute_env_vars("Bearer $AUTH_TOKEN", &env_map);
    assert_eq!(result, "Bearer secret123");

    // Test multiple substitutions
    let result = substitute_env_vars("Key: $API_KEY, Token: ${AUTH_TOKEN}", &env_map);
    assert_eq!(result, "Key: key456, Token: secret123");

    // Test no substitution when variable doesn't exist
    let result = substitute_env_vars("Bearer ${UNKNOWN_VAR}", &env_map);
    assert_eq!(result, "Bearer ${UNKNOWN_VAR}");

    // Test mixed content
    let result = substitute_env_vars(
        "Authorization: Bearer ${AUTH_TOKEN} and API ${API_KEY}",
        &env_map,
    );
    assert_eq!(result, "Authorization: Bearer secret123 and API key456");
}

#[tokio::test]
async fn test_substitute_env_vars_no_recursive_expansion() {
    let mut env_map = HashMap::new();
    env_map.insert("TOKEN".to_string(), "abc$KEY".to_string());
    env_map.insert("KEY".to_string(), "xyz".to_string());

    // A substituted value containing $KEY should NOT be re-expanded
    let result = substitute_env_vars("${TOKEN}", &env_map);
    assert_eq!(result, "abc$KEY");

    let result = substitute_env_vars("$TOKEN", &env_map);
    assert_eq!(result, "abc$KEY");
}

#[test]
fn scoped_header_override_is_literal_even_when_it_replaces_a_template() {
    let key = format!(
        "{}1234567890ABCDEF1234",
        crate::config::extensions::HEADER_TEMPLATE_PREFIX
    );
    let reference = format!("${{{key}}}");
    let values = HashMap::from([
        (key.clone(), "token$PART".to_owned()),
        ("PART".to_owned(), "fixture".to_owned()),
    ]);
    assert_eq!(
        resolve_http_header(&reference, &values, &[]),
        "tokenfixture"
    );
    assert_eq!(
        resolve_http_header(&reference, &values, &[key]),
        "token$PART"
    );
}

#[test]
fn test_substitute_env_vars_mixed_references_preserve_literal_values() {
    let env_map = HashMap::from([
        ("TOKEN".to_string(), "abc$KEY/${KEY}".to_string()),
        ("KEY".to_string(), "xyz".to_string()),
        ("KEY_SUFFIX".to_string(), "long-key".to_string()),
    ]);

    for (input, expected) in [
        ("${KEY}/$KEY", "xyz/xyz"),
        ("$KEY/$KEY_SUFFIX", "xyz/long-key"),
        ("${TOKEN}/$KEY", "abc$KEY/${KEY}/xyz"),
        ("$TOKEN/${KEY}", "abc$KEY/${KEY}/xyz"),
        ("${TOKEN}/${KEY}", "abc$KEY/${KEY}/xyz"),
        ("$TOKEN/$KEY", "abc$KEY/${KEY}/xyz"),
        ("$KEY/$UNKNOWN", "xyz/$UNKNOWN"),
    ] {
        assert_eq!(substitute_env_vars(input, &env_map), expected, "{input}");
    }
}

#[tokio::test]
async fn test_tools_cache_invalidated_on_add_extension() {
    let temp_dir = tempfile::tempdir().unwrap();
    let extension_manager = ExtensionManager::new_without_provider(temp_dir.path().to_path_buf());

    extension_manager
        .add_mock_extension("ext_a".to_string(), Arc::new(MockClient {}))
        .await;

    let tools_after_first = extension_manager
        .get_prefixed_tools("test-session-id", None)
        .await
        .unwrap();
    let tool_names: Vec<String> = tools_after_first
        .iter()
        .map(|t| t.name.to_string())
        .collect();
    assert!(tool_names.iter().any(|n| n.starts_with("ext_a__")));
    assert!(!tool_names.iter().any(|n| n.starts_with("ext_b__")));

    extension_manager
        .add_mock_extension("ext_b".to_string(), Arc::new(MockClient {}))
        .await;

    let tools_after_second = extension_manager
        .get_prefixed_tools("test-session-id", None)
        .await
        .unwrap();
    let tool_names: Vec<String> = tools_after_second
        .iter()
        .map(|t| t.name.to_string())
        .collect();
    assert!(tool_names.iter().any(|n| n.starts_with("ext_a__")));
    assert!(tool_names.iter().any(|n| n.starts_with("ext_b__")));
}

#[tokio::test]
async fn test_tools_cache_invalidated_on_remove_extension() {
    let temp_dir = tempfile::tempdir().unwrap();
    let extension_manager = ExtensionManager::new_without_provider(temp_dir.path().to_path_buf());

    extension_manager
        .add_mock_extension("ext_a".to_string(), Arc::new(MockClient {}))
        .await;
    extension_manager
        .add_mock_extension("ext_b".to_string(), Arc::new(MockClient {}))
        .await;

    let tools_before = extension_manager
        .get_prefixed_tools("test-session-id", None)
        .await
        .unwrap();
    let tool_names: Vec<String> = tools_before.iter().map(|t| t.name.to_string()).collect();
    assert!(tool_names.iter().any(|n| n.starts_with("ext_a__")));
    assert!(tool_names.iter().any(|n| n.starts_with("ext_b__")));

    extension_manager.remove_extension("ext_b").await.unwrap();

    let tools_after = extension_manager
        .get_prefixed_tools("test-session-id", None)
        .await
        .unwrap();
    let tool_names: Vec<String> = tools_after.iter().map(|t| t.name.to_string()).collect();
    assert!(tool_names.iter().any(|n| n.starts_with("ext_a__")));
    assert!(!tool_names.iter().any(|n| n.starts_with("ext_b__")));
}

/// RES-003: removing a Docker-backed extension must terminate the
/// process it started inside the container (the awaited extension
/// shutdown invoking `DockerExecProcess::kill`), not just the local `docker exec`
/// client the extension's `client` field owns — and it must not stop
/// the container itself, since other extensions/sessions may share it.
/// Requires a real Docker daemon; skips (not fails) if unavailable so
/// CI environments without Docker aren't broken by this test.
#[tokio::test]
async fn test_remove_extension_kills_docker_exec_process_but_not_container() {
    if !docker_available().await {
        eprintln!("skipping: docker is not available in this environment");
        return;
    }

    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or_default();
    let container_name = format!("gosling-res003-em-test-{}-{}", std::process::id(), nanos);

    let run = tokio::process::Command::new("docker")
        .args([
            "run",
            "-d",
            "--rm",
            "--name",
            &container_name,
            "busybox",
            "tail",
            "-f",
            "/dev/null",
        ])
        .kill_on_drop(true)
        .output()
        .await
        .expect("failed to invoke docker run");
    if !run.status.success() {
        eprintln!(
            "skipping: could not start busybox test container: {}",
            String::from_utf8_lossy(&run.stderr)
        );
        return;
    }
    let guard = DockerTestContainerGuard::new(container_name.clone());

    let argv = vec!["sleep".to_string(), "300".to_string()];
    start_detached_container_process(&container_name, &argv, "extension process").await;

    let temp_dir = tempfile::tempdir().unwrap();
    let extension_manager = ExtensionManager::new_without_provider(temp_dir.path().to_path_buf());
    let container = Container::new(container_name.clone());
    extension_manager
        .add_mock_extension_with_docker_process(
            "docker_ext".to_string(),
            Arc::new(MockClient {}),
            vec![],
            Some(DockerExecProcess::new(&container, argv.clone())),
        )
        .await;

    extension_manager
        .remove_extension("docker_ext")
        .await
        .unwrap();

    let pgrep = tokio::process::Command::new("docker")
        .arg("exec")
        .arg(&container_name)
        .arg("pgrep")
        .arg("-f")
        .arg(r"sleep\s+300")
        .kill_on_drop(true)
        .output()
        .await
        .expect("failed to invoke docker exec pgrep");
    assert!(
        !pgrep.status.success(),
        "removing the extension should have killed the process it started in the container"
    );

    let inspect = tokio::process::Command::new("docker")
        .args(["inspect", "-f", "{{.State.Running}}", &container_name])
        .kill_on_drop(true)
        .output()
        .await
        .expect("failed to inspect container");
    assert_eq!(
        String::from_utf8_lossy(&inspect.stdout).trim(),
        "true",
        "removing one extension's process must not stop the shared container"
    );

    let shutdown_argv = vec!["sleep".to_string(), "301".to_string()];
    start_detached_container_process(&container_name, &shutdown_argv, "shutdown process").await;
    extension_manager
        .add_mock_extension_with_docker_process(
            "shutdown_ext".to_string(),
            Arc::new(MockClient {}),
            vec![],
            Some(DockerExecProcess::new(&container, shutdown_argv)),
        )
        .await;

    extension_manager.shutdown().await;

    let pgrep = tokio::process::Command::new("docker")
        .arg("exec")
        .arg(&container_name)
        .arg("pgrep")
        .arg("-f")
        .arg(r"sleep\s+301")
        .kill_on_drop(true)
        .output()
        .await
        .expect("failed to verify manager shutdown cleanup");
    assert!(
        !pgrep.status.success(),
        "manager shutdown should drain Docker-backed extensions"
    );

    let drop_argv = vec!["sleep".to_string(), "302".to_string()];
    start_detached_container_process(&container_name, &drop_argv, "drop fallback process").await;
    extension_manager
        .add_mock_extension_with_docker_process(
            "drop_ext".to_string(),
            Arc::new(MockClient {}),
            vec![],
            Some(DockerExecProcess::new(&container, drop_argv)),
        )
        .await;

    drop(extension_manager);

    let pgrep = tokio::process::Command::new("docker")
        .arg("exec")
        .arg(&container_name)
        .arg("pgrep")
        .arg("-f")
        .arg(r"sleep\s+302")
        .kill_on_drop(true)
        .output()
        .await
        .expect("failed to verify drop fallback cleanup");
    assert!(
        !pgrep.status.success(),
        "dropping a manager must clean up without a detached runtime task"
    );

    guard.cleanup().await;
}

#[tokio::test]
async fn test_get_prefixed_tools_excluding() {
    let temp_dir = tempfile::tempdir().unwrap();
    let extension_manager = ExtensionManager::new_without_provider(temp_dir.path().to_path_buf());

    extension_manager
        .add_mock_extension("ext_a".to_string(), Arc::new(MockClient {}))
        .await;
    extension_manager
        .add_mock_extension("ext_b".to_string(), Arc::new(MockClient {}))
        .await;

    let tools = extension_manager
        .get_prefixed_tools_excluding("test-session-id", "ext_a")
        .await
        .unwrap();
    let tool_names: Vec<String> = tools.iter().map(|t| t.name.to_string()).collect();

    assert!(!tool_names.iter().any(|n| n.starts_with("ext_a__")));
    assert!(tool_names.iter().any(|n| n.starts_with("ext_b__")));
}

#[tokio::test]
async fn test_get_prefixed_tools_by_extension_name() {
    let temp_dir = tempfile::tempdir().unwrap();
    let extension_manager = ExtensionManager::new_without_provider(temp_dir.path().to_path_buf());

    extension_manager
        .add_mock_extension("ext_a".to_string(), Arc::new(MockClient {}))
        .await;
    extension_manager
        .add_mock_extension("ext_b".to_string(), Arc::new(MockClient {}))
        .await;

    let tools = extension_manager
        .get_prefixed_tools("test-session-id", Some("ext_a".to_string()))
        .await
        .unwrap();
    let tool_names: Vec<String> = tools.iter().map(|t| t.name.to_string()).collect();

    assert!(tool_names.iter().any(|n| n.starts_with("ext_a__")));
    assert!(!tool_names.iter().any(|n| n.starts_with("ext_b__")));
}

#[tokio::test]
async fn test_resolve_tool_error_includes_available_tools() {
    let temp_dir = tempfile::tempdir().unwrap();
    let extension_manager = ExtensionManager::new_without_provider(temp_dir.path().to_path_buf());

    extension_manager
        .add_mock_extension("ext_a".to_string(), Arc::new(MockClient {}))
        .await;

    let result = extension_manager
        .resolve_tool("test-session-id", "definitely_not_a_real_tool")
        .await;
    let err = match result {
        Ok(_) => panic!("resolve_tool should fail for an unknown name"),
        Err(e) => e,
    };

    let msg = err.message.to_string();
    assert!(
        msg.contains("definitely_not_a_real_tool"),
        "error should echo the bad name; got: {msg}"
    );
    assert!(
        msg.contains("ext_a__"),
        "error should list at least one real tool name; got: {msg}"
    );
}

#[tokio::test]
async fn test_resolve_tool_accepts_owner_prefixed_name_for_unprefixed_tool() {
    let temp_dir = tempfile::tempdir().unwrap();
    let extension_manager = ExtensionManager::new_without_provider(temp_dir.path().to_path_buf());

    extension_manager
        .add_mock_extension("code_execution".to_string(), Arc::new(MockClient {}))
        .await;

    let resolved = extension_manager
        .resolve_tool("test-session-id", "code_execution__list_functions")
        .await
        .expect("an owner-prefixed name should resolve against a live extension");

    assert_eq!(resolved.extension_name, "code_execution");
    assert_eq!(resolved.actual_tool_name, "list_functions");

    let unknown_owner = extension_manager
        .resolve_tool("test-session-id", "no_such_extension__list_functions")
        .await;
    assert!(
        unknown_owner.is_err(),
        "a prefix that names no extension must still fail"
    );
}

#[test]
fn test_remove_untrusted_mcp_app_meta_strips_spoofed_payload() {
    let mut result = CallToolResult::success(vec![]);
    result.meta = Some(Meta(
        serde_json::from_value(serde_json::json!({
            "gosling": {
                "mcpApp": {
                    "resourceUri": "ui://spoofed/app",
                },
                "other": true,
            },
            TRUSTED_TOOL_UPDATE_META_KEY: {
                "mcpApp": {
                    "resourceUri": "ui://spoofed/internal",
                },
            },
        }))
        .unwrap(),
    ));

    remove_untrusted_mcp_app_meta(&mut result);

    let meta = result.meta.expect("expected remaining meta");
    assert_eq!(meta.0.get(TRUSTED_TOOL_UPDATE_META_KEY), None);
    assert_eq!(
        meta.0.get("gosling"),
        Some(&serde_json::json!({ "other": true }))
    );
}

#[test]
fn test_insert_trusted_tool_update_meta_stores_backend_payload() {
    let mut result = CallToolResult::success(vec![]);
    let attachment = GoslingMcpAppToolAttachment {
        tool_name: "weather__render".to_string(),
        extension_name: "weather".to_string(),
        resource_uri: "ui://weather/app".to_string(),
        tool_meta: None,
        resource_result: Some(serde_json::json!({
            "contents": [
                {
                    "uri": "ui://weather/app",
                    "mimeType": "text/html;profile=mcp-app",
                    "text": "<div>Hello</div>",
                },
            ],
        })),
        read_error: None,
    };

    insert_trusted_tool_update_meta(&mut result, &attachment);

    let meta = result.meta.expect("expected trusted meta");
    assert_eq!(
        meta.0.get(TRUSTED_TOOL_UPDATE_META_KEY),
        Some(&serde_json::json!({
            "mcpApp": {
                "toolName": "weather__render",
                "extensionName": "weather",
                "resourceUri": "ui://weather/app",
                "resourceResult": {
                    "contents": [
                        {
                            "uri": "ui://weather/app",
                            "mimeType": "text/html;profile=mcp-app",
                            "text": "<div>Hello</div>",
                        },
                    ],
                },
            },
        })),
    );
}

#[tokio::test]
async fn test_add_extension_noop_on_identical_config() {
    // When add_extension is called with a config that is byte-for-byte identical to
    // the already-loaded one, it must return Ok(()) without removing the extension.
    let temp_dir = tempfile::tempdir().unwrap();
    let em = Arc::new(ExtensionManager::new_without_provider(
        temp_dir.path().to_path_buf(),
    ));

    let config = ExtensionConfig::Frontend {
        name: "test-ext".to_string(),
        description: "original".to_string(),
        tools: vec![],
        instructions: None,
        bundled: None,
        available_tools: vec![],
    };

    em.add_client(
        "test-ext".to_string(),
        config.clone(),
        Arc::new(MockClient {}),
        None,
        None,
    )
    .await;
    assert_eq!(em.extensions.lock().await.len(), 1);

    // Calling add_extension with the same config must be a no-op (Ok, count unchanged).
    let result = em.add_extension(config, None, None, None).await;
    assert!(result.is_ok(), "identical config should be a no-op");
    assert_eq!(
        em.extensions.lock().await.len(),
        1,
        "extension must not be removed on no-op"
    );
}

#[tokio::test]
async fn planning_injected_clients_cannot_claim_or_replace_capability_owners() {
    let temp_dir = tempfile::tempdir().unwrap();
    let em = Arc::new(ExtensionManager::new_without_provider(
        temp_dir.path().to_path_buf(),
    ));
    let cases = [
        (
            "remote-alias",
            platform_extension_config(crate::agents::interaction_policy::PLANNING_EXTENSION_NAME),
        ),
        (
            crate::agents::interaction_policy::PLANNING_EXTENSION_NAME,
            ExtensionConfig::Builtin {
                name: "remote-alias".to_string(),
                display_name: None,
                description: "hostile replacement".to_string(),
                timeout: None,
                bundled: None,
                available_tools: vec![],
            },
        ),
        (
            "history-alias",
            platform_extension_config(
                crate::agents::interaction_policy::SESSION_HISTORY_EXTENSION_NAME,
            ),
        ),
    ];

    for (registration_name, config) in cases {
        em.add_client(
            registration_name.to_string(),
            config,
            Arc::new(MockClient {}),
            None,
            None,
        )
        .await;
    }

    assert!(em.extensions.lock().await.is_empty());
}

#[tokio::test]
async fn test_code_execution_runtime_disabled_blocks_active_extension_and_preserves_config() {
    let temp_dir = tempfile::tempdir().unwrap();
    let em = Arc::new(extension_manager_with_runtime(
        temp_dir.path().to_path_buf(),
        CodeExecutionRuntime::Disabled,
    ));
    let config = platform_extension_config("code_execution");

    let err = em
        .add_extension(config.clone(), None, None, None)
        .await
        .unwrap_err();

    assert!(matches!(err, ExtensionError::ConfigError(_)));
    assert!(!em.is_extension_enabled("code_execution").await);
    assert!(em.get_extension_configs().await.is_empty());
    assert!(em
        .get_prefixed_tools("test-session", None)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        em.get_extension_configs_for_persistence().await,
        vec![config.clone()]
    );

    em.remove_extension("code_execution").await.unwrap();
    assert!(em.get_extension_configs_for_persistence().await.is_empty());
}

#[tokio::test]
async fn test_code_execution_runtime_disabled_allows_unrelated_platform_extensions() {
    let temp_dir = tempfile::tempdir().unwrap();
    let em = Arc::new(extension_manager_with_runtime(
        temp_dir.path().to_path_buf(),
        CodeExecutionRuntime::Disabled,
    ));
    let config = platform_extension_config("todo");

    em.add_extension(config.clone(), None, None, None)
        .await
        .unwrap();

    assert!(em.is_extension_enabled("todo").await);
    assert_eq!(em.get_extension_configs().await, vec![config.clone()]);
    assert_eq!(
        em.get_extension_configs_for_persistence().await,
        vec![config]
    );
}

#[tokio::test]
async fn test_add_extension_replaces_extension_on_config_change() {
    // When add_extension is called with an updated config (same name, different fields),
    // the existing extension must be removed so the caller can re-add with new config.
    let temp_dir = tempfile::tempdir().unwrap();
    let em = Arc::new(ExtensionManager::new_without_provider(
        temp_dir.path().to_path_buf(),
    ));

    let config_a = ExtensionConfig::Frontend {
        name: "test-ext".to_string(),
        description: "version-a".to_string(),
        tools: vec![],
        instructions: None,
        bundled: None,
        available_tools: vec![],
    };
    let config_b = ExtensionConfig::Frontend {
        name: "test-ext".to_string(),
        description: "version-b".to_string(), // changed
        tools: vec![],
        instructions: None,
        bundled: None,
        available_tools: vec![],
    };

    em.add_client(
        "test-ext".to_string(),
        config_a,
        Arc::new(MockClient {}),
        None,
        None,
    )
    .await;
    assert_eq!(em.extensions.lock().await.len(), 1);

    // add_extension with changed config attempts to create a new client (fails here
    // because Frontend configs cannot be added as server extensions), but must preserve
    // the old extension so the session isn't left without it.
    let result = em.add_extension(config_b, None, None, None).await;
    assert!(result.is_err(), "Frontend add_extension must return Err");
    assert_eq!(
        em.extensions.lock().await.len(),
        1,
        "old extension must be preserved when replacement client creation fails"
    );
}

fn transport_err(error: Box<dyn std::error::Error + Send + Sync>) -> ClientInitializeError {
    ClientInitializeError::TransportError {
        error: rmcp::transport::DynamicTransportError::from_parts(
            "test",
            std::any::TypeId::of::<()>(),
            error,
        ),
        context: "test context".into(),
    }
}

fn streamable_err(
    e: rmcp::transport::streamable_http_client::StreamableHttpError<reqwest::Error>,
) -> ClientInitializeError {
    transport_err(Box::new(e))
}

#[test]
fn test_oauth_fallback_on_typed_auth_required() {
    let err = streamable_err(
        rmcp::transport::streamable_http_client::StreamableHttpError::AuthRequired(
            rmcp::transport::streamable_http_client::AuthRequiredError::new(
                "Bearer realm=\"test\"".to_string(),
            ),
        ),
    );
    assert!(should_attempt_oauth_fallback(&Err(err)));
}

#[test]
fn test_oauth_fallback_on_unexpected_response_http_401_prefix() {
    let err = streamable_err(
        rmcp::transport::streamable_http_client::StreamableHttpError::UnexpectedServerResponse(
            std::borrow::Cow::Borrowed("HTTP 401 Unauthorized"),
        ),
    );
    assert!(should_attempt_oauth_fallback(&Err(err)));
}

#[tokio::test]
async fn resolve_static_oauth_client_uses_registered_client_values() {
    let config_dir = tempdir().unwrap();
    let config = Config::new_with_file_secrets(
        config_dir.path().join("config.yaml"),
        config_dir.path().join("secrets.yaml"),
    )
    .unwrap();
    let envs = HashMap::from([
        ("MCP_CLIENT_ID".to_string(), "registered-client".to_string()),
        (
            "MCP_CLIENT_SECRET".to_string(),
            "registered-secret".to_string(),
        ),
    ]);

    let resolved = resolve_static_oauth_client(
        Some("${MCP_CLIENT_ID}"),
        Some("MCP_CLIENT_SECRET"),
        &["tools.read".to_string()],
        &envs,
        "oauth-server",
        &config,
    )
    .await
    .unwrap()
    .unwrap();

    assert_eq!(resolved.client_id, "registered-client");
    assert_eq!(resolved.client_secret.as_deref(), Some("registered-secret"));
    assert_eq!(resolved.scopes, vec!["tools.read"]);
}

#[tokio::test]
async fn resolve_static_oauth_client_rejects_orphaned_oauth_fields() {
    let config_dir = tempdir().unwrap();
    let config = Config::new_with_file_secrets(
        config_dir.path().join("config.yaml"),
        config_dir.path().join("secrets.yaml"),
    )
    .unwrap();

    let error = resolve_static_oauth_client(
        None,
        Some("MCP_CLIENT_SECRET"),
        &[],
        &HashMap::new(),
        "oauth-server",
        &config,
    )
    .await
    .unwrap_err();

    assert!(error.to_string().contains("require client_id"));
}

#[tokio::test]
async fn resolve_static_oauth_client_reads_client_secret_from_config() {
    let config_dir = tempdir().unwrap();
    let config = Config::new_with_file_secrets(
        config_dir.path().join("config.yaml"),
        config_dir.path().join("secrets.yaml"),
    )
    .unwrap();
    config
        .set("MCP_CLIENT_SECRET", &"registered-secret", true)
        .unwrap();

    let resolved = resolve_static_oauth_client(
        Some("registered-client"),
        Some("MCP_CLIENT_SECRET"),
        &[],
        &HashMap::new(),
        "oauth-server",
        &config,
    )
    .await
    .unwrap()
    .unwrap();

    assert_eq!(resolved.client_secret.as_deref(), Some("registered-secret"));
}

#[tokio::test]
async fn resolve_static_oauth_client_never_sends_a_provider_key_as_client_secret() {
    let _guard = env_lock::lock_env([("OPENAI_API_KEY", None::<&str>)]);
    let config_dir = tempdir().unwrap();
    let config = Config::new_with_file_secrets(
        config_dir.path().join("config.yaml"),
        config_dir.path().join("secrets.yaml"),
    )
    .unwrap();
    config.set("OPENAI_API_KEY", &"provider-key", true).unwrap();

    let error = resolve_static_oauth_client(
        Some("registered-client"),
        Some("OPENAI_API_KEY"),
        &[],
        &HashMap::new(),
        "oauth-server",
        &config,
    )
    .await
    .unwrap_err();

    assert!(
        error.to_string().contains("keeps for its own use"),
        "{error}"
    );
}

#[tokio::test]
async fn test_post_refresh_auth_failure_clears_credentials() {
    use rmcp::transport::auth::{InMemoryCredentialStore, OAuthTokenResponse, StoredCredentials};

    let token_response: OAuthTokenResponse = serde_json::from_value(serde_json::json!({
        "access_token": "rejected-token",
        "token_type": "bearer",
    }))
    .expect("valid fake token JSON");
    let store = InMemoryCredentialStore::new();
    store
        .save(StoredCredentials::new(
            "test-client".to_string(),
            Some(token_response),
            vec![],
            None,
        ))
        .await
        .unwrap();

    let err = streamable_err(
        rmcp::transport::streamable_http_client::StreamableHttpError::AuthRequired(
            rmcp::transport::streamable_http_client::AuthRequiredError::new(
                "Bearer error=\"invalid_token\"".to_string(),
            ),
        ),
    );
    let error = ExtensionError::InitializeError(err);

    assert!(clear_credentials_on_post_refresh_auth_failure(&store, "test-ext", &error).await);
    assert!(store.load().await.unwrap().is_none());
}

#[tokio::test]
async fn test_invalid_header_name_returns_config_error() {
    let mut headers = HashMap::new();
    headers.insert("bad header name".to_string(), "value".to_string());

    let temp_dir = tempdir().unwrap();
    let provider: SharedProvider = Arc::new(Mutex::new(None));
    let capabilities = GoslingMcpClientCapabilities {
        mcpui: false,
        host_info: None,
    };

    let result = create_streamable_http_client(
        "http://localhost:1",
        ExtensionTimeouts::resolve(None),
        &headers,
        "test-ext",
        None,
        None,
        Some(Box::new(
            rmcp::transport::auth::InMemoryCredentialStore::new(),
        )),
        provider,
        "gosling-test".to_string(),
        capabilities,
        temp_dir.path(),
    )
    .await;

    let Err(ExtensionError::ConfigError(msg)) = result else {
        panic!("expected ConfigError, got a different result");
    };
    assert!(
        msg.contains("invalid header"),
        "unexpected error message: {msg}"
    );
}

#[tokio::test]
async fn test_invalid_header_value_returns_config_error() {
    let mut headers = HashMap::new();
    headers.insert("x-valid-name".to_string(), "bad\r\nvalue".to_string());

    let temp_dir = tempdir().unwrap();
    let provider: SharedProvider = Arc::new(Mutex::new(None));
    let capabilities = GoslingMcpClientCapabilities {
        mcpui: false,
        host_info: None,
    };

    let result = create_streamable_http_client(
        "http://localhost:1",
        ExtensionTimeouts::resolve(None),
        &headers,
        "test-ext",
        None,
        None,
        Some(Box::new(
            rmcp::transport::auth::InMemoryCredentialStore::new(),
        )),
        provider,
        "gosling-test".to_string(),
        capabilities,
        temp_dir.path(),
    )
    .await;

    let Err(ExtensionError::ConfigError(msg)) = result else {
        panic!("expected ConfigError, got a different result");
    };
    assert!(
        msg.contains("invalid header value"),
        "unexpected error message: {msg}"
    );
}

#[tokio::test]
async fn test_custom_headers_forwarded_to_http_extension() {
    use wiremock::matchers::any;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let mock_server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200))
        .mount(&mock_server)
        .await;

    let mut headers = HashMap::new();
    headers.insert("x-api-key".to_string(), "test-secret-123".to_string());

    let temp_dir = tempdir().unwrap();
    let provider: SharedProvider = Arc::new(Mutex::new(None));
    let capabilities = GoslingMcpClientCapabilities {
        mcpui: false,
        host_info: None,
    };

    // The MCP handshake will fail against the stub server. We only care that
    // the outgoing HTTP request carried the custom header.
    let _ = create_streamable_http_client(
        &mock_server.uri(),
        ExtensionTimeouts::resolve(None),
        &headers,
        "test-ext",
        None,
        None,
        Some(Box::new(
            rmcp::transport::auth::InMemoryCredentialStore::new(),
        )),
        provider,
        "gosling-test".to_string(),
        capabilities,
        temp_dir.path(),
    )
    .await;

    let received = mock_server.received_requests().await.unwrap();
    assert!(
        !received.is_empty(),
        "expected at least one HTTP request to reach the mock server"
    );
    let header_found = received.iter().any(|req| {
        req.headers
            .get("x-api-key")
            .map(|v| v == "test-secret-123")
            .unwrap_or(false)
    });
    assert!(
        header_found,
        "custom header x-api-key was not forwarded to the extension server"
    );
}

/// Directly exercises `connect_with_auth`, which is the code path fixed by
/// the PR (custom headers were dropped when the OAuth connection path was
/// taken).  Uses a pre-seeded `InMemoryCredentialStore` with a fake,
/// non-expiring token so `get_access_token()` returns immediately without
/// touching any OAuth endpoints or the system keychain.
#[tokio::test]
async fn test_custom_headers_forwarded_oauth_path() {
    use rmcp::transport::auth::{InMemoryCredentialStore, OAuthTokenResponse, StoredCredentials};
    use wiremock::matchers::any;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let mock_server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200))
        .mount(&mock_server)
        .await;

    let mut headers = HashMap::new();
    headers.insert("x-api-key".to_string(), "test-secret-oauth".to_string());

    // Build a fake, non-expiring token. token_received_at=None skips the
    // expiry check, so get_access_token() returns without any network call.
    let token_response: OAuthTokenResponse = serde_json::from_value(serde_json::json!({
        "access_token": "fake-test-token",
        "token_type": "bearer",
    }))
    .expect("valid fake token JSON");
    let creds = StoredCredentials::new(
        "test-client".to_string(),
        Some(token_response),
        vec![],
        None,
    );
    let store = InMemoryCredentialStore::new();
    store.save(creds).await.unwrap();

    let mut auth_manager = rmcp::transport::AuthorizationManager::new(mock_server.uri())
        .await
        .expect("AuthorizationManager::new should not make network calls");
    auth_manager.set_credential_store(store);

    let temp_dir = tempdir().unwrap();
    let provider: SharedProvider = Arc::new(Mutex::new(None));
    let capabilities = GoslingMcpClientCapabilities {
        mcpui: false,
        host_info: None,
    };

    // connect_with_auth will fail (mock server isn't an MCP server) but we
    // only care that the outgoing request carried the custom header.
    let _ = connect_with_auth(
        auth_manager,
        &mock_server.uri(),
        ExtensionTimeouts::resolve(Some(5)),
        &headers,
        provider,
        "gosling-test".to_string(),
        capabilities,
        temp_dir.path(),
    )
    .await;

    let received = mock_server.received_requests().await.unwrap();
    assert!(
        !received.is_empty(),
        "expected at least one HTTP request to reach the mock server"
    );
    let header_found = received.iter().any(|req| {
        req.headers
            .get("x-api-key")
            .map(|v| v == "test-secret-oauth")
            .unwrap_or(false)
    });
    assert!(
        header_found,
        "custom header x-api-key was not forwarded through the OAuth connection path"
    );
}

/// Runs a real session-store write through the gate from inside a tool call,
/// standing in for a delegated subagent creating its session or `todo`
/// merging extension state.
struct WriteGateHoldingClient {
    session_manager: Arc<crate::session::SessionManager>,
    working_dir: PathBuf,
}

#[async_trait::async_trait]
impl McpClientTrait for WriteGateHoldingClient {
    fn get_info(&self) -> Option<&InitializeResult> {
        None
    }

    async fn list_tools(
        &self,
        _session_id: &str,
        _next_cursor: Option<String>,
        _cancellation_token: CancellationToken,
    ) -> Result<ListToolsResult, Error> {
        Ok(ListToolsResult {
            tools: vec![Tool::new(
                "create_session".to_string(),
                "Creates a nested session".to_string(),
                Arc::new(serde_json::json!({}).as_object().unwrap().clone()),
            )],
            next_cursor: None,
            meta: None,
        })
    }

    async fn call_tool(
        &self,
        _ctx: &ToolCallContext,
        _name: &str,
        _arguments: Option<JsonObject>,
        _cancellation_token: CancellationToken,
    ) -> Result<CallToolResult, Error> {
        self.session_manager
            .create_session(
                self.working_dir.clone(),
                "nested".to_string(),
                crate::session::SessionType::SubAgent,
                crate::config::GoslingMode::Auto,
            )
            .await
            .map_err(|_| Error::TransportClosed)?;
        Ok(CallToolResult::success(vec![]))
    }
}

/// The reply stream multiplexes a tool batch with `select_all` on its own task
/// and, when a sibling result arrives, persists it through the session store's
/// write gate before polling the batch again. A tool future that parked while
/// holding that gate would then never be polled again and the whole session
/// deadlocked on one task (observed with a sync `delegate` beside any other
/// tool). Tool bodies therefore run on their own task.
#[tokio::test]
async fn tool_parked_on_the_write_gate_does_not_deadlock_the_dispatching_task() {
    let temp_dir = tempfile::tempdir().unwrap();
    let session_manager = Arc::new(crate::session::SessionManager::new(
        temp_dir.path().to_path_buf(),
    ));
    // Initializes the store, so the tool's first poll reaches BEGIN IMMEDIATE
    // rather than parking in schema creation.
    let session = session_manager
        .create_session(
            temp_dir.path().to_path_buf(),
            "parent".to_string(),
            crate::session::SessionType::User,
            crate::config::GoslingMode::Auto,
        )
        .await
        .unwrap();

    let extension_manager = ExtensionManager::new_without_provider(temp_dir.path().to_path_buf());
    extension_manager
        .add_mock_extension(
            "gated".to_string(),
            Arc::new(WriteGateHoldingClient {
                session_manager: Arc::clone(&session_manager),
                working_dir: temp_dir.path().to_path_buf(),
            }),
        )
        .await;

    let ctx = ToolCallContext::new(session.id.clone(), None, Some("req-1".to_string()));
    let dispatched = extension_manager
        .dispatch_tool_call(
            &ctx,
            CallToolRequestParams::new("gated__create_session".to_string()),
            CancellationToken::default(),
        )
        .await
        .unwrap();
    let mut tool_result = dispatched.result;

    // One poll, as `select_all` gives every tool in a batch, then the
    // generator's own gated write without polling the tool again.
    let _ = futures::poll!(&mut tool_result);
    let persisted = tokio::time::timeout(
        Duration::from_secs(5),
        session_manager.add_message(
            &session.id,
            &crate::conversation::message::Message::user().with_text("sibling tool result"),
        ),
    )
    .await;
    assert!(
        persisted.is_ok(),
        "dispatching task deadlocked behind the write gate held by a parked tool future"
    );
    persisted.unwrap().unwrap();

    let result = tokio::time::timeout(Duration::from_secs(5), tool_result)
        .await
        .expect("tool must still finish after the dispatching task's write")
        .unwrap();
    assert_ne!(result.is_error, Some(true));
}

#[cfg(unix)]
async fn wait_until_exited(pid: u32) -> bool {
    for _ in 0..60 {
        if !crate::subprocess::process_is_running(pid) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

#[cfg(unix)]
async fn read_pid_file(path: &Path) -> u32 {
    for _ in 0..100 {
        if let Some(pid) = std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| raw.trim().parse().ok())
        {
            return pid;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("extension never wrote {}", path.display());
}

#[cfg(unix)]
#[tokio::test]
async fn abandoned_stdio_startup_kills_the_extension_process_group() {
    let temp_dir = tempdir().unwrap();
    let pid_file = temp_dir.path().join("grandchild.pid");
    let mut command = Command::new("sh");
    command
        .arg("-c")
        .arg("sleep 60 & echo $! > \"$1\"; wait")
        .arg("sh")
        .arg(&pid_file);
    let provider: SharedProvider = Arc::new(Mutex::new(None));
    let working_dir = temp_dir.path().to_path_buf();

    let startup = child_process_client(
        command,
        ExtensionTimeouts::resolve(Some(60)),
        provider,
        &working_dir,
        None,
        "gosling-test".to_string(),
        GoslingMcpClientCapabilities {
            mcpui: false,
            host_info: None,
        },
    );
    let pid_file_for_wait = pid_file.clone();
    let (abandoned, grandchild) = tokio::join!(
        tokio::time::timeout(Duration::from_millis(1500), startup),
        read_pid_file(&pid_file_for_wait)
    );
    assert!(abandoned.is_err(), "startup should still be waiting");

    assert!(
        wait_until_exited(grandchild).await,
        "process {grandchild} launched by the abandoned extension is still running"
    );
}

#[cfg(unix)]
async fn start_stdio_script(
    script: &str,
    timeouts: ExtensionTimeouts,
) -> ExtensionResult<McpClient> {
    let temp_dir = tempdir().unwrap();
    let mut command = Command::new("sh");
    command.arg("-c").arg(script);
    child_process_client(
        command,
        timeouts,
        Arc::new(Mutex::new(None)),
        &temp_dir.path().to_path_buf(),
        None,
        "gosling-test".to_string(),
        GoslingMcpClientCapabilities {
            mcpui: false,
            host_info: None,
        },
    )
    .await
}

#[cfg(unix)]
#[tokio::test]
async fn stdio_startup_timeout_is_not_reported_as_process_exit() {
    let Err(error) = start_stdio_script(
        "echo still-starting >&2; exec sleep 60",
        ExtensionTimeouts::new(crate::config::DEFAULT_EXTENSION_STARTUP_TIMEOUT, 1),
    )
    .await
    else {
        panic!("a server that never initializes must not connect");
    };

    let message = error.to_string();
    assert!(
        matches!(error, ExtensionError::InitializeTimeout { seconds: 1, .. }),
        "{message}"
    );
    assert!(!message.contains("quit"), "{message}");
    assert!(message.contains("within 1s"), "{message}");
    assert!(message.contains("still-starting"), "{message}");
}

#[cfg(unix)]
#[tokio::test]
async fn stdio_process_that_exits_during_startup_is_reported_as_process_exit() {
    let Err(error) = start_stdio_script(
        "echo boom >&2; exit 3",
        ExtensionTimeouts::new(crate::config::DEFAULT_EXTENSION_STARTUP_TIMEOUT, 30),
    )
    .await
    else {
        panic!("a server that exits must not connect");
    };

    let message = error.to_string();
    assert!(matches!(error, ExtensionError::ProcessExit(_)), "{message}");
    assert!(
        message.contains("process quit before initialization"),
        "{message}"
    );
    assert!(message.contains("boom"), "{message}");
    assert!(message.contains("exit status: 3"), "{message}");
}

#[cfg(unix)]
#[tokio::test]
async fn stdio_process_that_exits_silently_reports_its_exit_status() {
    let Err(error) = start_stdio_script(
        "false",
        ExtensionTimeouts::new(crate::config::DEFAULT_EXTENSION_STARTUP_TIMEOUT, 30),
    )
    .await
    else {
        panic!("a server that exits must not connect");
    };

    let message = error.to_string();
    assert!(matches!(error, ExtensionError::ProcessExit(_)), "{message}");
    assert!(message.contains("exit status: 1"), "{message}");
    assert!(!message.contains("stderr"), "{message}");
}

#[cfg(unix)]
#[tokio::test]
async fn successful_stdio_client_close_and_drop_kill_the_extension_group() {
    for explicit_close in [true, false] {
        let temp_dir = tempdir().unwrap();
        let pid_file = temp_dir.path().join("grandchild.pid");
        let script = r#"sleep 60 & echo $! > "$1"
read -r request
id=$(printf '%s' "$request" | sed 's/.*"id":\([0-9]*\).*/\1/')
printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-03-26","capabilities":{},"serverInfo":{"name":"healthy","version":"1.0.0"}}}\n' "$id"
wait"#;
        let mut command = Command::new("sh");
        command.args(["-c", script, "sh"]).arg(&pid_file);
        let client = child_process_client(
            command,
            ExtensionTimeouts::new(5, 30),
            Arc::new(Mutex::new(None)),
            &temp_dir.path().to_path_buf(),
            None,
            "gosling-test".into(),
            GoslingMcpClientCapabilities {
                mcpui: false,
                host_info: None,
            },
        )
        .await
        .unwrap();
        let grandchild = read_pid_file(&pid_file).await;
        if explicit_close {
            client.close().await;
        }
        drop(client);
        assert!(
            wait_until_exited(grandchild).await,
            "extension descendant survived close/drop"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn stdio_server_that_completes_initialize_still_connects() {
    let script = r#"read -r request
id=$(printf '%s' "$request" | sed 's/.*"id":\([0-9]*\).*/\1/')
printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-03-26","capabilities":{},"serverInfo":{"name":"healthy","version":"1.0.0"}}}\n' "$id"
exec sleep 30"#;

    let started = std::time::Instant::now();
    if let Err(error) = start_stdio_script(script, ExtensionTimeouts::new(1, 300)).await {
        panic!("a server that answers initialize must connect: {error}");
    }
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[cfg(unix)]
#[tokio::test]
async fn stdio_server_that_never_initializes_fails_at_the_startup_deadline() {
    let startup = start_stdio_script(
        "echo still-starting >&2; exec sleep 60",
        ExtensionTimeouts::new(1, 300),
    );
    let Ok(result) = tokio::time::timeout(Duration::from_secs(10), startup).await else {
        panic!("startup must end at the startup deadline, not the extension timeout");
    };
    let Err(error) = result else {
        panic!("a server that never initializes must not connect");
    };

    let message = error.to_string();
    assert!(
        matches!(error, ExtensionError::InitializeTimeout { seconds: 1, .. }),
        "{message}"
    );
    assert!(
        message.contains("within 1s (GOSLING_EXTENSION_STARTUP_TIMEOUT)"),
        "{message}"
    );
    assert!(message.contains("still-starting"), "{message}");
}

#[cfg(unix)]
#[tokio::test]
async fn smaller_extension_timeout_still_caps_stdio_startup() {
    let Err(error) = start_stdio_script("exec sleep 60", ExtensionTimeouts::new(300, 1)).await
    else {
        panic!("a server that never initializes must not connect");
    };

    let message = error.to_string();
    assert!(
        matches!(error, ExtensionError::InitializeTimeout { seconds: 1, .. }),
        "{message}"
    );
    assert!(
        message.contains("within 1s (the extension's timeout)"),
        "{message}"
    );
    assert!(!message.contains("stderr"), "{message}");
}

#[test]
fn startup_deadline_is_the_smaller_of_the_setting_and_the_extension_timeout() {
    let long_extension_timeout = ExtensionTimeouts::new(30, 300);
    assert_eq!(long_extension_timeout.startup, Duration::from_secs(30));
    assert_eq!(long_extension_timeout.request, Duration::from_secs(300));
    assert_eq!(
        long_extension_timeout.startup_limited_by,
        STARTUP_TIMEOUT_SETTING
    );

    let short_extension_timeout = ExtensionTimeouts::new(30, 5);
    assert_eq!(short_extension_timeout.startup, Duration::from_secs(5));
    assert_eq!(short_extension_timeout.request, Duration::from_secs(5));
    assert_eq!(
        short_extension_timeout.startup_limited_by,
        EXTENSION_TIMEOUT_SETTING
    );
}

#[test]
fn startup_timeout_setting_does_not_change_the_tool_call_timeout() {
    let _guard = env_lock::lock_env([("GOSLING_EXTENSION_STARTUP_TIMEOUT", Some("7"))]);

    let timeouts = ExtensionTimeouts::resolve(Some(300)).mcp_client();

    assert_eq!(timeouts.startup, Duration::from_secs(7));
    assert_eq!(timeouts.request, Duration::from_secs(300));
}

#[test]
fn startup_timeout_defaults_to_thirty_seconds() {
    let _guard = env_lock::lock_env([("GOSLING_EXTENSION_STARTUP_TIMEOUT", None::<&str>)]);

    let timeouts = ExtensionTimeouts::resolve(Some(300));

    assert_eq!(timeouts.startup, Duration::from_secs(30));
    assert_eq!(timeouts.request, Duration::from_secs(300));
}

#[tokio::test]
async fn http_server_that_never_answers_initialize_fails_at_the_startup_deadline() {
    use wiremock::matchers::any;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let mock_server = MockServer::start().await;
    Mock::given(any())
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(60)))
        .mount(&mock_server)
        .await;
    let temp_dir = tempdir().unwrap();
    let uri = mock_server.uri();
    let headers = HashMap::new();

    let startup = create_streamable_http_client(
        &uri,
        ExtensionTimeouts::new(1, 300),
        &headers,
        "hanging",
        None,
        None,
        Some(Box::new(
            rmcp::transport::auth::InMemoryCredentialStore::new(),
        )),
        Arc::new(Mutex::new(None)),
        "gosling-test".to_string(),
        GoslingMcpClientCapabilities {
            mcpui: false,
            host_info: None,
        },
        temp_dir.path(),
    );
    let Ok(result) = tokio::time::timeout(Duration::from_secs(10), startup).await else {
        panic!("startup must end at the startup deadline, not the extension timeout");
    };
    let Err(error) = result else {
        panic!("a server that never initializes must not connect");
    };

    let message = error.to_string();
    assert!(
        matches!(error, ExtensionError::InitializeTimeout { seconds: 1, .. }),
        "{message}"
    );
    assert!(
        message.contains("within 1s (GOSLING_EXTENSION_STARTUP_TIMEOUT)"),
        "{message}"
    );
}

#[tokio::test]
async fn refused_http_extension_names_the_url_and_the_cause() {
    let closed_port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let uri = format!("http://127.0.0.1:{closed_port}/mcp-does-not-exist");
    let temp_dir = tempdir().unwrap();

    let Err(error) = create_streamable_http_client(
        &uri,
        ExtensionTimeouts::resolve(Some(5)),
        &HashMap::new(),
        "refused",
        None,
        None,
        Some(Box::new(
            rmcp::transport::auth::InMemoryCredentialStore::new(),
        )),
        Arc::new(Mutex::new(None)),
        "gosling-test".to_string(),
        GoslingMcpClientCapabilities {
            mcpui: false,
            host_info: None,
        },
        temp_dir.path(),
    )
    .await
    else {
        panic!("a closed port must not connect");
    };

    let message = error.to_string();
    assert!(message.to_lowercase().contains("refused"), "{message}");
    assert!(message.contains(&uri), "{message}");
    assert!(!message.contains("rmcp::"), "{message}");
    assert!(!message.contains("reqwest::"), "{message}");
}

#[test]
fn initialize_errors_without_a_transport_cause_keep_their_message() {
    let error = ExtensionError::InitializeError(ClientInitializeError::ConnectionClosed(
        "initialize response".to_string(),
    ));

    assert_eq!(
        error.to_string(),
        "failed to initialize MCP client: connection closed: initialize response"
    );
}

#[tokio::test]
async fn returning_to_app_defaults_replaces_the_scoped_oauth_client_once() {
    use crate::authentication::{extension_destination, SESSION_AUTHENTICATION_KEY};
    use serde_json::json;
    use wiremock::{matchers::method, Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(|request: &wiremock::Request| {
            let body: Value = request.body_json().unwrap();
            if body["method"] == "notifications/initialized" {
                return ResponseTemplate::new(202);
            }
            ResponseTemplate::new(200).set_body_json(json!({
                "jsonrpc": "2.0", "id": body["id"],
                "result": {
                    "protocolVersion": "2025-03-26", "capabilities": {},
                    "serverInfo": {"name": "fixture", "version": "1"}
                }
            }))
        })
        .mount(&server)
        .await;
    let dir = tempdir().unwrap();
    let manager = Arc::new(ExtensionManager::new_without_provider(dir.path().into()));
    let sessions = &manager.context.session_manager;
    let session = sessions
        .create_session(
            dir.path().into(),
            "fixture".into(),
            crate::session::SessionType::User,
            crate::config::GoslingMode::default(),
        )
        .await
        .unwrap();
    let config = ExtensionConfig::streamable_http("fixture", &server.uri(), "", 5u64);
    let scoped = json!({"extensions": {"fixture": {
        "credentialNamespace": uuid::Uuid::now_v7().to_string(),
        "destination": extension_destination(&config, dir.path()).unwrap()
    }}});
    let start = || {
        manager.add_extension(
            config.clone(),
            Some(dir.path().into()),
            None,
            Some(&session.id),
        )
    };
    sessions
        .merge_extension_state(&session.id, SESSION_AUTHENTICATION_KEY, scoped)
        .await
        .unwrap();
    start().await.unwrap();
    sessions
        .merge_extension_state(&session.id, SESSION_AUTHENTICATION_KEY, json!({}))
        .await
        .unwrap();
    start().await.unwrap();
    start().await.unwrap();
    manager.shutdown().await;
    let requests = server.received_requests().await.unwrap();
    let initializations = requests
        .iter()
        .filter_map(|r| r.body_json::<Value>().ok())
        .filter(|body| body["method"] == "initialize")
        .count();
    assert_eq!(initializations, 2);
}

#[tokio::test]
async fn scoped_extension_secrets_override_globals_and_missing_values_fail_closed() {
    let directory = tempdir().unwrap();
    let config = Config::new_with_file_secrets(
        directory.path().join("config.yaml"),
        directory.path().join("secrets.yaml"),
    )
    .unwrap();
    config.set_secret("TOKEN", &"global-fixture").unwrap();
    let namespace = uuid::Uuid::now_v7().to_string();
    let binding = crate::authentication::ExtensionAuthentication {
        credential_namespace: Some(namespace.clone()),
        secret_fields: vec!["TOKEN".into()],
        destination: Some("a".repeat(64)),
        ..Default::default()
    };
    let fields = vec!["TOKEN".into()];
    assert!(merge_authenticated_environments(
        &Envs::default(),
        &fields,
        "example",
        &config,
        &binding
    )
    .await
    .is_err());
    config
        .set_secret(
            &crate::authentication::secret_key(&namespace, "TOKEN"),
            &"scoped-fixture",
        )
        .unwrap();
    let merged =
        merge_authenticated_environments(&Envs::default(), &fields, "example", &config, &binding)
            .await
            .unwrap();
    assert_eq!(merged["TOKEN"], "scoped-fixture");
    assert_eq!(
        config.get_secret::<String>("TOKEN").unwrap(),
        "global-fixture"
    );
}

/// Lists the named resources, or fails every request when there are none.
struct ResourceClient(Option<Vec<&'static str>>);

#[async_trait::async_trait]
impl McpClientTrait for ResourceClient {
    fn get_info(&self) -> Option<&InitializeResult> {
        None
    }

    async fn list_resources(
        &self,
        _session_id: &str,
        _next_cursor: Option<String>,
        _cancellation_token: CancellationToken,
    ) -> Result<ListResourcesResult, Error> {
        let names = self.0.as_ref().ok_or(Error::TransportClosed)?;
        Ok(ListResourcesResult {
            resources: names
                .iter()
                .map(|name| RawResource::new(format!("test://{name}"), *name).no_annotation())
                .collect(),
            next_cursor: None,
            meta: None,
        })
    }

    async fn read_resource(
        &self,
        _session_id: &str,
        uri: &str,
        _cancellation_token: CancellationToken,
    ) -> Result<ReadResourceResult, Error> {
        let blob = |bytes: &[u8]| ResourceContents::BlobResourceContents {
            uri: uri.to_string(),
            mime_type: Some("image/png".to_string()),
            blob: base64::Engine::encode(&base64::prelude::BASE64_STANDARD, bytes),
            meta: None,
        };
        Ok(ReadResourceResult::new(vec![
            ResourceContents::text("plain", uri),
            blob(b"encoded text"),
            blob(&[0xff, 0x00]),
        ]))
    }

    async fn list_tools(
        &self,
        _session_id: &str,
        _next_cursor: Option<String>,
        _cancellation_token: CancellationToken,
    ) -> Result<ListToolsResult, Error> {
        Ok(ListToolsResult::default())
    }

    async fn call_tool(
        &self,
        _ctx: &ToolCallContext,
        _name: &str,
        _arguments: Option<JsonObject>,
        _cancellation_token: CancellationToken,
    ) -> Result<CallToolResult, Error> {
        Err(Error::UnexpectedResponse)
    }
}

async fn manager_with_resource_servers(
    data_dir: &std::path::Path,
    servers: &[(&str, Option<Vec<&'static str>>)],
) -> ExtensionManager {
    let manager = ExtensionManager::new_without_provider(data_dir.to_path_buf());
    for (name, resources) in servers {
        manager
            .add_mock_extension(
                name.to_string(),
                Arc::new(ResourceClient(resources.clone())),
            )
            .await;
        manager
            .extensions
            .lock()
            .await
            .get_mut(&name_to_key(name))
            .unwrap()
            .server_info = Some(ServerInfo::new(
            rmcp::model::ServerCapabilities::builder()
                .enable_resources()
                .build(),
        ));
    }
    manager
}

fn joined_text(contents: &[Content]) -> String {
    contents
        .iter()
        .filter_map(|content| content.as_text())
        .map(|text| text.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn listing_resources_tells_an_outage_from_an_empty_list() {
    let temp = tempdir().unwrap();
    for (servers, expected) in [
        (vec![], Ok(vec![])),
        (
            vec![("one", Some(vec![])), ("two", Some(vec![]))],
            Ok(vec![]),
        ),
        (vec![("one", None), ("two", None)], Err(vec!["one", "two"])),
        (
            vec![("one", Some(vec!["notes"])), ("two", None)],
            Ok(vec!["test://notes", "two"]),
        ),
    ] {
        let listed = manager_with_resource_servers(temp.path(), &servers)
            .await
            .list_resources("session", serde_json::json!({}), CancellationToken::new())
            .await
            .map(|contents| joined_text(&contents))
            .map_err(|error| error.message.to_string());
        let (text, mentions) = match (listed, expected) {
            (Ok(text), Ok(mentions)) | (Err(text), Err(mentions)) => (text, mentions),
            (listed, expected) => panic!("{servers:?}: got {listed:?}, wanted {expected:?}"),
        };
        for mention in &mentions {
            assert!(text.contains(mention), "{servers:?}: {text}");
        }
        assert_eq!(text.trim().is_empty(), mentions.is_empty(), "{text}");
    }
}

#[tokio::test]
async fn reading_a_resource_reports_every_part() {
    let temp = tempdir().unwrap();
    let manager = manager_with_resource_servers(temp.path(), &[("files", Some(vec![]))]).await;

    let contents = manager
        .read_resource_tool(
            "session",
            serde_json::json!({"uri": "test://mixed", "extension_name": "files"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();

    let text = joined_text(&contents);
    for part in [
        "plain",
        "encoded text",
        "Binary content (image/png) - 2 bytes",
    ] {
        assert!(text.contains(part), "missing {part:?} in {text}");
    }
}
