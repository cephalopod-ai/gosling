use anyhow::{anyhow, bail, Context, Result};
use std::fs;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::session::{build_session, SessionBuilderConfig};

use gosling::checks::{discover, DiscoveredReview};

use super::orchestrator::{plan, run_review_jobs, ReviewJob, Severity};
use super::prompt::{build_review_prompt, DEFAULT_REVIEW_PROMPT};
use super::worker::ReviewWorkerPool;

/// Options for `gosling review`.
#[derive(Debug, Clone, Default)]
pub struct ReviewOptions {
    /// Diff range to review (e.g. `main...HEAD`). When `None`, falls back to
    /// the working tree versus HEAD.
    pub range: Option<String>,
    /// Path to a markdown file with a custom base review prompt. Overrides the
    /// embedded default prompt entirely.
    pub prompt_file: Option<PathBuf>,
    /// Default model used for the main review agent and for any check that
    /// does not declare its own `model:`.
    pub default_model: Option<String>,
    /// Provider for the main review agent.
    pub provider: Option<String>,
    /// Force every discovered check to run with this model, regardless of
    /// the check's own `model:` field.
    pub override_model: Option<String>,
    /// Default `turn-limit` for orchestrated main-pass subprocesses and for
    /// checks that do not declare their own. Does not cap the legacy
    /// `--no-orchestrate` in-process main agent.
    pub default_turn_limit: Option<usize>,
    /// Print the assembled prompt and discovered checks instead of dispatching
    /// the review.
    pub dry_run: bool,
    /// Suppress non-result output from the underlying agent.
    pub quiet: bool,
    /// Disable the Rust-driven parallel orchestrator and fall back to the
    /// single-prompt path that asks the main agent to delegate checks via
    /// `delegate(... async: true ...)`. Useful when comparing against the
    /// in-process behavior or running on a model that handles dispatch
    /// reliably on its own.
    pub no_orchestrate: bool,
    /// Additional free-form instructions to prepend to the review (PR
    /// intent, commit-message context, etc.). Surfaced to both the main
    /// agent and every check subprocess.
    pub instructions: Option<String>,
    /// Restrict the review to a specific set of files (repo-relative).
    /// When non-empty, the diff sent to the agent is filtered to only
    /// include hunks for these paths.
    pub files: Vec<String>,
    /// Only run checks whose `name` is in this list. Empty means run all
    /// discovered checks (the default).
    pub check_filter: Vec<String>,
    /// Alternate directory to search for `.agents/checks/*.md` instead of
    /// the repo root.
    pub check_scope: Option<PathBuf>,
    /// Skip the main correctness pass and only run check subagents.
    pub checks_only: bool,
    /// Print only the diff summary; skip the full review.
    pub summary_only: bool,
    /// Minimum severity to display from check findings. Defaults to
    /// `medium`, matching Amp's CLI behavior of hiding `low` from
    /// the review output.
    pub severity: String,
}

/// Entry point for the `gosling review` subcommand.
pub async fn handle_review(opts: ReviewOptions) -> Result<()> {
    // The range is passed to `git diff` before any `--`, so a leading dash
    // would be read as an option such as `--output=<file>`. (SEC-GOS-014)
    if let Some(range) = opts.range.as_deref().filter(|range| range.starts_with('-')) {
        bail!("--range: expected a revision range, got option-like value '{range}'");
    }
    let repo_root = find_repo_root().context("not inside a git repository")?;
    let review_workers = ReviewWorkerPool::new(repo_root.clone());

    // Validate `--severity` once, up front, so a bogus value fails fast
    // regardless of which orchestration path we end up taking.
    let sev_str = if opts.severity.is_empty() {
        "medium"
    } else {
        opts.severity.as_str()
    };
    let min_sev: Severity = sev_str
        .parse()
        .map_err(|e: String| anyhow!("--severity: {e}"))?;

    let range = opts.range.as_deref();
    if opts.summary_only {
        let summary = git_diff(&repo_root, range, &opts.files, &["--stat"])?;
        let untracked = if range.is_none() {
            untracked_files(&repo_root, &opts.files)?
        } else {
            Vec::new()
        };
        if summary.trim().is_empty() && untracked.is_empty() {
            eprintln!("gosling review: no changes to review");
        } else {
            print!("{summary}");
            for path in untracked {
                println!(" Untracked: {path:?}");
            }
        }
        return Ok(());
    }

    let discovery_root = opts
        .check_scope
        .as_deref()
        .map(|path| {
            path.canonicalize()
                .with_context(|| format!("invalid check scope {}", path.display()))
        })
        .transpose()?
        .unwrap_or_else(|| repo_root.clone());
    if !discovery_root.is_dir() {
        bail!(
            "Check scope is not a directory: {}",
            discovery_root.display()
        );
    }

    let mut files = if opts.checks_only && !opts.files.is_empty() {
        collect_selected_changes(&repo_root, range, &opts.files)?
    } else {
        let mut files = collect_diff(&repo_root, range, &[])?;
        if range.is_none() {
            append_untracked(&repo_root, &mut files, &untracked_files(&repo_root, &[])?)?;
        }
        files
    };
    if !opts.files.is_empty() {
        let selected_raw = git_diff(&repo_root, range, &opts.files, &["--raw", "-z"])?;
        let mut selected: std::collections::HashSet<_> = split_raw_diff(&selected_raw)?
            .0
            .into_iter()
            .map(|(path, _)| path)
            .collect();
        if range.is_none() {
            selected.extend(untracked_files(&repo_root, &opts.files)?);
        }
        for file in &mut files {
            file.selected = selected.contains(&file.path)
                || file
                    .source
                    .as_ref()
                    .is_some_and(|source| selected.contains(source));
        }
    }
    if !files.iter().any(|file| file.selected) {
        eprintln!("gosling review: no changes to review");
        return Ok(());
    }

    for file in files.iter_mut().filter(|file| file.selected) {
        file.scoped_path = path_in_scope(&repo_root, &discovery_root, &file.path);
    }
    let touched: Vec<_> = files
        .iter()
        .filter_map(|file| file.scoped_path.clone())
        .collect();
    let discovered = discover(&discovery_root, &touched)?;
    for name in &opts.check_filter {
        if !discovered.checks.iter().any(|check| {
            &check.name == name
                && touched
                    .iter()
                    .any(|path| check.applies_to(path, &discovered.checks))
        }) {
            bail!("No applicable review check named {name:?}");
        }
    }
    let discovered = filter_checks(discovered, &opts.check_filter);
    if !opts.quiet {
        print_discovered_summary(&discovered);
    }

    let base_prompt = match &opts.prompt_file {
        Some(path) => fs::read_to_string(path)
            .with_context(|| format!("read --prompt file {}", path.display()))?,
        None => DEFAULT_REVIEW_PROMPT.to_string(),
    };

    if !opts.no_orchestrate || opts.checks_only {
        let jobs = plan(&files, &discovered.checks, opts.checks_only);
        if jobs.is_empty() {
            bail!("No review checks apply to the selected changes");
        }
        if opts.dry_run {
            for job in &jobs {
                println!(
                    "# {}: {}\n\n{}",
                    job.heading(),
                    job.label(),
                    job.prompt(&files, &discovered.checks, &base_prompt, &opts)
                );
            }
            print_orchestrated_summary(&jobs, opts.checks_only);
            return Ok(());
        }
        return run_review_jobs(
            jobs,
            &files,
            &discovered.checks,
            &base_prompt,
            &opts,
            &review_workers,
            min_sev,
        )
        .await;
    }

    let mut discovered = discovered;
    let check_body = discovered
        .checks
        .iter()
        .map(|check| {
            let paths = files
                .iter()
                .filter(|file| {
                    file.scoped_path
                        .as_deref()
                        .is_some_and(|path| check.applies_to(path, &discovered.checks))
                })
                .map(|file| format!("{:?}", file.path))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "Apply this check only to these changed files: {paths}\n\n{}",
                check.body
            )
        })
        .collect::<Vec<_>>();
    for (check, body) in discovered.checks.iter_mut().zip(check_body) {
        check.body = body;
    }
    let mut base_prompt = prepend_instructions(&base_prompt, opts.instructions.as_deref());
    if !opts.files.is_empty() {
        let selected = files
            .iter()
            .filter(|file| file.selected)
            .map(|file| format!("{:?}", file.path))
            .collect::<Vec<_>>()
            .join(", ");
        base_prompt.push_str(&format!(
            "\nOnly report findings on the selected paths: {selected}\n"
        ));
    }
    let diff = files
        .iter()
        .map(|file| file.patch.as_str())
        .collect::<String>();
    let prompt = build_review_prompt(
        &base_prompt,
        &discovered,
        &diff,
        opts.default_model.as_deref(),
        opts.override_model.as_deref(),
        opts.default_turn_limit,
    );
    if opts.dry_run {
        println!("{prompt}");
        return Ok(());
    }
    let mut session = build_session(SessionBuilderConfig {
        session_id: None,
        no_session: true,
        no_profile: true,
        builtins: vec!["developer".to_string(), "summon".to_string()],
        provider: opts.provider.clone(),
        model: opts.default_model.clone(),
        quiet: opts.quiet,
        output_format: "text".to_string(),
        ..SessionBuilderConfig::default()
    })
    .await;
    session.headless(prompt).await
}

/// Restrict a discovered review to the named checks (no-op when the
/// filter is empty). Mirrors `amp review --check-filter`.
fn filter_checks(discovered: DiscoveredReview, names: &[String]) -> DiscoveredReview {
    if names.is_empty() {
        return discovered;
    }
    let allow: std::collections::HashSet<&str> = names.iter().map(String::as_str).collect();
    DiscoveredReview {
        checks: discovered
            .checks
            .into_iter()
            .filter(|c| allow.contains(c.name.as_str()))
            .collect(),
    }
}

/// Prepend a free-form `--instructions <text>` block to the base prompt
/// so it is visible to both the main agent and (via the orchestrator)
/// every per-check subprocess.
fn prepend_instructions(base_prompt: &str, instructions: Option<&str>) -> String {
    match instructions {
        Some(text) if !text.trim().is_empty() => {
            format!(
                "## Reviewer instructions\n\n{}\n\n{}",
                text.trim(),
                base_prompt
            )
        }
        _ => base_prompt.to_string(),
    }
}

fn print_orchestrated_summary(jobs: &[ReviewJob<'_>], checks_only: bool) {
    let checks = jobs
        .iter()
        .filter(|job| matches!(job, ReviewJob::Check(_)))
        .count();
    println!("# orchestrator: {checks} check(s) would run as parallel subprocesses");
    if checks_only {
        println!("# orchestrator: main pass skipped (--checks-only)");
    } else {
        let files = jobs
            .iter()
            .filter(|job| matches!(job, ReviewJob::File(_)))
            .count();
        println!(
            "# orchestrator: main pass would run {files} subprocess(es), one per touched file"
        );
        if jobs.iter().any(|job| matches!(job, ReviewJob::Integration)) {
            println!("# orchestrator: one additional cross-file subprocess would run");
        }
    }
}

fn print_discovered_summary(d: &DiscoveredReview) {
    if d.checks.is_empty() {
        eprintln!("gosling review: no checks or REVIEW.md rules discovered");
        return;
    }
    eprintln!("gosling review: discovered {} check(s):", d.checks.len());
    for c in &d.checks {
        let scope = if c.scope_dir.is_empty() {
            "<root>"
        } else {
            &c.scope_dir
        };
        eprintln!("  - {} (scope: {})", c.name, scope);
    }
}

fn find_repo_root() -> Result<PathBuf> {
    let out = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .context("failed to invoke git")?;
    if !out.status.success() {
        bail!(
            "git rev-parse --show-toplevel failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let path = String::from_utf8(out.stdout)?;
    Ok(PathBuf::from(path.strip_suffix('\n').unwrap_or(&path)))
}

const MAX_DIFF_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug)]
pub(super) struct ReviewFile {
    pub path: String,
    pub source: Option<String>,
    pub patch: String,
    pub selected: bool,
    pub scoped_path: Option<String>,
}

fn git_command(repo_root: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.current_dir(repo_root)
        .args(["-c", "core.quotePath=off"]);
    cmd
}

fn read_git(mut cmd: Command) -> Result<(std::process::ExitStatus, Vec<u8>, String)> {
    let mut stderr = tempfile::tempfile()?;
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(stderr.try_clone()?)
        .spawn()?;
    let mut output = Vec::new();
    let read = child
        .stdout
        .take()
        .expect("git stdout is piped")
        .take(MAX_DIFF_BYTES as u64 + 1)
        .read_to_end(&mut output);
    if read.is_err() || output.len() > MAX_DIFF_BYTES {
        let _ = child.kill();
    }
    let status = child.wait()?;
    read?;
    if output.len() > MAX_DIFF_BYTES {
        bail!("Git output exceeds the review size limit of {MAX_DIFF_BYTES} bytes");
    }
    stderr.rewind()?;
    let mut diagnostic = Vec::new();
    stderr.take(8192).read_to_end(&mut diagnostic)?;
    Ok((
        status,
        output,
        String::from_utf8_lossy(&diagnostic).into_owned(),
    ))
}

fn git_diff(
    repo_root: &Path,
    range: Option<&str>,
    files: &[String],
    format: &[&str],
) -> Result<String> {
    let run = |base: &str| {
        let mut cmd = git_command(repo_root);
        cmd.args([
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--no-relative",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--submodule=short",
            "--line-prefix=",
            "--output-indicator-new=+",
            "--output-indicator-old=-",
            "--output-indicator-context= ",
        ])
        .args(format)
        .arg(base)
        .arg("--")
        .args(files);
        read_git(cmd)
    };
    let result = run(range.unwrap_or("HEAD"))?;
    let (status, stdout, stderr) = if range.is_none() && !result.0.success() {
        let mut head = git_command(repo_root);
        head.args(["rev-parse", "--verify", "--quiet", "HEAD"]);
        if read_git(head)?.0.success() {
            result
        } else {
            let mut hash = git_command(repo_root);
            hash.args(["hash-object", "-t", "tree", "--stdin"]);
            let (status, hash, stderr) = read_git(hash)?;
            if !status.success() {
                bail!("could not determine the empty Git tree: {stderr}");
            }
            run(std::str::from_utf8(&hash)?.trim_end())?
        }
    } else {
        result
    };
    if !status.success() {
        bail!("git diff failed: {stderr}");
    }
    String::from_utf8(stdout).context("git diff returned non-UTF-8 output")
}

fn collect_diff(
    repo_root: &Path,
    range: Option<&str>,
    files: &[String],
) -> Result<Vec<ReviewFile>> {
    let output = git_diff(repo_root, range, files, &["--raw", "-z", "--patch"])?;
    let (paths, patch) = split_raw_diff(&output)?;
    let chunks: Vec<_> = patch
        .match_indices("diff --git ")
        .filter_map(|(index, _)| {
            (index == 0 || patch.as_bytes()[index - 1] == b'\n').then_some(index)
        })
        .collect();
    if chunks.len() != paths.len() {
        bail!(
            "Git returned {} changed paths and {} patch sections. Review coverage is incomplete.",
            paths.len(),
            chunks.len()
        );
    }
    paths
        .into_iter()
        .enumerate()
        .map(|(index, (path, source))| {
            let end = chunks.get(index + 1).copied().unwrap_or(patch.len());
            Ok(ReviewFile {
                path,
                source,
                patch: patch
                    .get(chunks[index]..end)
                    .context("invalid Git patch section boundaries")?
                    .to_string(),
                selected: true,
                scoped_path: None,
            })
        })
        .collect()
}

/// Checks never read an unselected patch, so its size must not stop them. The
/// full path list is still needed: Git reports a rename only when it sees both
/// of its paths.
fn collect_selected_changes(
    repo_root: &Path,
    range: Option<&str>,
    selection: &[String],
) -> Result<Vec<ReviewFile>> {
    let list = |files: &[String]| -> Result<GitPaths> {
        let raw = git_diff(repo_root, range, files, &["--raw", "-z"])?;
        Ok(split_raw_diff(&raw)?.0)
    };
    let selected: std::collections::HashSet<_> =
        list(selection)?.into_iter().map(|(path, _)| path).collect();
    let paths: Vec<String> = list(&[])?
        .into_iter()
        .filter(|(path, source)| {
            selected.contains(path)
                || source
                    .as_ref()
                    .is_some_and(|source| selected.contains(source))
        })
        .flat_map(|(path, source)| std::iter::once(path).chain(source))
        .map(|path| format!(":(literal){path}"))
        .collect();

    let mut files = if paths.is_empty() {
        Vec::new()
    } else {
        collect_diff(repo_root, range, &paths)?
    };
    if range.is_none() {
        append_untracked(
            repo_root,
            &mut files,
            &untracked_files(repo_root, selection)?,
        )?;
    }
    Ok(files)
}

type GitPaths = Vec<(String, Option<String>)>;

fn split_raw_diff(mut output: &str) -> Result<(GitPaths, &str)> {
    let mut paths = Vec::new();
    while !output.is_empty() && !output.starts_with('\0') {
        let (header, rest) = output
            .split_once('\0')
            .context("missing raw diff header terminator")?;
        let status = header
            .split_whitespace()
            .last()
            .context("missing raw diff status")?;
        if !header.starts_with(':') {
            bail!("invalid raw diff header");
        }
        let (source, rest) = rest
            .split_once('\0')
            .context("missing raw diff path terminator")?;
        if status.starts_with(['R', 'C']) {
            let (path, rest) = rest
                .split_once('\0')
                .context("missing raw diff destination terminator")?;
            paths.push((path.to_string(), Some(source.to_string())));
            output = rest;
        } else {
            paths.push((source.to_string(), None));
            output = rest;
        }
    }
    Ok((paths, output.strip_prefix('\0').unwrap_or(output)))
}

fn untracked_files(repo_root: &Path, files: &[String]) -> Result<Vec<String>> {
    let mut cmd = git_command(repo_root);
    cmd.args(["ls-files", "--others", "--exclude-standard", "-z", "--"])
        .args(files);
    let (status, stdout, stderr) = read_git(cmd)?;
    if !status.success() {
        bail!("git ls-files failed: {stderr}");
    }
    Ok(String::from_utf8(stdout)?
        .split_terminator('\0')
        .map(str::to_string)
        .collect())
}

fn append_untracked(repo_root: &Path, diff: &mut Vec<ReviewFile>, paths: &[String]) -> Result<()> {
    let mut total_bytes: usize = diff.iter().map(|file| file.patch.len()).sum();
    for path in paths {
        let contents = gosling::workspace::read_bounded_regular_file(
            repo_root,
            Path::new(path),
            MAX_DIFF_BYTES,
        )
        .with_context(|| format!("read untracked path {path:?}"))?;
        let label = |prefix: &str| {
            let name = format!("{prefix}{path}");
            if name
                .chars()
                .any(|c| c.is_control() || matches!(c, '"' | '\\'))
            {
                format!("{name:?}")
            } else {
                name
            }
        };
        let mut patch = format!("diff --git {} {}\n", label("a/"), label("b/"));
        match contents {
            Some(bytes) => {
                patch.push_str("new file mode 100644\n");
                match std::str::from_utf8(&bytes)
                    .ok()
                    .filter(|text| !text.contains('\0'))
                {
                    Some(content) => {
                        patch.push_str(&format!("--- /dev/null\n+++ {}\n", label("b/")));
                        let line_count = content.lines().count();
                        if line_count > 0 {
                            patch.push_str(&format!("@@ -0,0 +1,{line_count} @@\n"));
                            for line in content.split_terminator('\n') {
                                patch.push('+');
                                patch.push_str(line);
                                patch.push('\n');
                            }
                            if !content.ends_with('\n') {
                                patch.push_str("\\ No newline at end of file\n");
                            }
                        }
                    }
                    None => patch.push_str("Binary file added\n"),
                }
            }
            None => patch.push_str("Untracked symbolic link or special file; contents omitted\n"),
        }
        total_bytes += patch.len();
        if total_bytes > MAX_DIFF_BYTES {
            bail!("Combined patch exceeds the review size limit of {MAX_DIFF_BYTES} bytes");
        }
        diff.push(ReviewFile {
            path: path.clone(),
            source: None,
            patch,
            selected: true,
            scoped_path: None,
        });
    }
    Ok(())
}

fn path_in_scope(repo_root: &Path, discovery_root: &Path, path: &str) -> Option<String> {
    match discovery_root.strip_prefix(repo_root) {
        Ok(prefix) => Path::new(path).strip_prefix(prefix).ok().map(|relative| {
            relative
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "/")
        }),
        Err(_) => Some(path.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gosling::checks::Check;
    use std::path::PathBuf;

    #[tokio::test]
    async fn option_like_range_is_rejected_before_reaching_git() {
        let error = handle_review(ReviewOptions {
            range: Some("--output=/tmp/gosling-review-range".to_string()),
            ..Default::default()
        })
        .await
        .unwrap_err();

        assert!(error.to_string().starts_with("--range:"), "{error}");
    }

    fn ck(name: &str) -> Check {
        Check {
            name: name.to_string(),
            description: None,
            model: None,
            turn_limit: None,
            tools: None,
            severity_default: None,
            path: PathBuf::from(format!("/.agents/checks/{name}.md")),
            scope_dir: String::new(),
            body: "body".into(),
        }
    }

    #[cfg(unix)]
    fn fixture_git(root: &Path, args: &[&str]) -> Vec<u8> {
        let output = git_command(root)
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    }

    #[cfg(unix)]
    #[test]
    fn collected_diff_matches_git_paths_and_patch_for_renames_and_copies() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fixture_git(root, &["init", "-q"]);
        fixture_git(root, &["config", "diff.renames", "copies"]);
        for (name, content) in [
            ("old.txt", "rename content\n"),
            ("source.txt", "copy content\n"),
            ("delete.txt", "deleted\n"),
            ("tab\tand\n雪.txt", "before\n"),
        ] {
            fs::write(root.join(name), content).unwrap();
        }
        fixture_git(root, &["add", "."]);
        fixture_git(root, &["commit", "-qm", "base"]);
        fs::rename(root.join("old.txt"), root.join("renamed.txt")).unwrap();
        fs::copy(root.join("source.txt"), root.join("copy.txt")).unwrap();
        fs::write(root.join("source.txt"), "copy content\nchanged\n").unwrap();
        fs::write(root.join("tab\tand\n雪.txt"), "after\n").unwrap();
        fs::remove_file(root.join("delete.txt")).unwrap();
        fs::write(root.join("binary.bin"), [0, 255]).unwrap();
        fixture_git(root, &["add", "."]);
        fs::write(root.join("untracked.txt"), "new\n").unwrap();

        for files in [
            vec![],
            vec!["renamed.txt".to_string()],
            vec!["missing.txt".to_string()],
        ] {
            for range in [None, Some("HEAD")] {
                let diff = collect_diff(root, range, &files).unwrap();
                let touched: Vec<_> = diff.iter().map(|file| file.path.clone()).collect();
                let patch: String = diff.iter().map(|file| file.patch.as_str()).collect();
                let mut names = vec!["diff", "--name-only", "-z", "HEAD", "--"];
                names.extend(files.iter().map(String::as_str));
                let expected: Vec<String> = String::from_utf8(fixture_git(root, &names))
                    .unwrap()
                    .split('\0')
                    .filter(|path| !path.is_empty())
                    .map(str::to_string)
                    .collect();
                assert_eq!(touched, expected);
                let mut args = vec!["diff", "HEAD", "--"];
                args.extend(files.iter().map(String::as_str));
                assert_eq!(patch, String::from_utf8(fixture_git(root, &args)).unwrap());
            }
        }
        let raw = fixture_git(root, &["diff", "--raw", "-z", "HEAD"]);
        let raw = String::from_utf8(raw).unwrap();
        assert!(raw.contains("R100\0old.txt\0renamed.txt\0"));
        assert!(raw.contains("C100\0source.txt\0copy.txt\0"));
        let untracked = untracked_files(root, &[]).unwrap();
        assert_eq!(untracked, ["untracked.txt"]);
        let mut files = Vec::new();
        append_untracked(root, &mut files, &untracked).unwrap();
        assert!(files[0].patch.contains("+new\n"));
    }

    #[cfg(unix)]
    #[test]
    fn untracked_diff_uses_link_metadata_without_reading_the_target() {
        use std::os::unix::fs::symlink;

        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("repo");
        fs::create_dir(&root).unwrap();
        let target = fixture.path().join("target");
        fs::write(&target, "OUTSIDE").unwrap();
        symlink(&target, root.join("link.txt")).unwrap();
        symlink(fixture.path(), root.join("link-dir")).unwrap();

        let mut diff = Vec::new();
        append_untracked(
            &root,
            &mut diff,
            &["link.txt".into(), "link-dir/target".into()],
        )
        .unwrap();
        for file in diff {
            assert!(file.patch.contains("contents omitted"));
            assert!(!file.patch.contains("OUTSIDE"));
        }
    }

    #[test]
    fn filter_checks_passes_through_when_filter_empty() {
        let d = DiscoveredReview {
            checks: vec![ck("perf"), ck("security")],
        };
        let out = filter_checks(d, &[]);
        assert_eq!(out.checks.len(), 2);
    }

    #[test]
    fn filter_checks_keeps_only_named_checks() {
        let d = DiscoveredReview {
            checks: vec![ck("perf"), ck("security"), ck("idempotency")],
        };
        let out = filter_checks(d, &["security".to_string(), "idempotency".to_string()]);
        let names: Vec<&str> = out.checks.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["security", "idempotency"]);
    }

    #[test]
    fn prepend_instructions_noop_when_none_or_empty() {
        assert_eq!(prepend_instructions("BASE", None), "BASE");
        assert_eq!(prepend_instructions("BASE", Some("   ")), "BASE");
    }

    #[test]
    fn prepend_instructions_adds_block_above_base() {
        let out = prepend_instructions("BASE", Some("Refactor only — flag any behavior change."));
        assert!(out.starts_with("## Reviewer instructions\n\nRefactor only"));
        assert!(out.ends_with("BASE"));
    }

    #[test]
    fn synthesize_untracked_diff_emits_new_file_chunk_with_added_lines() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join("new/file.txt");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "alpha\nbeta\ngamma\n").unwrap();

        let mut files = Vec::new();
        append_untracked(root, &mut files, &["new/file.txt".into()]).unwrap();
        let diff = &files[0].patch;
        assert!(diff.contains("diff --git a/new/file.txt b/new/file.txt"));
        assert!(diff.contains("new file mode 100644"));
        assert!(diff.contains("--- /dev/null"));
        assert!(diff.contains("+++ b/new/file.txt"));
        assert!(diff.contains("@@ -0,0 +1,3 @@"));
        assert!(diff.contains("+alpha\n+beta\n+gamma\n"));
        assert!(!diff.contains("\\ No newline at end of file"));
    }

    #[test]
    fn synthesize_untracked_diff_marks_missing_trailing_newline() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("a.txt"), "no-newline").unwrap();

        let mut files = Vec::new();
        append_untracked(root, &mut files, &["a.txt".into()]).unwrap();
        let diff = &files[0].patch;
        assert!(diff.contains("@@ -0,0 +1,1 @@"));
        assert!(diff.contains("+no-newline\n"));
        assert!(diff.contains("\\ No newline at end of file"));
    }

    #[test]
    fn rebase_touched_to_scope_strips_scope_prefix() {
        let repo = PathBuf::from("/repo");
        let scope = PathBuf::from("/repo/api/v2");
        let touched = [
            "api/v2/foo.rs".to_string(),
            "api/v2/bar.rs".to_string(),
            "frontend/main.tsx".to_string(),
        ];
        let out: Vec<_> = touched
            .iter()
            .filter_map(|file| path_in_scope(&repo, &scope, file))
            .collect();
        assert_eq!(out, vec!["foo.rs", "bar.rs"]);
    }

    #[test]
    fn rebase_touched_to_scope_passes_through_when_scope_equals_repo() {
        let repo = PathBuf::from("/repo");
        assert_eq!(path_in_scope(&repo, &repo, "a.rs").as_deref(), Some("a.rs"));
    }
}
