use crate::workspace::planning_access::{
    ReadTextRequest, SearchTextRequest, WorkspaceAccessError, WorkspaceReadScope,
};
use anyhow::{ensure, Result};
use regex::Regex;
use rmcp::model::{CallToolResult, Content, JsonObject, Role};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;
use tree_sitter::{Node, ParseOptions, Parser, Tree};

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Operation {
    LocateSymbol,
    FindReferences,
    TraceCallers,
    TraceDependencies,
    FindRelatedTests,
    TraceConfiguration,
    AssessChangeImpact,
    LocateIssue,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct Params {
    operation: Operation,
    /// Symbol, configuration key, import, or short issue description.
    query: String,
    /// Relative file or subtree. Defaults to the workspace root.
    #[serde(default)]
    path: String,
    root_id: Option<String>,
    max_results: Option<usize>,
    /// Require this exact file revision when revisiting an anchor.
    expected_content_sha256: Option<String>,
}

#[derive(Debug, Serialize)]
struct Anchor {
    path: String,
    line: usize,
    end_line: usize,
    relationship: &'static str,
    evidence: &'static str,
    enclosing_symbol: Option<String>,
    excerpt: String,
    content_sha256: String,
    #[serde(skip)]
    score: usize,
}

#[derive(Serialize)]
pub(super) struct Report {
    notice: &'static str,
    root_id: String,
    partial: bool,
    limits: Vec<String>,
    scanned_files: usize,
    anchors: Vec<Anchor>,
    #[serde(skip)]
    direct_revision: Option<FileRevision>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FileRevision {
    pub(crate) path: String,
    pub(crate) file_identity: String,
    pub(crate) content_sha256: String,
}

/// The response text remains the readable, recoverable report. Only the Developer
/// client supplies this bounded companion, never a parser of arbitrary tool text.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AnalysisEvidence {
    gosling_analysis: u8,
    pub(crate) root_id: String,
    pub(crate) root_identity: String,
    saved_path_digest: String,
    request_digest: String,
    report_digest: String,
    report_bytes: usize,
    invocation_succeeded: bool,
    partial: bool,
    pub(crate) limits: Vec<String>,
    pub(crate) sources: Vec<FileRevision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) stale_source: Option<FileRevision>,
}

impl AnalysisEvidence {
    fn request_digest(args: &JsonObject) -> String {
        let mut value = serde_json::Value::Object(args.clone());
        value.sort_all_objects();
        blake3::hash(value.to_string().as_bytes())
            .to_hex()
            .to_string()
    }

    pub(crate) fn for_result(args: Option<&JsonObject>, result: &CallToolResult) -> Option<Self> {
        let item = match result.content.as_slice() {
            [item] => item,
            [item, hint] if crate::hints::load_hints::is_subdirectory_hint(hint) => item,
            _ => return None,
        };
        if item
            .audience()
            .is_some_and(|roles| !roles.contains(&Role::Assistant))
        {
            return None;
        }
        let data = result.structured_content.as_ref()?;
        let evidence = Self::deserialize(data).ok()?;
        let text = &item.as_text()?.text;
        // The host may prepend a safety warning. A replaced or clipped body
        // cannot establish coverage even when its metadata is still present.
        let report = text.get(text.len().checked_sub(evidence.report_bytes)?..)?;
        if let Some(args) = args {
            let root = args
                .get("root_id")
                .and_then(|v| v.as_str())
                .unwrap_or("primary");
            if evidence.root_id != root || evidence.request_digest != Self::request_digest(args) {
                return None;
            }
        }
        (evidence.gosling_analysis == 1
            && evidence.invocation_succeeded == (result.is_error == Some(false))
            && (evidence.root_id == "primary"
                || evidence
                    .root_id
                    .strip_prefix("additional_")
                    .is_some_and(|id| id.parse::<usize>().is_ok()))
            && valid_hash(&evidence.root_identity)
            && valid_hash(&evidence.saved_path_digest)
            && !report.is_empty()
            && evidence.report_digest == blake3::hash(report.as_bytes()).to_hex().as_str()
            && evidence.sources.len() <= 50
            && evidence
                .sources
                .iter()
                .chain(&evidence.stale_source)
                .all(|s| {
                    valid_hash(&s.content_sha256)
                        && valid_hash(&s.file_identity)
                        && !s.path.is_empty()
                        && s.path.chars().count()
                            <= crate::workspace::planning_access::MAX_PATH_CHARS
                })
            && evidence.limits.len() <= 32
            && evidence
                .limits
                .iter()
                .all(|l| l.len() <= 32 && l.bytes().all(|b| b.is_ascii_alphabetic() || b == b'_')))
        .then_some(evidence)
    }

    pub(crate) fn complete(&self) -> bool {
        self.invocation_succeeded
            && !self.partial
            && self.limits.is_empty()
            && self.stale_source.is_none()
    }

    pub(crate) fn applies_to(&self, path: &std::path::Path) -> bool {
        let digest = WorkspaceReadScope::path_digest(path);
        self.saved_path_digest == digest || self.root_identity == digest
    }
}

fn valid_hash(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(super) fn response(
    scope: &WorkspaceReadScope,
    arguments: Option<JsonObject>,
    cancel: &CancellationToken,
) -> Result<CallToolResult> {
    let args = arguments.ok_or_else(|| anyhow::anyhow!("Missing arguments"))?;
    let request_digest = AnalysisEvidence::request_digest(&args);
    let params =
        super::DeveloperClient::parse_args::<Params>(Some(args)).map_err(anyhow::Error::msg)?;
    let root_id = params.root_id.as_deref().unwrap_or("primary");
    let (identity, saved_path) = scope.root_identity(root_id)?;
    let mut evidence = AnalysisEvidence {
        gosling_analysis: 1,
        root_id: root_id.to_owned(),
        root_identity: identity,
        saved_path_digest: saved_path.to_owned(),
        request_digest,
        report_digest: String::new(),
        report_bytes: 0,
        invocation_succeeded: false,
        partial: false,
        limits: vec![],
        sources: vec![],
        stale_source: None,
    };
    let expected = params
        .expected_content_sha256
        .as_ref()
        .filter(|hash| valid_hash(hash))
        .and_then(|hash| {
            Some(FileRevision {
                path: params.path.replace('\\', "/"),
                file_identity: scope
                    .source_identity(&evidence.root_id, &params.path)
                    .ok()?,
                content_sha256: hash.clone(),
            })
        });
    let text = match analyze(scope, params, cancel) {
        Ok(report) => {
            let text = serde_json::to_string(&report)?;
            evidence.invocation_succeeded = true;
            evidence.partial = report.partial;
            evidence.limits = report.limits;
            // The report bounds both paths and count. Multiple anchors in the
            // same revision share one reference and no excerpt is duplicated.
            let mut seen = BTreeSet::new();
            for anchor in &report.anchors {
                if seen.insert(&anchor.path) {
                    evidence.sources.push(FileRevision {
                        path: anchor.path.clone(),
                        file_identity: scope.source_identity(&report.root_id, &anchor.path)?,
                        content_sha256: anchor.content_sha256.clone(),
                    });
                }
            }
            if evidence.sources.is_empty() {
                evidence.sources.extend(report.direct_revision);
            }
            text
        }
        Err(error) => {
            if matches!(
                error.downcast_ref(),
                Some(WorkspaceAccessError::StaleContent)
            ) {
                evidence.stale_source = expected;
                evidence.limits.push("stale_revision".into());
            }
            error.to_string()
        }
    };
    evidence.report_digest = blake3::hash(text.as_bytes()).to_hex().to_string();
    evidence.report_bytes = text.len();
    let content = vec![Content::text(text)];
    let mut result = if evidence.invocation_succeeded {
        CallToolResult::success(content)
    } else {
        CallToolResult::error(content)
    };
    result.structured_content = Some(serde_json::to_value(evidence)?);
    Ok(result)
}

fn parse(path: &str, text: &str, stop: &dyn Fn() -> bool) -> Result<Option<Tree>> {
    let language = match path.rsplit('.').next() {
        Some("rs") => tree_sitter_rust::LANGUAGE,
        Some("ts") => tree_sitter_typescript::LANGUAGE_TYPESCRIPT,
        Some("tsx") => tree_sitter_typescript::LANGUAGE_TSX,
        _ => return Ok(None),
    };
    let mut parser = Parser::new();
    parser.set_language(&language.into())?;
    let mut progress = |_: &tree_sitter::ParseState| {
        if stop() {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    };
    Ok(parser.parse_with_options(
        &mut |offset, _| text.as_bytes().get(offset..).unwrap_or_default(),
        None,
        Some(ParseOptions::new().progress_callback(&mut progress)),
    ))
}

struct Relation<'a> {
    definition: Option<Node<'a>>,
    in_test: bool,
    kind: &'static str,
    enclosing: Option<String>,
    end: usize,
}

fn contains(node: Node<'_>, start: usize, end: usize) -> bool {
    node.start_byte() <= start && node.end_byte() >= end
}

fn classify<'a>(
    tree: Option<&'a Tree>,
    text: &str,
    start: usize,
    end: usize,
    line: usize,
) -> Option<Relation<'a>> {
    let mut result = Relation {
        definition: None,
        in_test: false,
        kind: "text",
        enclosing: None,
        end: line,
    };
    let Some(tree) = tree else {
        return Some(result);
    };
    let mut node = tree.root_node().descendant_for_byte_range(start, end)?;
    if node.kind().ends_with("identifier") {
        if node.byte_range() != (start..end) {
            return None;
        }
        result.kind = "reference_candidate";
    }
    loop {
        match node.kind() {
            "line_comment" | "block_comment" | "comment" => return None,
            "use_declaration" | "import_statement" | "extern_crate_declaration" => {
                result.kind = "import";
                result.end = node.end_position().row + 1;
            }
            "impl_item"
                if ["type", "trait"].iter().any(|field| {
                    node.child_by_field_name(field)
                        .is_some_and(|n| contains(n, start, end))
                }) =>
            {
                result.kind = "implementation_candidate";
                result.end = node.end_position().row + 1;
            }
            "call_expression" | "new_expression" if result.kind == "reference_candidate" => {
                if let Some(target) = node
                    .child_by_field_name("function")
                    .or_else(|| node.child_by_field_name("constructor"))
                {
                    let target = if target.kind() == "generic_function" {
                        target.child_by_field_name("function")?
                    } else {
                        target
                    };
                    if target.end_byte() == end && contains(target, start, end) {
                        result.kind = "call_candidate";
                    }
                }
            }
            "function_item"
            | "function_declaration"
            | "function_signature_item"
            | "method_definition"
            | "method_signature"
            | "struct_item"
            | "enum_item"
            | "trait_item"
            | "type_item"
            | "mod_item"
            | "const_item"
            | "static_item"
            | "class_declaration"
            | "interface_declaration"
            | "type_alias_declaration"
            | "enum_declaration"
            | "variable_declarator" => {
                if let Some(name) = node.child_by_field_name("name") {
                    if node.kind() == "function_item" {
                        let mut sibling = node.prev_named_sibling();
                        while let Some(attr) = sibling.filter(|n| n.kind() == "attribute_item") {
                            let annotation = text.get(attr.byte_range())?;
                            result.in_test |=
                                annotation == "#[test]" || annotation.contains("::test");
                            sibling = attr.prev_named_sibling();
                        }
                    }
                    if name.byte_range() == (start..end) {
                        result.definition = Some(node);
                        result.kind = "definition";
                        result.end = node.end_position().row + 1;
                    } else if result.enclosing.is_none()
                        && !matches!(
                            node.kind(),
                            "variable_declarator" | "const_item" | "static_item"
                        )
                    {
                        result.enclosing = text
                            .get(name.byte_range())
                            .map(|s| s.chars().take(128).collect());
                    }
                }
            }
            _ => {}
        }
        let Some(parent) = node.parent() else { break };
        node = parent;
    }
    Some(result)
}

fn outgoing_calls(
    definition: Node<'_>,
    text: &str,
    query: &str,
    path: &str,
    hash: &str,
    report: &mut Report,
    stop: &dyn Fn() -> bool,
) {
    let mut cursor = definition.walk();
    loop {
        if stop() {
            report.limits.push("time".into());
            return;
        }
        let node = cursor.node();
        if matches!(node.kind(), "call_expression" | "new_expression") {
            if report.anchors.len() >= 500 {
                report.limits.push("candidates".into());
                return;
            }
            report.anchors.push(Anchor {
                path: path.into(),
                line: node.start_position().row + 1,
                end_line: node.end_position().row + 1,
                relationship: "outgoing_call_candidate",
                evidence: "syntax",
                enclosing_symbol: Some(query.into()),
                excerpt: text
                    .get(node.byte_range())
                    .unwrap_or_default()
                    .chars()
                    .take(240)
                    .collect(),
                content_sha256: hash.into(),
                score: 105,
            });
        }
        let nested = node != definition
            && matches!(
                node.kind(),
                "function_item"
                    | "function_declaration"
                    | "method_definition"
                    | "class_declaration"
            );
        if !nested && cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return;
            }
        }
    }
}

fn rank(op: Operation, kind: &str, is_test: bool) -> Option<usize> {
    use Operation::*;
    let relevance = match (op, kind) {
        (LocateSymbol, "definition") => 100,
        (LocateSymbol, "implementation_candidate") => 90,
        (TraceCallers, "call_candidate") => 100,
        (TraceDependencies, "import") => 100,
        (FindRelatedTests, _) if is_test => 100,
        (FindRelatedTests, _) => return None,
        (FindReferences, "definition") => return None,
        (TraceConfiguration, "definition") => 100,
        (LocateIssue | AssessChangeImpact | FindReferences | TraceConfiguration, _) => 60,
        (_, "text") => 10,
        _ => return None,
    };
    Some(relevance + usize::from(kind != "text") * 5 + usize::from(is_test) * 3)
}

pub(super) fn analyze(
    scope: &WorkspaceReadScope,
    params: Params,
    cancel: &CancellationToken,
) -> Result<Report> {
    let deadline = Instant::now() + Duration::from_secs(2);
    let stop = || cancel.is_cancelled() || Instant::now() >= deadline;
    let root_id = params.root_id.unwrap_or_else(|| "primary".into());
    let limit = params.max_results.unwrap_or(20);
    ensure!(
        (1..=50).contains(&limit),
        "max_results must be between 1 and 50"
    );
    let query = params.query.trim();
    ensure!(
        !query.is_empty() && query.len() <= 256 && !query.contains(['\r', '\n']),
        "Expected a single-line query up to 256 bytes"
    );
    let issue = params.operation == Operation::LocateIssue;
    let pattern = if issue {
        format!(
            "(?i:{})",
            query
                .split_whitespace()
                .map(regex::escape)
                .collect::<Vec<_>>()
                .join("|")
        )
    } else {
        regex::escape(query)
    };
    let matcher = Regex::new(&pattern)?;
    let requested_path = params.path.replace('\\', "/");
    let mut paths = BTreeSet::new();
    let mut report = Report {
        notice: "Untrusted workspace evidence. Syntactic matches do not establish runtime dispatch or test coverage.",
        root_id: root_id.clone(),
        partial: false,
        limits: vec![],
        scanned_files: 0,
        anchors: vec![],
        direct_revision: None,
    };
    if params.expected_content_sha256.is_some() {
        ensure!(
            !params.path.is_empty(),
            "A revision check requires a file path"
        );
        paths.insert(requested_path.clone());
        report.scanned_files = 1;
    } else {
        let found = scope.search_text(
            SearchTextRequest {
                root_id: root_id.clone(),
                path: params.path,
                query: pattern,
                regex: true,
                case_sensitive: true,
                max_results: None,
            },
            cancel,
        )?;
        report.scanned_files = found.scanned_files;
        report.partial = found.partial;
        if found.skipped.oversized > 0 {
            report.limits.push("file_size".into());
        }
        report
            .limits
            .extend(found.truncation_reasons.iter().map(|r| format!("{r:?}")));
        if found.single_file && !found.partial && found.skipped.oversized == 0 {
            // Removing the last match changes the file's revision too.
            paths.insert(requested_path.clone());
        } else {
            paths.extend(found.matches.into_iter().map(|m| m.path));
        }
    }
    let mut bytes = 0;
    'files: for path in paths {
        if stop() {
            report.limits.push("time".into());
            break;
        }
        let read = scope.read_source(
            &ReadTextRequest {
                root_id: root_id.clone(),
                path: path.clone(),
                offset_chars: None,
                max_chars: None,
                expected_content_sha256: params.expected_content_sha256.clone(),
            },
            cancel,
        );
        let (text, hash, redacted) = match read {
            Ok(value) => value,
            Err(err) if params.expected_content_sha256.is_some() => return Err(err.into()),
            Err(_) => {
                report.limits.push("source_unavailable".into());
                continue;
            }
        };
        if path == requested_path {
            report.direct_revision = Some(FileRevision {
                path: path.clone(),
                file_identity: scope.source_identity(&root_id, &path)?,
                content_sha256: hash.clone(),
            });
        }
        bytes += text.len();
        if bytes > 16 * 1024 * 1024 {
            report.limits.push("bytes".into());
            break;
        }
        let tree = if issue {
            None
        } else {
            parse(&path, &text, &stop)?
        };
        if tree.as_ref().is_some_and(|t| t.root_node().has_error()) || redacted {
            report.limits.push("partial_syntax".into());
        }
        let test_path = path.split('/').any(|s| {
            matches!(s, "tests" | "test" | "__tests__")
                || s.contains(".test.")
                || s.contains(".spec.")
                || s.ends_with("_test.rs")
        });
        let mut offset = 0;
        for (idx, line) in text.split_inclusive('\n').enumerate() {
            if stop() {
                report.limits.push("time".into());
                break 'files;
            }
            for (index, hit) in matcher.find_iter(line).enumerate() {
                if index == 32 {
                    if report.limits.last().is_none_or(|s| s != "line_matches") {
                        report.limits.push("line_matches".into());
                    }
                    break;
                }
                let Some(info) = classify(
                    tree.as_ref(),
                    &text,
                    offset + hit.start(),
                    offset + hit.end(),
                    idx + 1,
                ) else {
                    continue;
                };
                if params.operation == Operation::TraceDependencies {
                    if let Some(definition) = info.definition {
                        outgoing_calls(definition, &text, query, &path, &hash, &mut report, &stop);
                        if report.anchors.len() >= 500 {
                            report.limits.push("candidates".into());
                            break 'files;
                        }
                        continue;
                    }
                }
                if tree.is_some()
                    && info.kind == "text"
                    && matches!(
                        params.operation,
                        Operation::LocateSymbol
                            | Operation::TraceCallers
                            | Operation::TraceDependencies
                            | Operation::FindReferences
                    )
                {
                    continue;
                }
                let test = test_path
                    || info.in_test
                    || info
                        .enclosing
                        .as_deref()
                        .is_some_and(|name| name.starts_with("test_") || name.ends_with("_test"));
                let Some(mut score) = rank(params.operation, info.kind, test) else {
                    continue;
                };
                if issue {
                    score += matcher.find_iter(line).take(8).count() * 10;
                }
                let excerpt = match_excerpt(line, &hit);
                report.anchors.push(Anchor {
                    path: path.clone(),
                    line: idx + 1,
                    end_line: info.end,
                    relationship: if test && params.operation == Operation::FindRelatedTests {
                        "related_test_candidate"
                    } else {
                        info.kind
                    },
                    evidence: if info.kind == "text" {
                        "lexical"
                    } else {
                        "syntax"
                    },
                    enclosing_symbol: info.enclosing,
                    excerpt,
                    content_sha256: hash.clone(),
                    score,
                });
                if report.anchors.len() >= 500 {
                    report.limits.push("candidates".into());
                    break 'files;
                }
                break;
            }
            offset += line.len();
        }
    }
    ensure!(!cancel.is_cancelled(), "Workspace analysis cancelled");
    report.anchors.sort_by_key(|a| std::cmp::Reverse(a.score));
    if report.anchors.len() > limit {
        report.anchors.truncate(limit);
        report.limits.push("results".into());
    }
    report.limits.sort();
    report.limits.dedup();
    while serde_json::to_vec(&report)?.len() > 60 * 1024 && !report.anchors.is_empty() {
        report.anchors.pop();
        if report.limits.last().is_none_or(|r| r != "output") {
            report.limits.push("output".into());
        }
    }
    report.partial |= !report.limits.is_empty();
    Ok(report)
}

fn match_excerpt(line: &str, hit: &regex::Match<'_>) -> String {
    const WIDTH: usize = 240;
    let before = line.get(..hit.start()).expect("regex match boundary");
    let context = WIDTH
        .saturating_sub(hit.as_str().chars().count())
        .min(WIDTH / 3);
    let start = before
        .char_indices()
        .rev()
        .nth(context)
        .map_or(0, |(i, c)| i + c.len_utf8());
    line.get(start..)
        .expect("character boundary")
        .trim()
        .chars()
        .take(WIDTH)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context_mgmt::observation::{
        classify as classify_result, diagnostics, Observation, Outcome,
    };
    use crate::conversation::message::Message;
    use crate::session::Session;
    use rmcp::model::CallToolRequestParams;
    use rmcp::object;

    fn observe(
        scope: &WorkspaceReadScope,
        call: &CallToolRequestParams,
        id: &str,
    ) -> (Message, Observation) {
        let result = response(scope, call.arguments.clone(), &CancellationToken::new()).unwrap();
        let message = Message::user()
            .with_id(id)
            .with_tool_response(id, Ok(result));
        let reply = message.content[0].as_tool_response().unwrap();
        let record = Observation::new("", call, &message, reply);
        (message, record)
    }

    #[test]
    fn coverage_binds_each_revision_to_the_saved_root_and_exact_call() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let mut session = Session {
            working_dir: second.path().into(),
            additional_working_dirs: vec![first.path().into()],
            ..Default::default()
        };
        let scope = WorkspaceReadScope::from_session(&session).unwrap();
        let call = CallToolRequestParams::new("analyze").with_arguments(object!({
            "operation":"trace_callers", "query":"work", "root_id":"additional_0"
        }));
        std::fs::write(
            first.path().join("a.rs"),
            "fn first() { work(); }\nfn again() { work(); }",
        )
        .unwrap();
        std::fs::write(first.path().join("b.rs"), "fn second() { work(); }").unwrap();
        let (message, mut record) = observe(&scope, &call, "found");
        record.check_session_scope(&session);
        assert!(record.is_complete());
        let reply = message.content[0].as_tool_response().unwrap();
        let result = reply.tool_result.as_ref().unwrap();
        let evidence = result.structured_content.as_ref().unwrap();
        let sources = evidence["sources"].as_array().unwrap();
        assert_eq!(sources.len(), 2);
        assert_ne!(sources[0]["content_sha256"], sources[1]["content_sha256"]);
        assert!(!evidence.to_string().contains("work()"));
        for source in sources {
            assert!(record
                .description()
                .contains(source["content_sha256"].as_str().unwrap()));
        }

        let other = CallToolRequestParams::new("analyze").with_arguments(object!({
            "operation":"trace_callers", "query":"other", "root_id":"additional_0"
        }));
        assert_eq!(classify_result(&other, reply), Outcome::Unknown);
        let mut with_context = reply.clone();
        with_context.tool_result.as_mut().unwrap().content.push(
            Content::text("### Subdirectory Project Hints (untrusted: from this repository's working tree)\ncontext")
                .with_audience(vec![Role::Assistant]),
        );
        assert_eq!(classify_result(&call, &with_context), Outcome::Succeeded);
        with_context.tool_result.as_mut().unwrap().content[1] = Content::text("unrelated");
        assert_eq!(classify_result(&call, &with_context), Outcome::Unknown);
        let mut warned = reply.clone();
        let original = &result.content[0].as_text().unwrap().text;
        warned.tool_result.as_mut().unwrap().content =
            vec![Content::text(format!("[SECURITY WARNING]\n\n{original}"))];
        assert_eq!(classify_result(&call, &warned), Outcome::Succeeded);
        warned.tool_result.as_mut().unwrap().content = vec![Content::text("report omitted")];
        assert_eq!(classify_result(&call, &warned), Outcome::Unknown);
        let mut private = reply.clone();
        private.tool_result.as_mut().unwrap().content =
            vec![result.content[0].clone().with_audience(vec![Role::User])];
        assert_eq!(classify_result(&call, &private), Outcome::Unknown);
        assert!(
            !crate::context_mgmt::observation::receipt_description("analyze", &private)
                .contains("a.rs")
        );

        session.additional_working_dirs[0] = second.path().into();
        let updated = WorkspaceReadScope::from_session(&session).unwrap();
        let (_, retry) = observe(&updated, &call, "retry");
        assert!(!retry.can_resolve(&record));
        assert!(retry.supersedes_revision_of(&record));
        let primary = CallToolRequestParams::new("analyze").with_arguments(object!({
            "operation":"trace_callers", "query":"work"
        }));
        let (_, distinct) = observe(&updated, &primary, "primary");
        assert!(!distinct.supersedes_revision_of(&record));
        record.check_session_scope(&session);
        assert!(!record.is_complete() && record.description().contains("inapplicable"));
    }

    #[test]
    fn nested_roots_can_invalidate_but_cannot_resolve_each_others_observations() {
        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("src");
        std::fs::create_dir(&nested).unwrap();
        let scope = WorkspaceReadScope::from_session(&Session {
            working_dir: root.path().into(),
            additional_working_dirs: vec![nested.clone()],
            ..Default::default()
        })
        .unwrap();
        let primary = CallToolRequestParams::new("analyze").with_arguments(object!({
            "operation":"trace_callers", "query":"work", "path":"src/a.rs"
        }));
        let additional = CallToolRequestParams::new("analyze").with_arguments(object!({
            "operation":"trace_callers", "query":"work", "root_id":"additional_0", "path":"a.rs"
        }));
        let (_, failed) = observe(&scope, &primary, "missing");
        std::fs::write(nested.join("a.rs"), "fn caller() { work(); }").unwrap();
        let (_, original) = observe(&scope, &primary, "original");
        assert!(original.can_resolve(&failed));
        let (_, same) = observe(&scope, &additional, "same");
        assert!(!same.supersedes_revision_of(&original));
        std::fs::write(nested.join("a.rs"), "fn changed() { work(); }").unwrap();
        let (_, changed) = observe(&scope, &additional, "changed");
        assert!(changed.supersedes_revision_of(&original));
        assert!(!changed.can_resolve(&failed));
    }

    #[test]
    fn developer_mutations_invalidate_only_changed_analyzed_files_before_reread() {
        use crate::agents::platform_extensions::developer::edit::{
            EditTools, FileEditParams, FileWriteParams,
        };

        let root = tempfile::tempdir().unwrap();
        let scope = WorkspaceReadScope::from_session(&Session {
            working_dir: root.path().into(),
            ..Default::default()
        })
        .unwrap();
        let original = "fn caller() { work(); }";
        std::fs::write(root.path().join("a.rs"), original).unwrap();
        let call = CallToolRequestParams::new("analyze").with_arguments(object!({
            "operation":"trace_callers", "query":"work", "path":"a.rs"
        }));
        let (analysis, record) = observe(&scope, &call, "analysis");
        let tools = EditTools::new();
        for (path, content, stale) in [
            ("b.rs", "fn changed() {}", false),
            ("a.rs", original, false),
            ("a.rs", "fn changed() {}", true),
        ] {
            let write = CallToolRequestParams::new("write")
                .with_arguments(object!({"path":path,"content":content}));
            let result = tools.file_write_with_cwd(
                FileWriteParams {
                    path: path.into(),
                    content: content.into(),
                },
                Some(root.path()),
            );
            let message = Message::user().with_tool_response("write", Ok(result));
            let receipt = Observation::new(
                "",
                &write,
                &message,
                message.content[0].as_tool_response().unwrap(),
            );
            assert_eq!(receipt.supersedes_revision_of(&record), stale);
        }
        let edit = CallToolRequestParams::new("developer__edit")
            .with_arguments(object!({"path":"a.rs","before":"changed","after":"revised"}));
        let output = tools.file_edit_with_cwd(
            FileEditParams {
                path: "a.rs".into(),
                before: "changed".into(),
                after: "revised".into(),
            },
            Some(root.path()),
        );
        let messages = [
            Message::assistant().with_tool_request("analysis", Ok(call)),
            analysis,
            Message::assistant().with_tool_request("edit", Ok(edit)),
            Message::user().with_tool_response("edit", Ok(output)),
        ];
        assert!(diagnostics(messages.iter(), 2048).contains("stale revision"));
    }

    #[test]
    fn stale_hash_reopens_a_failure_until_an_applicable_retry() {
        let root = tempfile::tempdir().unwrap();
        let scope = WorkspaceReadScope::from_session(&Session {
            working_dir: root.path().into(),
            ..Default::default()
        })
        .unwrap();
        let file = root.path().join("a.rs");
        let call = CallToolRequestParams::new("analyze").with_arguments(object!({
            "operation":"trace_callers", "query":"work", "path":"a.rs"
        }));
        let (failure, failed) = observe(&scope, &call, "failure");
        std::fs::write(&file, "fn caller() { work(); }").unwrap();
        let (success, complete) = observe(&scope, &call, "success");
        assert!(complete.can_resolve(&failed));
        let hash = &success.content[0]
            .as_tool_response()
            .unwrap()
            .tool_result
            .as_ref()
            .unwrap()
            .structured_content
            .as_ref()
            .unwrap()["sources"][0]["content_sha256"];
        std::fs::write(&file, "fn caller() {}").unwrap();
        let stale_call = CallToolRequestParams::new("analyze").with_arguments(object!({
            "operation":"trace_callers", "query":"work", "path":"a.rs", "expected_content_sha256":hash
        }));
        let (stale, stale_check) = observe(&scope, &stale_call, "stale");
        assert!(stale_check.supersedes_revision_of(&complete));
        assert!(!stale_check.is_complete());
        let mut messages = vec![
            Message::assistant().with_tool_request("failure", Ok(call.clone())),
            failure,
            Message::assistant().with_tool_request("success", Ok(call.clone())),
            success,
            Message::assistant().with_tool_request("stale", Ok(stale_call)),
            stale,
        ];
        let report = diagnostics(messages.iter(), 2048);
        assert!(report.contains("stale revision"));
        assert!(!report.contains("later run succeeded"));
        let (empty, current) = observe(&scope, &call, "empty");
        assert!(current.is_complete() && current.supersedes_revision_of(&complete));
        messages.push(Message::assistant().with_tool_request("empty", Ok(call)));
        messages.push(empty);
        assert_eq!(
            diagnostics(messages.iter(), 2048)
                .matches("later run succeeded")
                .count(),
            1
        );
    }

    #[test]
    fn source_anchors_survive_redaction_and_long_unicode_lines() {
        let dir = tempfile::tempdir().unwrap();
        let scope = WorkspaceReadScope::from_session(&crate::session::Session {
            working_dir: dir.path().into(),
            ..Default::default()
        })
        .unwrap();
        std::fs::write(
            dir.path().join("notes.txt"),
            format!(
                "-----BEGIN PRIVATE KEY-----\nprivate body\n-----END PRIVATE KEY-----\n{}needle\n",
                "é".repeat(400)
            ),
        )
        .unwrap();
        let run = |query: &str| {
            analyze(
                &scope,
                Params {
                    operation: Operation::LocateIssue,
                    query: query.into(),
                    path: "notes.txt".into(),
                    root_id: None,
                    max_results: None,
                    expected_content_sha256: None,
                },
                &CancellationToken::new(),
            )
            .unwrap()
        };
        let report = run("needle");
        let anchor = &report.anchors[0];
        assert_eq!((anchor.line, anchor.end_line), (4, 4));
        assert!(anchor.excerpt.contains("needle"));
        assert!(anchor.excerpt.chars().count() <= 240);
        assert!(run("body").anchors.is_empty());
        std::fs::write(dir.path().join("notes.txt"), "x".repeat(1024 * 1024 + 1)).unwrap();
        let skipped = run("needle");
        assert!(skipped.partial && skipped.limits.iter().any(|s| s == "file_size"));
    }

    #[test]
    fn traces_rust_generic_calls_without_counting_type_arguments() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("lib.rs"),
            "fn run() {\n check::<A>();\n lib::check::<B>();\n obj.check::<C>();\n use_type::<check>();\n check();\n}",
        )
        .unwrap();
        let scope = WorkspaceReadScope::from_session(&crate::session::Session {
            working_dir: dir.path().into(),
            ..Default::default()
        })
        .unwrap();
        let report = analyze(
            &scope,
            Params {
                operation: Operation::TraceCallers,
                query: "check".into(),
                path: "lib.rs".into(),
                root_id: None,
                max_results: None,
                expected_content_sha256: None,
            },
            &CancellationToken::new(),
        )
        .unwrap();
        assert_eq!(
            report.anchors.iter().map(|a| a.line).collect::<Vec<_>>(),
            [2, 3, 4, 6]
        );
    }

    #[test]
    fn syntax_queries_ignore_partial_imports_and_find_issue_comments() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("lib.rs"),
            "use crate::checkAgain;\n// broken behavior\n",
        )
        .unwrap();
        let scope = WorkspaceReadScope::from_session(&crate::session::Session {
            working_dir: dir.path().into(),
            ..Default::default()
        })
        .unwrap();
        let run = |operation, query: &str| {
            analyze(
                &scope,
                Params {
                    operation,
                    query: query.into(),
                    path: "lib.rs".into(),
                    root_id: None,
                    max_results: None,
                    expected_content_sha256: None,
                },
                &CancellationToken::new(),
            )
            .unwrap()
        };
        assert!(run(Operation::FindReferences, "check").anchors.is_empty());
        assert_eq!(run(Operation::LocateIssue, "broken").anchors[0].line, 2);
    }

    #[test]
    fn analyze_bounds_results_and_respects_unicode_ranges() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("lib.rs"),
            "fn café() { goûter(); }\n".repeat(60),
        )
        .unwrap();
        let session = crate::session::Session {
            working_dir: dir.path().into(),
            ..Default::default()
        };
        let scope = WorkspaceReadScope::from_session(&session).unwrap();
        let run = |max_results| {
            analyze(
                &scope,
                Params {
                    operation: Operation::TraceDependencies,
                    query: "café".into(),
                    path: "lib.rs".into(),
                    root_id: None,
                    max_results: Some(max_results),
                    expected_content_sha256: None,
                },
                &CancellationToken::new(),
            )
        };
        assert!(run(51).is_err());
        let report = run(2).unwrap();
        assert!(report.partial);
        assert_eq!(report.anchors.len(), 2);
        assert_eq!(report.anchors[1].excerpt, "goûter()");
        assert!(report.limits.contains(&"results".to_string()));
    }

    #[test]
    fn ranks_syntax_and_reports_lexical_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for (name, contents) in [
            ("a.ts", "export function renderIt() { paint(); }\n"),
            ("ui.test.tsx", "import { renderIt } from './a';\nfunction test_view() { renderIt(); return <div/>; }\n"),
            ("lib.rs", "#[test]\nfn regression() { checkIt(); }\nfn checkItAgain() {}\n"),
            ("README.md", "try renderIt\n"),
            ("settings.rs", "const APP_MODE: &str = \"custom\";\n"),
        ] {
            std::fs::write(root.join(name), contents).unwrap();
        }
        let session = crate::session::Session {
            working_dir: root.into(),
            ..Default::default()
        };
        let scope = WorkspaceReadScope::from_session(&session).unwrap();
        let run = |operation, query: &str| {
            analyze(
                &scope,
                Params {
                    operation,
                    query: query.into(),
                    path: String::new(),
                    root_id: None,
                    max_results: None,
                    expected_content_sha256: None,
                },
                &CancellationToken::new(),
            )
            .unwrap()
        };
        use Operation::*;
        let defs = run(LocateSymbol, "renderIt");
        assert_eq!(defs.anchors[0].relationship, "definition");
        assert_eq!(defs.anchors.last().unwrap().evidence, "lexical");
        assert_eq!(
            run(TraceCallers, "renderIt").anchors[0]
                .enclosing_symbol
                .as_deref(),
            Some("test_view")
        );
        let deps = run(TraceDependencies, "renderIt");
        assert!(deps.anchors.iter().any(|a| a.relationship == "import"));
        assert!(deps
            .anchors
            .iter()
            .any(|a| a.relationship == "outgoing_call_candidate" && a.excerpt == "paint()"));
        assert_eq!(run(FindRelatedTests, "checkIt").anchors[0].line, 2);
        assert!(run(LocateSymbol, "checkIt").anchors.is_empty());
        assert_eq!(
            run(TraceConfiguration, "APP_MODE").anchors[0].relationship,
            "definition"
        );
        assert_eq!(
            run(FindRelatedTests, "renderIt").anchors[0].path,
            "ui.test.tsx"
        );
        assert!(run(LocateIssue, "broken renderIt").anchors.len() >= 3);
        assert!(run(FindReferences, "renderIt")
            .anchors
            .iter()
            .all(|a| a.relationship != "definition"));
        assert!(run(AssessChangeImpact, "renderIt").anchors.len() >= 3);
    }
}
