use super::SystemAutomation;
use std::path::PathBuf;
use tokio::process::Command;

pub struct MacOSAutomation;

impl SystemAutomation for MacOSAutomation {
    async fn execute_system_script(&self, script: &str) -> std::io::Result<String> {
        super::checked_output(Command::new("osascript").args(["-e", script]), None).await
    }

    fn get_temp_path(&self) -> PathBuf {
        PathBuf::from("/tmp")
    }
}
