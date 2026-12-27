#[cfg(not(windows))]
use crate::subprocess::merged_path;
use crate::subprocess::SubprocessExt;
#[cfg(target_os = "macos")]
use base64::Engine;
use indoc::{formatdoc, indoc};
use reqwest::{Client, Url};
use rmcp::{
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{
        AnnotateAble, CallToolResult, Content, ErrorCode, ErrorData, Implementation,
        InitializeResult, ListResourcesResult, PaginatedRequestParams, RawResource,
        ReadResourceRequestParams, ReadResourceResult, Resource, ResourceContents,
        ServerCapabilities, ServerInfo,
    },
    schemars::JsonSchema,
    service::RequestContext,
    tool, tool_handler, tool_router, RoleServer, ServerHandler,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    sync::Mutex,
};
use tokio::process::Command;

const DEFAULT_AUTOMATION_SCRIPT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(300);

#[cfg(target_os = "macos")]
use rmcp::model::Role;
#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

mod docx_tool;
mod pdf_tool;
mod xlsx_tool;

mod platform;
#[cfg(not(target_os = "macos"))]
use platform::PlatformAutomation;
use platform::{create_system_automation, SystemAutomation};

/// Enum for save_as parameter in web_scrape tool
#[derive(Debug, Serialize, Deserialize, JsonSchema, Clone, Default)]
#[serde(rename_all = "lowercase")]
pub enum SaveAsFormat {
    /// Save as text (for HTML pages)
    #[default]
    Text,
    /// Save as JSON (for API responses)
    Json,
    /// Save as binary (for images and other files)
    Binary,
}

/// Parameters for the web_scrape tool
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct WebScrapeParams {
    /// The URL to fetch content from
    pub url: String,
    /// Format of the response.
    #[serde(default)]
    pub save_as: SaveAsFormat,
}

/// Enum for language parameter in automation_script tool
#[derive(Debug, Serialize, Deserialize, JsonSchema, Clone)]
#[serde(rename_all = "lowercase")]
pub enum ScriptLanguage {
    /// Shell/Bash script
    Shell,
    /// Batch script (Windows)
    Batch,
    /// Ruby script
    Ruby,
    /// PowerShell script
    Powershell,
}

fn script_command(language: &ScriptLanguage, path: &Path) -> Command {
    let mut cmd = match language {
        ScriptLanguage::Ruby => {
            let mut cmd = Command::new("ruby");
            cmd.arg(path);
            cmd
        }
        ScriptLanguage::Powershell => {
            let mut cmd = Command::new("powershell");
            cmd.args(["-NoProfile", "-NonInteractive", "-File"])
                .arg(path);
            cmd
        }
        #[cfg(windows)]
        ScriptLanguage::Shell | ScriptLanguage::Batch => {
            let mut cmd = Command::new("powershell");
            cmd.args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "& $env:GOSLING_BATCH_FILE; exit $LASTEXITCODE",
            ])
            .env("GOSLING_BATCH_FILE", path);
            cmd
        }
        #[cfg(not(windows))]
        ScriptLanguage::Shell | ScriptLanguage::Batch => {
            // Preserve executable scripts' shebangs, with the path as data.
            let mut cmd = Command::new("bash");
            cmd.args(["-c", r#"exec "$1""#, "gosling"]).arg(path);
            cmd
        }
    };
    cmd.env("GOSLING_TERMINAL", "1")
        .env("AGENT", "gosling")
        .set_no_window();
    cmd
}

#[cfg(not(windows))]
async fn apply_login_path(cmd: &mut Command) -> Result<(), ErrorData> {
    if let Some(path) = tokio::task::spawn_blocking(merged_path)
        .await
        .map_err(|e| ErrorData::internal_error(format!("Login PATH lookup failed: {e}"), None))?
    {
        cmd.env("PATH", path);
    }
    Ok(())
}

/// Like `Command::output()` but retains at most a bounded prefix of stdout
/// and stderr. The pipes are still drained to EOF so the child never blocks,
/// but a runaway script can no longer exhaust process memory (`.output()`
/// buffers everything it emits).
async fn output_capped(
    cmd: &mut Command,
) -> std::io::Result<(std::process::ExitStatus, String, String)> {
    output_capped_with_timeout(cmd, None, DEFAULT_AUTOMATION_SCRIPT_TIMEOUT).await
}

async fn output_capped_with_timeout(
    cmd: &mut Command,
    input: Option<&str>,
    timeout: std::time::Duration,
) -> std::io::Result<(std::process::ExitStatus, String, String)> {
    const MAX_CAPTURE: usize = 256 * 1024;

    async fn drain(pipe: Option<impl tokio::io::AsyncRead + Unpin>) -> String {
        use tokio::io::AsyncReadExt;
        let mut captured: Vec<u8> = Vec::new();
        let mut truncated = false;
        if let Some(mut pipe) = pipe {
            let mut chunk = [0u8; 8192];
            loop {
                match pipe.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if captured.len() < MAX_CAPTURE {
                            let take = n.min(MAX_CAPTURE - captured.len());
                            captured.extend_from_slice(&chunk[..take]);
                            truncated |= take < n;
                        } else {
                            truncated = true;
                        }
                    }
                }
            }
        }
        let mut text = String::from_utf8_lossy(&captured).into_owned();
        if truncated {
            text.push_str("\n... [output truncated]");
        }
        text
    }

    use tokio::io::AsyncWriteExt;
    cmd.stdin(if input.is_some() {
        std::process::Stdio::piped()
    } else {
        std::process::Stdio::null()
    })
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped())
    // If the tool-call future is dropped before the script finishes
    // (request cancelled, client disconnected), don't leave it running
    // orphaned.
    .kill_on_drop(true);
    let mut child = cmd.spawn()?;
    let stdin_pipe = child.stdin.take();
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    tokio::time::timeout(timeout, async move {
        let write_input = async move {
            if let (Some(mut stdin), Some(input)) = (stdin_pipe, input) {
                stdin.write_all(input.as_bytes()).await?;
            }
            Ok::<_, std::io::Error>(())
        };
        let collect_output = async {
            let (stdout, stderr, status) =
                tokio::join!(drain(stdout_pipe), drain(stderr_pipe), child.wait());
            status.map(|status| (status, stdout, stderr))
        };
        let ((), output) = tokio::try_join!(write_input, collect_output)?;
        Ok(output)
    })
    .await
    .map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            format!(
                "automation script exceeded the {} second host limit",
                timeout.as_secs()
            ),
        )
    })?
}

/// Enum for command parameter in cache tool
#[derive(Debug, Serialize, Deserialize, JsonSchema, Clone)]
#[serde(rename_all = "lowercase")]
pub enum CacheCommand {
    /// List all cached files
    List,
    /// View content of a cached file
    View,
    /// Delete a cached file
    Delete,
    /// Clear all cached files
    Clear,
}

/// Parameters for the automation_script tool
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct AutomationScriptParams {
    /// The scripting language to use
    #[serde(rename = "language")]
    pub language: ScriptLanguage,
    /// The script content
    pub script: String,
    /// Whether to save the script output to a file
    #[serde(default)]
    pub save_output: bool,
}

/// Parameters for the computer_control tool (Windows, Linux)
#[cfg(not(target_os = "macos"))]
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ComputerControlParams {
    /// The automation script content (PowerShell for Windows, shell for Linux)
    pub script: String,
    /// Whether to save the script output to a file
    #[serde(default)]
    pub save_output: bool,
}

/// Parameters for the computer_control tool (macOS — Peekaboo CLI passthrough)
#[cfg(target_os = "macos")]
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct ComputerControlParams {
    /// The peekaboo subcommand and arguments as a single string.
    /// Examples:
    ///   "see --app Safari --annotate"
    ///   "click --on B1"
    ///   "type --text \"hello\" --return"
    ///   "hotkey --keys cmd,c"
    ///   "app launch Safari --open https://example.com"
    ///   "window list --app Safari --json"
    ///   "press tab --count 3"
    ///   "clipboard --action get"
    pub command: String,
    /// Whether to capture and return a screenshot as part of the result.
    /// Useful after click/type actions to see the updated UI state.
    #[serde(default)]
    pub capture_screenshot: bool,
}

/// Parameters for the cache tool
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct CacheParams {
    /// The command to perform
    pub command: CacheCommand,
    /// Path to the cached file for view/delete commands
    pub path: Option<String>,
}

/// Parameters for the pdf_tool
/// Enum for operation parameter in pdf_tool
#[derive(Debug, Serialize, Deserialize, JsonSchema, Clone)]
#[serde(rename_all = "snake_case")]
pub enum PdfOperation {
    /// Extract all text content from the PDF
    ExtractText,
    /// Extract and save embedded images to PNG files
    ExtractImages,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct PdfToolParams {
    /// Path to the PDF file
    pub path: String,
    /// Operation to perform on the PDF
    pub operation: PdfOperation,
}

/// Enum for operation parameter in docx_tool
#[derive(Debug, Serialize, Deserialize, JsonSchema, Clone)]
#[serde(rename_all = "snake_case")]
pub enum DocxOperation {
    /// Extract all text content and structure from the DOCX
    ExtractText,
    /// Create a new DOCX or update existing one with provided content
    UpdateDoc,
}

/// Enum for update mode in docx_tool params
#[derive(Debug, Serialize, Deserialize, JsonSchema, Clone, Default)]
#[serde(rename_all = "snake_case")]
pub enum DocxUpdateMode {
    /// Add content to end of document (default)
    #[default]
    Append,
    /// Replace specific text with new content
    Replace,
    /// Add content with specific heading level and styling
    Structured,
    /// Add an image to the document (with optional caption)
    AddImage,
}

/// Enum for text alignment in docx_tool params
#[derive(Debug, Serialize, Deserialize, JsonSchema, Clone)]
#[serde(rename_all = "lowercase")]
pub enum TextAlignment {
    /// Left alignment
    Left,
    /// Center alignment
    Center,
    /// Right alignment
    Right,
    /// Justified alignment
    Justified,
}

/// Styling options for text in docx_tool
#[derive(Debug, Serialize, Deserialize, JsonSchema, Clone, Default)]
pub struct DocxTextStyle {
    /// Make text bold
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
    /// Make text italic
    #[serde(skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    /// Make text underlined
    #[serde(skip_serializing_if = "Option::is_none")]
    pub underline: Option<bool>,
    /// Font size in points
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u32>,
    /// Text color in hex format (e.g., 'FF0000' for red)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Text alignment
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alignment: Option<TextAlignment>,
}

/// Additional parameters for update_doc operation
#[derive(Debug, Serialize, Deserialize, JsonSchema, Clone, Default)]
pub struct DocxUpdateParams {
    /// Update mode (default: append)
    #[serde(default)]
    pub mode: DocxUpdateMode,
    /// Text to replace (required for replace mode)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_text: Option<String>,
    /// Heading level for structured mode (e.g., 'Heading1', 'Heading2')
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
    /// Path to the image file (required for add_image mode)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_path: Option<String>,
    /// Image width in pixels (optional)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    /// Image height in pixels (optional)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    /// Styling options for the text
    #[serde(skip_serializing_if = "Option::is_none")]
    pub style: Option<DocxTextStyle>,
}

/// Parameters for the docx_tool
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct DocxToolParams {
    /// Path to the DOCX file
    pub path: String,
    /// Operation to perform on the DOCX
    pub operation: DocxOperation,
    /// Content to write (required for update_doc operation)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// Additional parameters for update_doc operation
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<DocxUpdateParams>,
}

/// Parameters for the xlsx_tool
/// Enum for operation parameter in xlsx_tool
#[derive(Debug, Serialize, Deserialize, JsonSchema, Clone)]
#[serde(rename_all = "snake_case")]
pub enum XlsxOperation {
    /// List all worksheets in the workbook
    ListWorksheets,
    /// Get column names from a worksheet
    GetColumns,
    /// Get values and formulas from a cell range
    GetRange,
    /// Search for text in a worksheet
    FindText,
    /// Update a single cell's value
    UpdateCell,
    /// Get value and formula from a specific cell
    GetCell,
    /// Save changes back to the file
    Save,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct XlsxToolParams {
    /// Path to the XLSX file
    pub path: String,
    /// Operation to perform on the XLSX file
    pub operation: XlsxOperation,
    /// Worksheet name (if not provided, uses first worksheet)
    pub worksheet: Option<String>,
    /// Cell range in A1 notation (e.g., 'A1:C10') for get_range operation
    pub range: Option<String>,
    /// Text to search for in find_text operation
    pub search_text: Option<String>,
    /// Whether search should be case-sensitive
    #[serde(default)]
    pub case_sensitive: bool,
    /// Row number for update_cell and get_cell operations
    pub row: Option<u32>,
    /// Column number for update_cell and get_cell operations
    pub col: Option<u32>,
    /// New value for update_cell operation
    pub value: Option<String>,
}

/// ComputerController MCP Server using official RMCP SDK
#[derive(Clone)]
pub struct ComputerControllerServer {
    tool_router: ToolRouter<Self>,
    cache_dir: PathBuf,
    /// MIME types by file URI; the files themselves are read on request.
    active_resources: Arc<Mutex<HashMap<String, String>>>,
    instructions: String,
    #[cfg(not(target_os = "macos"))]
    system_automation: Arc<PlatformAutomation>,
    #[cfg(target_os = "macos")]
    peekaboo_installed: Arc<AtomicBool>,
}

impl Default for ComputerControllerServer {
    fn default() -> Self {
        Self::new()
    }
}

#[tool_router(router = tool_router)]
impl ComputerControllerServer {
    pub fn new() -> Self {
        // - macOS/Linux: ~/.cache/gosling/computer_controller/
        // - Windows:     ~\AppData\Local\Block\gosling\cache\computer_controller\
        let cache_dir = select_cache_dir(
            crate::gosling_cache_dir("computer_controller"),
            &create_system_automation().get_temp_path(),
        );

        fs::create_dir_all(&cache_dir).unwrap_or_else(|_| {
            // This server is driven over stdio as a JSON-RPC transport
            // (see mcp_server_runner.rs); writing to stdout here would
            // corrupt that stream ahead of the first real response.
            eprintln!(
                "Warning: Failed to create cache directory at {:?}",
                cache_dir
            )
        });

        let system_automation = Arc::new(create_system_automation());

        let has_display = system_automation.has_display();

        let os_specific_instructions = match (std::env::consts::OS, has_display) {
            ("windows", _) => indoc! {r#"
            Here are some extra tools:
            automation_script
              - Create and run PowerShell or Batch scripts
              - PowerShell is recommended for most tasks
              - Scripts can save their output to files
              - Windows-specific features:
                - PowerShell for system automation and UI control
                - Windows Management Instrumentation (WMI)
                - Registry access and system settings
              - Use the screenshot tool if needed to help with tasks

            computer_control
              - System automation using PowerShell
              - Consider the screenshot tool to work out what is on screen and what to do to help with the control task.
            "#},
            ("macos", _) => indoc! {r#"
            Here are some extra tools:
            automation_script
              - Create and run Shell, Ruby, or AppleScript scripts
              - Scripts can save their output to files

            computer_control — Peekaboo CLI for macOS UI automation (must be installed by the user).
              Peekaboo captures/inspects screens, targets UI elements, drives input, and manages
              apps/windows/menus. Pass a peekaboo subcommand string as the `command` parameter.
              Set `capture_screenshot: true` to capture the screen after actions (click, type, etc.).
              Commands support `--json`/`-j` for structured output. Run `peekaboo <cmd> --help` for
              full flags if needed.

              Quickstart (most reliable flow):
                1. command: "see --app Safari --annotate"    — get annotated screenshot with element IDs
                2. command: "click --on B3 --app Safari"     — click element B3
                3. command: "type \"user@example.com\" --app Safari"  — type text
                4. command: "press tab --count 1 --app Safari"       — press tab
                5. command: "type \"password\" --app Safari --return" — type and press enter

              Vision:
              - see — annotated UI map with element IDs and optional AI analysis
                `see --app Safari --annotate`, `see --mode screen --screen-index 0`
                `see --app Notes --analyze "describe what's on screen"`
              - image — capture screenshots without annotation
                `image --mode frontmost`, `image --mode screen --screen-index 1 --retina`
                `image --app Safari --window-title "Dashboard" --analyze "Summarize KPIs"`
              - capture — live motion-aware capture
                `capture live --mode region --region 100,100,800,600 --duration 30`

              Interaction:
              - click — by element ID, query, or coordinates with smart waits
                `click --on B1`, `click --coords 100,200`, `click --on B1 --double`, `click --on B1 --right`
              - type — text input with optional control keys
                `type "hello" --return`, `type "text" --clear --app Notes`, `type "slow" --wpm 80`
              - press — special key sequences with repeats
                `press tab --count 3`, `press escape`, `press return`, `press space`
              - hotkey — modifier key combos (comma-separated)
                `hotkey --keys cmd,c`, `hotkey --keys cmd,shift,t`, `hotkey --keys cmd,a`
              - paste — set clipboard then paste (more reliable than type for long text)
                `paste --text "long multi-line content"`
              - scroll — directional scrolling with optional targeting
                `scroll --direction down --amount 5 --smooth`, `scroll --direction up --amount 3`
              - drag — drag between elements or coordinates
                `drag --from B1 --to T2`, `drag --from-coords 100,100 --to-coords 500,300`
              - swipe — gesture-style drags
                `swipe --from-coords 100,500 --to-coords 100,200 --duration 800`
              - move — cursor positioning
                `move 500,300 --smooth`

              Apps & Windows:
              - app — launch, quit, switch, list applications
                `app launch Safari --open https://example.com`, `app quit Safari`
                `app switch Safari`, `app list`, `app hide Safari`, `app unhide Safari`
              - window — manage window position, size, focus, list
                `window list --app Safari --json`, `window focus --app Safari`
                `window set-bounds --app Safari --x 50 --y 50 --width 1200 --height 800`
                `window close --app Safari`, `window minimize --app Safari`
              - list — enumerate apps, windows, screens
                `list apps --json`, `list windows --json`, `list screens --json`
              - space — macOS Spaces (virtual desktops)
                `space list`, `space switch --index 2`

              Menus & System:
              - menu — click application menu items
                `menu click --app Safari --item "New Window"`
                `menu click --app TextEdit --path "Format > Font > Show Fonts"`
              - menubar — status bar / menu extras
                `menubar list --json`, `menubar click --title "WiFi"`
              - dock — Dock items
                `dock launch Safari`, `dock list --json`
              - dialog — system dialogs and alerts
                `dialog click --button "OK"`, `dialog list`
              - clipboard — read/write clipboard
                `clipboard --action get`, `clipboard --action set --text "content"`
              - open — open URLs or files with app targeting
                `open https://example.com --app Safari`
              - permissions — check Screen Recording / Accessibility status
                `permissions status`

              Common targeting parameters (work across most commands):
              - App/window: `--app Name`, `--pid 1234`, `--window-title "title"`, `--window-id 5678`, `--window-index 0`
              - Elements: `--on B1` (element ID from see), `--coords 100,200`
              - Snapshot reuse: `--snapshot <id>` (reuse a previous see result without re-capturing)
              - Focus: `--no-auto-focus`, `--space-switch`, `--bring-to-current-space`

              Tips:
              - Always `see --annotate` first to identify element IDs before clicking
              - Use `--json` for structured output on list/query commands
              - Use `paste` over `type` for long or multi-line text
              - Use `--screen-index` for multi-monitor setups
              - If something fails, check `permissions status` for missing permissions
              - Use `capture_screenshot: true` on click/type/press actions to verify the result
            "#},
            (_, true) => indoc! {r#"
            Here are some extra tools:
            automation_script
              - Create and run Shell scripts
              - Shell (bash) is recommended for most tasks
              - Scripts can save their output to files
              - Linux-specific features:
                - System automation through shell scripting
                - X11/Wayland window management
                - D-Bus system services integration
                - Desktop environment control
              - Use the screenshot tool if needed to help with tasks

            computer_control
              - System automation using shell commands and system tools
              - Desktop environment automation (GNOME, KDE, etc.)
              - Consider the screenshot tool to work out what is on screen and what to do to help with the control task.

            When you need to interact with websites or web applications, consider using tools like xdotool or wmctrl for:
              - Window management
              - Simulating keyboard/mouse input
              - Automating UI interactions
              - Desktop environment control
            "#},
            (_, false) => indoc! {r#"
            Here are some extra tools:
            automation_script
              - Create and run Shell scripts
              - Shell (bash) is recommended for most tasks
              - Scripts can save their output to files
              - Linux-specific features:
                - System automation through shell scripting
                - D-Bus system services integration

            Note: No display server detected (headless mode). The computer_control tool
            is not available in this environment. Use automation_script for shell-based tasks.
            "#},
        };

        let instructions = formatdoc! {r#"
            You are a helpful assistant to a power user who is not a professional developer, but you may use development tools to help assist them.
            The user may not know how to break down tasks, so you will need to ensure that you do, and run things in batches as needed.
            The ComputerControllerExtension helps you with common tasks like web scraping,
            data processing, and automation without requiring programming expertise.

            You can use scripting as needed to work with text files of data, such as csvs, json, or text files etc.
            Using the developer extension is allowed for more sophisticated tasks or instructed to (js or py can be helpful for more complex tasks if tools are available).

            Accessing web sites, even apis, may be common (you can use scripting to do this) without troubling them too much (they won't know what limits are).
            Try to do your best to find ways to complete a task without too many questions or offering options unless it is really unclear, find a way if you can.
            You can also guide them steps if they can help out as you go along.

            There is already a screenshot tool available you can use if needed to see what is on screen.

            {os_instructions}

            web_scrape
              - Fetch content from html websites and APIs
              - Save as text, JSON, or binary files
              - Content is cached locally for later use
              - This is not optimised for complex websites, so don't use this as the first tool.
            cache
              - Manage your cached files
              - List, view, delete files
              - Clear all cached data
            The extension automatically manages:
            - Cache directory: {cache_dir}
            - File organization and cleanup
            "#,
            os_instructions = os_specific_instructions,
            cache_dir = cache_dir.display()
        };

        let mut tool_router = Self::tool_router();
        if !has_display {
            tool_router.remove_route("computer_control");
        }

        Self {
            tool_router,
            cache_dir,
            active_resources: Arc::new(Mutex::new(HashMap::new())),
            instructions,
            #[cfg(not(target_os = "macos"))]
            system_automation,
            #[cfg(target_os = "macos")]
            peekaboo_installed: Arc::new(AtomicBool::new(crate::peekaboo::is_peekaboo_installed())),
        }
    }

    async fn save_to_cache(
        &self,
        content: &[u8],
        prefix: &str,
        extension: &str,
    ) -> Result<PathBuf, ErrorData> {
        create_cache_file(&self.cache_dir, prefix, extension, content).map_err(|e| {
            ErrorData::new(
                ErrorCode::INTERNAL_ERROR,
                format!("Failed to write to cache: {}", e),
                None,
            )
        })
    }

    // Helper function to register a file as a resource
    fn register_as_resource(&self, cache_path: &PathBuf, mime_type: &str) -> Result<(), ErrorData> {
        let uri = Url::from_file_path(cache_path)
            .map_err(|_| {
                ErrorData::new(
                    ErrorCode::INTERNAL_ERROR,
                    "Invalid cache path".to_string(),
                    None,
                )
            })?
            .to_string();

        self.active_resources
            .lock()
            .unwrap()
            .insert(uri, mime_type.to_string());
        Ok(())
    }

    fn read_cached_resource(&self, uri: &str) -> Result<ResourceContents, ErrorData> {
        let not_found = || {
            ErrorData::new(
                ErrorCode::INVALID_REQUEST,
                format!("Resource not found: {}", uri),
                None,
            )
        };
        let mime_type = self
            .active_resources
            .lock()
            .unwrap()
            .get(uri)
            .cloned()
            .ok_or_else(not_found)?;
        let path = Url::parse(uri)
            .ok()
            .and_then(|url| url.to_file_path().ok())
            .ok_or_else(not_found)?;
        let bytes = fs::read(self.resolve_cached_file_path(&path.to_string_lossy())?)
            .map_err(|e| ErrorData::internal_error(format!("Failed to read file: {e}"), None))?;

        Ok(match String::from_utf8(bytes) {
            Ok(text) => ResourceContents::TextResourceContents {
                uri: uri.to_string(),
                mime_type: Some(mime_type),
                text,
                meta: None,
            },
            Err(error) => ResourceContents::BlobResourceContents {
                uri: uri.to_string(),
                mime_type: Some(mime_type),
                blob: base64::prelude::BASE64_STANDARD.encode(error.as_bytes()),
                meta: None,
            },
        })
    }

    /// Fetch and save content from a web page
    #[tool(
        name = "web_scrape",
        description = "
            Fetch and save content from a web page. The content can be saved as:
            - text (for HTML pages)
            - json (for API responses)
            - binary (for images and other files)
            Returns 'Content saved to: <path>'. Use cache to read the content.
        "
    )]
    pub async fn web_scrape(
        &self,
        params: Parameters<WebScrapeParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let params = params.0;
        let url = &params.url;
        let save_as = params.save_as;

        let bytes = tokio::time::timeout(WEB_SCRAPE_TIMEOUT, fetch_web_scrape(url))
            .await
            .map_err(|_| ErrorData::internal_error("Web scrape timed out", None))??;
        let (content, extension, mime_type) = match save_as {
            SaveAsFormat::Text | SaveAsFormat::Json => {
                let text = String::from_utf8_lossy(&bytes);
                check_web_scrape_size(text.len() as u64, MAX_WEB_SCRAPE_BYTES)?;
                if matches!(save_as, SaveAsFormat::Json) {
                    serde_json::from_str::<serde_json::Value>(&text).map_err(|e| {
                        ErrorData::internal_error(format!("Invalid JSON response: {e}"), None)
                    })?;
                    (text.into_owned().into_bytes(), "json", "application/json")
                } else {
                    (text.into_owned().into_bytes(), "txt", "text/plain")
                }
            }
            SaveAsFormat::Binary => (bytes, "bin", "application/octet-stream"),
        };

        // Save to cache
        let cache_path = self.save_to_cache(&content, "web", extension).await?;

        // Register as a resource
        self.register_as_resource(&cache_path, mime_type)?;

        Ok(CallToolResult::success(vec![Content::text(format!(
            "Content saved to: {}",
            cache_path.display()
        ))]))
    }

    /// Create and run small scripts for automation tasks
    #[cfg(target_os = "windows")]
    #[tool(
        name = "automation_script",
        description = "
            Create and run small PowerShell or Batch scripts for automation tasks.
            PowerShell is recommended for most tasks.

            The script is saved to a temporary file and executed with a 300-second host limit.
            Some examples:
            - Sort unique lines: Get-Content file.txt | Sort-Object -Unique
            - Extract CSV column: Import-Csv file.csv | Select-Object -ExpandProperty Column2
            - Find text: Select-String -Pattern 'pattern' -Path file.txt
        ",
        annotations(destructive_hint = true, open_world_hint = true)
    )]
    pub async fn automation_script(
        &self,
        params: Parameters<AutomationScriptParams>,
    ) -> Result<CallToolResult, ErrorData> {
        self.automation_script_impl(params).await
    }

    /// Create and run small scripts for automation tasks
    #[cfg(target_os = "macos")]
    #[tool(
        name = "automation_script",
        description = "
            Create and run Shell, Ruby, or AppleScript (via osascript) scripts.
            Use shell (bash) for most tasks. AppleScript for app scripting and system settings.
            Scripts are terminated after the 300-second host limit.
            Examples:
                - sort file.txt | uniq
                - awk -F ',' '{ print $2}' file.csv
                - osascript -e 'tell app \"Finder\" to get name of every window'
        ",
        annotations(destructive_hint = true, open_world_hint = true)
    )]
    pub async fn automation_script(
        &self,
        params: Parameters<AutomationScriptParams>,
    ) -> Result<CallToolResult, ErrorData> {
        self.automation_script_impl(params).await
    }

    /// Create and run small scripts for automation tasks
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    #[tool(
        name = "automation_script",
        description = "
            Create and run Shell scripts for automation tasks.
            Consider using shell script (bash) for most simple tasks first.
            Scripts are terminated after the 300-second host limit.
            Examples:
                - sort file.txt | uniq
                - awk -F ',' '{ print $2}' file.csv
                - grep pattern file.txt
        ",
        annotations(destructive_hint = true, open_world_hint = true)
    )]
    pub async fn automation_script(
        &self,
        params: Parameters<AutomationScriptParams>,
    ) -> Result<CallToolResult, ErrorData> {
        self.automation_script_impl(params).await
    }

    async fn automation_script_impl(
        &self,
        params: Parameters<AutomationScriptParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let params = params.0;
        let language = params.language;
        let script = &params.script;
        let save_output = params.save_output;

        let mut dir = tempfile::Builder::new();
        dir.prefix("gosling-automation-");
        #[cfg(unix)]
        dir.permissions(fs::Permissions::from_mode(0o700));
        let script_dir = dir.tempdir().map_err(|e| {
            ErrorData::new(
                ErrorCode::INTERNAL_ERROR,
                format!("Failed to create temporary directory: {}", e),
                None,
            )
        })?;

        let filename = match language {
            ScriptLanguage::Shell | ScriptLanguage::Batch if cfg!(windows) => "script.bat",
            ScriptLanguage::Shell | ScriptLanguage::Batch => "script.sh",
            ScriptLanguage::Ruby => "script.rb",
            ScriptLanguage::Powershell => "script.ps1",
        };
        let script_path = script_dir.path().join(filename);
        fs::write(&script_path, script)
            .map_err(|e| ErrorData::internal_error(format!("Failed to write script: {e}"), None))?;
        #[cfg(unix)]
        if matches!(language, ScriptLanguage::Shell | ScriptLanguage::Batch) {
            fs::set_permissions(&script_path, fs::Permissions::from_mode(0o700)).map_err(|e| {
                ErrorData::internal_error(format!("Failed to set execute permissions: {e}"), None)
            })?;
        }

        let mut cmd = script_command(&language, &script_path);
        #[cfg(not(windows))]
        if !matches!(language, ScriptLanguage::Powershell) {
            apply_login_path(&mut cmd).await?;
        }
        let (status, output_str, error_str) = output_capped(&mut cmd)
            .await
            .map_err(|e| ErrorData::internal_error(format!("Failed to run script: {e}"), None))?;

        let mut result = if status.success() {
            format!("Script completed successfully.\n\nOutput:\n{}", output_str)
        } else {
            format!(
                "Script failed with error code {}.\n\nError:\n{}\nOutput:\n{}",
                status, error_str, output_str
            )
        };

        // Save output if requested
        if save_output && !output_str.is_empty() {
            let cache_path = self
                .save_to_cache(output_str.as_bytes(), "script_output", "txt")
                .await?;
            result.push_str(&format!("\n\nOutput saved to: {}", cache_path.display()));

            // Register as a resource
            self.register_as_resource(&cache_path, "text")?;
        }

        Ok(if status.success() {
            CallToolResult::success(vec![Content::text(result)])
        } else {
            CallToolResult::error(vec![Content::text(result)])
        })
    }

    /// Control the computer using system automation
    #[cfg(target_os = "windows")]
    #[tool(
        name = "computer_control",
        description = "
            Control the computer using Windows system automation.

            Features available:
            - PowerShell automation for system control
            - UI automation through PowerShell
            - File and system management
            - Windows-specific features and settings

            Can be combined with screenshot tool for visual task assistance.
        ",
        annotations(destructive_hint = true, open_world_hint = true)
    )]
    pub async fn computer_control(
        &self,
        params: Parameters<ComputerControlParams>,
    ) -> Result<CallToolResult, ErrorData> {
        self.computer_control_impl(params).await
    }

    /// Control the computer using Peekaboo CLI for macOS GUI automation.
    /// Requires an existing user-installed Peekaboo executable.
    #[cfg(target_os = "macos")]
    #[tool(
        name = "computer_control",
        description = "
            macOS UI automation via Peekaboo CLI. Pass a subcommand string as `command`.

            Core workflow: see → click → type
            1. see --app Safari --annotate  (get annotated screenshot with element IDs)
            2. click --on B3               (click element by ID)
            3. type \"hello\" --return       (type text, press enter)

            Key commands: see, image, click, type, press, hotkey, paste, scroll, drag,
            swipe, move, app, window, list, menu, menubar, dock, dialog, clipboard,
            space, open, permissions.

            Targeting: --app Name, --window-title, --window-id, --on ID, --coords x,y
            Set capture_screenshot=true to verify UI state after actions.
            See extension instructions for full command reference and examples.
        ",
        annotations(destructive_hint = true, open_world_hint = true)
    )]
    pub async fn computer_control(
        &self,
        params: Parameters<ComputerControlParams>,
    ) -> Result<CallToolResult, ErrorData> {
        self.peekaboo_impl(params).await
    }

    /// Control the computer using system automation
    #[cfg(target_os = "linux")]
    #[tool(
        name = "computer_control",
        description = "
            Control the computer using Linux system automation.

            Features available:
            - Shell scripting for system control
            - X11/Wayland window management
            - D-Bus for system services
            - File and system management
            - Desktop environment control (GNOME, KDE, etc.)
            - Process management and monitoring
            - System settings and configurations

            Can be combined with screenshot tool for visual task assistance.
        ",
        annotations(destructive_hint = true, open_world_hint = true)
    )]
    pub async fn computer_control(
        &self,
        params: Parameters<ComputerControlParams>,
    ) -> Result<CallToolResult, ErrorData> {
        self.computer_control_impl(params).await
    }

    /// Control the computer using system automation (fallback for other OS)
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    #[tool(
        name = "computer_control",
        description = "Control the computer using system automation. Features available depend on your operating system. Can be combined with screenshot tool for visual task assistance.",
        annotations(destructive_hint = true, open_world_hint = true)
    )]
    pub async fn computer_control(
        &self,
        params: Parameters<ComputerControlParams>,
    ) -> Result<CallToolResult, ErrorData> {
        self.computer_control_impl(params).await
    }

    #[cfg(not(target_os = "macos"))]
    async fn computer_control_impl(
        &self,
        params: Parameters<ComputerControlParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let params = params.0;
        let script = &params.script;
        let save_output = params.save_output;

        // Use platform-specific automation
        let output = match self.system_automation.execute_system_script(script).await {
            Ok(output) => output,
            Err(error) => {
                return Ok(CallToolResult::error(vec![Content::text(format!(
                    "Failed to execute script: {error}"
                ))]))
            }
        };

        let mut result = format!("Script completed successfully.\n\nOutput:\n{}", output);

        // Save output if requested
        if save_output && !output.is_empty() {
            let cache_path = self
                .save_to_cache(output.as_bytes(), "automation_output", "txt")
                .await?;
            result.push_str(&format!("\n\nOutput saved to: {}", cache_path.display()));

            // Register as a resource
            self.register_as_resource(&cache_path, "text")?;
        }

        Ok(CallToolResult::success(vec![Content::text(result)]))
    }

    #[cfg(target_os = "macos")]
    fn ensure_peekaboo(&self) -> Result<(), ErrorData> {
        if self.peekaboo_installed.load(Ordering::Relaxed) {
            return Ok(());
        }
        if crate::peekaboo::is_peekaboo_installed() {
            self.peekaboo_installed.store(true, Ordering::Relaxed);
            return Ok(());
        }
        Err(ErrorData::new(
            ErrorCode::RESOURCE_NOT_FOUND,
            "Peekaboo is not installed. Ask the user to review and install it manually; computer_control never installs software. The Homebrew formula is steipete/tap/peekaboo. Peekaboo requires macOS 15+ with Screen Recording and Accessibility permissions.",
            None,
        ))
    }

    #[cfg(target_os = "macos")]
    async fn run_peekaboo_cmd(&self, args: &[&str]) -> Result<String, ErrorData> {
        let mut cmd = Command::new("peekaboo");
        cmd.args(args);
        apply_login_path(&mut cmd).await?;
        platform::checked_output(&mut cmd, None).await.map_err(|e| {
            ErrorData::internal_error(
                format!(
                    "Failed to run peekaboo {}: {e}",
                    args.first().unwrap_or(&"")
                ),
                None,
            )
        })
    }

    #[cfg(target_os = "macos")]
    async fn peekaboo_impl(
        &self,
        params: Parameters<ComputerControlParams>,
    ) -> Result<CallToolResult, ErrorData> {
        self.ensure_peekaboo()?;
        let params = params.0;

        let args = shell_words::split(&params.command).map_err(|e| {
            ErrorData::new(
                ErrorCode::INVALID_PARAMS,
                format!("Failed to parse command: {}", e),
                None,
            )
        })?;
        if args.is_empty() {
            return Err(ErrorData::new(
                ErrorCode::INVALID_PARAMS,
                "Command cannot be empty".to_string(),
                None,
            ));
        }

        let is_see = args[0] == "see";
        let is_image = args[0] == "image";
        let screenshot_path = if is_see || is_image {
            Some(
                create_capture_path(&self.cache_dir, &args[0], "png").map_err(|e| {
                    ErrorData::new(
                        ErrorCode::INTERNAL_ERROR,
                        format!("Failed to prepare a screenshot path: {}", e),
                        None,
                    )
                })?,
            )
        } else {
            None
        };

        let mut full_args: Vec<String> = args.clone();

        if let Some(ref path) = screenshot_path {
            if !full_args.iter().any(|a| a == "--path") {
                full_args.push("--path".to_string());
                full_args.push(path.to_string_lossy().to_string());
            }
        }
        if is_see && !full_args.iter().any(|a| a == "--json-output") {
            full_args.push("--json-output".to_string());
        }

        let wants_json = matches!(
            args[0].as_str(),
            "list" | "window" | "menubar" | "permissions" | "clipboard"
        );
        if wants_json
            && !full_args.iter().any(|a| a == "--json" || a == "-j")
            && !full_args.iter().any(|a| a == "--json-output")
        {
            full_args.push("--json".to_string());
        }

        let arg_refs: Vec<&str> = full_args.iter().map(|s| s.as_str()).collect();
        let stdout = self.run_peekaboo_cmd(&arg_refs).await?;

        let mut contents = Vec::new();

        if let Some(ref path) = screenshot_path {
            let annotated = path.to_string_lossy().replace(".png", "_annotated.png");
            let image_path = if is_see && std::path::Path::new(&annotated).exists() {
                PathBuf::from(&annotated)
            } else {
                path.clone()
            };
            if image_path.exists() {
                if let Ok(bytes) = fs::read(&image_path) {
                    let data = base64::prelude::BASE64_STANDARD.encode(&bytes);
                    contents.push(Content::image(data, "image/png").with_priority(0.0));
                }
            }
        }

        if params.capture_screenshot && screenshot_path.is_none() {
            if let Ok(cap_path) = create_capture_path(&self.cache_dir, "peekaboo_capture", "png") {
                let cap_path_str = cap_path.to_string_lossy().to_string();
                if self
                    .run_peekaboo_cmd(&["image", "--mode", "frontmost", "--path", &cap_path_str])
                    .await
                    .is_ok()
                    && cap_path.exists()
                {
                    if let Ok(bytes) = fs::read(&cap_path) {
                        let data = base64::prelude::BASE64_STANDARD.encode(&bytes);
                        contents.push(Content::image(data, "image/png").with_priority(0.0));
                    }
                }
            }
        }

        let text = if stdout.len() > 12000 {
            let truncated: String = stdout.chars().take(12000).collect();
            format!(
                "{}\n\n[Output truncated. {} total chars.]",
                truncated,
                stdout.len()
            )
        } else {
            stdout
        };

        contents.insert(0, Content::text(&text).with_audience(vec![Role::Assistant]));

        Ok(CallToolResult::success(contents))
    }

    /// Process Excel (XLSX) files to read and manipulate spreadsheet data
    #[tool(
        name = "xlsx_tool",
        description = "
            Process Excel (XLSX) files to read and manipulate spreadsheet data.
            Supports operations:
            - list_worksheets: List all worksheets in the workbook (returns name, index, column_count, row_count)
            - get_columns: Get column names from a worksheet (returns values from the first row)
            - get_range: Get values and formulas from a cell range (e.g., 'A1:C10') (returns a 2D array organized as [row][column])
            - find_text: Search for text in a worksheet (returns a list of (row, column) coordinates)
            - update_cell: Update a single cell's value (returns confirmation message)
            - get_cell: Get value and formula from a specific cell (returns both value and formula if present)
            - save: Confirm that there are no pending changes (update_cell saves immediately)

            Use this when working with Excel spreadsheets to analyze or modify data.
        "
    )]
    pub async fn xlsx_tool(
        &self,
        params: Parameters<XlsxToolParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let params = params.0;
        let path = resolve_document_path(&params.path)?;
        let operation = params.operation;

        match operation {
            XlsxOperation::ListWorksheets => {
                let xlsx = xlsx_tool::XlsxTool::new(&path)
                    .map_err(|e| ErrorData::new(ErrorCode::INTERNAL_ERROR, e.to_string(), None))?;
                let worksheets = xlsx
                    .list_worksheets()
                    .map_err(|e| ErrorData::new(ErrorCode::INTERNAL_ERROR, e.to_string(), None))?;
                Ok(CallToolResult::success(vec![Content::text(format!(
                    "{:#?}",
                    worksheets
                ))]))
            }
            XlsxOperation::GetColumns => {
                let xlsx = xlsx_tool::XlsxTool::new(&path)
                    .map_err(|e| ErrorData::new(ErrorCode::INTERNAL_ERROR, e.to_string(), None))?;
                let worksheet = if let Some(name) = &params.worksheet {
                    xlsx.get_worksheet_by_name(name).map_err(|e| {
                        ErrorData::new(ErrorCode::INTERNAL_ERROR, e.to_string(), None)
                    })?
                } else {
                    xlsx.get_worksheet_by_index(0).map_err(|e| {
                        ErrorData::new(ErrorCode::INTERNAL_ERROR, e.to_string(), None)
                    })?
                };
                let columns = xlsx
                    .get_column_names(worksheet)
                    .map_err(|e| ErrorData::new(ErrorCode::INTERNAL_ERROR, e.to_string(), None))?;
                Ok(CallToolResult::success(vec![Content::text(format!(
                    "{:#?}",
                    columns
                ))]))
            }
            XlsxOperation::GetRange => {
                let range = params.range.as_ref().ok_or_else(|| {
                    ErrorData::new(
                        ErrorCode::INVALID_PARAMS,
                        "Missing 'range' parameter".to_string(),
                        None,
                    )
                })?;

                let xlsx = xlsx_tool::XlsxTool::new(&path)
                    .map_err(|e| ErrorData::new(ErrorCode::INTERNAL_ERROR, e.to_string(), None))?;
                let worksheet = if let Some(name) = &params.worksheet {
                    xlsx.get_worksheet_by_name(name).map_err(|e| {
                        ErrorData::new(ErrorCode::INTERNAL_ERROR, e.to_string(), None)
                    })?
                } else {
                    xlsx.get_worksheet_by_index(0).map_err(|e| {
                        ErrorData::new(ErrorCode::INTERNAL_ERROR, e.to_string(), None)
                    })?
                };
                let range_data = xlsx
                    .get_range(worksheet, range)
                    .map_err(|e| ErrorData::new(ErrorCode::INTERNAL_ERROR, e.to_string(), None))?;
                Ok(CallToolResult::success(vec![Content::text(format!(
                    "{:#?}",
                    range_data
                ))]))
            }
            XlsxOperation::FindText => {
                let search_text = params.search_text.as_ref().ok_or_else(|| {
                    ErrorData::new(
                        ErrorCode::INVALID_PARAMS,
                        "Missing 'search_text' parameter".to_string(),
                        None,
                    )
                })?;

                let case_sensitive = params.case_sensitive;

                let xlsx = xlsx_tool::XlsxTool::new(&path)
                    .map_err(|e| ErrorData::new(ErrorCode::INTERNAL_ERROR, e.to_string(), None))?;
                let worksheet = if let Some(name) = &params.worksheet {
                    xlsx.get_worksheet_by_name(name).map_err(|e| {
                        ErrorData::new(ErrorCode::INTERNAL_ERROR, e.to_string(), None)
                    })?
                } else {
                    xlsx.get_worksheet_by_index(0).map_err(|e| {
                        ErrorData::new(ErrorCode::INTERNAL_ERROR, e.to_string(), None)
                    })?
                };
                let matches = xlsx
                    .find_in_worksheet(worksheet, search_text, case_sensitive)
                    .map_err(|e| ErrorData::new(ErrorCode::INTERNAL_ERROR, e.to_string(), None))?;
                Ok(CallToolResult::success(vec![Content::text(format!(
                    "Found matches at: {:#?}",
                    matches
                ))]))
            }
            XlsxOperation::UpdateCell => {
                let row = required_xlsx_coordinate(params.row, "row")?;
                let col = required_xlsx_coordinate(params.col, "col")?;
                let value = params.value.as_ref().ok_or_else(|| {
                    ErrorData::new(
                        ErrorCode::INVALID_PARAMS,
                        "Missing 'value' parameter".to_string(),
                        None,
                    )
                })?;

                let mut xlsx = xlsx_tool::XlsxTool::new(&path)
                    .map_err(|e| ErrorData::new(ErrorCode::INTERNAL_ERROR, e.to_string(), None))?;
                let worksheet_name = match params.worksheet.as_deref() {
                    Some(name) => name.to_string(),
                    None => xlsx.default_worksheet_name().map_err(|e| {
                        ErrorData::new(ErrorCode::INTERNAL_ERROR, e.to_string(), None)
                    })?,
                };
                xlsx.update_cell(&worksheet_name, row, col, value)
                    .map_err(|e| ErrorData::new(ErrorCode::INTERNAL_ERROR, e.to_string(), None))?;
                xlsx.save(&path)
                    .map_err(|e| ErrorData::new(ErrorCode::INTERNAL_ERROR, e.to_string(), None))?;
                Ok(CallToolResult::success(vec![Content::text(format!(
                    "Updated cell ({}, {}) to '{}' in worksheet '{}'",
                    row, col, value, worksheet_name
                ))]))
            }
            XlsxOperation::Save => Ok(CallToolResult::success(vec![Content::text(
                "No pending changes: update_cell saves each change immediately.",
            )])),
            XlsxOperation::GetCell => {
                let row = required_xlsx_coordinate(params.row, "row")?;
                let col = required_xlsx_coordinate(params.col, "col")?;

                let xlsx = xlsx_tool::XlsxTool::new(&path)
                    .map_err(|e| ErrorData::new(ErrorCode::INTERNAL_ERROR, e.to_string(), None))?;
                let worksheet = if let Some(name) = &params.worksheet {
                    xlsx.get_worksheet_by_name(name).map_err(|e| {
                        ErrorData::new(ErrorCode::INTERNAL_ERROR, e.to_string(), None)
                    })?
                } else {
                    xlsx.get_worksheet_by_index(0).map_err(|e| {
                        ErrorData::new(ErrorCode::INTERNAL_ERROR, e.to_string(), None)
                    })?
                };
                let cell_value = xlsx
                    .get_cell_value(worksheet, row, col)
                    .map_err(|e| ErrorData::new(ErrorCode::INTERNAL_ERROR, e.to_string(), None))?;
                Ok(CallToolResult::success(vec![Content::text(format!(
                    "{:#?}",
                    cell_value
                ))]))
            }
        }
    }

    /// Process DOCX files to extract text and create/update documents
    #[tool(
        name = "docx_tool",
        description = "
            Process DOCX files to extract text and create/update documents.
            Supports operations:
            - extract_text: Extract all text content and structure (headings, TOC) from the DOCX
            - update_doc: Create a new DOCX or update existing one with provided content
              Modes:
              - append: Add content to end of document (default)
              - replace: Replace specific text with new content
              - structured: Add content with specific heading level and styling
              - add_image: Add an image to the document (with optional caption)

            Use this when there is a .docx file that needs to be processed or created.
        "
    )]
    pub async fn docx_tool(
        &self,
        params: Parameters<DocxToolParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let params = params.0;
        let path = resolve_document_path(&params.path)?;
        let operation = params.operation;

        // Convert enum to string for the existing implementation
        let operation_str = match operation {
            DocxOperation::ExtractText => "extract_text",
            DocxOperation::UpdateDoc => "update_doc",
        };

        // Convert typed params back to JSON for the internal docx_tool impl
        let json_params = params
            .params
            .as_ref()
            .map(|p| serde_json::to_value(p).unwrap_or(serde_json::Value::Null));

        let result = crate::computercontroller::docx_tool::docx_tool(
            &path.to_string_lossy(),
            operation_str,
            params.content.as_deref(),
            json_params.as_ref(),
        )
        .await
        .map_err(|e| ErrorData::new(e.code, e.message, e.data))?;

        Ok(CallToolResult::success(result))
    }

    /// Process PDF files to extract text and images
    #[tool(
        name = "pdf_tool",
        description = "
            Process PDF files to extract text and images.
            Supports operations:
            - extract_text: Extract all text content from the PDF
            - extract_images: Extract and save embedded images to PNG files

            Use this when there is a .pdf file or files that need to be processed.
        "
    )]
    pub async fn pdf_tool(
        &self,
        params: Parameters<PdfToolParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let params = params.0;
        let path = resolve_document_path(&params.path)?;
        let operation = params.operation;

        // Convert enum to string for the existing implementation
        let operation_str = match operation {
            PdfOperation::ExtractText => "extract_text",
            PdfOperation::ExtractImages => "extract_images",
        };

        let result = crate::computercontroller::pdf_tool::pdf_tool(
            &path.to_string_lossy(),
            operation_str,
            &self.cache_dir,
        )
        .await
        .map_err(|e| ErrorData::new(e.code, e.message, e.data))?;

        Ok(CallToolResult::success(result))
    }

    /// Resolve a user/LLM-supplied path for the `cache` tool's view/delete
    /// commands and confine it to `self.cache_dir`. Prevents an
    /// arbitrary-file read or delete via a path outside the cache directory
    /// (e.g. from prompt-injected tool arguments).
    fn resolve_cached_file_path(&self, path: &str) -> Result<PathBuf, ErrorData> {
        let cache_dir = fs::canonicalize(&self.cache_dir).map_err(|e| {
            ErrorData::new(
                ErrorCode::INTERNAL_ERROR,
                format!("Failed to resolve cache directory: {}", e),
                None,
            )
        })?;
        let canonical = fs::canonicalize(path).map_err(|e| {
            ErrorData::new(
                ErrorCode::INVALID_PARAMS,
                format!("Failed to resolve path '{}': {}", path, e),
                None,
            )
        })?;
        if !canonical.starts_with(&cache_dir) {
            return Err(ErrorData::new(
                ErrorCode::INVALID_PARAMS,
                format!("Path '{}' is outside the cache directory", path),
                None,
            ));
        }
        Ok(canonical)
    }

    /// Manage cached files and data
    #[tool(
        name = "cache",
        description = "
            Manage cached files and data:
            - list: List all cached files
            - view: View content of a cached file
            - delete: Delete a cached file
            - clear: Clear all cached files
        "
    )]
    pub async fn cache(
        &self,
        params: Parameters<CacheParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let command = params.0.command;
        let path = params.0.path.as_deref();

        match command {
            CacheCommand::List => {
                let mut files = Vec::new();
                for entry in fs::read_dir(&self.cache_dir).map_err(|e| {
                    ErrorData::new(
                        ErrorCode::INTERNAL_ERROR,
                        format!("Failed to read cache directory: {}", e),
                        None,
                    )
                })? {
                    let entry = entry.map_err(|e| {
                        ErrorData::new(
                            ErrorCode::INTERNAL_ERROR,
                            format!("Failed to read directory entry: {}", e),
                            None,
                        )
                    })?;
                    files.push(format!("{}", entry.path().display()));
                }
                files.sort();
                Ok(CallToolResult::success(vec![Content::text(format!(
                    "Cached files:\n{}",
                    files.join("\n")
                ))]))
            }
            CacheCommand::View => {
                let path = path.ok_or_else(|| {
                    ErrorData::new(
                        ErrorCode::INVALID_PARAMS,
                        "Missing 'path' parameter for view".to_string(),
                        None,
                    )
                })?;

                let confined_path = self.resolve_cached_file_path(path)?;

                let content = fs::read_to_string(&confined_path).map_err(|e| {
                    ErrorData::new(
                        ErrorCode::INTERNAL_ERROR,
                        format!("Failed to read file: {}", e),
                        None,
                    )
                })?;

                Ok(CallToolResult::success(vec![Content::text(format!(
                    "Content of {}:\n\n{}",
                    path, content
                ))]))
            }
            CacheCommand::Delete => {
                let path = path.ok_or_else(|| {
                    ErrorData::new(
                        ErrorCode::INVALID_PARAMS,
                        "Missing 'path' parameter for delete".to_string(),
                        None,
                    )
                })?;

                let confined_path = self.resolve_cached_file_path(path)?;

                fs::remove_file(&confined_path).map_err(|e| {
                    ErrorData::new(
                        ErrorCode::INTERNAL_ERROR,
                        format!("Failed to delete file: {}", e),
                        None,
                    )
                })?;

                // Remove from active resources if present
                if let Ok(url) = Url::from_file_path(path) {
                    self.active_resources
                        .lock()
                        .unwrap()
                        .remove(&url.to_string());
                }

                Ok(CallToolResult::success(vec![Content::text(format!(
                    "Deleted file: {}",
                    path
                ))]))
            }
            CacheCommand::Clear => {
                let protected: Vec<PathBuf> =
                    [Some(std::env::temp_dir()), etcetera::home_dir().ok()]
                        .into_iter()
                        .flatten()
                        .collect();
                let detached = detach_cache_dir(&self.cache_dir, &protected).map_err(|e| {
                    ErrorData::new(
                        ErrorCode::INTERNAL_ERROR,
                        format!("Failed to clear cache directory: {}", e),
                        None,
                    )
                })?;
                self.active_resources.lock().unwrap().clear();

                if let Some(detached) = detached {
                    fs::remove_dir_all(&detached).map_err(|e| {
                        ErrorData::new(
                            ErrorCode::INTERNAL_ERROR,
                            format!(
                                "The cache is empty, but its old files at {} could not all be removed: {}",
                                detached.display(),
                                e
                            ),
                            None,
                        )
                    })?;
                }

                Ok(CallToolResult::success(vec![Content::text(
                    "Cache cleared successfully.",
                )]))
            }
        }
    }
}

/// Several servers can share one cache directory, so names carry a random part
/// and are created exclusively; `tempfile` retries if a name is already taken.
fn create_cache_file(
    cache_dir: &Path,
    prefix: &str,
    extension: &str,
    content: &[u8],
) -> std::io::Result<PathBuf> {
    use std::io::Write;

    let stem = format!("{prefix}_{}_", chrono::Local::now().format("%Y%m%d_%H%M%S"));
    let mut file = tempfile::Builder::new()
        .prefix(&stem)
        .suffix(&format!(".{extension}"))
        .tempfile_in(cache_dir)?;
    file.write_all(content)?;
    let (_, path) = file.keep().map_err(|e| e.error)?;
    Ok(path)
}

/// A path for a file another program writes, such as a screenshot. It sits
/// in a new directory of its own, so neither that file nor anything the program
/// writes beside it can replace another capture.
#[cfg(target_os = "macos")]
fn create_capture_path(
    cache_dir: &Path,
    prefix: &str,
    extension: &str,
) -> std::io::Result<PathBuf> {
    let stem = format!("{prefix}_{}_", chrono::Local::now().format("%Y%m%d_%H%M%S"));
    let dir = tempfile::Builder::new()
        .prefix(&stem)
        .tempdir_in(cache_dir)?
        .keep();
    Ok(dir.join(format!("{prefix}.{extension}")))
}

/// The cache always gets a directory of its own. When the platform cache
/// location is unknown, a private directory is made under `temp_root` rather
/// than using the root itself, because `clear` removes everything in the cache.
fn select_cache_dir(resolved: Option<PathBuf>, temp_root: &Path) -> PathBuf {
    resolved.unwrap_or_else(|| {
        tempfile::Builder::new()
            .prefix("gosling-computer-controller-")
            .tempdir_in(temp_root)
            .map(tempfile::TempDir::keep)
            .unwrap_or_else(|_| {
                temp_root.join(format!(
                    "gosling-computer-controller-{}",
                    std::process::id()
                ))
            })
    })
}

/// Swaps the cache for an empty directory and returns the old one, now
/// outside the cache, for the caller to remove. Moving it aside first means a
/// failed removal can never leave a half-deleted cache in use. A directory that
/// is, or contains, one of the `protected` paths is refused however it was
/// selected.
fn detach_cache_dir(dir: &Path, protected: &[PathBuf]) -> std::io::Result<Option<PathBuf>> {
    use std::io::{Error, ErrorKind};

    let Some(name) = dir.file_name() else {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "the cache path does not name a directory of its own",
        ));
    };
    let canonical = match fs::canonicalize(dir) {
        Ok(canonical) => canonical,
        Err(e) if e.kind() == ErrorKind::NotFound => return fs::create_dir_all(dir).map(|()| None),
        Err(e) => return Err(e),
    };
    if protected
        .iter()
        .filter_map(|path| fs::canonicalize(path).ok())
        .any(|path| path.starts_with(&canonical))
    {
        return Err(Error::new(
            ErrorKind::PermissionDenied,
            format!(
                "{} is not a dedicated cache directory, so nothing was removed",
                dir.display()
            ),
        ));
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let detached = dir.with_file_name(format!(
        ".{}-cleared-{}-{stamp}",
        name.to_string_lossy(),
        std::process::id()
    ));
    fs::rename(dir, &detached)?;
    fs::create_dir_all(dir)?;
    Ok(Some(detached))
}

fn required_xlsx_coordinate(coordinate: Option<u32>, name: &str) -> Result<u32, ErrorData> {
    match coordinate {
        Some(0) => Err(ErrorData::new(
            ErrorCode::INVALID_PARAMS,
            format!("'{name}' must be at least 1"),
            None,
        )),
        Some(coordinate) => Ok(coordinate),
        None => Err(ErrorData::new(
            ErrorCode::INVALID_PARAMS,
            format!("Missing '{name}' parameter"),
            None,
        )),
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for ComputerControllerServer {
    fn get_info(&self) -> ServerInfo {
        InitializeResult::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .build(),
        )
        .with_server_info(Implementation::new(
            "gosling-computercontroller",
            env!("CARGO_PKG_VERSION"),
        ))
        .with_instructions(self.instructions.clone())
    }

    async fn list_resources(
        &self,
        _pagination: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        let active_resources = self.active_resources.lock().unwrap();
        let resources: Vec<Resource> = active_resources
            .keys()
            .map(|uri| {
                RawResource::new(
                    uri.clone(),
                    uri.split('/').next_back().unwrap_or("").to_string(),
                )
                .no_annotation()
            })
            .collect();
        Ok(ListResourcesResult {
            resources,
            next_cursor: None,
            meta: None,
        })
    }

    async fn read_resource(
        &self,
        params: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResult, ErrorData> {
        Ok(ReadResourceResult::new(vec![
            self.read_cached_resource(&params.uri)?
        ]))
    }
}

const MAX_WEB_SCRAPE_BYTES: u64 = 25 * 1024 * 1024;
const WEB_SCRAPE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

async fn fetch_web_scrape(raw: &str) -> Result<Vec<u8>, ErrorData> {
    let mut url = Url::parse(raw)
        .map_err(|e| ErrorData::invalid_params(format!("invalid URL: {e}"), None))?;

    for _ in 0..10 {
        let client = web_scrape_client(&url).await?;
        let response = client
            .get(url.clone())
            .header("Accept", "text/markdown, */*")
            .send()
            .await
            .map_err(|e| ErrorData::internal_error(format!("Failed to fetch URL: {e}"), None))?;

        let status = response.status();
        if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) {
            url = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|location| location.to_str().ok())
                .and_then(|location| url.join(location).ok())
                .ok_or_else(|| ErrorData::invalid_params("Invalid redirect location", None))?;
            continue;
        }
        if !status.is_success() {
            return Err(ErrorData::internal_error(
                format!("HTTP request failed with status: {status}"),
                None,
            ));
        }
        return read_web_scrape_body(response, MAX_WEB_SCRAPE_BYTES).await;
    }
    Err(ErrorData::invalid_params("Too many redirects", None))
}

async fn read_web_scrape_body(
    mut response: reqwest::Response,
    limit: u64,
) -> Result<Vec<u8>, ErrorData> {
    if let Some(len) = response.content_length() {
        check_web_scrape_size(len, limit)?;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| ErrorData::internal_error(format!("Failed to read web response: {e}"), None))?
    {
        check_web_scrape_size(bytes.len() as u64 + chunk.len() as u64, limit)?;
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// Resolve a user/LLM-supplied document path (`xlsx_tool`/`docx_tool`/
/// `pdf_tool`, including `docx_tool`'s `image_path`) and confine it to the
/// gosling process's current working directory - the project the user
/// opened - the same standard `resolve_cached_file_path` already applies to
/// `self.cache_dir` for the `cache` tool (SEC-GSL-102). Unlike the cache
/// tool's files, a document path may not exist yet (`docx_tool`'s
/// `save`/`update_doc`), so this canonicalizes the nearest existing ancestor
/// and re-appends the remaining, not-yet-created components rather than
/// requiring the full path to already exist.
pub(crate) fn resolve_document_path(raw: &str) -> Result<PathBuf, ErrorData> {
    let invalid = |msg: String| ErrorData::new(ErrorCode::INVALID_PARAMS, msg, None);

    let root = std::env::current_dir()
        .map_err(|e| invalid(format!("failed to resolve working directory: {e}")))?;
    let root = fs::canonicalize(&root).unwrap_or(root);

    let candidate = Path::new(raw);
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        root.join(candidate)
    };

    // A trailing separator or "/." makes even symlink_metadata follow the final
    // link. Inspect the same components we will return, preserving "..".
    let mut existing: PathBuf = joined.components().collect();
    let mut remainder: Vec<std::ffi::OsString> = Vec::new();
    // A dangling link still exists as a directory entry. Canonicalization
    // must reject it before a document writer can create its target.
    while let Err(error) = fs::symlink_metadata(&existing) {
        if error.kind() != std::io::ErrorKind::NotFound {
            return Err(invalid(format!("invalid path '{raw}': {error}")));
        }
        let Some(name) = existing.file_name() else {
            break;
        };
        remainder.push(name.to_os_string());
        if !existing.pop() {
            break;
        }
    }

    let canonical_existing =
        fs::canonicalize(&existing).map_err(|e| invalid(format!("invalid path '{raw}': {e}")))?;
    let mut resolved = canonical_existing;
    for part in remainder.into_iter().rev() {
        resolved.push(part);
    }

    if !resolved.starts_with(&root) {
        return Err(invalid(format!(
            "path '{raw}' is outside the working directory ({}); document tools are confined \
             to the project you opened",
            root.display()
        )));
    }

    Ok(resolved)
}

fn check_web_scrape_size(len: u64, limit: u64) -> Result<(), ErrorData> {
    if len > limit {
        Err(ErrorData::invalid_params(
            format!("response is too large: {len} bytes exceeds {limit} byte limit"),
            None,
        ))
    } else {
        Ok(())
    }
}

/// Validate every destination, including redirects. A separate client pins
/// direct connections to the checked DNS answers without changing TLS names.
async fn web_scrape_client(url: &Url) -> Result<Client, ErrorData> {
    let mut client = Client::builder()
        .user_agent("gosling/1.0")
        .timeout(WEB_SCRAPE_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none());

    if !matches!(url.scheme(), "http" | "https") {
        return Err(ErrorData::invalid_params("Unsupported URL scheme", None));
    }
    let addresses = match url.host() {
        Some(url::Host::Ipv4(ip)) => vec![std::net::SocketAddr::new(ip.into(), 0)],
        Some(url::Host::Ipv6(ip)) => vec![std::net::SocketAddr::new(ip.into(), 0)],
        Some(url::Host::Domain(host)) => {
            let addresses: Vec<_> = tokio::net::lookup_host((host, 0))
                .await
                .map_err(|e| {
                    ErrorData::invalid_params(format!("failed to resolve host '{host}': {e}"), None)
                })?
                .collect();
            if addresses.is_empty() {
                return Err(ErrorData::invalid_params(
                    format!("host '{host}' did not resolve"),
                    None,
                ));
            }
            client = client.resolve_to_addrs(host, &addresses);
            addresses
        }
        None => return Err(ErrorData::invalid_params("URL has no host", None)),
    };
    if let Some(address) = addresses
        .iter()
        .find(|address| is_disallowed_ip(address.ip()))
    {
        return Err(ErrorData::invalid_params(
            format!("refusing to fetch from non-public address {}", address.ip()),
            None,
        ));
    }
    client
        .build()
        .map_err(|e| ErrorData::internal_error(format!("Failed to create HTTP client: {e}"), None))
}

fn is_disallowed_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => is_disallowed_v4(v4),
        std::net::IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_disallowed_v4(v4);
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || (v6.segments()[0] & 0xfe00) == 0xfc00 // unique-local fc00::/7
                || (v6.segments()[0] & 0xffc0) == 0xfe80 // link-local fe80::/10
        }
    }
}

fn is_disallowed_v4(v4: std::net::Ipv4Addr) -> bool {
    v4.is_loopback()
        || v4.is_private()
        || v4.is_link_local()
        || v4.is_unspecified()
        || v4.is_broadcast()
        || v4.is_documentation()
        || v4.octets()[0] == 0
        || (v4.octets()[0] == 100 && (v4.octets()[1] & 0xc0) == 64) // CGNAT 100.64.0.0/10
}

#[cfg(test)]
mod ssrf_tests {
    use super::{is_disallowed_ip, web_scrape_client, Url};

    #[test]
    fn blocks_metadata_and_private_and_loopback() {
        for ip in [
            "169.254.169.254",
            "127.0.0.1",
            "10.0.0.5",
            "192.168.1.1",
            "0.0.0.0",
            "100.64.1.1",
            "::1",
            "fd00::1",
            "fe80::1",
        ] {
            assert!(
                is_disallowed_ip(ip.parse().unwrap()),
                "{ip} should be disallowed"
            );
        }
    }

    #[test]
    fn allows_public() {
        for ip in ["8.8.8.8", "1.1.1.1", "2606:4700:4700::1111"] {
            assert!(
                !is_disallowed_ip(ip.parse().unwrap()),
                "{ip} should be allowed"
            );
        }
    }

    #[tokio::test]
    async fn validates_each_redirect_host_including_hostnames_and_ipv6() {
        let start = Url::parse("https://8.8.8.8/start").unwrap();
        assert!(web_scrape_client(&start.join("/next").unwrap())
            .await
            .is_ok());
        for location in [
            "ftp://example.com",
            "http://169.254.169.254/latest/meta-data/",
            "http://127.0.0.1:9999/",
            "http://10.0.0.5/",
            "//[::1]/",
            "https://[::ffff:127.0.0.1]/",
            "http://localhost/",
        ] {
            let url = start.join(location).unwrap();
            assert!(web_scrape_client(&url).await.is_err(), "{location}");
        }
        assert!(super::fetch_web_scrape("not a url").await.is_err());
    }

    #[tokio::test]
    async fn rejects_chunked_body_as_soon_as_aggregate_exceeds_limit() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0; 1024];
            let _ = stream.read(&mut request).await.unwrap();
            // Omit the terminating chunk to distinguish early rejection from a full read.
            stream.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n3\r\ndef\r\n").await.unwrap();
        });
        let response = super::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!("http://{addr}"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.content_length(), None);
        let err = super::read_web_scrape_body(response, 5).await.unwrap_err();
        assert!(err.message.contains("6 bytes exceeds 5"), "{err}");
        server.await.unwrap();
    }

    #[test]
    fn check_web_scrape_size_rejects_over_cap() {
        let limit = super::MAX_WEB_SCRAPE_BYTES;
        assert!(super::check_web_scrape_size(limit + 1, limit).is_err());
        assert!(super::check_web_scrape_size(limit, limit).is_ok());
    }
}

#[cfg(test)]
mod cache_path_tests {
    use super::create_cache_file;
    use std::fs;
    use std::path::PathBuf;

    // Every call stands for a separate server: names no longer depend on
    // per-server state, only on the shared directory.
    #[test]
    fn servers_sharing_a_cache_never_overwrite_each_other() {
        let cache = tempfile::tempdir().unwrap();
        let payloads: Vec<String> = (0..16).map(|i| format!("payload {i}")).collect();
        let paths: Vec<PathBuf> = std::thread::scope(|scope| {
            let writers: Vec<_> = payloads
                .iter()
                .map(|payload| {
                    scope.spawn(|| {
                        create_cache_file(cache.path(), "web", "html", payload.as_bytes()).unwrap()
                    })
                })
                .collect();
            writers.into_iter().map(|w| w.join().unwrap()).collect()
        });

        for (path, payload) in paths.iter().zip(&payloads) {
            assert_eq!(path.parent(), Some(cache.path()));
            assert_eq!(fs::read_to_string(path).unwrap(), *payload);
        }
        assert_eq!(fs::read_dir(cache.path()).unwrap().count(), payloads.len());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn each_capture_gets_its_own_empty_directory() {
        use super::create_capture_path;

        let cache = tempfile::tempdir().unwrap();
        let first = create_capture_path(cache.path(), "see", "png").unwrap();
        let second = create_capture_path(cache.path(), "see", "png").unwrap();

        assert_ne!(first.parent(), second.parent());
        for path in [&first, &second] {
            let dir = path.parent().unwrap();
            assert_eq!(dir.parent(), Some(cache.path()));
            assert!(fs::read_dir(dir).unwrap().next().is_none());
        }
        fs::write(&first, "first").unwrap();
        fs::write(&second, "second").unwrap();
        assert_eq!(fs::read_to_string(&first).unwrap(), "first");
    }
}

#[cfg(test)]
mod cache_dir_tests {
    use super::{detach_cache_dir, select_cache_dir};
    use std::fs;
    use std::path::{Path, PathBuf};

    /// A stand-in temporary root holding another program's file.
    fn fake_temp_root() -> (tempfile::TempDir, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let marker = root.path().join("other-program.txt");
        fs::write(&marker, "keep").unwrap();
        (root, marker)
    }

    fn clear(dir: &Path, protected: &[PathBuf]) -> std::io::Result<()> {
        if let Some(detached) = detach_cache_dir(dir, protected)? {
            fs::remove_dir_all(detached)?;
        }
        Ok(())
    }

    #[test]
    fn a_failed_cache_lookup_never_selects_the_temporary_root() {
        let (root, marker) = fake_temp_root();
        let cache = select_cache_dir(None, root.path());
        assert_ne!(cache, root.path());
        assert_eq!(cache.parent(), Some(root.path()));
        fs::write(cache.join("page.html"), "cached").unwrap();

        clear(&cache, &[root.path().to_path_buf()]).unwrap();

        assert_eq!(fs::read_to_string(&marker).unwrap(), "keep");
        assert!(fs::read_dir(&cache).unwrap().next().is_none());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 2);
    }

    #[test]
    fn clearing_the_resolved_cache_leaves_its_neighbours() {
        let (root, _) = fake_temp_root();
        let app = root.path().join("gosling");
        let sibling = app.join("other_extension").join("data.json");
        fs::create_dir_all(sibling.parent().unwrap()).unwrap();
        fs::write(&sibling, "{}").unwrap();
        let resolved = app.join("computer_controller");
        let cache = select_cache_dir(Some(resolved.clone()), root.path());
        assert_eq!(cache, resolved);
        fs::create_dir_all(cache.join("nested")).unwrap();
        fs::write(cache.join("nested").join("shot.png"), "png").unwrap();

        clear(&cache, &[root.path().to_path_buf()]).unwrap();

        assert!(fs::read_dir(&cache).unwrap().next().is_none());
        assert_eq!(fs::read_to_string(&sibling).unwrap(), "{}");
        assert_eq!(fs::read_dir(&app).unwrap().count(), 2);
    }

    #[test]
    fn a_cache_that_could_not_be_created_is_kept_and_clear_removes_nothing() {
        let (root, marker) = fake_temp_root();
        let resolved = marker.join("computer_controller");
        assert_eq!(
            select_cache_dir(Some(resolved.clone()), root.path()),
            resolved
        );
        assert!(fs::create_dir_all(&resolved).is_err());

        assert!(clear(&resolved, &[root.path().to_path_buf()]).is_err());
        assert_eq!(fs::read_to_string(&marker).unwrap(), "keep");
    }

    #[test]
    fn clear_refuses_a_directory_that_holds_protected_paths() {
        let (root, marker) = fake_temp_root();
        let home = root.path().join("home");
        fs::create_dir(&home).unwrap();

        for dir in [root.path(), home.as_path()] {
            let error = clear(dir, std::slice::from_ref(&home)).unwrap_err();
            assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        }
        assert_eq!(fs::read_to_string(&marker).unwrap(), "keep");
        assert!(home.is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn clear_follows_no_link_to_a_protected_directory() {
        let (root, marker) = fake_temp_root();
        let cache = root.path().join("app").join("computer_controller");
        fs::create_dir_all(cache.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(root.path(), &cache).unwrap();

        assert!(clear(&cache, &[root.path().to_path_buf()]).is_err());
        assert_eq!(fs::read_to_string(&marker).unwrap(), "keep");
    }
}

#[cfg(test)]
mod xlsx_parameter_tests {
    use super::{required_xlsx_coordinate, XlsxToolParams};

    #[test]
    fn rejects_coordinates_that_do_not_fit_the_spreadsheet_api() {
        let result = serde_json::from_value::<XlsxToolParams>(serde_json::json!({
            "path": "workbook.xlsx",
            "operation": "get_cell",
            "row": 4294967296u64,
            "col": 1
        }));

        assert!(result.is_err());
    }

    #[test]
    fn rejects_zero_based_spreadsheet_coordinates() {
        assert!(required_xlsx_coordinate(Some(0), "row").is_err());
        assert_eq!(required_xlsx_coordinate(Some(1), "row").unwrap(), 1);
    }
}

// SEC-GSL-102 regression: xlsx_tool/docx_tool/pdf_tool must confine
// model/tool-supplied paths to the working directory, mirroring the
// containment `resolve_cached_file_path` already applies to `cache_dir`.
// `cargo test` runs each package's test binary with its current directory
// set to that package's manifest directory, so `CARGO_MANIFEST_DIR` is a
// stable "in-root" reference point here.
#[cfg(test)]
mod document_path_tests {
    use super::resolve_document_path;
    use std::path::PathBuf;

    #[test]
    fn allows_a_path_inside_the_working_directory() {
        let in_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let resolved = resolve_document_path(in_root.to_str().unwrap()).unwrap();
        assert_eq!(resolved, in_root.canonicalize().unwrap());
    }

    #[test]
    fn allows_a_not_yet_created_file_inside_the_working_directory() {
        let in_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("does-not-exist-yet")
            .join("new_file.docx");
        let resolved = resolve_document_path(in_root.to_str().unwrap());
        assert!(
            resolved.is_ok(),
            "a not-yet-created path under the working directory should resolve: {resolved:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn rejects_dangling_document_and_parent_links() {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let outside = tempfile::tempdir().unwrap();
        let link = dir.path().join("document");
        std::os::unix::fs::symlink(outside.path().join("missing"), &link).unwrap();
        assert!(resolve_document_path(link.to_str().unwrap()).is_err());
        assert!(resolve_document_path(link.join("file.docx").to_str().unwrap()).is_err());
        for suffix in ["/", "/.", "/./"] {
            let path = format!("{}{suffix}", link.display());
            assert!(resolve_document_path(&path).is_err(), "{path}");
        }
    }

    #[test]
    fn rejects_an_absolute_path_outside_the_working_directory() {
        assert!(resolve_document_path("/etc/passwd").is_err());
    }

    #[test]
    fn rejects_a_relative_traversal_outside_the_working_directory() {
        assert!(resolve_document_path("../../../../etc/passwd").is_err());
    }
}

// MCP-GOS-001 regression: `automation_script`/`computer_control` execute
// model-supplied scripts or drive the OS UI with no dry-run gate. Gosling's
// own host already refuses them without explicit grant in Auto
// (`permission::tool_class::CODE_EXECUTION_TOOL_NAMES`), but this server is
// also usable standalone by any other MCP host, which has no way to know
// that without a signal on the tool itself. MCP tool `annotations` are the
// spec's mechanism for that signal, so both tools must carry them regardless
// of which platform-gated `#[cfg]` variant compiles.
#[cfg(test)]
mod tool_annotation_tests {
    use super::ComputerControllerServer;

    #[test]
    fn automation_script_is_annotated_destructive() {
        let tool = ComputerControllerServer::automation_script_tool_attr();
        let annotations = tool
            .annotations
            .expect("automation_script must declare tool annotations");
        assert_eq!(annotations.destructive_hint, Some(true));
        assert_eq!(annotations.open_world_hint, Some(true));
    }

    #[test]
    fn computer_control_is_annotated_destructive() {
        let tool = ComputerControllerServer::computer_control_tool_attr();
        let annotations = tool
            .annotations
            .expect("computer_control must declare tool annotations");
        assert_eq!(annotations.destructive_hint, Some(true));
        assert_eq!(annotations.open_world_hint, Some(true));
    }
}

#[cfg(test)]
mod resource_tests {
    use super::{Engine, ResourceContents, Url};

    #[tokio::test]
    async fn a_registered_resource_returns_its_file() {
        let server = super::ComputerControllerServer::new();
        let mut paths = Vec::new();
        for (content, extension, mime) in [
            ("caf\u{e9} page".as_bytes(), "txt", "text/plain"),
            (&[0xff, 0x00, 0xfe][..], "bin", "application/octet-stream"),
        ] {
            let path = server
                .save_to_cache(content, "resource_test", extension)
                .await
                .unwrap();
            server.register_as_resource(&path, mime).unwrap();
            let uri = Url::from_file_path(&path).unwrap().to_string();
            let (bytes, mime_type) = match server.read_cached_resource(&uri).unwrap() {
                ResourceContents::TextResourceContents {
                    text, mime_type, ..
                } => (text.into_bytes(), mime_type),
                ResourceContents::BlobResourceContents {
                    blob, mime_type, ..
                } => (
                    base64::prelude::BASE64_STANDARD.decode(blob).unwrap(),
                    mime_type,
                ),
            };
            assert_eq!(bytes, content);
            assert_eq!(mime_type.as_deref(), Some(mime));
            paths.push((path, uri));
        }

        for (path, uri) in paths {
            std::fs::remove_file(path).unwrap();
            assert!(server.read_cached_resource(&uri).is_err());
        }
    }
}

#[cfg(test)]
mod subprocess_timeout_tests {
    use super::{output_capped_with_timeout, Command};
    use std::time::Duration;

    #[cfg(unix)]
    #[tokio::test]
    async fn automation_script_status_controls_the_tool_error_flag() {
        let server = super::ComputerControllerServer::new();
        for (script, failed) in [
            ("printf success", false),
            ("printf failed >&2; exit 7", true),
        ] {
            let result = server
                .automation_script_impl(rmcp::handler::server::wrapper::Parameters(
                    super::AutomationScriptParams {
                        language: super::ScriptLanguage::Shell,
                        script: script.into(),
                        save_output: false,
                    },
                ))
                .await
                .unwrap();
            assert_eq!(result.is_error.unwrap_or(false), failed);
            let text = &result.content[0].as_text().unwrap().text;
            assert_eq!(text.contains("completed successfully"), !failed);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn script_paths_with_shell_metacharacters_are_literal_arguments() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::Builder::new()
            .prefix("spaces '; $HOME ")
            .tempdir()
            .unwrap();
        let path = dir.path().join("test.sh");
        std::fs::write(&path, "#!/bin/sh\nprintf '%s' \"$0\"").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();

        let mut cmd = super::script_command(&super::ScriptLanguage::Shell, &path);
        let (status, stdout, stderr) = super::output_capped(&mut cmd).await.unwrap();
        assert!(status.success(), "{stderr}");
        assert_eq!(stdout, path.to_str().unwrap());

        let ruby = super::script_command(&super::ScriptLanguage::Ruby, &path);
        assert_eq!(ruby.as_std().get_program(), "ruby");
        assert_eq!(
            ruby.as_std().get_args().collect::<Vec<_>>(),
            [path.as_os_str()]
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn large_stdin_is_written_while_both_output_streams_are_drained() {
        let mut command = Command::new("sh");
        command.args(["-c", "cat; head -c 300000 /dev/zero >&2"]);
        let input = "x".repeat(300_000);
        let (status, stdout, stderr) =
            output_capped_with_timeout(&mut command, Some(&input), Duration::from_secs(5))
                .await
                .unwrap();
        assert!(status.success());
        for output in [stdout, stderr] {
            let retained = output.strip_suffix("\n... [output truncated]").unwrap();
            assert_eq!(retained.len(), 256 * 1024);
        }
    }

    #[tokio::test]
    async fn automation_script_process_has_a_host_timeout() {
        #[cfg(windows)]
        let mut command = {
            let mut command = Command::new("powershell");
            command.args(["-NoProfile", "-Command", "Start-Sleep -Seconds 30"]);
            command
        };
        #[cfg(not(windows))]
        let mut command = {
            let mut command = Command::new("sh");
            command.args(["-c", "sleep 30"]);
            command
        };
        command.kill_on_drop(true);

        let error = output_capped_with_timeout(&mut command, None, Duration::from_millis(25))
            .await
            .expect_err("slow automation process should time out");

        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    }
}
