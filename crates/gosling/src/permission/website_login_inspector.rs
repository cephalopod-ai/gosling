use crate::config::GoslingMode;
use crate::conversation::message::{Message, ToolRequest};
use crate::tool_inspection::{InspectionAction, InspectionResult, ToolInspector};
use crate::website_logins;
use anyhow::Result;
use async_trait::async_trait;

/// Requires approval for origin-bound password use, including in Auto mode.
pub struct WebsiteLoginInspector(pub std::sync::Arc<crate::session::SessionManager>);

#[async_trait]
impl ToolInspector for WebsiteLoginInspector {
    fn name(&self) -> &'static str {
        "website_login"
    }

    fn auto_downgrades_require_approval(&self) -> bool {
        false
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    async fn inspect(
        &self,
        session_id: &str,
        tool_requests: &[ToolRequest],
        _messages: &[Message],
        _gosling_mode: GoslingMode,
    ) -> Result<Vec<InspectionResult>> {
        let mut results = Vec::new();
        let mut logins = None;
        for request in tool_requests {
            let Ok(tool_call) = &request.tool_call else {
                continue;
            };
            let names = website_logins::referenced_names(tool_call.arguments.as_ref());
            if names.is_empty() {
                continue;
            }
            if logins.is_none() {
                let session = self.0.get_session(session_id, false).await?;
                logins = Some(website_logins::shared_logins(&session.extension_data)?);
            }
            let logins = logins.as_deref().unwrap_or_default();
            let described = names
                .iter()
                .map(|name| match website_logins::find_by_name(logins, name) {
                    Some(login) => {
                        format!(
                            "\"{}\" ({})",
                            login.name,
                            login.safe_origin().unwrap_or_default()
                        )
                    }
                    None => format!("\"{name}\" (not shared with this chat)"),
                })
                .collect::<Vec<_>>()
                .join(", ");
            let destination = website_logins::checked_destination(
                &tool_call.name,
                tool_call
                    .arguments
                    .as_ref()
                    .expect("placeholder has arguments"),
                logins,
            );
            let (action, reason) = match destination {
                Ok(origin) => {
                    let reason = format!(
                        "`{}` will receive the saved password for {described}. Declared destination: {origin}. Approve only if this tool will sign in to that destination.",
                        tool_call.name
                    );
                    (
                        InspectionAction::RequireApproval(Some(reason.clone())),
                        reason,
                    )
                }
                Err(error) => (
                    InspectionAction::Deny,
                    format!("Saved website password refused for {described}: {error}"),
                ),
            };
            results.push(InspectionResult {
                tool_request_id: request.id.clone(),
                action,
                reason,
                confidence: 1.0,
                inspector_name: self.name().to_string(),
                finding_id: None,
                metadata: None,
            });
        }
        Ok(results)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmcp::model::CallToolRequestParams;
    use serde_json::json;

    fn request(id: &str, arguments: serde_json::Value) -> ToolRequest {
        ToolRequest {
            id: id.to_string(),
            tool_call: Ok(CallToolRequestParams::new("browser__fill")
                .with_arguments(arguments.as_object().expect("object").clone())),
            metadata: None,
            tool_meta: None,
        }
    }

    #[tokio::test]
    async fn placeholder_calls_ask_with_the_login_named() {
        let dir = tempfile::tempdir().unwrap();
        let manager = std::sync::Arc::new(crate::session::SessionManager::new(
            dir.path().to_path_buf(),
        ));
        let session = manager
            .create_session(
                dir.path().to_path_buf(),
                "test".into(),
                crate::session::SessionType::User,
                GoslingMode::default(),
            )
            .await
            .unwrap();
        let inspector = WebsiteLoginInspector(manager);
        let requests = [
            request("plain", json!({"value": "hello"})),
            request(
                "login",
                json!({"steps": [{"value": "{{login:Nonexistent Test Login}}"}]}),
            ),
        ];

        let results = inspector
            .inspect(&session.id, &requests, &[], GoslingMode::SmartApprove)
            .await
            .unwrap();

        assert!(!inspector.auto_downgrades_require_approval());
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].tool_request_id, "login");
        assert!(matches!(&results[0].action, InspectionAction::Deny));
        assert!(results[0].reason.contains("Nonexistent Test Login"));
    }
}
