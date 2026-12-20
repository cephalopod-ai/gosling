use super::SystemAutomation;
use crate::subprocess::SubprocessExt;
use std::path::PathBuf;
use tokio::process::Command;

pub struct WindowsAutomation;

impl SystemAutomation for WindowsAutomation {
    async fn execute_system_script(&self, script: &str) -> std::io::Result<String> {
        let mut cmd = Command::new("powershell");
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", script])
            .env("GOSLING_TERMINAL", "1")
            .env("AGENT", "gosling")
            .set_no_window();
        super::checked_output(&mut cmd, None).await
    }

    fn get_temp_path(&self) -> PathBuf {
        std::env::var("TEMP")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from(r"C:\Windows\Temp"))
    }
}
