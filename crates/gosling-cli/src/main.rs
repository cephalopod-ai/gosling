use anyhow::Result;
use gosling_cli::cli::cli;
use gosling_cli::signal::PromptCancelled;

/// Enable ANSI/VT escape sequence processing on Windows Console Host.
///
/// Without this, spinners and progress bars from cliclack/indicatif render as
/// repeated new lines instead of updating in place, because Windows Console Host
/// does not process ANSI escapes by default.
#[cfg(windows)]
fn enable_windows_vt_processing() {
    // colors_supported() has the side effect of calling SetConsoleMode with
    // ENABLE_VIRTUAL_TERMINAL_PROCESSING on the underlying console handle.
    let _ = console::Term::stdout().features().colors_supported();
    let _ = console::Term::stderr().features().colors_supported();
}

async fn run() -> Result<()> {
    let result = cli().await;
    gosling::session::SessionManager::instance()
        .shutdown()
        .await;

    #[cfg(feature = "otel")]
    if gosling::otel::otlp::is_otlp_initialized() {
        gosling::otel::otlp::shutdown_otlp();
    }

    result
}

fn main() -> Result<()> {
    #[cfg(windows)]
    enable_windows_vt_processing();

    // ACP dispatch also runs on Tokio workers. In debug builds its nested
    // futures can exhaust the default worker stack before provisioning.
    const CLI_STACK: usize = 8 * 1024 * 1024;
    let handle = std::thread::Builder::new()
        .name("gosling-cli-main".to_string())
        .stack_size(CLI_STACK)
        .spawn(|| {
            let mut builder = tokio::runtime::Builder::new_multi_thread();
            if cfg!(debug_assertions) {
                builder.thread_stack_size(CLI_STACK);
            }
            let runtime = builder
                .enable_all()
                .build()
                .expect("Failed to build Tokio runtime");
            runtime.block_on(run())
        })
        .map_err(|e| anyhow::anyhow!("Failed to spawn gosling-cli main thread: {}", e))?;

    let result = handle
        .join()
        .map_err(|_| anyhow::anyhow!("gosling-cli main thread panicked"))?;
    if let Err(err) = &result {
        if err.is::<PromptCancelled>() {
            eprintln!("{err}");
            std::process::exit(130);
        }
    }
    result
}
