use crate::agents::extension::PlatformExtensionContext;
use crate::agents::extension_manager::get_tool_owner;
use crate::agents::interaction_policy::DispatchOrigin;
use crate::agents::mcp_client::{Error, McpClientTrait};
use crate::agents::reply_parts::is_tool_visible_to_model;
use crate::agents::tool_execution::ToolCallContext;
use anyhow::Result;
use async_trait::async_trait;
use pctx_code_mode::{
    config::ToolDisclosure,
    descriptions::{tools as tool_descriptions, workflow::get_workflow_description},
    model::{CallbackConfig, ExecuteBashInput, ExecuteInput, GetFunctionDetailsInput},
    registry::{CallbackFn, PctxRegistry},
    CodeMode,
};
use rmcp::model::{
    CallToolRequestParams, CallToolResult, Content, Implementation, InitializeResult, JsonObject,
    ListToolsResult, RawContent, Role, ServerCapabilities, Tool as McpTool, ToolAnnotations,
};
use schemars::{schema_for, JsonSchema};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::hash_map::DefaultHasher;
use std::future::Future;
use std::hash::{Hash, Hasher};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

pub static EXTENSION_NAME: &str = "code_execution";

// Registry IDs include an owner prefix even for unprefixed tools. Inspect
// and dispatch the same public name that the host advertised.
type CallbackNames = Vec<(String, String)>;

pub struct CodeExecutionClient {
    info: InitializeResult,
    context: PlatformExtensionContext,
    disclosure: ToolDisclosure,
    state: RwLock<Option<CodeModeState>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
struct ToolGraphNode {
    /// Tool name in format "server/tool" (e.g., "developer/shell")
    tool: String,
    /// Brief description of what this call does (e.g., "list files in /src")
    description: String,
    /// Indices of nodes this depends on (empty if no dependencies)
    #[serde(default)]
    depends_on: Vec<usize>,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ExecuteWithToolGraph {
    #[serde(flatten)]
    input: ExecuteInput,
    /// DAG of tool calls showing execution flow. Each node represents a tool call.
    /// Use depends_on to show data flow (e.g., node 1 uses output from node 0).
    #[serde(default)]
    tool_graph: Vec<ToolGraphNode>,
}

impl CodeExecutionClient {
    pub fn new(context: PlatformExtensionContext, disclosure: ToolDisclosure) -> Result<Self> {
        let info = InitializeResult::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(
                Implementation::new(EXTENSION_NAME.to_string(), "1.0.0".to_string())
                    .with_title("Code Mode"),
            )
            .with_instructions(get_workflow_description(disclosure));

        Ok(Self {
            info,
            context,
            disclosure,
            state: RwLock::new(None),
        })
    }

    async fn load_callback_configs(
        &self,
        session_id: &str,
    ) -> Option<(Vec<CallbackConfig>, CallbackNames)> {
        let manager = self
            .context
            .extension_manager
            .as_ref()
            .and_then(|w| w.upgrade())?;

        let tools = manager
            .get_prefixed_tools_excluding(session_id, EXTENSION_NAME)
            .await
            .ok()?;

        let mut cfgs = vec![];
        let mut names = vec![];
        for tool in tools {
            if !is_tool_visible_to_model(&tool) {
                continue;
            }

            let (name, namespace) = if let Some((prefix, tool_name)) = tool.name.split_once("__") {
                (tool_name.to_string(), Some(prefix.to_string()))
            } else if let Some(owner) = get_tool_owner(&tool) {
                (tool.name.to_string(), Some(owner))
            } else {
                (tool.name.to_string(), None)
            };

            let config = CallbackConfig {
                name,
                namespace,
                description: tool.description.as_ref().map(|d| d.to_string()),
                input_schema: Some(json!(tool.input_schema)),
                output_schema: None,
            };
            names.push((config.id(), tool.name.to_string()));
            cfgs.push(config);
        }
        Some((cfgs, names))
    }

    /// Get the cached CodeMode, rebuilding if callback configs have changed
    async fn get_code_mode(&self, session_id: &str) -> Result<(CodeMode, CallbackNames), String> {
        let (cfgs, names) = self
            .load_callback_configs(session_id)
            .await
            .ok_or("Failed to load callback configs")?;
        let current_hash = CodeModeState::hash(&cfgs);

        // Use cache if no state change
        {
            let guard = self.state.read().await;
            if let Some(state) = guard.as_ref() {
                if state.hash == current_hash {
                    return Ok((state.code_mode.clone(), names));
                }
            }
        }

        // Rebuild CodeMode & cache
        let mut guard = self.state.write().await;
        // Double-check after acquiring write lock
        if let Some(state) = guard.as_ref() {
            if state.hash == current_hash {
                return Ok((state.code_mode.clone(), names));
            }
        }

        let state = CodeModeState::new(cfgs)?;
        let code_mode = state.code_mode.clone();
        *guard = Some(state);

        Ok((code_mode, names))
    }

    /// Build a PctxRegistry with all tool callbacks registered
    fn build_callback_registry(
        &self,
        ctx: &ToolCallContext,
        names: CallbackNames,
        cancellation_token: CancellationToken,
    ) -> Result<PctxRegistry, String> {
        let registry = PctxRegistry::default();
        for (id, public_name) in names {
            let callback =
                create_tool_callback(ctx.clone(), public_name, cancellation_token.clone());
            registry
                .add_callback(&id, callback)
                .map_err(|e| format!("Failed to register callback: {e}"))?;
        }

        Ok(registry)
    }

    /// Handle the list_functions tool call
    async fn handle_list_functions(&self, session_id: &str) -> Result<Vec<Content>, String> {
        let (code_mode, _) = self.get_code_mode(session_id).await?;
        let output = code_mode.list_functions();

        Ok(vec![Content::text(output.code)])
    }

    /// Handle the get_function_details tool call
    async fn handle_get_function_details(
        &self,
        session_id: &str,
        arguments: Option<JsonObject>,
    ) -> Result<Vec<Content>, String> {
        let input: GetFunctionDetailsInput = arguments
            .map(|args| serde_json::from_value(Value::Object(args)))
            .transpose()
            .map_err(|e| format!("Failed to parse arguments: {e}"))?
            .ok_or("Missing arguments for get_function_details")?;

        let (code_mode, _) = self.get_code_mode(session_id).await?;
        let output = code_mode.get_function_details(input);

        Ok(vec![Content::text(output.code)])
    }

    /// Handle the execute bash tool call
    async fn handle_execute_bash(
        &self,
        session_id: &str,
        arguments: Option<JsonObject>,
        cancellation_token: CancellationToken,
    ) -> Result<Vec<Content>, String> {
        let input: ExecuteBashInput = arguments
            .map(|args| serde_json::from_value(Value::Object(args)))
            .transpose()
            .map_err(|e| format!("Failed to parse arguments: {e}"))?
            .ok_or("Missing arguments for execute_bash")?;
        let command = input.command;
        let (code_mode, _) = self.get_code_mode(session_id).await?;

        let dispatch_token = cancellation_token.child_token();
        let output = run_in_deno_runtime(
            execution_timeout(),
            cancellation_token,
            dispatch_token,
            move || async move {
                code_mode
                    .execute_bash(&command)
                    .await
                    .map_err(|e| format!("Bash execution error: {e}"))
            },
        )
        .await?;

        Ok(vec![Content::text(output.markdown())])
    }

    /// Handle the execute typescript tool call
    async fn handle_execute_typescript(
        &self,
        ctx: &ToolCallContext,
        arguments: Option<JsonObject>,
        cancellation_token: CancellationToken,
    ) -> Result<Vec<Content>, String> {
        let args: ExecuteWithToolGraph = arguments
            .map(|args| serde_json::from_value(Value::Object(args)))
            .transpose()
            .map_err(|e| format!("Failed to parse arguments: {e}"))?
            .ok_or("Missing arguments for execute_typescript")?;

        let session_id = &ctx.session_id;
        let (code_mode, names) = self.get_code_mode(session_id).await?;
        let dispatch_token = cancellation_token.child_token();
        let registry = self.build_callback_registry(ctx, names, dispatch_token.clone())?;
        let code = args.input.code.clone();
        let disclosure = self.disclosure;

        let output = run_in_deno_runtime(
            execution_timeout(),
            cancellation_token,
            dispatch_token,
            move || async move {
                code_mode
                    .execute_typescript(&code, disclosure, Some(registry))
                    .await
                    .map_err(|e| format!("Typescript execution error: {e}"))
            },
        )
        .await?;

        Ok(vec![Content::text(output.markdown())])
    }
}

fn execution_timeout() -> Duration {
    let secs = crate::config::Config::global()
        .get_gosling_default_extension_timeout()
        .unwrap_or(crate::config::DEFAULT_EXTENSION_TIMEOUT);
    Duration::from_secs(secs)
}

/// Deno runtime is not Send, so execution runs in a blocking task with its
/// own tokio runtime. pctx serializes all executions behind a process-wide
/// V8 mutex, so a hung script would wedge code execution for every session:
/// bound the wait with the extension timeout and honor cancellation.
///
/// `dispatch_token` is the child token shared with the callback dispatches that
/// a script makes back into Gosling tools. When execution is abandoned (timeout
/// or cancellation), the token is cancelled so an in-flight nested tool call
/// (e.g. a long `developer.shell` command) is told to stop instead of running
/// on in the background.
async fn run_in_deno_runtime<T, F, Fut>(
    timeout: Duration,
    cancellation_token: CancellationToken,
    dispatch_token: CancellationToken,
    task: F,
) -> Result<T, String>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = Result<T, String>>,
    T: Send + 'static,
{
    let _cancel_on_drop = dispatch_token.clone().drop_guard();
    let session_id = crate::session_context::current_session_id();
    let worker = crate::session::session_manager::SessionTurnLease::bind_current(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("Failed to create runtime: {e}"))?;

        rt.block_on(crate::session_context::with_session_id(
            session_id,
            async move {
                tokio::select! {
                    _ = dispatch_token.cancelled() => Err("Execution cancelled".to_string()),
                    _ = cancellation_token.cancelled() => {
                        dispatch_token.cancel();
                        Err("Execution cancelled".to_string())
                    }
                    result = tokio::time::timeout(timeout, task()) => match result {
                        Ok(output) => output,
                        Err(_) => {
                            dispatch_token.cancel();
                            Err(format!(
                                "Execution timed out after {} seconds",
                                timeout.as_secs()
                            ))
                        }
                    },
                }
            },
        ))
    });
    tokio::task::spawn_blocking(crate::config::paths::Paths::bind_current(worker))
        .await
        .map_err(|e| format!("Execution task failed: {e}"))?
}

fn create_tool_callback(
    ctx: ToolCallContext,
    full_name: String,
    cancellation_token: CancellationToken,
) -> CallbackFn {
    Arc::new(move |args: Option<Value>| {
        let ctx = ctx.clone();
        let full_name = full_name.clone();
        let cancellation_token = cancellation_token.clone();
        Box::pin(async move {
            let dispatcher = ctx
                .dispatcher
                .ok_or("Code mode requires a host tool dispatcher")?;
            let mut tool_call = CallToolRequestParams::new(full_name);
            match args {
                Some(Value::Object(args)) => tool_call = tool_call.with_arguments(args),
                Some(Value::Null) | None => {}
                Some(_) => return Err("Tool arguments must be an object".into()),
            }
            let dispatched = dispatcher
                .dispatch_inspected(
                    &ctx.session_id,
                    tool_call,
                    cancellation_token,
                    DispatchOrigin::CodeModeNested,
                )
                .await
                .map_err(|e| format!("Dispatch error: {}", e.message))?;
            let result = dispatched
                .result
                .await
                .map_err(|e| format!("Tool error: {}", e.message))?;
            callback_result_to_value(&result)
        }) as Pin<Box<dyn Future<Output = Result<Value, String>> + Send>>
    })
}

// Code Mode hands this value straight back to generated code the model authored, so only
// assistant-audience text is eligible. structured_content carries no audience annotations and
// would bypass the filter, so it is deliberately not consulted here.
fn callback_result_to_value(result: &CallToolResult) -> Result<Value, String> {
    let text = result
        .content
        .iter()
        .filter(|c| {
            c.audience().is_none_or(|audiences| {
                audiences.is_empty() || audiences.contains(&Role::Assistant)
            })
        })
        .filter_map(|c| match &c.raw {
            RawContent::Text(t) => Some(t.text.clone()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");

    if result.is_error == Some(true) {
        return Err(format!("Tool error: {text}"));
    }
    Ok(serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

#[async_trait]
impl McpClientTrait for CodeExecutionClient {
    #[allow(clippy::too_many_lines)]
    async fn list_tools(
        &self,
        _session_id: &str,
        _next_cursor: Option<String>,
        _cancellation_token: CancellationToken,
    ) -> Result<ListToolsResult, Error> {
        fn schema<T: JsonSchema>() -> JsonObject {
            serde_json::to_value(schema_for!(T))
                .map(|v| v.as_object().unwrap().clone())
                .expect("valid schema")
        }

        // Empty schema for list_functions (no parameters)
        let empty_schema: JsonObject = serde_json::from_value(json!({
            "type": "object",
            "properties": {},
            "required": []
        }))
        .expect("valid schema");

        let tools = match self.disclosure {
            ToolDisclosure::Catalog => {
                vec![
                    McpTool::new(
                        "list_functions".to_string(),
                        tool_descriptions::LIST_FUNCTIONS.to_string(),
                        empty_schema,
                    )
                    .annotate(ToolAnnotations::from_raw(
                        Some("List functions".to_string()),
                        Some(true),
                        Some(false),
                        Some(true),
                        Some(false),
                    )),
                    McpTool::new(
                        "get_function_details".to_string(),
                        tool_descriptions::GET_FUNCTION_DETAILS.to_string(),
                        schema::<GetFunctionDetailsInput>(),
                    )
                    .annotate(ToolAnnotations::from_raw(
                        Some("Get function details".to_string()),
                        Some(true),
                        Some(false),
                        Some(true),
                        Some(false),
                    )),
                    McpTool::new(
                        "execute_typescript".to_string(),
                        tool_descriptions::EXECUTE_TYPESCRIPT_CATALOG.to_string(),
                        schema::<ExecuteWithToolGraph>(),
                    )
                    .annotate(ToolAnnotations::from_raw(
                        Some("Execute TypeScript".to_string()),
                        Some(false),
                        Some(true),
                        Some(false),
                        Some(true),
                    )),
                ]
            }
            ToolDisclosure::Filesystem => {
                vec![
                    McpTool::new(
                        "execute_bash".to_string(),
                        tool_descriptions::EXECUTE_BASH.to_string(),
                        schema::<ExecuteBashInput>(),
                    )
                    .annotate(ToolAnnotations::from_raw(
                        Some("Get function details".to_string()),
                        Some(true),
                        Some(false),
                        Some(true),
                        Some(false),
                    )),
                    McpTool::new(
                        "execute_typescript".to_string(),
                        tool_descriptions::EXECUTE_TYPESCRIPT_FILESYSTEM.to_string(),
                        schema::<ExecuteWithToolGraph>(),
                    )
                    .annotate(ToolAnnotations::from_raw(
                        Some("Execute TypeScript".to_string()),
                        Some(false),
                        Some(true),
                        Some(false),
                        Some(true),
                    )),
                ]
            }
            ToolDisclosure::Sidecar => {
                vec![McpTool::new(
                    "execute_typescript".to_string(),
                    tool_descriptions::EXECUTE_TYPESCRIPT_SIDECAR.to_string(),
                    schema::<ExecuteWithToolGraph>(),
                )
                .annotate(ToolAnnotations::from_raw(
                    Some("Execute TypeScript".to_string()),
                    Some(false),
                    Some(true),
                    Some(false),
                    Some(true),
                ))]
            }
        };

        Ok(ListToolsResult {
            meta: None,
            next_cursor: None,
            tools,
        })
    }

    async fn call_tool(
        &self,
        ctx: &ToolCallContext,
        name: &str,
        arguments: Option<JsonObject>,
        cancellation_token: CancellationToken,
    ) -> Result<CallToolResult, Error> {
        let session_id = &ctx.session_id;
        let result = match name {
            "list_functions" => self.handle_list_functions(session_id).await,
            "get_function_details" => {
                self.handle_get_function_details(session_id, arguments)
                    .await
            }
            "execute_bash" => {
                self.handle_execute_bash(session_id, arguments, cancellation_token)
                    .await
            }
            "execute_typescript" => {
                self.handle_execute_typescript(ctx, arguments, cancellation_token)
                    .await
            }
            _ => Err(format!("Unknown tool: {name}")),
        };

        match result {
            Ok(content) => Ok(CallToolResult::success(content)),
            Err(error) => Ok(CallToolResult::error(vec![Content::text(format!(
                "Error: {error}"
            ))])),
        }
    }

    fn get_info(&self) -> Option<&InitializeResult> {
        Some(&self.info)
    }

    async fn get_moim(&self, session_id: &str) -> Option<String> {
        let (code_mode, _) = self.get_code_mode(session_id).await.ok()?;

        let disclosure_style_moim = match self.disclosure {
            ToolDisclosure::Catalog => {
                let function_count = code_mode.list_functions().functions.len();
                catalog_disclosure_moim(function_count)
            }
            ToolDisclosure::Filesystem => {
                let available_filepaths: Vec<_> = code_mode
                    .virtual_fs().keys().map(String::from).collect();
                format!("Use execute_bash to search and read the tool signatures and input/output types before calling execute_typescript. The available files are: {}", available_filepaths.join(", "))
            },
            ToolDisclosure::Sidecar => "Prioritize calling tools with the execute_typescript tool, especially when multiple tools can be called in one script.".into(),
        };

        Some(format!(
            indoc::indoc! {r#"
                ALWAYS batch multiple tool operations into ONE execute_typescript call.
                - WRONG: Separate execute_typescript calls for read file, then write file
                - RIGHT: One execute_typescript with an async run() function that reads AND writes AND logs/returns as little information as needed for the next step.

                {}
            "#},
            disclosure_style_moim
        ))
    }
}

fn catalog_disclosure_moim(function_count: usize) -> String {
    if function_count == 0 {
        "No execute_typescript callback functions are currently registered.".to_string()
    } else {
        format!(
            "{function_count} callback functions are available only from inside execute_typescript. Do not call callback function names directly as tools. Use list_functions and get_function_details to inspect signatures before writing one execute_typescript call."
        )
    }
}

pub fn get_tool_disclosure() -> ToolDisclosure {
    let config = crate::config::Config::global();
    let tool_disclosure_str: String = config
        .get_param("CODE_MODE_TOOL_DISCLOSURE")
        .unwrap_or_else(|_| "catalog".to_string());
    serde_json::from_value(serde_json::json!(tool_disclosure_str)).unwrap_or_default()
}

struct CodeModeState {
    code_mode: CodeMode,
    hash: u64,
}

impl CodeModeState {
    fn new(cfgs: Vec<CallbackConfig>) -> Result<Self, String> {
        let hash = Self::hash(&cfgs);

        let code_mode = CodeMode::default()
            .with_callbacks(&cfgs)
            .map_err(|e| format!("failed adding callback configs to CodeMode: {e}"))?;

        Ok(Self { code_mode, hash })
    }

    /// Compute order-independent hash of callback configs
    fn hash(cfgs: &[CallbackConfig]) -> u64 {
        let mut cfg_strings: Vec<_> = cfgs
            .iter()
            .filter_map(|c| serde_json::to_string(c).ok())
            .collect();
        cfg_strings.sort();

        let mut hasher = DefaultHasher::new();
        for s in cfg_strings {
            s.hash(&mut hasher);
        }
        hasher.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callback_rejects_mcp_failures_and_preserves_successful_json() {
        let content = vec![Content::text(r#"{"updated":false}"#)];
        assert_eq!(
            callback_result_to_value(&CallToolResult::success(content.clone())).unwrap(),
            json!({"updated":false})
        );
        let error = callback_result_to_value(&CallToolResult::error(content)).unwrap_err();
        assert!(error.contains("updated"));
    }

    #[tokio::test]
    async fn deno_callbacks_retain_scoped_runtime_paths_and_session() {
        use crate::config::paths::{Paths, RuntimePaths};
        let paths = RuntimePaths::new("config".into(), "scoped-data".into(), "state".into());
        let observed = Paths::scope(
            paths.clone(),
            crate::session_context::with_session_id(
                Some("parent".to_string()),
                run_in_deno_runtime(
                    Duration::from_secs(5),
                    CancellationToken::new(),
                    CancellationToken::new(),
                    || async {
                        Ok((
                            Paths::data_dir(),
                            crate::session_context::current_session_id(),
                        ))
                    },
                ),
            ),
        )
        .await
        .unwrap();
        assert_eq!(observed, (paths.data_dir, Some("parent".to_string())));
    }

    #[tokio::test]
    async fn run_in_deno_runtime_times_out_on_hung_execution() {
        let result: Result<(), String> = run_in_deno_runtime(
            Duration::from_millis(50),
            CancellationToken::new(),
            CancellationToken::new(),
            std::future::pending,
        )
        .await;

        assert!(result.unwrap_err().contains("timed out"));
    }

    #[tokio::test]
    async fn run_in_deno_runtime_honors_cancellation() {
        let token = CancellationToken::new();
        token.cancel();

        let result: Result<(), String> = run_in_deno_runtime(
            Duration::from_secs(60),
            token,
            CancellationToken::new(),
            std::future::pending,
        )
        .await;

        assert_eq!(result.unwrap_err(), "Execution cancelled");
    }

    #[tokio::test]
    async fn run_in_deno_runtime_cancels_dispatch_token_when_abandoned() {
        // On timeout, an in-flight nested tool call (via the dispatch token)
        // must be told to stop rather than left running in the background.
        let dispatch_token = CancellationToken::new();
        let result: Result<(), String> = run_in_deno_runtime(
            Duration::from_millis(50),
            CancellationToken::new(),
            dispatch_token.clone(),
            std::future::pending,
        )
        .await;
        assert!(result.unwrap_err().contains("timed out"));
        assert!(dispatch_token.is_cancelled());

        // On cancellation, the child dispatch token is likewise cancelled.
        let outer = CancellationToken::new();
        outer.cancel();
        let dispatch_token = outer.child_token();
        let result: Result<(), String> = run_in_deno_runtime(
            Duration::from_secs(60),
            outer,
            dispatch_token.clone(),
            std::future::pending,
        )
        .await;
        assert_eq!(result.unwrap_err(), "Execution cancelled");
        assert!(dispatch_token.is_cancelled());
    }

    /// Exercises the real Deno/V8 stack: a script whose event loop never
    /// resolves must time out instead of wedging forever, and a normal
    /// script must run right after, proving pctx's process-wide V8 mutex
    /// was released (i.e. one hung execution no longer blocks other sessions).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn real_v8_hung_script_times_out_and_frees_the_runtime() {
        let hung = CodeMode::default();
        let hung_result = run_in_deno_runtime(
            Duration::from_secs(2),
            CancellationToken::new(),
            CancellationToken::new(),
            move || async move {
                hung.execute_typescript(
                    "async function run() { await new Promise(() => {}); }",
                    ToolDisclosure::default(),
                    None,
                )
                .await
                .map_err(|e| format!("execution error: {e}"))
            },
        )
        .await;
        assert!(
            hung_result.unwrap_err().contains("timed out"),
            "hung script should time out"
        );

        let normal = CodeMode::default();
        let normal_result = run_in_deno_runtime(
            Duration::from_secs(60),
            CancellationToken::new(),
            CancellationToken::new(),
            move || async move {
                normal
                    .execute_typescript(
                        "async function run() { return 1 + 1; }",
                        ToolDisclosure::default(),
                        None,
                    )
                    .await
                    .map_err(|e| format!("execution error: {e}"))
            },
        )
        .await
        .expect("normal script should run after a prior timeout");
        assert!(
            normal_result.success,
            "normal script should succeed once the V8 mutex is released: {}",
            normal_result.stderr
        );
    }

    #[test]
    fn catalog_moim_mentions_inspection_tools_without_function_names() {
        let moim = catalog_disclosure_moim(3);

        assert!(moim.contains("3 callback functions"));
        assert!(moim.contains("list_functions"));
        assert!(moim.contains("get_function_details"));
        assert!(!moim.contains("extract_relations"));
        assert!(!moim.contains("ask_heimdall"));
    }
}
