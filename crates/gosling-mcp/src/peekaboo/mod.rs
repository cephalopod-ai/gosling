//! Peekaboo helper functions for macOS GUI automation via the Peekaboo CLI.
//!
//! `ComputerControllerServer` uses these to locate user-installed Peekaboo.
//! It never installs Peekaboo. This module does not expose its own MCP server —
//! peekaboo is accessed through the `computer_control` tool on macOS.

pub fn is_peekaboo_installed() -> bool {
    // A GUI-launched app inherits a minimal PATH that excludes Homebrew, so a
    // bare `which peekaboo` reports "not installed" even when it is — which drove
    // a spurious `brew install` on the first computer_control call every
    // restricted-PATH session. Check the well-known Homebrew locations directly before falling back to PATH lookup.
    for candidate in &["/opt/homebrew/bin/peekaboo", "/usr/local/bin/peekaboo"] {
        if std::path::Path::new(candidate).exists() {
            return true;
        }
    }

    which::which("peekaboo").is_ok()
}
