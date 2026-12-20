use super::SystemAutomation;
use std::io::Result;
#[cfg(all(test, unix))]
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Once;
use tokio::process::Command;

static INIT: Once = Once::new();

#[derive(Debug)]
pub enum DisplayServer {
    X11,
    Wayland,
    Unknown,
}

pub struct LinuxAutomation {
    display_server: DisplayServer,
}

impl Default for LinuxAutomation {
    fn default() -> Self {
        Self::new()
    }
}

impl LinuxAutomation {
    pub fn new() -> Self {
        let automation = LinuxAutomation {
            display_server: Self::detect_display_server(),
        };

        if automation.has_display() {
            INIT.call_once(|| {
                automation.initialize().unwrap_or_else(|e| {
                    eprintln!("Warning: Failed to initialize Linux automation: {}", e);
                });
            });
        }

        automation
    }

    pub fn has_display(&self) -> bool {
        !matches!(self.display_server, DisplayServer::Unknown)
    }

    fn detect_display_server() -> DisplayServer {
        if let Ok(wayland_display) = std::env::var("WAYLAND_DISPLAY") {
            if !wayland_display.is_empty() {
                return DisplayServer::Wayland;
            }
        }

        if let Ok(display) = std::env::var("DISPLAY") {
            if !display.is_empty() {
                return DisplayServer::X11;
            }
        }

        DisplayServer::Unknown
    }

    fn initialize(&self) -> Result<()> {
        // Check for common dependencies first
        self.check_common_dependencies()?;

        // Check display server specific dependencies
        match self.display_server {
            DisplayServer::X11 => self.check_x11_dependencies()?,
            DisplayServer::Wayland => self.check_wayland_dependencies()?,
            DisplayServer::Unknown => {
                return Err(std::io::Error::other("Unable to detect display server"));
            }
        }

        Ok(())
    }

    fn check_common_dependencies(&self) -> Result<()> {
        let common_deps = ["bash", "python3"];
        self.check_dependencies(&common_deps)
    }

    fn check_x11_dependencies(&self) -> Result<()> {
        let x11_deps = ["xdotool", "wmctrl", "xclip", "xwininfo"];
        self.check_dependencies(&x11_deps)
    }

    fn check_wayland_dependencies(&self) -> Result<()> {
        let wayland_deps = ["wtype", "wl-copy", "wl-paste"];
        self.check_dependencies(&wayland_deps)
    }

    fn check_dependencies(&self, deps: &[&str]) -> Result<()> {
        check_dependencies_with(deps, |dep| which::which(dep).is_ok())
    }

    async fn execute_input_command(&self, cmd: &str) -> Result<String> {
        match self.display_server {
            DisplayServer::X11 => self.execute_x11_command(cmd).await,
            DisplayServer::Wayland => self.execute_wayland_command(cmd).await,
            DisplayServer::Unknown => Err(std::io::Error::other("Unknown display server")),
        }
    }

    async fn execute_x11_command(&self, cmd: &str) -> Result<String> {
        if cmd.starts_with("click") {
            super::checked_output(Command::new("xdotool").args(["click", "1"]), None).await
        } else if let Some(text) = cmd.strip_prefix("type ") {
            super::checked_output(Command::new("xdotool").args(["type", text]), None).await
        } else if let Some(key) = cmd.strip_prefix("key ") {
            super::checked_output(Command::new("xdotool").args(["key", key]), None).await
        } else if let Some(window) = cmd.strip_prefix("activate ") {
            super::checked_output(Command::new("wmctrl").args(["-a", window]), None).await
        } else if cmd == "get clipboard" {
            super::checked_output(
                Command::new("xclip").args(["-o", "-selection", "clipboard"]),
                None,
            )
            .await
        } else if let Some(text) = cmd.strip_prefix("set clipboard ") {
            Self::set_clipboard(
                Command::new("xclip").args(["-selection", "clipboard"]),
                text,
            )
            .await
        } else {
            Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Unrecognized X11 automation command",
            ))
        }
    }

    async fn execute_wayland_command(&self, cmd: &str) -> Result<String> {
        if let Some(text) = cmd
            .strip_prefix("type ")
            .or_else(|| cmd.strip_prefix("key "))
        {
            super::checked_output(Command::new("wtype").arg(text), None).await
        } else if cmd == "get clipboard" {
            super::checked_output(&mut Command::new("wl-paste"), None).await
        } else if let Some(text) = cmd.strip_prefix("set clipboard ") {
            Self::set_clipboard(&mut Command::new("wl-copy"), text).await
        } else {
            Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Unsupported Wayland automation command",
            ))
        }
    }

    // Clipboard owners can fork into the background and keep pipes open.
    async fn set_clipboard(cmd: &mut Command, text: &str) -> Result<String> {
        use std::process::Stdio;
        use tokio::io::AsyncWriteExt;
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = cmd.spawn()?;
        tokio::time::timeout(
            super::super::DEFAULT_AUTOMATION_SCRIPT_TIMEOUT,
            async move {
                if let Some(mut stdin) = child.stdin.take() {
                    stdin.write_all(text.as_bytes()).await?;
                }
                let status = child.wait().await?;
                if !status.success() {
                    return Err(std::io::Error::other(format!(
                        "Clipboard process exited with {status}"
                    )));
                }
                Ok(String::new())
            },
        )
        .await
        .map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::TimedOut, "Clipboard process timed out")
        })?
    }

    fn create_python_script(&self, commands: &[&str]) -> String {
        let mut script = String::from(
            r#"#!/usr/bin/env python3
import subprocess
import sys

def run_command(cmd):
    try:
        subprocess.run(cmd, shell=True, stdout=subprocess.DEVNULL, check=True)
    except Exception as e:
        print(f"Error executing {cmd}: {e}", file=sys.stderr)
        sys.exit(1)

"#,
        );

        for cmd in commands {
            // JSON string escaping is a compatible subset of Python
            // double-quoted string literal escaping (both backslash-escape
            // `"`, `\`, and control characters the same way), so this
            // round-trips `cmd` into the generated script safely instead of
            // interpolating it raw: a command containing a single quote —
            // extremely common in shell commands with quoted arguments —
            // would otherwise break out of the previous '...' literal and
            // let the remainder of the line execute as arbitrary Python.
            let escaped_cmd = serde_json::to_string(cmd).unwrap_or_else(|_| "\"\"".to_string());
            script.push_str(&format!("run_command({escaped_cmd})\n"));
        }

        script
    }
}

fn check_dependencies_with(deps: &[&str], mut available: impl FnMut(&str) -> bool) -> Result<()> {
    for dep in deps {
        if !available(dep) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("Required dependency '{}' not found", dep),
            ));
        }
    }
    Ok(())
}

impl SystemAutomation for LinuxAutomation {
    async fn execute_system_script(&self, script: &str) -> Result<String> {
        // Parse the script into individual commands
        let commands: Vec<_> = script
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();

        // For complex automation sequences, use Python as an intermediary
        if commands.len() > 1 {
            let python_script = self.create_python_script(&commands);
            super::checked_output(Command::new("python3").arg("-"), Some(&python_script)).await
        } else if let Some(cmd) = commands.first() {
            self.execute_input_command(cmd).await
        } else {
            Ok(String::new())
        }
    }

    fn get_temp_path(&self) -> PathBuf {
        std::env::temp_dir()
    }

    fn has_display(&self) -> bool {
        self.has_display()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn dependency_lookup_needs_no_which_executable_and_stops_at_first_missing() {
        let dir = tempfile::tempdir().unwrap();
        for (name, mode) in [("bash", 0o755), ("python3", 0o644)] {
            let path = dir.path().join(name);
            std::fs::write(&path, "#!/bin/sh\nexit 99\n").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        }
        let mut visited = Vec::new();
        let error = check_dependencies_with(&["bash", "python3", "xdotool"], |dep| {
            visited.push(dep.to_string());
            which::which_in(dep, Some(dir.path()), dir.path()).is_ok()
        })
        .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        assert_eq!(error.to_string(), "Required dependency 'python3' not found");
        assert_eq!(visited, ["bash", "python3"]);
        std::fs::set_permissions(
            dir.path().join("python3"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        assert!(
            check_dependencies_with(&["bash", "python3"], |dep| which::which_in(
                dep,
                Some(dir.path()),
                dir.path()
            )
            .is_ok())
            .is_ok()
        );
        let error = check_dependencies_with(&["xdotool"], |dep| {
            which::which_in(dep, Some(dir.path()), dir.path()).is_ok()
        })
        .unwrap_err();
        assert_eq!(error.to_string(), "Required dependency 'xdotool' not found");
    }

    #[tokio::test]
    async fn unsupported_commands_fail_without_accessing_the_desktop() {
        for display_server in [DisplayServer::X11, DisplayServer::Wayland] {
            let automation = LinuxAutomation { display_server };
            assert!(automation
                .execute_input_command("unsupported-command")
                .await
                .is_err());
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn nonzero_exit_is_an_error_and_success_keeps_stdout() {
        let failed = super::super::checked_output(
            Command::new("sh").args(["-c", "printf failed >&2; exit 7"]),
            None,
        )
        .await
        .unwrap_err();
        assert!(failed.to_string().contains("failed"));
        let success =
            super::super::checked_output(Command::new("sh").args(["-c", "printf success"]), None)
                .await
                .unwrap();
        assert_eq!(success, "success");
    }

    #[tokio::test]
    async fn multiline_automation_reads_python_source_from_stdin() {
        let automation = LinuxAutomation {
            display_server: DisplayServer::Unknown,
        };
        let script = automation.create_python_script(&["true", "true"]);
        let source = format!("assert __file__ == '<stdin>'\n{script}");
        super::super::checked_output(Command::new("python3").arg("-"), Some(&source))
            .await
            .unwrap();
        automation
            .execute_system_script("true\ntrue")
            .await
            .unwrap();
        assert!(automation
            .execute_system_script("true\nfalse")
            .await
            .is_err());
    }

    #[test]
    fn create_python_script_escapes_embedded_single_quotes() {
        let automation = LinuxAutomation::new();
        // A single quote in the command is extremely common (any shell
        // command with quoted arguments) and, before this fix, would break
        // out of the generated `run_command('...')` string literal and let
        // the remainder execute as arbitrary Python.
        let commands = ["echo 'hello world' && rm -rf /tmp/x"];
        let script = automation.create_python_script(&commands);

        assert!(
            !script.contains("run_command('echo"),
            "the vulnerable unescaped single-quoted form must not appear: {script}"
        );
        // The command must round-trip as a single Python string argument,
        // not fragment into multiple statements. Match on the call site
        // specifically (`run_command("`), not the `def run_command(cmd):`
        // definition earlier in the script, which also contains the
        // substring `run_command(`.
        assert_eq!(
            script.matches("run_command(\"").count(),
            1,
            "the embedded quote must not have split this into extra statements: {script}"
        );
        assert!(
            script.contains(r#"run_command("echo 'hello world' && rm -rf /tmp/x")"#),
            "the command must be embedded as one safely-escaped string literal: {script}"
        );
    }

    #[test]
    fn create_python_script_escapes_embedded_double_quotes_and_backslashes() {
        let automation = LinuxAutomation::new();
        let commands = [r#"echo "a\b""#];
        let script = automation.create_python_script(&commands);

        // Must be valid, parseable Python: an even number of unescaped
        // double quotes opening/closing the string literal.
        assert!(
            script.contains(r#"run_command("echo \"a\\b\"")"#),
            "double quotes and backslashes must be escaped: {script}"
        );
    }
}
