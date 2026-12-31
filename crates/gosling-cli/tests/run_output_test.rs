//! What the CLI prints, and where: tool cards and their outcomes, `run` output
//! modes, error streams and exit codes, observed through the real binary and a
//! scripted OpenAI-compatible provider.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Output};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;

/// Replies to the newest message of each chat request. A user prompt is read
/// for these lines:
/// - `STATUS <code>`: answer with that HTTP status;
/// - `CALL <tool> <json-arguments>`: call that tool;
/// - `SAY <text>`: reply with that text (alongside a `CALL`, before the call).
///
/// A prompt without either gets `REPLY`, and a tool result gets `AFTER-TOOL`.
/// Replies never end with a newline, so glued output stays visible.
fn start_provider() -> (u16, mpsc::Sender<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (release, wait) = mpsc::channel();
    let wait = Arc::new(Mutex::new(wait));
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let wait = wait.clone();
            std::thread::spawn(move || serve(stream, &wait));
        }
    });
    (port, release)
}

fn serve(mut stream: TcpStream, wait: &Mutex<mpsc::Receiver<()>>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() {
        return;
    }
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut body = vec![0u8; content_length];
    let _ = reader.read_exact(&mut body);

    let (status, content_type, payload) = if request_line.contains("/chat/completions") {
        let request: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let prompt = prompt(&request);
        if let Some(code) = prompt.as_deref().and_then(|p| directive(p, "STATUS")) {
            let error = json!({"error": {"message": "scripted failure"}});
            (
                format!("{code} Scripted"),
                "application/json",
                error.to_string(),
            )
        } else if request["stream"] == json!(true) {
            let delta = if prompt.as_deref().is_some_and(|s| s.contains("DUAL-TEST")) {
                if request["model"] == "gpt-4o-mini" {
                    assert!(request["tools"].as_array().is_none_or(Vec::is_empty));
                    json!({"content":"Length 10 mm"})
                } else {
                    // The detailed HTTP response cannot finish until the CLI
                    // has actually flushed the preliminary answer to stdout.
                    wait.lock()
                        .unwrap()
                        .recv_timeout(Duration::from_secs(10))
                        .unwrap();
                    json!({"content":"Length 2 cm"})
                }
            } else {
                reply_delta(prompt.as_deref())
            };
            let chunk = |delta: Value, finish: Value| {
                let chunk = json!({
                    "id": "r",
                    "object": "chat.completion.chunk",
                    "created": 0,
                    "model": "gpt-4o",
                    "choices": [{"index": 0, "delta": delta, "finish_reason": finish}],
                });
                format!("data: {chunk}\n\n")
            };
            let mut events = String::new();
            if let Some(content) = delta.get("content") {
                events += &chunk(
                    json!({"role": "assistant", "content": content}),
                    Value::Null,
                );
            }
            let finish = match delta.get("tool_calls") {
                Some(tool_calls) => {
                    events += &chunk(
                        json!({"role": "assistant", "tool_calls": tool_calls}),
                        Value::Null,
                    );
                    "tool_calls"
                }
                None => "stop",
            };
            events += &chunk(json!({}), json!(finish));
            (
                "200 OK".to_string(),
                "text/event-stream",
                events + "data: [DONE]\n\n",
            )
        } else {
            let completion = json!({
                "id": "r",
                "object": "chat.completion",
                "created": 0,
                "model": "gpt-4o",
                "choices": [{"index": 0, "message": {"role": "assistant", "content": "Title"}, "finish_reason": "stop"}],
            });
            (
                "200 OK".to_string(),
                "application/json",
                completion.to_string(),
            )
        }
    } else {
        (
            "200 OK".to_string(),
            "application/json",
            json!({"object": "list", "data": []}).to_string(),
        )
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );
}

/// The newest message's text when it is the user's prompt; `None` after a tool result.
fn prompt(request: &Value) -> Option<String> {
    let last = request["messages"].as_array()?.last()?;
    if last["role"] != "user" {
        return None;
    }
    Some(match &last["content"] {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    })
}

fn directive<'a>(prompt: &'a str, name: &str) -> Option<&'a str> {
    prompt
        .lines()
        .find_map(|line| line.trim().strip_prefix(name)?.strip_prefix(' '))
}

fn reply_delta(prompt: Option<&str>) -> Value {
    let Some(prompt) = prompt else {
        return json!({"role": "assistant", "content": "AFTER-TOOL"});
    };
    let mut delta = json!({"role": "assistant"});
    if let Some(text) = directive(prompt, "SAY") {
        delta["content"] = json!(text);
    }
    match directive(prompt, "CALL").and_then(|call| call.split_once(' ')) {
        Some((name, arguments)) => {
            delta["tool_calls"] = json!([{
                "index": 0,
                "id": "call_1",
                "type": "function",
                "function": {"name": name, "arguments": arguments},
            }]);
        }
        None if delta.get("content").is_none() => delta["content"] = json!("REPLY"),
        None => {}
    }
    delta
}

struct Env {
    root: TempDir,
    port: u16,
    release_detail: mpsc::Sender<()>,
}

impl Env {
    fn new() -> Self {
        let root = TempDir::new().unwrap();
        let config_dir = root.path().join("config");
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::write(
            config_dir.join("config.yaml"),
            "GOSLING_PROVIDER: openai\nGOSLING_MODEL: gpt-4o\nGOSLING_MODE: auto\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.path().join("work")).unwrap();
        let (port, release_detail) = start_provider();
        Self {
            root,
            port,
            release_detail,
        }
    }

    fn deny_tools(&self, tools: &[&str]) {
        let never_allow: Vec<String> = tools.iter().map(|tool| format!("  - {tool}\n")).collect();
        std::fs::write(
            self.root.path().join("config").join("permission.yaml"),
            format!(
                "user:\n  always_allow: []\n  ask_before: []\n  never_allow:\n{}",
                never_allow.concat()
            ),
        )
        .unwrap();
    }

    fn gosling(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_gosling"));
        command
            .args(args)
            .current_dir(self.root.path().join("work"))
            .env("GOSLING_PATH_ROOT", self.root.path())
            .env("GOSLING_DISABLE_KEYRING", "1")
            .env("OPENAI_HOST", format!("http://127.0.0.1:{}", self.port))
            .env("OPENAI_API_KEY", "sk-test")
            .env_remove("GOSLING_RESPONSE_MODE")
            .env_remove("GOSLING_PROGRESSIVE_DUAL_AGENT")
            .env_remove("GOSLING_MODE")
            .env_remove("GOSLING_PROVIDER")
            .env_remove("GOSLING_MODEL")
            .env_remove("GOSLING_CODE_EXECUTION_RUNTIME");
        command
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// GSL-PT-20260927-E05: a call the permission policy refused printed its
/// tool card and nothing else, as if it had run.
#[test]
fn a_denied_tool_call_is_shown_as_denied_with_its_reason() {
    let env = Env::new();
    env.deny_tools(&["write"]);

    let output = env.gosling(&[
        "run",
        "-t",
        r#"CALL write {"path": "denied.txt", "content": "x"}"#,
    ]);

    let stdout = stdout(&output);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    assert!(
        stdout.contains("✗ denied by policy: User permission denies this tool"),
        "{stdout}"
    );
    assert!(!env.root.path().join("work").join("denied.txt").exists());
}

/// GSL-PT-20260927-H03: a tool that reported an error looked the same as one
/// that succeeded.
#[test]
fn a_failed_tool_call_is_marked_failed_and_a_successful_one_is_not() {
    let env = Env::new();

    let failed = env.gosling(&[
        "run",
        "-t",
        r#"CALL shell {"command": "echo partial-output; exit 3"}"#,
    ]);
    let failed_stdout = stdout(&failed);
    assert!(failed.status.success(), "stderr: {}", stderr(&failed));
    assert!(failed_stdout.contains("partial-output"), "{failed_stdout}");
    assert!(
        failed_stdout.contains("Command exited with code 3\n    ✗ failed\n"),
        "{failed_stdout}"
    );

    let succeeded = env.gosling(&["run", "-t", r#"CALL shell {"command": "echo fine-output"}"#]);
    let succeeded_stdout = stdout(&succeeded);
    assert!(succeeded.status.success(), "stderr: {}", stderr(&succeeded));
    assert!(
        succeeded_stdout.contains("fine-output\n"),
        "{succeeded_stdout}"
    );
    assert!(!succeeded_stdout.contains('✗'), "{succeeded_stdout}");
}

/// GSL-PT-20260927-A17: `run -q` promises only the model's reply on stdout but
/// printed tool cards and raw tool output, glued to the reply.
#[test]
fn quiet_mode_prints_only_the_reply_text() {
    let env = Env::new();

    let output = env.gosling(&[
        "run",
        "-q",
        "-t",
        "SAY Checking first.\nCALL shell {\"command\": \"echo tool-output-marker\"}",
    ]);

    assert!(output.status.success(), "stderr: {}", stderr(&output));
    assert_eq!(stdout(&output), "Checking first.\nAFTER-TOOL\n");
}

/// GSL-PT-20260927-A17: a provider failure under `run -q` printed the error
/// text on stdout as if it were the answer.
#[test]
fn quiet_mode_reports_a_failed_run_on_stderr_only() {
    let env = Env::new();

    let output = env.gosling(&["run", "-q", "-t", "STATUS 401"]);

    assert!(!output.status.success());
    assert_eq!(stdout(&output), "");
    assert!(
        stderr(&output).contains("Authentication"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn text_mode_still_shows_tool_cards_and_output() {
    let env = Env::new();

    let output = env.gosling(&[
        "run",
        "-t",
        "CALL shell {\"command\": \"echo tool-output-marker\"}",
    ]);

    let stdout = stdout(&output);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    assert!(stdout.contains("▸ shell"), "{stdout}");
    assert!(stdout.contains("tool-output-marker\n"), "{stdout}");
    assert!(stdout.contains("AFTER-TOOL"), "{stdout}");
}

/// GSL-PT-20260927-A16 / F02: a run that failed before its first turn printed a
/// human error on stdout, even for `--output-format json|stream-json`, and
/// nothing on stderr.
#[test]
fn a_run_that_cannot_start_reports_on_stderr_and_leaves_stdout_empty() {
    let env = Env::new();

    for args in [
        vec!["--output-format", "text"],
        vec!["--output-format", "json"],
        vec!["--output-format", "stream-json"],
        vec!["-q"],
    ] {
        let mut run = vec!["run", "--provider", "bogus-prov", "-t", "hi"];
        run.extend(args.iter().copied());
        let output = env.gosling(&run);

        assert!(!output.status.success(), "{args:?}");
        assert_eq!(stdout(&output), "", "{args:?}");
        assert!(
            stderr(&output).contains("error: Unknown provider: bogus-prov."),
            "{args:?}: {}",
            stderr(&output)
        );
    }
}

/// GSL-PT-20260927-E14: resuming a session that does not exist printed the
/// error on stdout.
#[test]
fn resuming_a_session_that_does_not_exist_fails_on_stderr() {
    let env = Env::new();

    let output = env.gosling(&[
        "run",
        "--output-format",
        "json",
        "-r",
        "--session-id",
        "20990101_99",
        "-t",
        "x",
    ]);

    assert!(!output.status.success());
    assert_eq!(stdout(&output), "");
    assert!(
        stderr(&output).contains("Cannot resume session 20990101_99 - no such session exists"),
        "{}",
        stderr(&output)
    );
}

/// GSL-PT-20260927-A22 / D11: without a selector and without a terminal for
/// the picker, these commands printed "Error: not connected" and exited 0, so
/// `gosling session export > backup.md` wrote an empty backup.
#[test]
fn session_commands_without_a_selector_or_terminal_fail_with_a_hint() {
    let env = Env::new();
    let run = env.gosling(&["run", "-t", "hi"]);
    assert!(run.status.success(), "stderr: {}", stderr(&run));

    for command in [
        vec!["session", "export"],
        vec!["session", "diagnostics"],
        vec!["session", "context-history", "list"],
        vec!["session", "remove"],
    ] {
        let output = env.gosling(&command);

        assert!(!output.status.success(), "{command:?}");
        assert_eq!(stdout(&output), "", "{command:?}");
        let stderr = stderr(&output);
        assert!(
            stderr.contains("no interactive terminal for the session picker"),
            "{command:?}: {stderr}"
        );
        assert!(
            stderr.contains("--session-id <ID>"),
            "{command:?}: {stderr}"
        );
    }
}

fn stream_events(output: &Output) -> Vec<Value> {
    stdout(output)
        .lines()
        .map(|line| serde_json::from_str(line).unwrap_or_else(|e| panic!("not JSON ({e}): {line}")))
        .collect()
}

/// GSL-PT-20260927-B15: a stream-json run that the provider failed ended with
/// an ordinary `message` event; only a success had a terminal event.
#[test]
fn a_failed_stream_json_run_ends_with_an_error_event() {
    let env = Env::new();

    let output = env.gosling(&["run", "--output-format", "stream-json", "-t", "STATUS 401"]);

    assert!(!output.status.success());
    let events = stream_events(&output);
    let last = events.last().expect("at least one event");
    assert_eq!(last["type"], "error", "{events:?}");
    assert!(
        last["error"].as_str().unwrap().contains("Authentication"),
        "{last}"
    );
    assert!(!events.iter().any(|event| event["type"] == "complete"));
}

#[test]
fn a_successful_stream_json_run_still_ends_with_complete() {
    let env = Env::new();

    let output = env.gosling(&["run", "--output-format", "stream-json", "-t", "hi"]);

    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let events = stream_events(&output);
    assert_eq!(events.last().unwrap()["type"], "complete", "{events:?}");
    assert!(!events.iter().any(|event| event["type"] == "error"));
}

/// GSL-PT-20260927-B18: `--stats` was accepted and silently ignored with
/// `--output-format json|stream-json`.
#[test]
fn stats_are_printed_on_stderr_in_every_output_format() {
    let env = Env::new();

    let json = env.gosling(&["run", "--stats", "--output-format", "json", "-t", "hi"]);
    assert!(json.status.success(), "stderr: {}", stderr(&json));
    let document: Value =
        serde_json::from_slice(&json.stdout).expect("stdout is one JSON document");
    assert_eq!(document["metadata"]["status"], "completed");
    assert!(stderr(&json).contains("Stats:"), "{}", stderr(&json));

    let stream = env.gosling(&[
        "run",
        "--stats",
        "--output-format",
        "stream-json",
        "-t",
        "hi",
    ]);
    assert!(stream.status.success(), "stderr: {}", stderr(&stream));
    assert_eq!(stream_events(&stream).last().unwrap()["type"], "complete");
    assert!(stderr(&stream).contains("Stats:"), "{}", stderr(&stream));

    let text = env.gosling(&["run", "--stats", "-t", "hi"]);
    assert!(stderr(&text).contains("Stats:"), "{}", stderr(&text));
    assert!(!stdout(&text).contains("Stats:"), "{}", stdout(&text));
}

/// GSL-PT-20260927-E11: the Code Mode gate said the runtime was "disabled by
/// GOSLING_CODE_EXECUTION_RUNTIME=disabled" also when the variable was unset
/// or held a value that is not a runtime setting.
#[test]
fn the_code_mode_gate_names_the_actual_setting() {
    let env = Env::new();
    let gate = |value: Option<&str>| {
        let mut command = env.command(&["run", "--with-builtin", "code_execution", "-t", "hi"]);
        if let Some(value) = value {
            command.env("GOSLING_CODE_EXECUTION_RUNTIME", value);
        }
        let output = command.output().unwrap();
        assert!(!output.status.success(), "{value:?}");
        stderr(&output)
    };

    let unset = gate(None);
    assert!(
        unset.contains("GOSLING_CODE_EXECUTION_RUNTIME is not set"),
        "{unset}"
    );
    assert!(!unset.contains("=disabled"), "{unset}");

    let invalid = gate(Some("bogus"));
    assert!(invalid.contains("bogus"), "{invalid}");
    assert!(!invalid.contains("=disabled"), "{invalid}");

    let disabled = gate(Some("disabled"));
    assert!(
        disabled.contains("disabled by GOSLING_CODE_EXECUTION_RUNTIME=disabled"),
        "{disabled}"
    );
}

/// GSL-PT-20260927-A18: tool output and the reply after it were printed with
/// no separator (`Created a.txt (1 lines)TOOL-DONE …`).
#[test]
fn tool_output_and_the_following_reply_are_on_separate_lines() {
    let env = Env::new();

    let output = env.gosling(&[
        "run",
        "-t",
        "CALL shell {\"command\": \"printf no-trailing-newline\"}",
    ]);

    let stdout = stdout(&output);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    assert!(
        stdout.contains("no-trailing-newline\nAFTER-TOOL"),
        "{stdout}"
    );
}

/// GSL-PT-20260927-B14: text of a new message continued the line another
/// message left open (`/compactCompaction complete`).
#[test]
fn text_from_a_new_message_starts_on_a_new_line() {
    let env = Env::new();

    let output = env.gosling(&["run", "-t", "/compact"]);

    let stdout = stdout(&output);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    assert!(!stdout.contains("/compactCompaction"), "{stdout}");
    assert!(stdout.contains("/compact\nCompaction"), "{stdout}");
}

#[test]
fn progressive_stream_json_exposes_quick_before_detail_and_one_terminal_event() {
    let env = Env::new();
    let mut child = env
        .command(&["run", "--output-format", "stream-json", "-t", "DUAL-TEST"])
        .env("GOSLING_RESPONSE_MODE", "progressive_dual_agent")
        .env(
            "GOSLING_PROGRESSIVE_DUAL_AGENT",
            json!({"quick_model":"gpt-4o-mini","deep_seconds":15}).to_string(),
        )
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut segments = vec![];
    let mut terminals = 0;
    let mut parent = None;
    for line in BufReader::new(child.stdout.take().unwrap()).lines() {
        let event: Value = serde_json::from_str(&line.unwrap()).unwrap();
        if event["type"] == "complete" {
            terminals += 1;
        }
        let progress = &event["message"]["metadata"]["progressive"];
        let Some(segment) = progress["segment"].as_str() else {
            continue;
        };
        let id = progress["parentTurnId"].as_str().unwrap();
        assert_eq!(parent.get_or_insert_with(|| id.to_owned()), id);
        if segment == "quick_answer" {
            assert!(event["message"]["content"]
                .to_string()
                .contains("Length 10 mm"));
            env.release_detail.send(()).unwrap();
        }
        if segment == "reconciliation" {
            assert_eq!(progress["reconciliation"]["category"], "contradicted");
        }
        if segment != "progress" {
            segments.push(segment.to_owned());
        }
    }
    assert!(child.wait().unwrap().success());
    assert_eq!(
        segments,
        ["quick_answer", "detailed_answer", "reconciliation"]
    );
    assert_eq!(terminals, 1);
}

#[test]
fn progressive_turn_obeys_a_denied_write_and_continues_the_parent_loop() {
    let env = Env::new();
    env.deny_tools(&["write"]);
    let mut config = std::fs::OpenOptions::new()
        .append(true)
        .open(env.root.path().join("config").join("config.yaml"))
        .unwrap();
    writeln!(config, "GOSLING_RESPONSE_MODE: progressive_dual_agent\nGOSLING_PROGRESSIVE_DUAL_AGENT:\n  quick_model: gpt-4o-mini").unwrap();
    let output = env.gosling(&[
        "run",
        "-t",
        r#"CALL write {"path": "denied.txt", "content": "x"}"#,
    ]);
    let text = stdout(&output);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(text.contains("denied by policy"), "{text}");
    assert!(
        text.contains("Detailed answer") && text.contains("AFTER-TOOL"),
        "{text}"
    );
    assert!(!env.root.path().join("work").join("denied.txt").exists());
}

#[test]
fn progressive_provider_failure_ends_stream_json_after_the_partial_failure_notice() {
    let env = Env::new();
    let output = env
        .command(&["run", "--output-format", "stream-json", "-t", "STATUS 401"])
        .env("GOSLING_RESPONSE_MODE", "progressive_dual_agent")
        .env(
            "GOSLING_PROGRESSIVE_DUAL_AGENT",
            json!({"quick_model":"gpt-4o-mini"}).to_string(),
        )
        .output()
        .unwrap();
    assert!(!output.status.success());
    let events = stream_events(&output);
    assert_eq!(events.last().unwrap()["type"], "error");
    assert!(!events.iter().any(|event| event["type"] == "complete"));
    let last_message = events
        .iter()
        .rev()
        .find(|e| e["type"] == "message")
        .unwrap();
    assert_eq!(
        last_message["message"]["metadata"]["progressive"]["status"],
        "partial_failure"
    );
    assert!(events.last().unwrap()["error"]
        .as_str()
        .unwrap()
        .contains("Authentication"));
}
