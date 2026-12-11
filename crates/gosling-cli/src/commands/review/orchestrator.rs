//! Runs review jobs with bounded concurrency and reports failures independently of findings.

use anyhow::{bail, Context, Result};
use futures::{stream, StreamExt};
use serde::{Deserialize, Serialize};
use std::fmt::Write;

use super::handler::{ReviewFile, ReviewOptions};
use super::worker::ReviewWorkerPool;
use gosling::checks::{Check, DEFAULT_CHECK_TURN_LIMIT};

pub(super) const MAX_WORKERS: usize = 4;

/// One review finding emitted by a check or by the main correctness
/// pass.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Finding {
    pub severity: String,
    pub path: String,
    pub line_start: i64,
    pub line_end: i64,
    pub summary: String,
    pub check: String,
}

/// A check that failed to run, expressed as a finding so a degraded review is
/// never reported as a clean one. `high` because an unrun check means the
/// review's coverage claim is false, not merely incomplete. (AOC-GOS-003)
pub(super) fn check_failure_finding(check: &str, error: &str) -> Finding {
    Finding {
        severity: "high".to_string(),
        path: String::new(),
        line_start: 0,
        line_end: 0,
        summary: format!("review check did not run: {error}"),
        check: check.to_string(),
    }
}

#[derive(Debug, Deserialize)]
struct FindingsResponse {
    findings: Vec<RawFinding>,
}

#[derive(Debug, Deserialize)]
struct RawFinding {
    severity: Option<String>,
    path: String,
    line_start: i64,
    line_end: i64,
    summary: String,
}

pub(super) enum ReviewJob<'a> {
    File(&'a ReviewFile),
    Integration,
    Check(&'a Check),
}

impl ReviewJob<'_> {
    pub(super) fn label(&self) -> String {
        match self {
            Self::File(file) => file.path.clone(),
            Self::Integration => "cross-file changes".into(),
            Self::Check(check) if check.scope_dir.is_empty() => check.name.clone(),
            Self::Check(check) => format!("{} ({})", check.name, check.scope_dir),
        }
    }

    pub(super) fn heading(&self) -> &'static str {
        match self {
            Self::Check(_) => "check",
            Self::File(_) | Self::Integration => "main pass",
        }
    }

    fn includes(&self, file: &ReviewFile, checks: &[Check]) -> bool {
        file.selected
            && match self {
                Self::File(selected) => std::ptr::eq(*selected, file),
                Self::Integration => true,
                Self::Check(check) => file
                    .scoped_path
                    .as_deref()
                    .is_some_and(|path| check.applies_to(path, checks)),
            }
    }

    pub(super) fn prompt(
        &self,
        files: &[ReviewFile],
        checks: &[Check],
        base_prompt: &str,
        opts: &ReviewOptions,
    ) -> String {
        let turns = self.turn_limit(opts);
        let diff = files
            .iter()
            .filter(|file| matches!(self, Self::Integration) || self.includes(file, checks))
            .map(|file| file.patch.as_str())
            .collect::<String>();
        match self {
            Self::File(file) => build_main_pass_prompt(
                Some(&file.path),
                &diff,
                base_prompt,
                opts.instructions.as_deref(),
                turns,
            ),
            Self::Integration => {
                let mut context = String::from("Look for regressions that depend on interactions between files. Report issues attributable to these selected paths:\n");
                for file in files.iter().filter(|file| file.selected) {
                    let _ = writeln!(context, "- {:?}", file.path);
                }
                build_main_pass_prompt(
                    None,
                    &diff,
                    base_prompt,
                    Some(&format!(
                        "{}\n{context}",
                        opts.instructions.as_deref().unwrap_or("")
                    )),
                    turns,
                )
            }
            Self::Check(check) => {
                build_check_prompt(check, &diff, opts.instructions.as_deref(), turns)
            }
        }
    }

    fn turn_limit(&self, opts: &ReviewOptions) -> usize {
        match self {
            Self::Check(check) => check.resolved_turn_limit(opts.default_turn_limit),
            _ => resolve_main_turn_limit(opts.default_turn_limit),
        }
    }

    async fn run(
        &self,
        workers: &ReviewWorkerPool,
        files: &[ReviewFile],
        checks: &[Check],
        base_prompt: &str,
        opts: &ReviewOptions,
    ) -> Result<Vec<Finding>> {
        let (model, default_severity, name) = match self {
            Self::Check(check) => (
                resolve_check_model(check, opts),
                check.severity_default.as_deref().unwrap_or("medium"),
                check.name.clone(),
            ),
            _ => (opts.default_model.clone(), "medium", "main".into()),
        };
        let label = self.label();
        let prompt = self.prompt(files, checks, base_prompt, opts);
        let output = workers
            .run(
                &prompt,
                &label,
                opts.provider.as_deref(),
                model.as_deref(),
                self.turn_limit(opts),
            )
            .await?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            bail!(
                "{label} exited with {}: {}",
                output.status,
                truncate(&stderr, 500)
            );
        }
        let output = String::from_utf8_lossy(&output.stdout);
        parse_findings(&output)?
            .into_iter()
            .map(|finding| {
                if !files
                    .iter()
                    .any(|file| file.path == finding.path && self.includes(file, checks))
                {
                    bail!(
                        "finding references a path outside this review job: {:?}",
                        finding.path
                    );
                }
                Ok(Finding {
                    severity: finding
                        .severity
                        .unwrap_or_else(|| default_severity.to_string()),
                    path: finding.path,
                    line_start: finding.line_start,
                    line_end: finding.line_end,
                    summary: finding.summary,
                    check: name.clone(),
                })
            })
            .collect()
    }
}

pub(super) fn plan<'a>(
    files: &'a [ReviewFile],
    checks: &'a [Check],
    checks_only: bool,
) -> Vec<ReviewJob<'a>> {
    let mut jobs = Vec::new();
    if !checks_only {
        jobs.extend(
            files
                .iter()
                .filter(|file| file.selected)
                .map(ReviewJob::File),
        );
        if files.len() > 1 {
            jobs.push(ReviewJob::Integration);
        }
    }
    jobs.extend(
        checks
            .iter()
            .map(ReviewJob::Check)
            .filter(|job| files.iter().any(|file| job.includes(file, checks))),
    );
    jobs
}

pub(super) async fn run_review_jobs(
    jobs: Vec<ReviewJob<'_>>,
    files: &[ReviewFile],
    checks: &[Check],
    base_prompt: &str,
    opts: &ReviewOptions,
    workers: &ReviewWorkerPool,
    min_severity: Severity,
) -> Result<()> {
    let count = jobs.len();
    let mut results = stream::iter(jobs)
        .map(|job| async move {
            let result = job.run(workers, files, checks, base_prompt, opts).await;
            (job, result)
        })
        .buffer_unordered(MAX_WORKERS);
    let mut failed = 0;
    let mut emitted = 0;
    while let Some((job, result)) = results.next().await {
        match result {
            Ok(findings) => emitted += emit_findings(&findings, min_severity),
            Err(error) => {
                failed += 1;
                let label = format!("{} {}", job.heading(), job.label());
                eprintln!("gosling review: {label} failed: {error:#}");
                let check = match &job {
                    ReviewJob::Check(check) => check.name.clone(),
                    _ => format!("main:{}", job.label()),
                };
                emit_findings(
                    &[check_failure_finding(
                        &check,
                        &format!("{label}: {error:#}"),
                    )],
                    Severity::Low,
                );
            }
        }
    }
    if failed > 0 {
        bail!("Incomplete review: {failed} of {count} review jobs failed");
    }
    if !opts.quiet {
        eprintln!("gosling review: emitted {emitted} finding(s) from {count} review jobs");
    }
    Ok(())
}

/// Resolve which model a check should run on.
///
/// Precedence (most specific wins):
/// 1. `--override-model` always wins.
/// 2. If the user picked an explicit `--provider` on the CLI, drop the
///    per-check `model:` declaration entirely. The per-check model is
///    almost always pinned to a specific provider (e.g. a check that
///    asks for `gosling-claude-4-sonnet` would 404 against Google's API),
///    so silently inheriting it across providers makes targeted reruns
///    fail. Use `--model` if set, otherwise fall through to the
///    selected provider's default.
/// 3. Per-check `model:` from frontmatter.
/// 4. `--model` (or the agent default).
fn resolve_check_model(check: &Check, opts: &ReviewOptions) -> Option<String> {
    if let Some(o) = opts.override_model.as_deref() {
        return Some(o.to_string());
    }
    if opts.provider.is_some() {
        return opts.default_model.clone();
    }
    if let Some(m) = check.model.as_deref() {
        return Some(m.to_string());
    }
    opts.default_model.clone()
}

/// Resolve the turn limit for a main-pass subprocess.
///
/// Uses `gosling review --turn-limit` when set, otherwise
/// [`DEFAULT_CHECK_TURN_LIMIT`].
fn resolve_main_turn_limit(default_turn_limit: Option<usize>) -> usize {
    default_turn_limit.unwrap_or(DEFAULT_CHECK_TURN_LIMIT)
}

/// Prompt section telling review subprocesses about the `--max-turns`
/// cap enforced by gosling. Without this, models routinely burn turns on
/// tool loops and return nothing when the limit stops the session.
fn build_subprocess_turn_budget_section(max_turns: usize) -> String {
    format!(
        "## Turn budget\n\n\
         You may take at most {max_turns} agent turns (model/tool iterations) in this run. \
         gosling enforces this via `--max-turns`; when you exhaust it, the session stops and \
         any findings not yet emitted as JSON are lost.\n\n\
         Plan for the limit:\n\
         - As turns run low, stop exploring and return JSON with the findings you have verified.\n\
         - Always emit valid JSON (`{{\"findings\":[...]}}` or `{{\"findings\":[]}}`) before \
           the turn limit — an empty or missing response counts as failure.\n\n"
    )
}

/// Build the strict, JSON-only prompt sent to one main-pass
/// subprocess. The base prompt (custom or
/// [`DEFAULT_REVIEW_PROMPT`]) supplies the reviewer voice; we then
/// pin the file under review and force a `{"findings": [...]}`
/// response so the orchestrator's parser can pick it up reliably.
fn build_main_pass_prompt(
    path: Option<&str>,
    file_diff: &str,
    base_prompt: &str,
    instructions: Option<&str>,
    max_turns: usize,
) -> String {
    let mut s = String::new();
    s.push_str(base_prompt.trim_end());
    s.push_str("\n\n");
    if let Some(text) = instructions {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            s.push_str("## Reviewer instructions\n\n");
            s.push_str(trimmed);
            s.push_str("\n\n");
        }
    }
    s.push_str(&build_subprocess_turn_budget_section(max_turns));
    if let Some(path) = path {
        s.push_str("## File under review\n\n");
        let _ = writeln!(s, "Path: `{}`\n", path.escape_debug());
    } else {
        s.push_str("## Cross-file review\n\n");
    }
    s.push_str(
        "Review changes in the requested scope. Walk added, modified, and deleted lines. \
         Do not flag pre-existing code shown for context (lines beginning with a space). \
         Use post-change line numbers. Use 0 for both line fields when an issue has no post-change line.\n\n",
    );
    s.push_str(
        "## Output\n\nReturn ONLY valid JSON with this exact schema:\n\n\
{\n  \"findings\": [\n    {\n      \"severity\": \"low|medium|high|critical\",\n      \"path\": \"relative/path/to/file\",\n      \"line_start\": 10,\n      \"line_end\": 12,\n      \"summary\": \"One-paragraph actionable explanation of the issue and the fix\"\n    }\n  ]\n}\n\nIf there are no real issues, return:\n{\"findings\":[]}\n\nDo NOT include any text before or after the JSON. Do NOT wrap the JSON in code fences.\n\n",
    );
    s.push_str("## Diff\n\n```diff\n");
    s.push_str(file_diff.trim_end_matches('\n'));
    s.push_str("\n```\n");
    s
}

/// Build the strict, tool-free prompt sent to one check subprocess.
///
/// Shape matches the prompt format Amp-authored checks already expect,
/// so a check written for `amp review` runs the same way under
/// `gosling review`.
fn build_check_prompt(
    check: &Check,
    diff: &str,
    instructions: Option<&str>,
    max_turns: usize,
) -> String {
    let mut s = String::new();
    s.push_str("You are running an automated code review check.\n\n");
    s.push_str(&format!("Check name: {}\n", check.name));
    if let Some(d) = check.description.as_deref() {
        if !d.is_empty() {
            s.push_str(&format!("Description: {}\n", d));
        }
    }
    if let Some(sev) = check.severity_default.as_deref() {
        if !sev.is_empty() {
            s.push_str(&format!("Default severity: {}\n", sev));
        }
    }
    if let Some(text) = instructions {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            s.push_str("\nReviewer instructions:\n");
            s.push_str(trimmed);
            s.push('\n');
        }
    }
    s.push('\n');
    s.push_str(&build_subprocess_turn_budget_section(max_turns));
    s.push_str("Review ONLY the git diff provided below.\n");
    s.push_str("Do not ask for missing context.\n");
    s.push_str("Use repo-relative file paths.\n");
    s.push_str("Use post-change line numbers from the diff.\n");
    s.push_str("If you cannot map an issue to a specific line range in the diff, use line_start: 0 and line_end: 0.\n");
    s.push_str("Review additions, modifications, and deletions. Attribute findings to the changed file even when the problem is a missing line.\n\n");
    s.push_str(
        "Return ONLY valid JSON with this exact schema:\n\
{\n  \"findings\": [\n    {\n      \"severity\": \"low|medium|high|critical\",\n      \"path\": \"relative/path/to/file\",\n      \"line_start\": 10,\n      \"line_end\": 12,\n      \"summary\": \"One-sentence actionable issue\"\n    }\n  ]\n}\n\nIf there are no issues, return:\n{\"findings\":[]}\n\nDo NOT include any text before or after the JSON. Do NOT wrap the JSON in code fences.\n\n",
    );
    s.push_str("Check instructions:\n\n");
    s.push_str(check.body.trim());
    s.push_str("\n\nDiff:\n\n```diff\n");
    s.push_str(diff.trim_end_matches('\n'));
    s.push_str("\n```\n");
    s
}

/// Pull the `findings` array out of an LLM response, tolerating code
/// fences and stray text the model occasionally inserts.
fn parse_findings(output: &str) -> Result<Vec<RawFinding>> {
    let stripped = strip_code_fences(output.trim());
    let json = extract_json_object(&stripped).unwrap_or(stripped);
    let resp: FindingsResponse = serde_json::from_str(&json)
        .with_context(|| format!("parse check JSON: {}", truncate(&json, 500)))?;
    for finding in &resp.findings {
        if finding.path.trim().is_empty()
            || finding.summary.trim().is_empty()
            || finding.line_start < 0
            || finding.line_end < finding.line_start
            || (finding.line_start == 0 && finding.line_end != 0)
        {
            bail!("review worker returned a finding with a missing path, missing summary, or invalid line range");
        }
    }
    Ok(resp.findings)
}

fn strip_code_fences(s: &str) -> String {
    let s = s.trim();
    if let Some(after_open) = s.strip_prefix("```") {
        let after_first_line = after_open
            .split_once('\n')
            .map(|(_, rest)| rest)
            .unwrap_or("");
        let trimmed_close = after_first_line
            .rsplit_once("```")
            .map(|(before, _)| before)
            .unwrap_or(after_first_line);
        return trimmed_close.trim().to_string();
    }
    s.to_string()
}

#[allow(clippy::string_slice)]
fn extract_json_object(s: &str) -> Option<String> {
    // The structural characters we scan for (`"`, `\`, `{`, `}`) are
    // single-byte ASCII, so iterating char-by-char with byte offsets via
    // `char_indices` is safe even when the LLM's chatter around the JSON
    // contains multi-byte characters. The two slice operations below
    // (`s[start..]` and `s[start..=abs]`) only ever land on UTF-8 char
    // boundaries because `start` is from `find('{')` and `abs` is from
    // `char_indices`, both of which yield boundary offsets.
    let start = s.find('{')?;
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escaped = false;
    for (i, ch) in s[start..].char_indices() {
        let abs = start + i;
        if escaped {
            escaped = false;
            continue;
        }
        if in_string {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(s[start..=abs].to_string());
                }
            }
            _ => {}
        }
    }
    None
}

#[allow(clippy::string_slice)]
fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    // Find the largest char boundary at or before `max` so we never
    // bisect a multi-byte UTF-8 sequence (this string is usually a model
    // error / response excerpt).
    let mut cut = max;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}…", &s[..cut])
}

/// Emit findings as JSONL (one object per line) to stdout, matching
/// the format the in-process path produces. Findings whose severity
/// ranks below `min_severity` are suppressed; this mirrors Amp's
/// behavior of hiding `low` from the review output by default.
pub fn emit_findings(findings: &[Finding], min_severity: Severity) -> usize {
    let mut emitted = 0usize;
    for f in findings {
        if Severity::parse(&f.severity) < min_severity {
            continue;
        }
        // serde_json::to_string never fails for these owned strings.
        if let Ok(line) = serde_json::to_string(f) {
            println!("{line}");
            emitted += 1;
        }
    }
    emitted
}

/// Severity floor for finding display. Mirrors Amp's CLI behavior of
/// hiding `low` by default; pass `--severity low` to surface them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Low = 0,
    Medium = 1,
    High = 2,
    Critical = 3,
}

impl Severity {
    /// Parse a severity string from a finding (`low`/`medium`/`high`/
    /// `critical`). Unrecognized strings are treated as `Medium` so
    /// odd-but-non-trivial findings still surface.
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "low" | "info" | "note" => Severity::Low,
            "high" => Severity::High,
            "critical" | "crit" | "blocker" => Severity::Critical,
            _ => Severity::Medium,
        }
    }
}

impl std::str::FromStr for Severity {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "low" => Ok(Severity::Low),
            "medium" | "med" => Ok(Severity::Medium),
            "high" => Ok(Severity::High),
            "critical" => Ok(Severity::Critical),
            other => Err(format!(
                "unknown severity '{other}' (expected one of: low, medium, high, critical)"
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    // A failed check used to produce an empty result, which `emit_findings`
    // renders identically to a clean check (AOC-GOS-003).
    #[test]
    fn a_failed_check_is_emitted_rather_than_read_as_clean() {
        let finding = check_failure_finding("secrets", "spawn failed: ENOENT");
        assert_eq!(finding.severity, "high");
        assert_eq!(finding.check, "secrets");
        assert!(finding.summary.contains("did not run"));
        assert!(finding.summary.contains("ENOENT"));

        let emitted = emit_findings(&[finding], Severity::Medium);
        assert_eq!(
            emitted, 1,
            "a degraded check must survive the severity floor"
        );
    }

    fn ck(name: &str) -> Check {
        Check {
            name: name.to_string(),
            description: Some("desc".into()),
            model: None,
            turn_limit: None,
            tools: None,
            severity_default: None,
            path: PathBuf::from(format!("/.agents/checks/{name}.md")),
            scope_dir: String::new(),
            body: "look for bugs".into(),
        }
    }

    #[test]
    fn check_prompt_is_strict_and_diff_aware() {
        let p = build_check_prompt(&ck("perf"), "diff content", None, DEFAULT_CHECK_TURN_LIMIT);
        assert!(p.contains("automated code review check"));
        assert!(p.contains("Check name: perf"));
        assert!(p.contains("```diff\ndiff content\n```"));
        assert!(p.contains("Return ONLY valid JSON"));
        assert!(p.contains("look for bugs"));
        assert!(!p.contains("Reviewer instructions"));
    }

    #[test]
    fn check_prompt_covers_deleted_lines() {
        let p = build_check_prompt(&ck("perf"), "diff content", None, DEFAULT_CHECK_TURN_LIMIT);
        assert!(p.contains("additions, modifications, and deletions"));
        assert!(p.contains("when the problem is a missing line"));
    }

    #[test]
    fn check_prompt_includes_reviewer_instructions_when_provided() {
        let p = build_check_prompt(
            &ck("perf"),
            "diff content",
            Some("This is a refactor; flag any behavior change."),
            DEFAULT_CHECK_TURN_LIMIT,
        );
        assert!(p.contains("Reviewer instructions:"));
        assert!(p.contains("flag any behavior change"));
    }

    #[test]
    fn check_prompt_skips_blank_reviewer_instructions() {
        let p = build_check_prompt(
            &ck("perf"),
            "diff content",
            Some("   \n  "),
            DEFAULT_CHECK_TURN_LIMIT,
        );
        assert!(!p.contains("Reviewer instructions"));
    }

    #[test]
    fn check_prompt_includes_turn_budget() {
        let p = build_check_prompt(&ck("perf"), "diff content", None, 12);
        assert!(p.contains("## Turn budget"));
        assert!(p.contains("at most 12 agent turns"));
        assert!(p.contains("--max-turns"));
    }

    #[test]
    fn resolve_main_turn_limit_uses_cli_default_or_fallback() {
        assert_eq!(resolve_main_turn_limit(Some(40)), 40);
        assert_eq!(resolve_main_turn_limit(None), DEFAULT_CHECK_TURN_LIMIT);
    }

    #[test]
    fn parse_findings_accepts_bare_json() {
        let raw = r#"{"findings":[{"severity":"high","path":"a.py","line_start":1,"line_end":2,"summary":"bad"}]}"#;
        let f = parse_findings(raw).unwrap();
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].path, "a.py");
    }

    #[test]
    fn parse_findings_rejects_incomplete_records() {
        for response in [
            r#"{"findings":[{}]}"#,
            r#"{"findings":[{"path":"a.py","line_start":0,"line_end":2,"summary":"example"}]}"#,
            r#"{"findings":[{"path":"a.py","line_start":0,"line_end":0,"summary":" "}]}"#,
        ] {
            assert!(parse_findings(response).is_err());
        }
    }

    #[test]
    fn parse_findings_strips_code_fences() {
        let raw = "```json\n{\"findings\":[]}\n```";
        let f = parse_findings(raw).unwrap();
        assert!(f.is_empty());
    }

    #[test]
    fn parse_findings_extracts_object_when_model_adds_chatter() {
        let raw =
            "Sure, here are the findings:\n{\"findings\":[]}\n\nLet me know if you need more.";
        let f = parse_findings(raw).unwrap();
        assert!(f.is_empty());
    }

    #[test]
    fn extract_json_object_respects_string_braces() {
        let raw = r#"{"a": "value with } brace", "b": 1}"#;
        let extracted = extract_json_object(raw).unwrap();
        assert_eq!(extracted, raw);
    }

    #[test]
    fn resolve_check_model_prefers_override() {
        let check = ck("perf");
        let mut c = check.clone();
        c.model = Some("per-check".into());
        let opts = ReviewOptions {
            override_model: Some("OVERRIDE".into()),
            default_model: Some("default".into()),
            ..ReviewOptions::default()
        };
        assert_eq!(resolve_check_model(&c, &opts).as_deref(), Some("OVERRIDE"));
    }

    #[test]
    fn resolve_check_model_falls_through_to_per_check_then_default() {
        let mut c = ck("perf");
        c.model = Some("per-check".into());
        let opts = ReviewOptions {
            default_model: Some("default".into()),
            ..ReviewOptions::default()
        };
        assert_eq!(resolve_check_model(&c, &opts).as_deref(), Some("per-check"));

        let c = ck("perf");
        let opts = ReviewOptions {
            default_model: Some("default".into()),
            ..ReviewOptions::default()
        };
        assert_eq!(resolve_check_model(&c, &opts).as_deref(), Some("default"));
    }

    #[test]
    fn severity_orders_correctly() {
        assert!(Severity::Low < Severity::Medium);
        assert!(Severity::Medium < Severity::High);
        assert!(Severity::High < Severity::Critical);
    }

    #[test]
    fn severity_parse_from_finding_string_is_lenient() {
        assert_eq!(Severity::parse("low"), Severity::Low);
        assert_eq!(Severity::parse("LOW"), Severity::Low);
        assert_eq!(Severity::parse("info"), Severity::Low);
        assert_eq!(Severity::parse("note"), Severity::Low);
        assert_eq!(Severity::parse("medium"), Severity::Medium);
        assert_eq!(Severity::parse("high"), Severity::High);
        assert_eq!(Severity::parse("critical"), Severity::Critical);
        assert_eq!(Severity::parse("blocker"), Severity::Critical);
        // Unknown strings default to Medium so they still surface.
        assert_eq!(Severity::parse("weird"), Severity::Medium);
        assert_eq!(Severity::parse(""), Severity::Medium);
    }

    #[test]
    fn severity_from_str_strict_for_cli() {
        use std::str::FromStr;
        assert_eq!(Severity::from_str("low").unwrap(), Severity::Low);
        assert_eq!(Severity::from_str("MEDIUM").unwrap(), Severity::Medium);
        assert_eq!(Severity::from_str("med").unwrap(), Severity::Medium);
        assert_eq!(Severity::from_str("high").unwrap(), Severity::High);
        assert_eq!(Severity::from_str("critical").unwrap(), Severity::Critical);
        assert!(Severity::from_str("info").is_err());
        assert!(Severity::from_str("").is_err());
    }

    #[test]
    fn resolve_check_model_cli_provider_wins_over_per_check_model() {
        let mut c = ck("perf");
        c.model = Some("gosling-claude-4-sonnet".into()); // wrong provider
        let opts = ReviewOptions {
            provider: Some("google".into()),
            default_model: Some("gemini-3.1-pro-preview".into()),
            ..ReviewOptions::default()
        };
        assert_eq!(
            resolve_check_model(&c, &opts).as_deref(),
            Some("gemini-3.1-pro-preview")
        );
    }

    #[test]
    fn resolve_check_model_cli_provider_alone_drops_per_check_model() {
        // `--provider google` without `--model`: a per-check model pinned
        // to a Claude/Databricks model would 404 against Google. Drop it.
        let mut c = ck("perf");
        c.model = Some("gosling-claude-4-sonnet".into());
        let opts = ReviewOptions {
            provider: Some("google".into()),
            default_model: None,
            ..ReviewOptions::default()
        };
        assert_eq!(resolve_check_model(&c, &opts), None);
    }

    #[test]
    fn main_pass_prompt_pins_file_and_demands_strict_json() {
        let p = build_main_pass_prompt(
            Some("src/foo.rs"),
            "diff --git a/src/foo.rs b/src/foo.rs\n@@ -1 +1 @@\n-old\n+new\n",
            "BASE PROMPT",
            None,
            DEFAULT_CHECK_TURN_LIMIT,
        );
        assert!(p.starts_with("BASE PROMPT"));
        assert!(p.contains("Path: `src/foo.rs`"));
        assert!(p.contains("Walk added, modified, and deleted lines"));
        assert!(p.contains("\"findings\""));
        assert!(p.contains("Return ONLY valid JSON"));
        assert!(p.contains("Do NOT include any text before or after the JSON"));
        assert!(p.contains("```diff\ndiff --git a/src/foo.rs"));
        assert!(!p.contains("Reviewer instructions"));
    }

    #[test]
    fn main_pass_prompt_includes_reviewer_instructions_when_provided() {
        let p = build_main_pass_prompt(
            Some("src/foo.rs"),
            "diff body",
            "BASE",
            Some("PR is a refactor; flag behavior changes."),
            DEFAULT_CHECK_TURN_LIMIT,
        );
        assert!(p.contains("## Reviewer instructions"));
        assert!(p.contains("flag behavior changes"));
    }

    #[test]
    fn main_pass_prompt_skips_blank_reviewer_instructions() {
        let p = build_main_pass_prompt(
            Some("src/foo.rs"),
            "diff body",
            "BASE",
            Some("   \n  \t\n"),
            DEFAULT_CHECK_TURN_LIMIT,
        );
        assert!(!p.contains("Reviewer instructions"));
    }

    #[test]
    fn main_pass_prompt_includes_turn_budget() {
        let p = build_main_pass_prompt(Some("src/foo.rs"), "diff body", "BASE", None, 18);
        assert!(p.contains("## Turn budget"));
        assert!(p.contains("at most 18 agent turns"));
    }
}
