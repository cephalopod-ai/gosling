use serde_json::Value;
use std::io;
use std::process::{Output, Stdio};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use crate::conversation::message::{Message, MessageContent};
pub(super) use crate::subprocess::spawn_supervised as spawn_cli;
use crate::utils::safe_truncate;
use gosling_providers::conversation::token_usage::{ProviderUsage, Usage};
use gosling_providers::errors::ProviderError;
use gosling_providers::http_status::MAX_JSON_RESPONSE_BYTES;
use rmcp::model::{Role, Tool};

pub(super) const CLI_PROBE_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_STDERR_CAPTURE: usize = 64 * 1024;

pub(super) async fn read_stderr_tail(mut reader: impl AsyncRead + Unpin) -> io::Result<Vec<u8>> {
    let mut captured = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let count = reader.read(&mut chunk).await?;
        if count == 0 {
            return Ok(captured);
        }
        captured.extend_from_slice(&chunk[..count]);
        if captured.len() > MAX_STDERR_CAPTURE {
            let excess = captured.len() - MAX_STDERR_CAPTURE;
            captured.drain(..excess);
        }
    }
}

pub(super) async fn run_cli(
    mut command: Command,
    prompt: Option<&str>,
    timeout: Duration,
) -> io::Result<Output> {
    command
        .stdin(if prompt.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let (mut child, _group) = spawn_cli(command)?;
    let stdin = child.stdin().take();
    let stdout = child
        .stdout()
        .take()
        .ok_or_else(|| io::Error::other("Missing CLI stdout"))?;
    let stderr = child
        .stderr()
        .take()
        .ok_or_else(|| io::Error::other("Missing CLI stderr"))?;
    let write_prompt = async move {
        if let Some(prompt) = prompt {
            let mut stdin = stdin.ok_or_else(|| io::Error::other("Missing CLI stdin"))?;
            stdin.write_all(prompt.as_bytes()).await?;
        }
        Ok(())
    };
    let read_stdout = async move {
        let mut body = Vec::new();
        stdout
            .take((MAX_JSON_RESPONSE_BYTES + 1) as u64)
            .read_to_end(&mut body)
            .await?;
        if body.len() > MAX_JSON_RESPONSE_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "CLI output exceeded the byte limit",
            ));
        }
        Ok(body)
    };

    tokio::time::timeout(timeout, async {
        let ((), stdout, stderr, status) = tokio::try_join!(
            write_prompt,
            read_stdout,
            read_stderr_tail(stderr),
            child.wait()
        )?;
        Ok(Output {
            status,
            stdout,
            stderr,
        })
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "CLI command timed out"))?
}

pub(crate) fn reject_hosted_tools(
    provider_name: &str,
    tools: &[Tool],
) -> Result<(), ProviderError> {
    if tools.is_empty() {
        return Ok(());
    }
    Err(ProviderError::ExecutionError(format!(
        "{provider_name} executes tools outside Gosling and cannot accept Gosling-hosted tool definitions"
    )))
}

pub(crate) fn extract_usage_tokens(usage_info: &Value) -> Usage {
    let get = |key: &str| {
        usage_info
            .get(key)
            .and_then(|v| v.as_i64())
            .and_then(|v| i32::try_from(v).ok())
    };
    Usage::from_cache_exclusive_input(
        get("input_tokens"),
        get("output_tokens"),
        get("total_tokens"),
        get("cache_read_input_tokens"),
        get("cache_creation_input_tokens"),
    )
}

pub(crate) fn error_from_event(provider_name: &str, parsed: &Value) -> ProviderError {
    let error_msg = parsed
        .get("error")
        .and_then(|e| e.as_str())
        .or_else(|| parsed.get("message").and_then(|m| m.as_str()))
        .unwrap_or("Unknown error");
    error_from_message(provider_name, error_msg)
}

pub(crate) fn error_from_message(provider_name: &str, error_msg: &str) -> ProviderError {
    if error_msg.contains("context window exceeded") {
        ProviderError::ContextLengthExceeded(error_msg.to_string())
    } else {
        ProviderError::RequestFailed(format!("{provider_name} error: {error_msg}"))
    }
}

pub(crate) const SESSION_NAME_BEGIN_MARKER: &str = "---BEGIN USER MESSAGES---";
pub(crate) const SESSION_NAME_END_MARKER: &str = "---END USER MESSAGES---";
pub(crate) const SESSION_NAME_SUFFIX: &str = "Generate a short title for the above messages.";

pub(crate) fn is_session_description_request(system: &str) -> bool {
    system.contains("four words or less") || system.contains("4 words or less")
}

pub(crate) fn generate_simple_session_description(
    model_name: &str,
    messages: &[Message],
) -> Result<(Message, ProviderUsage), ProviderError> {
    let description = messages
        .iter()
        .find(|m| m.role == Role::User)
        .and_then(|m| {
            m.content.iter().find_map(|c| match c {
                MessageContent::Text(text_content) => Some(&text_content.text),
                _ => None,
            })
        })
        .map(|text| {
            // Strip the wrapper added by generate_session_name so we get
            // the actual user content. First strip the optional background context section.
            let text = text
                .rfind(SESSION_NAME_BEGIN_MARKER)
                .and_then(|idx| text.get(idx..))
                .unwrap_or(text);
            let stripped = text
                .strip_prefix(SESSION_NAME_BEGIN_MARKER)
                .unwrap_or(text)
                .trim_start_matches(['\n', '\r']);
            let full_suffix = format!("{}\n\n{}", SESSION_NAME_END_MARKER, SESSION_NAME_SUFFIX);
            let stripped = stripped
                .strip_suffix(&full_suffix)
                .or_else(|| stripped.strip_suffix(SESSION_NAME_END_MARKER))
                .unwrap_or(stripped)
                .trim();

            let desc: String = stripped
                .split_whitespace()
                .take(4)
                .collect::<Vec<_>>()
                .join(" ");
            if desc.is_empty() {
                "Simple task".to_string()
            } else {
                safe_truncate(&desc, 100)
            }
        })
        .unwrap_or_else(|| "Simple task".to_string());

    tracing::debug!(
        description = %description,
        "Generated simple session description, skipped subprocess"
    );

    let message = Message::new(
        Role::Assistant,
        chrono::Utc::now().timestamp(),
        vec![MessageContent::text(description)],
    );

    Ok((
        message,
        ProviderUsage::new(model_name.to_string(), Usage::default()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmcp::object;

    #[cfg(unix)]
    #[tokio::test]
    async fn cli_bounds_stdout_and_drains_stderr_while_writing_stdin() {
        let mut command = Command::new("sh");
        command.args(["-c", "head -c 131072 /dev/zero >&2; cat"]);
        let prompt = "p".repeat(131072);
        let output = run_cli(command, Some(&prompt), Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(output.stdout, prompt.as_bytes());
        assert_eq!(output.stderr.len(), MAX_STDERR_CAPTURE);

        let mut command = Command::new("sh");
        command.args(["-c", "head -c 10485761 /dev/zero"]);
        let error = run_cli(command, None, Duration::from_secs(5))
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cli_timeout_terminates_descendants_holding_pipes() {
        let directory = tempfile::tempdir().unwrap();
        let pid_path = directory.path().join("pid");
        let mut command = Command::new("sh");
        command
            .current_dir(directory.path())
            .args(["-c", "sleep 30 & echo $! > pid; wait"]);
        let error = run_cli(command, None, Duration::from_secs(1))
            .await
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        let pid = std::fs::read_to_string(pid_path)
            .unwrap()
            .trim()
            .parse::<u32>()
            .unwrap();
        tokio::time::timeout(
            Duration::from_secs(3),
            crate::subprocess::wait_for_process_exit(pid, Duration::from_millis(10)),
        )
        .await
        .unwrap();
    }

    #[test]
    fn external_tool_providers_reject_hosted_tool_definitions() {
        assert!(reject_hosted_tools("vendor", &[]).is_ok());
        let tool = Tool::new("read".to_string(), "read".to_string(), object!({}));
        assert!(reject_hosted_tools("vendor", &[tool]).is_err());
    }
}
