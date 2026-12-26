use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use tempfile::TempDir;

#[test]
fn desktop_worker_reports_an_unconfigured_mailbox_without_creating_mail_state() {
    let root = TempDir::new().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_gosling"))
        .args(["desktop-email", "--supervised"])
        .env("GOSLING_PATH_ROOT", root.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    input.write_all(b"{\"op\":\"poll\"}\n").unwrap();
    let mut line = String::new();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    output.read_line(&mut line).unwrap();
    let response: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert!(response["data"]["account"].is_null());
    assert_eq!(response["data"]["revision"], 0);
    assert!(child.wait().unwrap().success());
    drop(input);
    assert!(!root.path().join("data").join("email").exists());
}

#[test]
fn desktop_worker_kept_alive_serves_idle_checks_until_its_parent_leaves() {
    let root = TempDir::new().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_gosling"))
        .args(["desktop-email", "--supervised", "--keep-alive"])
        .env("GOSLING_PATH_ROOT", root.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    for _ in 0..3 {
        input.write_all(b"{\"op\":\"poll\"}\n").unwrap();
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        let response: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert!(response["data"]["account"].is_null());
        assert!(response.get("exiting").is_none());
    }
    assert!(child.try_wait().unwrap().is_none());
    drop(input);
    assert!(!child.wait().unwrap().success());
}

#[cfg(unix)]
#[tokio::test]
async fn desktop_worker_reaps_its_connector_tree_when_the_parent_pipe_closes() {
    use std::time::Duration;
    use tokio::io::AsyncWriteExt;

    struct ProcessGroup(libc::pid_t);
    impl Drop for ProcessGroup {
        fn drop(&mut self) {
            unsafe { libc::killpg(self.0, libc::SIGKILL) };
        }
    }

    let root = TempDir::new().unwrap();
    let marker = root.path().join("connector-pids");
    let config = root.path().join("config");
    let email = root.path().join("data/email");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::create_dir_all(&email).unwrap();
    std::fs::write(
        config.join("email-workflows.json"),
        serde_json::json!({"research": {"zotero": {
            "executable": "/bin/sh",
            "args": ["-c", "cat >/dev/null; sleep 60 & child=$!; printf '%s %s\\n' \"$$\" \"$child\" > \"$1\"; wait", "connector", marker],
        }}}).to_string(),
    ).unwrap();
    let endpoint = serde_json::json!({"host": "localhost", "port": 993, "startTls": false, "username": "mail@example.test"});
    std::fs::write(
        email.join("mail.json"),
        serde_json::json!({
            "version": 1, "revision": 0, "cursor": null, "retired_secrets": [], "last_status": null,
            "account": {"enabled": true, "tested": true, "secret_id": null, "settings": {
                "address": "mail@example.test", "protocol": "imap", "incoming": endpoint, "outgoing": endpoint,
                "provider": "ollama", "model": "local", "senders": ["sender@example.test"], "recipients": [],
                "folders": [], "archive": "", "trash": "", "includeExisting": false,
                "localArchive": false, "captureNotes": true,
            }},
            "activity": [{"id": "paper", "subject": "Research", "status": "Captured", "at": "2026-12-02T00:00:00Z",
                "localBody": "Paper reference", "paper": {"key": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef", "title": "Research", "pdf": false,
                    "captured_at": "2026-12-02T00:00:00Z", "scope": "zotero", "destinations": {}}}],
        }).to_string(),
    ).unwrap();
    let mut worker = tokio::process::Command::new(env!("CARGO_BIN_EXE_gosling"))
        .args(["desktop-email", "--supervised"])
        .env("GOSLING_PATH_ROOT", root.path())
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let group = ProcessGroup(worker.id().unwrap() as libc::pid_t);
    let mut input = worker.stdin.take().unwrap();
    input.write_all(b"{\"op\":\"poll\"}\n").await.unwrap();
    let timeout = Duration::from_secs(8);
    let descendants = tokio::time::timeout(timeout, async {
        use tokio::io::AsyncReadExt;

        loop {
            if let Ok(contents) = std::fs::read_to_string(&marker) {
                let pids: Vec<u32> = contents
                    .split_whitespace()
                    .filter_map(|pid| pid.parse().ok())
                    .collect();
                if pids.len() == 2 {
                    break pids;
                }
            }
            if let Some(status) = worker.try_wait().unwrap() {
                let mut response = String::new();
                worker
                    .stdout
                    .take()
                    .unwrap()
                    .read_to_string(&mut response)
                    .await
                    .unwrap();
                panic!("mail worker exited before starting its connector ({status}): {response}");
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the connector and its child started");

    drop(input);
    assert!(!tokio::time::timeout(timeout, worker.wait())
        .await
        .unwrap()
        .unwrap()
        .success());
    tokio::time::timeout(timeout, async {
        for pid in descendants {
            while gosling::subprocess::process_is_alive(pid).await {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    })
    .await
    .expect("the connector and its child stopped with the worker");
    drop(group);
}
