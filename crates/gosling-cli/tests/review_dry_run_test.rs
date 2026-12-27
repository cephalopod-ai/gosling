//! `gosling review --dry-run` shows the prompts the chosen options would send
//! (GSL-PT-20260927-D26).

use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;

const CHECK_MARKER: &str = "SEC-ROOT-MARKER";
const INSTRUCTIONS_MARKER: &str = "INSTR-MARKER-ZZ";
const MAIN_PASS_MARKER: &str = "Path: `src/lib.rs`";

fn git(repo: &Path, args: &[&str]) {
    let status = Command::new("git")
        .args([
            "-c",
            "user.name=playtest",
            "-c",
            "user.email=playtest@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(repo)
        .env("HOME", repo)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .status()
        .expect("git");
    assert!(status.success(), "git {args:?}");
}

fn fixture_repo() -> TempDir {
    let dir = TempDir::new().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::create_dir_all(repo.join(".agents/checks")).unwrap();
    std::fs::write(repo.join("src/lib.rs"), "pub fn a() {}\n").unwrap();
    std::fs::write(
        repo.join(".agents/checks/security.md"),
        format!("---\nname: security\ndescription: root security\n---\n{CHECK_MARKER}\n"),
    )
    .unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "base"]);
    std::fs::write(repo.join("src/lib.rs"), "pub fn a() { let _ = 1; }\n").unwrap();
    dir
}

fn run_review(dir: &TempDir, args: &[&str]) -> Output {
    let home = dir.path().join("home");
    let root = dir.path().join("root");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&root).unwrap();
    Command::new(env!("CARGO_BIN_EXE_gosling"))
        .arg("review")
        .args(args)
        .current_dir(dir.path().join("repo"))
        .env("HOME", &home)
        .env("GOSLING_PATH_ROOT", &root)
        .env("GOSLING_DISABLE_KEYRING", "1")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("OTEL_SDK_DISABLED", "true")
        .env("GOSLING_TELEMETRY_ENABLED", "false")
        .stdin(std::process::Stdio::null())
        .output()
        .expect("failed to run gosling binary")
}

fn review(dir: &TempDir, args: &[&str]) -> String {
    let mut command = vec!["--dry-run"];
    command.extend_from_slice(args);
    let output = run_review(dir, &command);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn default_dry_run_shows_main_pass_and_check_prompts() {
    let dir = fixture_repo();
    let out = review(&dir, &[]);
    assert!(out.contains(MAIN_PASS_MARKER), "{out}");
    assert!(out.contains(CHECK_MARKER), "{out}");
    assert!(
        out.contains("# orchestrator: main pass would run 1 subprocess(es), one per touched file"),
        "{out}"
    );
    assert!(
        out.contains("# orchestrator: 1 check(s) would run as parallel subprocesses"),
        "{out}"
    );
}

#[test]
fn checks_only_dry_run_has_no_main_pass() {
    let dir = fixture_repo();
    for args in [
        &["--checks-only"][..],
        &["--checks-only", "--no-orchestrate"][..],
    ] {
        let out = review(&dir, args);
        assert!(!out.contains(MAIN_PASS_MARKER), "{args:?}: {out}");
        assert!(out.contains(CHECK_MARKER), "{args:?}: {out}");
        assert!(
            out.contains("# orchestrator: main pass skipped (--checks-only)"),
            "{args:?}: {out}"
        );
        assert!(!out.contains("main pass would run"), "{args:?}: {out}");
    }
}

#[test]
fn instructions_appear_in_every_dry_run_prompt() {
    let dir = fixture_repo();
    let out = review(&dir, &["-i", INSTRUCTIONS_MARKER]);
    assert_eq!(out.matches(INSTRUCTIONS_MARKER).count(), 2, "{out}");
    assert_ne!(out, review(&dir, &[]));
}

#[test]
fn no_orchestrate_dry_run_still_prints_the_single_prompt() {
    let dir = fixture_repo();
    let out = review(&dir, &["--no-orchestrate", "-i", INSTRUCTIONS_MARKER]);
    assert!(out.contains(CHECK_MARKER), "{out}");
    assert!(out.contains(INSTRUCTIONS_MARKER), "{out}");
    assert!(!out.contains("# orchestrator:"), "{out}");
}

#[cfg(unix)]
#[test]
fn review_collects_git_once_and_summary_skips_the_patch() {
    use std::os::unix::fs::PermissionsExt;

    let dir = fixture_repo();
    let repo = dir.path().join("repo");
    std::fs::write(repo.join("new.txt"), "untracked content\n").unwrap();
    let real_git = Command::new("sh")
        .args(["-c", "command -v git"])
        .output()
        .unwrap();
    assert!(real_git.status.success());
    let real_git = String::from_utf8(real_git.stdout)
        .unwrap()
        .trim()
        .to_string();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let wrapper = bin.join("git");
    std::fs::write(&wrapper, "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$GOSLING_TEST_GIT_CALLS\"\nexec \"$GOSLING_TEST_REAL_GIT\" \"$@\"\n").unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let expected_summary = Command::new(&real_git)
        .args(["-c", "core.quotePath=off", "diff", "--stat", "HEAD"])
        .current_dir(&repo)
        .env("HOME", dir.path())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap()
        .stdout;

    for summary in [false, true] {
        for explicit_range in [false, true] {
            let log = dir.path().join(format!("calls-{summary}-{explicit_range}"));
            let mut command = Command::new(env!("CARGO_BIN_EXE_gosling"));
            command.args(["review", "--dry-run", "--quiet"]);
            if summary {
                command.arg("--summary-only");
            }
            if explicit_range {
                command.arg("HEAD");
            }
            let output = command
                .current_dir(&repo)
                .env("PATH", &path)
                .env("GOSLING_TEST_GIT_CALLS", &log)
                .env("GOSLING_TEST_REAL_GIT", &real_git)
                .env("HOME", dir.path())
                .env("GOSLING_PATH_ROOT", dir.path().join("root"))
                .env("GOSLING_DISABLE_KEYRING", "1")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .stdin(std::process::Stdio::null())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let calls = std::fs::read_to_string(log).unwrap();
            assert_eq!(
                calls.lines().count(),
                if explicit_range { 2 } else { 3 },
                "{calls}"
            );
            assert!(!calls.contains("--name-only"), "{calls}");
            if summary {
                assert!(!calls.contains("--patch"), "{calls}");
                assert!(calls.contains("--stat"), "{calls}");
                let mut expected = expected_summary.clone();
                if !explicit_range {
                    expected.extend_from_slice(b" Untracked: \"new.txt\"\n");
                }
                assert_eq!(output.stdout, expected);
            } else {
                assert!(calls.contains("--raw -z --patch"), "{calls}");
                let prompt = String::from_utf8(output.stdout).unwrap();
                assert_eq!(prompt.contains("untracked content"), !explicit_range);
            }
        }
    }
}

#[test]
fn relative_scope_keeps_nested_checks_and_same_named_siblings() {
    let dir = fixture_repo();
    let repo = dir.path().join("repo");
    for scope in ["src", "web"] {
        let checks = repo.join(scope).join(".agents/checks");
        std::fs::create_dir_all(&checks).unwrap();
        std::fs::write(
            checks.join("coverage.md"),
            format!("---\n---\nCHECK_{scope}"),
        )
        .unwrap();
        std::fs::write(
            repo.join(scope).join("changed.txt"),
            format!("DIFF_{scope}"),
        )
        .unwrap();
    }
    git(&repo, &["add", "src/.agents", "web/.agents"]);
    git(&repo, &["commit", "-qm", "checks"]);
    let selected = review(&dir, &["--checks-only", "--check-scope", "src"]);
    assert!(
        selected.contains("CHECK_src") && selected.contains("DIFF_src"),
        "{selected}"
    );
    assert!(!selected.contains("DIFF_web"), "{selected}");
    let all = review(&dir, &["--checks-only", "--check-filter", "coverage"]);
    assert!(
        all.contains("# check: coverage (src)") && all.contains("# check: coverage (web)"),
        "{all}"
    );
}

#[test]
fn paths_and_cross_file_context_survive_git_settings_and_file_filters() {
    let dir = fixture_repo();
    let repo = dir.path().join("repo");
    let path = "src/a b/c.txt";
    std::fs::create_dir_all(repo.join("src/a b")).unwrap();
    std::fs::write(repo.join(path), "SELECTED").unwrap();
    git(&repo, &["add", path]);
    git(&repo, &["config", "diff.mnemonicPrefix", "true"]);
    git(&repo, &["config", "diff.noprefix", "true"]);
    let output = review(&dir, &["--files", path]);
    assert!(output.contains(&format!("# main pass: {path}")), "{output}");
    assert!(
        output.contains("# main pass: cross-file changes"),
        "{output}"
    );
    assert!(output.contains("+pub fn a() { let _ = 1; }"), "{output}");
    assert!(!output.contains("# main pass: src/lib.rs"), "{output}");
}

#[test]
fn checks_only_review_ignores_the_size_of_unselected_files() {
    let dir = fixture_repo();
    let repo = dir.path().join("repo");
    let large = "x".repeat(79) + "\n";
    std::fs::write(repo.join("tracked.txt"), "small\n").unwrap();
    std::fs::write(repo.join("old name.rs"), "pub fn moved() {}\n".repeat(20)).unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "more"]);
    git(&repo, &["mv", "old name.rs", "src/new name.rs"]);
    std::fs::write(repo.join("tracked.txt"), large.repeat(40_000)).unwrap();
    std::fs::write(repo.join("untracked.txt"), large.repeat(40_000)).unwrap();
    std::fs::write(repo.join("src/fresh.rs"), "pub fn fresh() {}\n").unwrap();

    let out = review(&dir, &["--checks-only", "--files", "src"]);
    assert!(out.contains("rename to src/new name.rs"), "{out}");
    assert!(out.contains("+pub fn fresh() {}"), "{out}");
    assert!(!out.contains("tracked.txt"), "{out}");

    for args in [
        &["--dry-run", "--checks-only", "--files", "tracked.txt"][..],
        &["--dry-run", "--files", "src"][..],
    ] {
        let refused = run_review(&dir, args);
        assert!(!refused.status.success(), "{args:?}");
        assert!(
            String::from_utf8_lossy(&refused.stderr).contains("review size limit"),
            "{args:?}"
        );
    }
}

#[test]
fn unborn_head_and_untracked_files_have_diffs_and_summary() {
    let dir = TempDir::new().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("tracked.txt"), "staged").unwrap();
    git(&repo, &["add", "tracked.txt"]);
    std::fs::write(repo.join("tracked.txt"), "working").unwrap();
    std::fs::write(repo.join("new.txt"), "UNTRACKED").unwrap();
    #[cfg(unix)]
    std::fs::write(repo.join("tab\tname.txt"), "TAB_PATH").unwrap();
    let output = review(&dir, &[]);
    assert!(
        output.contains("+working") && output.contains("+UNTRACKED"),
        "{output}"
    );
    #[cfg(unix)]
    assert!(output.contains("+TAB_PATH"), "{output}");
    let summary = run_review(&dir, &["--summary-only"]);
    assert!(summary.status.success(), "{summary:?}");
    let summary = String::from_utf8(summary.stdout).unwrap();
    assert!(
        summary.contains("tracked.txt") && summary.contains("Untracked: \"new.txt\""),
        "{summary}"
    );
}

#[test]
fn a_filtered_or_failed_review_cannot_report_success() {
    let dir = fixture_repo();
    for args in [
        &["--checks-only", "--quiet", "--check-filter", "unknown"][..],
        &["--checks-only", "--check-scope", "missing"][..],
    ] {
        let output = run_review(&dir, args);
        assert!(!output.status.success(), "{output:?}");
        assert!(!output.stderr.is_empty(), "{output:?}");
    }

    let failed = run_review(
        &dir,
        &[
            "--checks-only",
            "--quiet",
            "--severity",
            "critical",
            "--provider",
            "fixture-invalid-provider",
        ],
    );
    assert!(!failed.status.success(), "{failed:?}");
    let finding: serde_json::Value = serde_json::from_slice(&failed.stdout).unwrap();
    assert_eq!(finding["severity"], "high");
}
