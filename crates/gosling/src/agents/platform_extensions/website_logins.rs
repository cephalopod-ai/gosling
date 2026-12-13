use crate::agents::extension::PlatformExtensionContext;
use crate::agents::mcp_client::{Error, McpClientTrait};
use crate::agents::tool_execution::ToolCallContext;
use crate::website_logins;
use anyhow::Result;
use async_trait::async_trait;
use indoc::indoc;
use rmcp::model::{
    CallToolResult, Content, Implementation, InitializeResult, JsonObject, ListToolsResult,
    ServerCapabilities, Tool, ToolAnnotations,
};
use serde_json::json;
use tokio_util::sync::CancellationToken;

pub static EXTENSION_NAME: &str = "website_logins";
const LIST_TOOL_NAME: &str = "list";

pub struct WebsiteLoginsClient {
    info: InitializeResult,
    sessions: std::sync::Arc<crate::session::SessionManager>,
}

impl WebsiteLoginsClient {
    pub fn new(context: PlatformExtensionContext) -> Result<Self> {
        let info = InitializeResult::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(
                Implementation::new(EXTENSION_NAME.to_string(), "1.0.0".to_string())
                    .with_title("Website Logins"),
            )
            .with_instructions(
                indoc! {r#"
                The user can share a website login with this chat from
                Gosling's credentials. List them to find the account for a site you need to
                sign in to.

                You never see a saved password. Wherever the password belongs in a tool call
                (for example the value typed into a browser password field), write the
                login's placeholder exactly, such as {{login:Work GitHub}}. Gosling inserts
                the password only after explicit approval for a call declaring the matching URL and
                removes it from the tool's output. Use a placeholder only on the website it belongs to, never
                ask the user for a saved password, and never try to reveal one.
            "#}
                .to_string(),
            );
        Ok(Self {
            info,
            sessions: context.session_manager,
        })
    }

    async fn list_logins(&self, session_id: &str) -> Result<Vec<Content>, String> {
        let session = self
            .sessions
            .get_session(session_id, false)
            .await
            .map_err(|error| error.to_string())?;
        let logins = website_logins::shared_logins(&session.extension_data)
            .map_err(|error| error.to_string())?;
        if logins.is_empty() {
            return Ok(vec![Content::text(
                "No eligible login shared. Save one in Settings > Connections and share it in chat authentication.",
            )]);
        }
        let with_password =
            website_logins::ids_with_password().map_err(|error| error.to_string())?;
        let entries = logins
            .iter()
            .map(|login| {
                json!({
                    "name": login.name,
                    "origin": login.safe_origin().ok(),
                    "password_placeholder": login.placeholder(),
                    "password_saved": with_password.contains(&login.id),
                })
            })
            .collect::<Vec<_>>();
        let text = serde_json::to_string_pretty(&entries).map_err(|error| error.to_string())?;
        Ok(vec![Content::text(text)])
    }

    fn get_tools() -> Vec<Tool> {
        vec![Tool::new(
            LIST_TOOL_NAME.to_string(),
            indoc! {r#"
                List the names, origins and password placeholders shared with this chat.
            "#}
            .to_string(),
            json!({"type": "object", "properties": {}})
                .as_object()
                .expect("schema is an object")
                .clone(),
        )
        .annotate(ToolAnnotations::from_raw(
            Some("List website logins".to_string()),
            Some(true),
            Some(false),
            Some(true),
            Some(false),
        ))]
    }
}

#[async_trait]
impl McpClientTrait for WebsiteLoginsClient {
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
        _arguments: Option<JsonObject>,
        _cancellation_token: CancellationToken,
    ) -> Result<CallToolResult, Error> {
        let content = match name {
            LIST_TOOL_NAME => self.list_logins(&ctx.session_id).await,
            _ => Err(format!("Unknown tool: {name}")),
        };
        match content {
            Ok(content) => Ok(CallToolResult::success(content)),
            Err(error) => Ok(CallToolResult::error(vec![Content::text(format!(
                "Error: {error}"
            ))])),
        }
    }

    fn get_info(&self) -> Option<&InitializeResult> {
        Some(&self.info)
    }
}
