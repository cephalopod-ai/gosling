#[cfg(any(target_os = "linux", target_os = "android", all(test, unix)))]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "windows")]
pub use self::windows::WindowsAutomation as PlatformAutomation;

#[cfg(target_os = "macos")]
pub use self::macos::MacOSAutomation as PlatformAutomation;

#[cfg(any(target_os = "linux", target_os = "android"))]
pub use self::linux::LinuxAutomation as PlatformAutomation;

#[allow(dead_code)]
pub(super) trait SystemAutomation: Send + Sync {
    async fn execute_system_script(&self, script: &str) -> std::io::Result<String>;
    fn get_temp_path(&self) -> std::path::PathBuf;
    fn has_display(&self) -> bool {
        true
    }
}

pub fn create_system_automation() -> PlatformAutomation {
    #[cfg(target_os = "windows")]
    {
        PlatformAutomation
    }
    #[cfg(target_os = "macos")]
    {
        PlatformAutomation
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "windows",
        target_os = "ios",
        target_os = "none"
    )))]
    {
        PlatformAutomation::new()
    }
    #[cfg(any(target_os = "ios", target_os = "none"))]
    {
        unimplemented!("Unsupported operating system")
    }
}

pub(super) async fn checked_output(
    cmd: &mut tokio::process::Command,
    input: Option<&str>,
) -> std::io::Result<String> {
    let (status, stdout, stderr) =
        super::output_capped_with_timeout(cmd, input, super::DEFAULT_AUTOMATION_SCRIPT_TIMEOUT)
            .await?;
    if status.success() {
        Ok(stdout)
    } else {
        Err(std::io::Error::other(format!(
            "Automation process exited with {status}: {stderr}\n{stdout}"
        )))
    }
}
