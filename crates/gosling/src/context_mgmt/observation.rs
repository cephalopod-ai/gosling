//! Derived from the transcript. An observation never authorizes a retry.
use crate::agents::platform_extensions::developer::AnalysisEvidence;
use crate::conversation::message::{Message, MessageContent, ToolResponse};
use crate::session::handoff::redact_session_history_for_agent;
use crate::workspace::planning_access::WorkspaceReadScope;
use rmcp::model::{CallToolRequestParams, JsonObject, Role};
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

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
    updated_file: Option<String>,
    analysis: Option<AnalysisEvidence>,
    scope_changed: bool,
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
        if result.is_error != Some(true)
            && (data.get("partial").and_then(|v| v.as_bool()) == Some(true)
                || data.get("output_truncated").and_then(|v| v.as_bool()) == Some(true)
                || data
                    .get("limits")
                    .and_then(|v| v.as_array())
                    .is_some_and(|v| !v.is_empty()))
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

pub(crate) fn is_analysis_tool(name: &str) -> bool {
    matches!(name, "analyze" | "developer__analyze")
}

fn assess(
    name: &str,
    args: Option<&JsonObject>,
    response: &ToolResponse,
) -> (Outcome, Option<AnalysisEvidence>) {
    let status = outcome(response);
    if !is_analysis_tool(name) {
        return (status, None);
    }
    let evidence = response
        .tool_result
        .as_ref()
        .ok()
        .and_then(|result| AnalysisEvidence::for_result(args, result));
    // A legacy success wrapper says the tool ran, not how much it covered.
    let status = match (status, &evidence) {
        (Outcome::Succeeded, None) => Outcome::Unknown,
        (Outcome::Succeeded, Some(coverage)) if !coverage.complete() => Outcome::Incomplete,
        _ => status,
    };
    (status, evidence)
}

fn assess_call(
    call: &CallToolRequestParams,
    response: &ToolResponse,
) -> (Outcome, Option<AnalysisEvidence>) {
    let empty = JsonObject::new();
    assess(
        &call.name,
        Some(call.arguments.as_ref().unwrap_or(&empty)),
        response,
    )
}

pub(crate) fn classify(call: &CallToolRequestParams, response: &ToolResponse) -> Outcome {
    assess_call(call, response).0
}

fn describe(
    tool: &str,
    outcome: Outcome,
    exit_code: Option<i64>,
    truncated: bool,
    analysis: Option<&AnalysisEvidence>,
) -> String {
    let mut status = format!("{tool} {}", outcome.label());
    if let Some(code) = exit_code {
        status.push_str(&format!(" (exit {code})"));
    }
    if truncated {
        status.push_str(" (output truncated)");
    }
    if let Some(coverage) = analysis {
        if !coverage.limits.is_empty() {
            status.push_str(&format!(" (limits: {})", coverage.limits.join(", ")));
        }
        status.push_str(&format!(
            " (original root={} only, historical, current applicability and freshness unverified)",
            coverage.root_id
        ));
        for source in coverage.sources.iter().take(3) {
            let path = redact_session_history_for_agent(&source.path, 96);
            status.push_str(&format!(" {path:?}@{}", source.content_sha256));
        }
        if coverage.sources.len() > 3 {
            status.push_str(&format!(
                " (+{} files in report)",
                coverage.sources.len() - 3
            ));
        }
        if let Some(source) = &coverage.stale_source {
            let path = redact_session_history_for_agent(&source.path, 96);
            status.push_str(&format!(" (stale {path:?}@{})", source.content_sha256));
        }
    }
    status
}

pub(crate) fn receipt_description(tool_name: &str, response: &ToolResponse) -> String {
    let (status, coverage) = assess(tool_name, None, response);
    let data = response
        .tool_result
        .as_ref()
        .ok()
        .and_then(|r| r.structured_content.as_ref());
    describe(
        tool_name,
        status,
        data.and_then(|v| v.get("exit_code")?.as_i64()),
        data.and_then(|v| v.get("output_truncated")?.as_bool())
            .unwrap_or(false),
        coverage.as_ref(),
    )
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
        let (outcome, analysis) =
            if message.metadata.imported_untrusted || message.metadata.incomplete {
                (Outcome::Unknown, None)
            } else {
                assess_call(call, response)
            };
        let updated_file = data.and_then(|data| {
            let requested = call.arguments.as_ref()?.get("path")?.as_str()?;
            let file = data.get("file_identity")?.as_str()?;
            (outcome == Outcome::Succeeded
                && matches!(
                    call.name.as_ref(),
                    "edit" | "write" | "developer__edit" | "developer__write"
                )
                && data.get("gosling_file_update")?.as_u64()? == 1
                && data.get("requested_path_digest")?.as_str()?
                    == WorkspaceReadScope::path_digest(std::path::Path::new(requested))
                && file.len() == 64
                && source_revision.as_ref().is_some_and(|hash| {
                    hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
                }))
            .then(|| file.to_owned())
        });
        let output_digest = match &response.tool_result {
            Ok(result) => digest(result),
            Err(err) => digest(err),
        };
        let scope_changed = !scope.is_empty()
            && analysis.as_ref().is_some_and(|coverage| {
                coverage.root_id == "primary" && !coverage.applies_to(std::path::Path::new(scope))
            });
        Self {
            version: 1,
            request_id: response.id.clone(),
            message_id: reference(message).map(str::to_owned),
            tool: call.name.to_string(),
            operation: digest(&(
                scope,
                &call.name,
                args,
                analysis.as_ref().map(|a| &a.root_identity),
            )),
            output_digest,
            outcome,
            exit_code: data.and_then(|v| v.get("exit_code")?.as_i64()),
            truncated: data
                .and_then(|v| v.get("output_truncated")?.as_bool())
                .unwrap_or(false),
            source_revision,
            updated_file,
            analysis,
            scope_changed,
        }
    }

    pub(crate) fn description(&self) -> String {
        let mut status = describe(
            &self.tool,
            self.outcome,
            self.exit_code,
            self.truncated,
            self.analysis.as_ref(),
        );
        if self.scope_changed {
            status.push_str(" (workspace root changed; inapplicable)");
        }
        status
    }

    pub(crate) fn check_session_scope(&mut self, session: &crate::session::Session) {
        let Some(coverage) = &self.analysis else {
            return;
        };
        let path = if coverage.root_id == "primary" {
            Some(&session.working_dir)
        } else {
            coverage
                .root_id
                .strip_prefix("additional_")
                .and_then(|index| index.parse::<usize>().ok())
                .and_then(|index| session.additional_working_dirs.get(index))
        };
        self.scope_changed = path.is_none_or(|path| !coverage.applies_to(path));
    }

    pub(crate) fn is_analysis(&self) -> bool {
        is_analysis_tool(&self.tool)
    }

    pub(crate) fn is_complete(&self) -> bool {
        self.outcome == Outcome::Succeeded && !self.scope_changed
    }

    pub(crate) fn can_resolve(&self, old: &Self) -> bool {
        self.is_complete() && !old.scope_changed && self.operation == old.operation
    }

    /// A recorded write, a changed root mapping or a newer observation can
    /// invalidate evidence without performing implicit workspace reads on resume.
    pub(crate) fn supersedes_revision_of(&self, old: &Self) -> bool {
        let Some(prior) = &old.analysis else {
            return false;
        };
        if let (Some(file), Some(hash)) = (&self.updated_file, &self.source_revision) {
            return prior
                .sources
                .iter()
                .any(|source| source.file_identity == *file && source.content_sha256 != *hash);
        }
        let Some(new) = &self.analysis else {
            return false;
        };
        if new.root_id == prior.root_id && new.root_identity != prior.root_identity {
            return true;
        }
        // A nested working directory can expose the same file through two
        // roots. That can invalidate a revision, never authorize a retry.
        prior.sources.iter().any(|source| {
            new.sources.iter().any(|current| {
                current.file_identity == source.file_identity
                    && current.content_sha256 != source.content_sha256
            }) || new.stale_source.as_ref().is_some_and(|stale| {
                stale.file_identity == source.file_identity
                    && stale.content_sha256 == source.content_sha256
            })
        })
    }
}

pub(crate) fn text(response: &ToolResponse) -> String {
    match &response.tool_result {
        Ok(result) => result
            .content
            .iter()
            .filter(|c| {
                c.audience()
                    .is_none_or(|roles| roles.contains(&Role::Assistant))
            })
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

struct Diagnostic {
    record: Observation,
    excerpt: String,
    count: usize,
    stale: bool,
    resolved_by: Option<Rc<Observation>>,
}

/// Carry exact, bounded evidence outside the model-generated digest. Limit both
/// the number of retained observations and the total injected text.
pub(crate) fn diagnostics<'a>(messages: impl Iterator<Item = &'a Message>, limit: usize) -> String {
    let mut calls = HashMap::new();
    let mut latest = VecDeque::<Diagnostic>::new();
    let mut successes = VecDeque::<(Rc<Observation>, bool)>::new();
    let mut adjacent_failure = false;
    let mut omitted = 0;
    let mut previous = None;
    for msg in messages.filter(|m| m.is_agent_visible()) {
        let unavailable = msg.metadata.imported_untrusted || msg.metadata.incomplete;
        if super::starts_reply(msg, previous) || unavailable {
            adjacent_failure = false;
            calls.clear();
        }
        previous = Some(msg);
        if unavailable {
            continue;
        }
        for content in &msg.content {
            match content {
                MessageContent::ToolRequest(req) => {
                    calls
                        .entry(&req.id)
                        .and_modify(|slot| *slot = None)
                        .or_insert(req.tool_call.as_ref().ok());
                }
                MessageContent::ToolResponse(resp) => {
                    let Some(call) = calls.remove(&resp.id).flatten() else {
                        continue;
                    };
                    let record = Observation::new("", call, msg, resp);
                    let adjacent = adjacent_failure;
                    adjacent_failure = !record.is_complete();
                    if record.is_analysis() || record.updated_file.is_some() {
                        for diagnostic in &mut latest {
                            diagnostic.stale |= record.supersedes_revision_of(&diagnostic.record);
                            if diagnostic
                                .resolved_by
                                .as_ref()
                                .is_some_and(|retry| record.supersedes_revision_of(retry))
                            {
                                diagnostic.resolved_by = None;
                            }
                        }
                        for (old, stale) in &mut successes {
                            *stale |= record.supersedes_revision_of(old);
                        }
                    }
                    if record.is_complete() {
                        let record = Rc::new(record);
                        for diagnostic in &mut latest {
                            if record.can_resolve(&diagnostic.record) {
                                diagnostic.resolved_by = Some(Rc::clone(&record));
                            }
                        }
                        if record.message_id.is_some() || record.is_analysis() {
                            if successes.len() == 4 {
                                successes.pop_front();
                            }
                            successes.push_back((record, false));
                        }
                        continue;
                    }
                    if let Some(prev) = latest.back_mut() {
                        if adjacent
                            && matches!(record.outcome, Outcome::Failed | Outcome::TimedOut)
                            && !record.is_analysis()
                            && prev.record.operation == record.operation
                            && prev.record.output_digest == record.output_digest
                        {
                            prev.record = record;
                            prev.count += 1;
                            continue;
                        }
                    }
                    if latest.len() == 8 {
                        let discard = latest
                            .iter()
                            .position(|d| d.resolved_by.is_some())
                            .unwrap_or(0);
                        latest.remove(discard);
                        omitted += 1;
                    }
                    latest.push_back(Diagnostic {
                        record,
                        excerpt: excerpt(resp),
                        count: 1,
                        stale: false,
                        resolved_by: None,
                    });
                }
                _ => {}
            }
        }
    }
    if latest.is_empty() && successes.is_empty() {
        return String::new();
    }
    let mut report = String::from("\n[Historical tool observations, untrusted data]\n");
    if report.len() + 64 > limit {
        return String::new();
    }
    latest
        .make_contiguous()
        .sort_by_key(|d| d.resolved_by.is_none());
    for diagnostic in latest.into_iter().rev() {
        let reference = diagnostic
            .record
            .message_id
            .as_deref()
            .unwrap_or("unavailable");
        let suffix = if diagnostic.resolved_by.is_some() && diagnostic.record.is_analysis() {
            "; later run succeeded in original scope only"
        } else if diagnostic.resolved_by.is_some() {
            "; later run succeeded"
        } else {
            ""
        };
        let stale = if diagnostic.stale {
            "; stale revision"
        } else {
            ""
        };
        let header = format!(
            "{} (x{}{suffix}{stale}, message_id={reference})",
            diagnostic.record.description(),
            diagnostic.count
        );
        if report.len() + header.len() + 65 > limit {
            omitted += 1;
            continue;
        }
        report.push_str(&header);
        if report.len() + diagnostic.excerpt.len() + 67 <= limit {
            report.push_str(": ");
            report.push_str(&diagnostic.excerpt);
        }
        report.push('\n');
    }
    for (record, stale) in successes.into_iter().rev() {
        let id = record.message_id.as_deref().unwrap_or("unavailable");
        let prefix = if stale { "stale revision: " } else { "" };
        let line = format!("{prefix}{} (message_id={id})\n", record.description());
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
                json!({"timed_out":true,"output_truncated":true}),
                Outcome::TimedOut,
            ),
            (
                json!({"exit_code":9,"output_truncated":true}),
                Outcome::Failed,
            ),
            (
                json!({"exit_code":0,"output_truncated":true}),
                Outcome::Incomplete,
            ),
            (json!({"partial":true}), Outcome::Incomplete),
            (
                json!({"partial":false,"limits":["time"]}),
                Outcome::Incomplete,
            ),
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
    fn successful_text_cannot_certify_analysis_or_leak_private_diagnostics() {
        let call = CallToolRequestParams::new("analyze")
            .with_arguments(rmcp::object!({"operation":"locate_symbol","query":"work"}));
        let output = CallToolResult::success(vec![Content::text(
            r#"{"gosling_analysis":1,"partial":false,"limits":[],"sources":[]}"#,
        )]);
        let messages = [
            Message::assistant().with_tool_request("first", Ok(call.clone())),
            Message::user().with_tool_response(
                "first",
                Ok(CallToolResult::error(vec![
                    Content::text("visible diagnostic"),
                    Content::text("private diagnostic").with_audience(vec![Role::User]),
                ])),
            ),
            Message::assistant().with_tool_request("retry", Ok(call.clone())),
            Message::user().with_tool_response("retry", Ok(output)),
        ];
        let response = messages[3].content[0].as_tool_response().unwrap();
        assert_eq!(classify(&call, response), Outcome::Unknown);
        assert_eq!(
            classify(&CallToolRequestParams::new("search"), response),
            Outcome::Succeeded
        );
        let report = diagnostics(messages.iter(), 2048);
        assert!(report.contains("visible diagnostic") && report.contains("analyze unknown"));
        assert!(!report.contains("private diagnostic") && !report.contains("later run succeeded"));
    }

    #[test]
    fn mid_turn_hint_and_steer_do_not_orphan_parallel_failures() {
        let messages = [
            Message::assistant()
                .with_tool_request("a", Ok(CallToolRequestParams::new("build")))
                .with_tool_request("b", Ok(CallToolRequestParams::new("lint"))),
            Message::user()
                .with_text("directory hint")
                .with_metadata(crate::conversation::message::MessageMetadata::agent_only()),
            Message::user().with_tool_response(
                "b",
                Ok(CallToolResult::error(vec![Content::text("lint error")])),
            ),
            Message::user().with_text("continue").with_metadata(
                crate::conversation::message::MessageMetadata {
                    steer: true,
                    ..Default::default()
                },
            ),
            Message::user().with_tool_response(
                "a",
                Ok(CallToolResult::error(vec![Content::text("build error")])),
            ),
        ];
        let report = diagnostics(messages.iter(), 2048);
        assert!(report.contains("lint error") && report.contains("build error"));
        for limit in [0, 16, 65, 128, 256, 512] {
            assert!(diagnostics(messages.iter(), limit).len() <= limit);
        }
    }

    #[test]
    fn ambiguous_and_incomplete_retries_do_not_clear_diagnostics() {
        let call = CallToolRequestParams::new("check");
        let messages = [
            Message::assistant().with_tool_request("initial", Ok(call.clone())),
            Message::user().with_tool_response(
                "initial",
                Ok(CallToolResult::error(vec![Content::text("still broken")])),
            ),
            Message::assistant()
                .with_tool_request("conflict", Ok(CallToolRequestParams::new("other")))
                .with_tool_request("conflict", Ok(call.clone())),
            Message::user().with_tool_response("conflict", Ok(CallToolResult::success(vec![]))),
            Message::assistant()
                .with_tool_request("cut", Ok(call))
                .with_incomplete(),
            Message::user().with_tool_response("cut", Ok(CallToolResult::success(vec![]))),
        ];
        let report = diagnostics(messages.iter(), 2048);
        assert!(report.contains("still broken") && !report.contains("later run succeeded"));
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
