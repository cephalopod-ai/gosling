mod analyze;
pub(crate) use analyze::AnalysisEvidence;
pub mod document;
pub mod edit;
pub mod image;
mod process_tree;
pub mod shell;
pub mod tree;

use crate::agents::extension::PlatformExtensionContext;
use crate::agents::mcp_client::{Error, McpClientTrait};
use crate::agents::ToolCallContext;
use anyhow::Result;
use async_trait::async_trait;
use document::{DocumentTool, DocumentWriteParams};
use edit::{EditTools, FileEditParams, FileWriteParams};
use image::{ImageReadParams, ImageTool};
use indoc::indoc;
use rmcp::model::{
    CallToolResult, Content, Implementation, InitializeResult, JsonObject, ListToolsResult,
    ServerCapabilities, Tool, ToolAnnotations,
};
use schemars::{schema_for, JsonSchema};
use serde_json::Value;
use shell::{shell_display_name, ShellOutput, ShellParams, ShellTool};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use tree::{TreeParams, TreeTool};

pub static EXTENSION_NAME: &str = "developer";

pub struct DeveloperClient {
    session_manager: Arc<crate::session::SessionManager>,
    info: InitializeResult,
    shell_tool: Arc<ShellTool>,
    edit_tools: Arc<EditTools>,
    tree_tool: Arc<TreeTool>,
    image_tool: Arc<ImageTool>,
    document_tool: Arc<DocumentTool>,
}

fn developer_instructions() -> &'static str {
    if cfg!(windows) {
        indoc! {"
            Use the developer extension to build software and operate a terminal.

            Make sure to use the tools *efficiently* - reading all the content you need in as few
            iterations as possible and then making the requested edits or running commands. You are
            responsible for managing your context window, and to minimize unnecessary turns which
            cost the user money.

            For editing software, prefer the flow of using tree to understand the codebase structure
            and file sizes. Use analyze for candidate definitions, callers and tests. For text search,
            prefer findstr or Select-String (via shell).
            Then use type or Get-Content to gather the context you need, always reading before
            editing. Use write and edit to efficiently make changes. Test and verify as appropriate.

            Deliverables the user asked for as Word, Excel or PowerPoint files go through
            write_document, which converts markdown into .docx, .xlsx or .pptx.
        "}
    } else {
        indoc! {"
            Use the developer extension to build software and operate a terminal.

            Make sure to use the tools *efficiently* - reading all the content you need in as few
            iterations as possible and then making the requested edits or running commands. You are
            responsible for managing your context window, and to minimize unnecessary turns which
            cost the user money.

            For editing software, prefer the flow of using tree to understand the codebase structure
            and file sizes. Use analyze for candidate definitions, callers and tests. For text search,
            prefer rg. Read the relevant source with cat or sed before editing.
            Use write and edit to efficiently make changes. Test and verify as appropriate.

            When running Python scripts or commands, always use `python3` instead of `python`.

            Deliverables the user asked for as Word, Excel or PowerPoint files go through
            write_document, which converts markdown into .docx, .xlsx or .pptx.
        "}
    }
}

impl DeveloperClient {
    pub fn new(context: PlatformExtensionContext) -> Result<Self> {
        let info = InitializeResult::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(EXTENSION_NAME, "1.0.0").with_title("Developer"))
            .with_instructions(developer_instructions());

        Ok(Self {
            info,
            session_manager: context.session_manager,
            shell_tool: Arc::new(ShellTool::new(context.use_login_shell_path)?),
            edit_tools: Arc::new(EditTools::new()),
            tree_tool: Arc::new(TreeTool::new()),
            image_tool: Arc::new(ImageTool::new()),
            document_tool: Arc::new(DocumentTool::new()),
        })
    }

    fn schema<T: JsonSchema>() -> JsonObject {
        serde_json::to_value(schema_for!(T))
            .expect("schema serialization should succeed")
            .as_object()
            .expect("schema should serialize to an object")
            .clone()
    }

    pub fn parse_args<T: serde::de::DeserializeOwned>(
        arguments: Option<JsonObject>,
    ) -> Result<T, String> {
        let value = arguments
            .map(Value::Object)
            .ok_or_else(|| "Missing arguments".to_string())?;
        serde_json::from_value(value).map_err(|e| format!("Failed to parse arguments: {e}"))
    }

    pub(crate) fn get_tools() -> Vec<Tool> {
        vec![
            Tool::new(
                "write".to_string(),
                "Create a new file or overwrite an existing file. Creates parent directories if needed.".to_string(),
                Self::schema::<FileWriteParams>(),
            )
            .annotate(ToolAnnotations::from_raw(
                Some("Write".to_string()),
                Some(false),
                Some(true),
                Some(false),
                Some(false),
            )),
            Tool::new(
                "edit".to_string(),
                "Edit a file by finding and replacing text. The before text must match exactly and uniquely. Use empty after text to delete.".to_string(),
                Self::schema::<FileEditParams>(),
            )
            .annotate(ToolAnnotations::from_raw(
                Some("Edit".to_string()),
                Some(false),
                Some(true),
                Some(false),
                Some(false),
            )),
            Tool::new(
                "shell".to_string(),
                format!(
                    "Execute a shell command in the current dir. Commands run under `{shell}` \
                     (set GOSLING_SHELL to override) - write command strings in that shell's \
                     syntax. Returns an object with stdout and stderr as separate fields. The \
                     output of each stream is limited to up to 2000 lines, and longer outputs \
                     will be saved to a temporary file.",
                    shell = shell_display_name(),
                ),
                Self::schema::<ShellParams>(),
            )
            .with_output_schema::<ShellOutput>()
            .annotate(ToolAnnotations::from_raw(
                Some("Shell".to_string()),
                Some(false),
                Some(true),
                Some(false),
                Some(true),
            )),
            Tool::new(
                "tree".to_string(),
                "List a directory tree with line counts. Traversal respects .gitignore rules.".to_string(),
                Self::schema::<TreeParams>(),
            )
            .annotate(ToolAnnotations::from_raw(
                Some("Tree".to_string()),
                Some(true),
                Some(false),
                Some(true),
                Some(false),
            )),
            Tool::new(
                "analyze".to_string(),
                "Locate symbols, references, candidate callers, imports, tests, configuration and issue locations. Returns bounded, untrusted file ranges and hashes. Use a narrow relative path for large trees.".to_string(),
                Self::schema::<analyze::Params>(),
            )
            .annotate(ToolAnnotations::from_raw(
                Some("Analyze code".to_string()),
                Some(true),
                Some(false),
                Some(true),
                Some(false),
            )),
            Tool::new(
                "read_image".to_string(),
                "Read an image from a local file path or http(s) URL and return it as image content for the model to inspect. Supports png, jpeg, gif, and webp.".to_string(),
                Self::schema::<ImageReadParams>(),
            )
            .annotate(ToolAnnotations::from_raw(
                Some("Read Image".to_string()),
                Some(true),
                Some(false),
                Some(true),
                Some(false),
            )),
            Tool::new(
                "write_document".to_string(),
                "Create an Office document from markdown. The path extension picks the format: \
                 .docx, .xlsx (headings become sheets, pipe tables become cells), or .pptx. \
                 Use write for text formats.".to_string(),
                Self::schema::<DocumentWriteParams>(),
            )
            .annotate(ToolAnnotations::from_raw(
                Some("Write Document".to_string()),
                Some(false),
                Some(true),
                Some(false),
                Some(false),
            )),
        ]
    }
}

#[async_trait]
impl McpClientTrait for DeveloperClient {
    async fn list_tools(
        &self,
        _session_id: &str,
        _next_cursor: Option<String>,
        _cancellation_token: CancellationToken,
    ) -> Result<ListToolsResult, Error> {
        Ok(ListToolsResult {
            tools: Self::get_tools(),
            next_cursor: None,
            meta: None,
        })
    }

    async fn call_tool(
        &self,
        ctx: &ToolCallContext,
        name: &str,
        arguments: Option<JsonObject>,
        cancel_token: CancellationToken,
    ) -> Result<CallToolResult, Error> {
        let working_dir = ctx.working_dir.as_deref();
        match name {
            "shell" => match Self::parse_args::<ShellParams>(arguments) {
                Ok(params) => Ok(self
                    .shell_tool
                    .shell_with_cwd_and_cancel(params, working_dir, cancel_token)
                    .await),
                Err(error) => Ok(ShellTool::error_result(&format!("Error: {error}"), None)),
            },
            "write" => match Self::parse_args::<FileWriteParams>(arguments) {
                Ok(params) => Ok(self.edit_tools.file_write_with_cwd(params, working_dir)),
                Err(error) => Ok(CallToolResult::error(vec![Content::text(format!(
                    "Error: {error}"
                ))
                .with_priority(0.0)])),
            },
            "edit" => match Self::parse_args::<FileEditParams>(arguments) {
                Ok(params) => Ok(self.edit_tools.file_edit_with_cwd(params, working_dir)),
                Err(error) => Ok(CallToolResult::error(vec![Content::text(format!(
                    "Error: {error}"
                ))
                .with_priority(0.0)])),
            },
            "analyze" => {
                let result: Result<CallToolResult> = async {
                    let session = self
                        .session_manager
                        .get_session(&ctx.session_id, false)
                        .await
                        .map_err(|_| anyhow::anyhow!("Workspace session unavailable"))?;
                    tokio::task::spawn_blocking(crate::config::paths::Paths::bind_current(
                        move || {
                            let scope =
                            crate::workspace::planning_access::WorkspaceReadScope::from_session(
                                &session,
                            )?;
                            analyze::response(&scope, arguments, &cancel_token)
                        },
                    ))
                    .await?
                }
                .await;
                Ok(result.unwrap_or_else(|error| {
                    CallToolResult::error(vec![Content::text(error.to_string())])
                }))
            }
            "tree" => match Self::parse_args::<TreeParams>(arguments) {
                Ok(params) => {
                    let tool = self.tree_tool.clone();
                    let working_dir = ctx.working_dir.clone();
                    let worker_cancel = cancel_token.child_token();
                    let _cancel_on_drop = worker_cancel.clone().drop_guard();
                    tokio::select! {
                        biased;
                        _ = cancel_token.cancelled() => Ok(tree::cancelled()),
                        result = tokio::task::spawn_blocking(move || {
                            tool.tree_with_cancellation(params, working_dir.as_deref(), &worker_cancel)
                        }) => Ok(result.unwrap_or_else(|e| CallToolResult::error(vec![Content::text(format!(
                            "Tree worker failed: {e}"
                        ))]))),
                    }
                }
                Err(error) => Ok(CallToolResult::error(vec![Content::text(format!(
                    "Error: {error}"
                ))
                .with_priority(0.0)])),
            },
            "read_image" => match Self::parse_args::<ImageReadParams>(arguments) {
                Ok(params) => Ok(self
                    .image_tool
                    .image_read_with_cwd(params, working_dir)
                    .await),
                Err(error) => Ok(CallToolResult::error(vec![Content::text(format!(
                    "Error: {error}"
                ))
                .with_priority(0.0)])),
            },
            "write_document" => match Self::parse_args::<DocumentWriteParams>(arguments) {
                Ok(params) => Ok(self
                    .document_tool
                    .write_document_with_cwd(params, working_dir)),
                Err(error) => Ok(CallToolResult::error(vec![Content::text(format!(
                    "Error: {error}"
                ))
                .with_priority(0.0)])),
            },
            _ => Ok(CallToolResult::error(vec![Content::text(format!(
                "Error: Unknown tool: {name}"
            ))
            .with_priority(0.0)])),
        }
    }

    fn get_info(&self) -> Option<&InitializeResult> {
        Some(&self.info)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::SessionManager;
    use rmcp::model::RawContent;
    use rmcp::object;
    use std::fs;

    #[test]
    fn developer_tools_are_flat() {
        let names: Vec<String> = DeveloperClient::get_tools()
            .into_iter()
            .map(|t| t.name.to_string())
            .collect();

        assert_eq!(
            names,
            vec![
                "write",
                "edit",
                "shell",
                "tree",
                "analyze",
                "read_image",
                "write_document"
            ]
        );
    }

    fn test_context(data_dir: std::path::PathBuf) -> PlatformExtensionContext {
        PlatformExtensionContext {
            extension_manager: None,
            session_manager: Arc::new(SessionManager::new(data_dir)),
            session: None,
            use_login_shell_path: false,
            code_execution_runtime: crate::config::CodeExecutionRuntime::Enabled,
        }
    }

    fn first_text(result: &CallToolResult) -> &str {
        match &result.content[0].raw {
            RawContent::Text(text) => &text.text,
            _ => panic!("expected text content"),
        }
    }

    #[tokio::test]
    async fn analyze_exploration_token_cost() {
        let dir = tempfile::tempdir().unwrap();
        let source = format!("{}fn goal() {{}}\n", "fn unrelated() {}\n".repeat(500));
        fs::write(dir.path().join("lib.rs"), &source).unwrap();
        let session = crate::session::Session {
            working_dir: dir.path().into(),
            ..Default::default()
        };
        let scope =
            crate::workspace::planning_access::WorkspaceReadScope::from_session(&session).unwrap();
        let report = analyze::analyze(
            &scope,
            serde_json::from_value(serde_json::json!({
                "operation": "locate_symbol", "query": "goal"
            }))
            .unwrap(),
            &CancellationToken::new(),
        )
        .unwrap();
        let report = serde_json::to_value(report).unwrap();
        assert_eq!(report["anchors"][0]["line"], 501);
        let counter = crate::token_counter::create_token_counter().await.unwrap();
        let tools = DeveloperClient::get_tools();
        let full = counter.count_tokens_for_tools(&tools);
        let analysis = tools.iter().find(|tool| tool.name == "analyze").unwrap();
        let single = counter.count_tokens_for_tools(std::slice::from_ref(analysis));
        let raw = counter.count_tokens(&source);
        let selected = counter.count_tokens(&report.to_string());
        println!("developer_schema={full} analyze_schema={single} raw={raw} selected={selected}");
        assert!(single < full);
        assert!(selected + single < raw);
    }

    #[tokio::test]
    async fn limited_analysis_remains_incomplete_after_persistence() {
        use crate::context_mgmt::observation::{Observation, Outcome};
        use crate::conversation::message::Message;
        use rmcp::model::CallToolRequestParams;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("src");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("a.rs"), "fn first() { work(); }").unwrap();
        fs::write(root.join("b.rs"), "fn second() { work(); }").unwrap();
        let context = test_context(dir.path().join("data"));
        let session = context
            .session_manager
            .create_session(
                root.clone(),
                "limited analysis".into(),
                crate::session::SessionType::User,
                crate::config::GoslingMode::default(),
            )
            .await
            .unwrap();
        let ctx = ToolCallContext::new(session.id, None, None);
        let client = DeveloperClient::new(context).unwrap();
        let call = CallToolRequestParams::new("analyze")
            .with_arguments(object!({"operation":"trace_callers","query":"work","max_results":1}));
        let output = client
            .call_tool(
                &ctx,
                "analyze",
                call.arguments.clone(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(output.is_error, Some(false));
        assert_eq!(
            output.structured_content.as_ref().unwrap()["invocation_succeeded"],
            true
        );
        let report: Value = serde_json::from_str(first_text(&output)).unwrap();
        assert_eq!(report["partial"], true);
        assert_eq!(report["anchors"][0]["path"], "a.rs");
        let message = Message::user().with_tool_response("attempt", Ok(output));
        let persisted: Message =
            serde_json::from_slice(&serde_json::to_vec(&message).unwrap()).unwrap();
        let response = persisted.content[0].as_tool_response().unwrap();
        let record = Observation::new(&root.to_string_lossy(), &call, &persisted, response);
        assert_eq!(record.outcome, Outcome::Incomplete);
        let description = record.description();
        assert!(description.contains("results"));
        assert!(description.contains("a.rs"));
        assert!(description.contains(report["anchors"][0]["content_sha256"].as_str().unwrap()));
    }

    #[tokio::test]
    async fn analyze_uses_saved_roots_and_checks_revision() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("src");
        fs::create_dir(&root).unwrap();
        fs::write(
            root.join("lib.rs"),
            "fn work() {}\n// work()\nfn caller() { work(); }\n",
        )
        .unwrap();
        fs::write(root.join(".env"), "work=secret").unwrap();
        fs::write(root.join(".gitignore"), "ignored.rs\n").unwrap();
        fs::write(root.join("ignored.rs"), "fn work() {}").unwrap();
        let context = test_context(dir.path().join("data"));
        let session = context
            .session_manager
            .create_session(
                root.clone(),
                "analysis".into(),
                crate::session::SessionType::User,
                crate::config::GoslingMode::default(),
            )
            .await
            .unwrap();
        let ctx = ToolCallContext::new(session.id, Some(dir.path().into()), None);
        let client = DeveloperClient::new(context).unwrap();
        let query = |args| client.call_tool(&ctx, "analyze", Some(args), CancellationToken::new());
        let output = query(object!({"operation":"trace_callers","query":"work"}))
            .await
            .unwrap();
        let report: Value = serde_json::from_str(first_text(&output)).unwrap();
        let anchors = report["anchors"].as_array().unwrap();
        assert_eq!(anchors.len(), 1);
        assert_eq!(anchors[0]["line"], 3);
        assert_eq!(anchors[0]["enclosing_symbol"], "caller");
        let hash = &anchors[0]["content_sha256"];
        fs::write(root.join("lib.rs"), "fn renamed() {}").unwrap();
        let stale = query(object!({
            "operation":"locate_symbol", "query":"work", "path":"lib.rs",
            "expected_content_sha256":hash
        }))
        .await
        .unwrap();
        assert_eq!(stale.is_error, Some(true));
        let outside = query(object!({"operation":"locate_symbol","query":"work","path":"../"}))
            .await
            .unwrap();
        assert_eq!(outside.is_error, Some(true));
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        let result = client
            .call_tool(
                &ctx,
                "analyze",
                Some(object!({"operation":"locate_symbol","query":"work"})),
                cancelled,
            )
            .await
            .unwrap();
        assert_eq!(result.is_error, Some(true));
    }

    #[tokio::test]
    async fn developer_client_uses_working_dir_for_file_tools() {
        let temp = tempfile::tempdir().unwrap();
        let client = DeveloperClient::new(test_context(temp.path().join("sessions"))).unwrap();
        let cwd = temp.path().join("workspace");
        fs::create_dir_all(&cwd).unwrap();

        let ctx = ToolCallContext::new("session".to_owned(), Some(cwd.clone()), None);
        let write = client
            .call_tool(
                &ctx,
                "write",
                Some(object!({
                    "path": "notes.txt",
                    "content": "first line"
                })),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(write.is_error, Some(false));
        assert_eq!(
            fs::read_to_string(cwd.join("notes.txt")).unwrap(),
            "first line"
        );

        let edit = client
            .call_tool(
                &ctx,
                "edit",
                Some(object!({
                    "path": "notes.txt",
                    "before": "first",
                    "after": "updated"
                })),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(edit.is_error, Some(false));
        assert_eq!(
            fs::read_to_string(cwd.join("notes.txt")).unwrap(),
            "updated line"
        );
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn developer_client_uses_working_dir_for_shell_tool() {
        let temp = tempfile::tempdir().unwrap();
        let client = DeveloperClient::new(test_context(temp.path().join("sessions"))).unwrap();
        let cwd = temp.path().join("workspace");
        fs::create_dir_all(&cwd).unwrap();

        let ctx = ToolCallContext::new("session".to_owned(), Some(cwd.clone()), None);
        let result = client
            .call_tool(
                &ctx,
                "shell",
                Some(object!({
                    "command": "pwd"
                })),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(result.is_error, Some(false));
        let observed = std::fs::canonicalize(first_text(&result)).unwrap();
        let expected = std::fs::canonicalize(&cwd).unwrap();
        assert_eq!(observed, expected);
    }
}
