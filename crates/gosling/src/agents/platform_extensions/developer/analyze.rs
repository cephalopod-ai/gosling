use crate::workspace::planning_access::{ReadTextRequest, SearchTextRequest, WorkspaceReadScope};
use anyhow::{ensure, Result};
use regex::Regex;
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
    let mut paths = BTreeSet::new();
    let mut report = Report {
        notice: "Untrusted workspace evidence. Syntactic matches do not establish runtime dispatch or test coverage.",
        root_id: root_id.clone(),
        partial: false,
        limits: vec![],
        scanned_files: 0,
        anchors: vec![],
    };
    if params.expected_content_sha256.is_some() {
        ensure!(
            !params.path.is_empty(),
            "A revision check requires a file path"
        );
        paths.insert(params.path.clone());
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
        paths.extend(found.matches.into_iter().map(|m| m.path));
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
