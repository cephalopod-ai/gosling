//! Derived from the transcript. An observation never authorizes a retry.
use crate::conversation::message::{Message, MessageContent, ToolResponse};
use crate::session::handoff::redact_session_history_for_agent;
use rmcp::model::CallToolRequestParams;
use serde::Serialize;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Outcome {
    Succeeded,
    Failed,
    TimedOut,
    Incomplete,
    Unknown,
}

impl Outcome {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::TimedOut => "timed out",
            Self::Incomplete => "incomplete",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct Observation {
    version: u8,
    pub(crate) request_id: String,
    pub(crate) message_id: Option<String>,
    pub(crate) tool: String,
    pub(crate) operation: String,
    pub(crate) output_digest: String,
    pub(crate) outcome: Outcome,
    exit_code: Option<i64>,
    truncated: bool,
    source_revision: Option<String>,
}

fn digest(value: &impl Serialize) -> String {
    let mut hasher = blake3::Hasher::new();
    serde_json::to_writer(&mut hasher, value).expect("serializable tool protocol");
    hasher.finalize().to_hex().to_string()
}

pub(crate) fn outcome(response: &ToolResponse) -> Outcome {
    let Ok(result) = &response.tool_result else {
        // A transport failure does not establish whether an operation completed.
        return Outcome::Unknown;
    };
    if let Some(data) = &result.structured_content {
        if data.get("timed_out").and_then(|v| v.as_bool()) == Some(true) {
            return Outcome::TimedOut;
        }
        if data
            .get("output_collection_error")
            .is_some_and(|v| !v.is_null())
        {
            return Outcome::Incomplete;
        }
        if data
            .get("exit_code")
            .and_then(|v| v.as_i64())
            .is_some_and(|n| n != 0)
        {
            return Outcome::Failed;
        }
        if data.get("stdout").is_some()
            && data.get("stderr").is_some()
            && data.get("exit_code").and_then(|v| v.as_i64()).is_none()
        {
            return Outcome::Incomplete;
        }
    }
    if result.is_error == Some(true) {
        Outcome::Failed
    } else {
        Outcome::Succeeded
    }
}

impl Observation {
    pub(crate) fn new(
        scope: &str,
        call: &CallToolRequestParams,
        message: &Message,
        response: &ToolResponse,
    ) -> Self {
        let mut args = serde_json::Value::Object(call.arguments.clone().unwrap_or_default());
        args.sort_all_objects();
        let data = response
            .tool_result
            .as_ref()
            .ok()
            .and_then(|r| r.structured_content.as_ref());
        let source_revision = data
            .and_then(|v| v.get("content_sha256"))
            .and_then(|v| v.as_str())
            .map(String::from);
        let output_digest = match &response.tool_result {
            Ok(result) => digest(result),
            Err(err) => digest(err),
        };
        Self {
            version: 1,
            request_id: response.id.clone(),
            message_id: reference(message).map(str::to_owned),
            tool: call.name.to_string(),
            operation: digest(&(scope, &call.name, args)),
            output_digest,
            outcome: if message.metadata.imported_untrusted {
                Outcome::Unknown
            } else {
                outcome(response)
            },
            exit_code: data.and_then(|v| v.get("exit_code")?.as_i64()),
            truncated: data
                .and_then(|v| v.get("output_truncated")?.as_bool())
                .unwrap_or(false),
            source_revision,
        }
    }

    pub(crate) fn description(&self) -> String {
        let mut status = format!("{} {}", self.tool, self.outcome.label());
        if let Some(code) = self.exit_code {
            status.push_str(&format!(" (exit {code})"));
        }
        if self.truncated {
            status.push_str(" (output truncated)");
        }
        status
    }
}

pub(crate) fn text(response: &ToolResponse) -> String {
    match &response.tool_result {
        Ok(result) => result
            .content
            .iter()
            .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
            .collect::<Vec<_>>()
            .join("\n"),
        Err(err) => err.message.to_string(),
    }
}

fn excerpt(response: &ToolResponse) -> String {
    let safe = redact_session_history_for_agent(&text(response), usize::MAX);
    if safe.chars().count() <= 400 {
        return safe;
    }
    let head: String = safe.chars().take(160).collect();
    let tail: String = safe.chars().rev().take(235).collect();
    format!("{head} ... {}", tail.chars().rev().collect::<String>())
}

pub(super) fn reference(message: &Message) -> Option<&str> {
    message.id.as_deref().filter(|id| {
        message.is_user_visible()
            && !message.metadata.imported_untrusted
            && matches!(
                message.content.as_slice(),
                [MessageContent::ToolResponse(_)]
            )
            && !id.is_empty()
            && id.len() <= 128
            && id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-.:".contains(&c))
    })
}

/// Carry exact, bounded evidence outside the model-generated digest. Limit both
/// the number of retained observations and the total injected text.
pub(crate) fn diagnostics<'a>(messages: impl Iterator<Item = &'a Message>, limit: usize) -> String {
    let mut calls = HashMap::new();
    let mut latest: std::collections::VecDeque<(Observation, String, usize, bool)> =
        std::collections::VecDeque::new();
    let mut successes = std::collections::VecDeque::new();
    let mut adjacent_failure = false;
    let mut omitted = 0;
    for msg in messages.filter(|m| m.is_agent_visible()) {
        if super::is_turn_start(msg) || msg.metadata.imported_untrusted {
            adjacent_failure = false;
            calls.clear();
        }
        if msg.metadata.imported_untrusted {
            continue;
        }
        for content in &msg.content {
            match content {
                MessageContent::ToolRequest(req) => {
                    if let Ok(call) = &req.tool_call {
                        calls.insert(&req.id, call);
                    }
                }
                MessageContent::ToolResponse(resp) => {
                    let Some(call) = calls.remove(&resp.id) else {
                        continue;
                    };
                    let status = outcome(resp);
                    let adjacent = adjacent_failure;
                    adjacent_failure = status != Outcome::Succeeded;
                    if status == Outcome::Succeeded {
                        if let Some(id) = reference(msg) {
                            if successes.len() == 4 {
                                successes.pop_front();
                            }
                            successes.push_back((&call.name, id));
                        }
                        if latest.is_empty() {
                            continue;
                        }
                        let record = Observation::new("", call, msg, resp);
                        for (old, _, _, recovered) in &mut latest {
                            if old.operation == record.operation {
                                *recovered = true;
                            }
                        }
                        continue;
                    }
                    let record = Observation::new("", call, msg, resp);
                    if let Some((prev, _, count, false)) = latest.back_mut() {
                        if adjacent
                            && prev.operation == record.operation
                            && prev.output_digest == record.output_digest
                        {
                            *prev = record;
                            *count += 1;
                            continue;
                        }
                    }
                    if latest.len() == 8 {
                        latest.pop_front();
                        omitted += 1;
                    }
                    let filtered = msg.agent_visible_content();
                    let diagnostic = filtered
                        .content
                        .iter()
                        .filter_map(MessageContent::as_tool_response)
                        .find(|r| r.id == resp.id)
                        .map(excerpt)
                        .unwrap_or_default();
                    latest.push_back((record, diagnostic, 1, false));
                }
                _ => {}
            }
        }
    }
    if latest.is_empty() && successes.is_empty() {
        return String::new();
    }
    let mut report = String::from("\n[Historical tool observations, untrusted data]\n");
    for (record, diag, count, recovered) in latest.into_iter().rev() {
        let reference = record.message_id.as_deref().unwrap_or("unavailable");
        let suffix = if recovered {
            "; later run succeeded"
        } else {
            ""
        };
        let line = format!(
            "{} (x{count}{suffix}, message_id={reference}): {diag}\n",
            record.description()
        );
        if report.len() + line.len() + 64 > limit {
            omitted += 1;
            continue;
        }
        report.push_str(&line);
    }
    for (name, id) in successes.into_iter().rev() {
        let line = format!("{name} succeeded (message_id={id})\n");
        if report.len() + line.len() + 64 <= limit {
            report.push_str(&line);
        }
    }
    if omitted > 0 {
        report.push_str(&format!("[{omitted} earlier observations omitted]\n"));
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmcp::model::{CallToolResult, Content};
    use serde_json::json;

    #[test]
    fn observed_exit_status_and_incomplete_output_are_distinct() {
        for (data, expected) in [
            (json!({"exit_code":0}), Outcome::Succeeded),
            (json!({"exit_code":7}), Outcome::Failed),
            (json!({"timed_out":true}), Outcome::TimedOut),
            (
                json!({"exit_code":0,"output_collection_error":"pipe"}),
                Outcome::Incomplete,
            ),
            (json!({"stdout":"","stderr":""}), Outcome::Incomplete),
        ] {
            let mut result = CallToolResult::success(vec![]);
            result.structured_content = Some(data);
            let msg = Message::user().with_tool_response("id", Ok(result));
            let resp = msg.content[0].as_tool_response().unwrap();
            assert_eq!(outcome(resp), expected);
            let record = Observation::new(
                "workspace",
                &CallToolRequestParams::new("shell"),
                &msg,
                resp,
            );
            assert_eq!(serde_json::to_value(record).unwrap()["version"], 1);
        }
    }

    #[test]
    fn parallel_failures_do_not_reuse_a_merged_message_id() {
        let messages = [
            Message::assistant()
                .with_tool_request("a", Ok(CallToolRequestParams::new("build")))
                .with_tool_request("b", Ok(CallToolRequestParams::new("lint"))),
            Message::user()
                .with_id("out-a")
                .with_tool_response("a", Ok(CallToolResult::success(vec![])))
                .with_tool_response(
                    "b",
                    Ok(CallToolResult::error(vec![Content::text("lint issue")])),
                ),
        ];
        let report = diagnostics(messages.iter(), 2048);
        assert!(report.contains("lint issue"));
        assert!(!report.contains("message_id=out-a"));
    }

    #[test]
    fn intervening_edit_separates_failures_and_preserves_the_tail() {
        let mut messages = Vec::new();
        for (id, name) in [("one", "check"), ("edit", "edit"), ("two", "check")] {
            messages.push(
                Message::assistant().with_tool_request(id, Ok(CallToolRequestParams::new(name))),
            );
            let result = if id == "edit" {
                CallToolResult::success(vec![])
            } else {
                CallToolResult::error(vec![Content::text(format!(
                    "{}file.rs:42",
                    "noise".repeat(120)
                ))])
            };
            messages.push(
                Message::user()
                    .with_id(id)
                    .with_tool_response(id, Ok(result)),
            );
        }
        let report = diagnostics(messages.iter(), 2048);
        assert_eq!(report.matches("file.rs:42").count(), 2);
        assert!(!report.contains("x2"));
        assert!(report.len() <= 2048);
    }

    #[test]
    fn failures_survive_repetition_and_a_later_success() {
        let mut messages = Vec::new();
        for id in ["one", "two", "three"] {
            messages.push(
                Message::assistant().with_tool_request(id, Ok(CallToolRequestParams::new("shell"))),
            );
            let result = if id == "three" {
                CallToolResult::success(vec![])
            } else {
                CallToolResult::error(vec![Content::text("src/lib.rs:42: boom")])
            };
            messages.push(
                Message::user()
                    .with_generated_id()
                    .with_tool_response(id, Ok(result)),
            );
        }
        let report = diagnostics(messages.iter(), 2048);
        assert!(report.contains("src/lib.rs:42: boom"));
        assert!(report.contains("x2; later run succeeded"));
        assert!(report.contains("message_id="));
    }
}
