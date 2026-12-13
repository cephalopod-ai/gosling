<div align="center">

<img src="assets/gosling_logo_asset_pack/derived/gosling-wordmark-light.svg" alt="gosling logo" width="240">

# gosling

_an independently maintained native open source AI agent for code, workflows, and everything in between_

<p align="center">
  <a href="https://opensource.org/licenses/Apache-2.0"
    ><img src="https://img.shields.io/badge/License-Apache_2.0-blue.svg"></a>
</p>
</div>

gosling is a general-purpose AI agent that runs on your machine. Not just for code — use it for research, writing, automation, data analysis, or anything you need to get done.

A native desktop app for macOS, Linux, and Windows. A full CLI for terminal workflows. An ACP interface and SDK for integrations. Built in Rust for portability.

gosling works with 15+ providers — Anthropic, OpenAI, Google, Ollama, OpenRouter, Azure, Bedrock, and more. Use API keys or your existing Claude, ChatGPT, or Gemini subscriptions via ACP. Connect to 70+ extensions via the [Model Context Protocol](https://modelcontextprotocol.io/) open standard.

## Provenance

gosling is an independently maintained descendant of [goose](https://github.com/aaif-goose/goose) **v1.38**, the open source AI agent from the [Agentic AI Foundation (AAIF)](https://aaif.io/) at the Linux Foundation. The inherited framework and commit history remain credited to the goose project and its contributors. gosling is licensed under Apache 2.0 and is not endorsed by or affiliated with goose, AAIF, or the Linux Foundation. See [CONTRIBUTORS.md](CONTRIBUTORS.md) for the independent-fork boundary and attribution details.

## Vision

gosling is maintained as an independently branded descendant of goose. It is
intended to offer a focused surface that can run alongside goose and be remixed
for custom distributions.

### Key Security Hardening

gosling's current source includes these controls. Their presence is not a security ranking against current Goose; the dated comparison below identifies the specific behaviors checked in both projects.

* **Fail-Closed Tool Inspection**: An enabled tool inspector that returns an error produces a `RequireApproval` result for every affected request. Autonomous mode preserves this failure gate.
* **Authorized Desktop File Access**: Outputs preview, reveal, copy, and repository classification pass through the per-window artifact guard. Inventory metadata alone grants no filesystem access.
* **Restricted File & Directory Permissions**: 
  - Enforces safe file permissions (`0o600`) for token and session files containing sensitive API keys and OAuth tokens.
  - Restricts the session database directory (`sessions.db` along with SQLite `-wal` and `-shm` sidecar files) to owner-only access (`0o700`), keeping conversation history and echoed secrets protected from other local users.
* **Option Injection Protection**: Added `--` end-of-options guards to `git clone` during plugin installation, preventing command/option injection attacks via malicious URL strings starting with a hyphen.
* **Persisted Permission Denials**: A stored denial takes precedence over an allow in the same policy category; unreadable permission state is treated as denied. Ordinary actions can still proceed automatically in Autonomous mode.

### Dated feature comparison (Goose v1.50.1 vs. gosling v1.2.5 source)

Checked **2026-09-16** against [Goose's latest stable release, v1.50.1](https://github.com/aaif-goose/goose/releases/tag/v1.50.1)
(published September 14) and the gosling `v1.2.5` source on `main`.
These are source observations, not runtime parity or security certification.
The [detailed comparison](documentation/docs/guides/goose-comparison.md) pins the
upstream commit, links the evidence, and records the refresh procedure.

| Feature | Goose v1.50.1 | gosling v1.2.5 source |
|---|---|---|
| **Agent, MCP, and providers** | Chat/tool loops, MCP extensions, cloud and local-service providers | Same capability categories; provider and extension coverage must be checked individually |
| **Local models** | Ollama plus integrated llama.cpp inference and optional MLX support | Ollama and other configured services; no bundled inference runtime |
| **Fast-model routing** | Removed in v1.50.0 | Retained: `GOSLING_FAST_MODEL` or the provider default handles naming, compaction, and summaries |
| **CLI** | Sessions, run, ACP, serve, MCP, skills, plugins, review, terminal integration; also recipes, schedules, gateways, local-model management, and optional peer-to-peer `roam` | Same shared commands; also projects, stored secrets, shell-document validation, and TUI; no recipe/schedule/gateway/local-models/roam commands |
| **Context and memory** | Conversation compaction and a built-in memory MCP extension | Conversation compaction, summarization, and file-backed retrieved memory |
| **Desktop Git branch menu** | Branch display and switching | Branch display and local switching through authorized-directory IPC |
| **Registered OAuth clients for HTTP MCP** | `client_id`, `client_secret_key`, `scopes` | Same configuration fields, with gosling's own resolver and transport implementation |
| **Recent model picker** | Stores up to five model/provider pairs | Stores up to five successful model/provider selections |
| **Tool lifecycle hooks** | Includes `PreToolUseResult`, `tool_call_id`, and `on_failure` | Earlier hook events; these newer fields/events are not implemented |
| **Inspector errors** | Manager logs the error and continues; other controls still apply | Manager adds an approval requirement for every affected tool request |
| **Separate app state** | Uses Goose's product namespace | Uses gosling's namespace, allowing both apps to coexist; `~/.agents` remains shared |

gosling also provides Desktop workspace credential profiles and a session **Outputs**
inventory. In `v1.2.2`, **Hide repository files** hides files within confirmed repository directories. See [Workspaces and Outputs](documentation/docs/guides/workspaces.md#product-outputs-and-exports)
for extension settings, previews, and filter behavior.

**Settings → Connections** brings together provider setup, profiles, tools, website logins and email.
Use the key beside the prompt to inspect sources or change accounts in one chat. Share a website
login there before asking the agent to sign in. The agent receives a placeholder. gosling checks
the declared destination, asks for approval for each use (including Auto mode), and redacts the
password from returned tool content. Folder-specific permission prompts can also grant access for
the current session or add a durable trusted folder. See the [v1.3.0 source notes](documentation/docs/release-notes/v1.3.0.md)
and [Website logins manual](documentation/docs/guides/website-logins.md).

The current source version is `1.5.0`; see the [v1.5.0 source notes](documentation/docs/release-notes/v1.5.0.md).
The verified September 29 local macOS arm64 build was `1.4.0`. Its installation evidence remains
in the [v1.4.0 source and build notes](documentation/docs/release-notes/v1.4.0.md); it does not
verify a later source revision or installed package.

`v1.2.3` adds file timestamps, workspace unread-chat indicators, output contributor/revision history,
and a separate **Copy contents** action for complete text documents. It also fixes modal layering
and unnecessary workspace approval prompts for ordinary temporary scratch files.

`v1.2.4` adds budget-capped auto-compaction with a configurable reduction target, atomic
conversation/usage-metrics writes so an interrupted compaction cannot leave stale token counts,
torn-write detection for output-revision restore, structured tool-denial and policy messaging,
and a corrected distinction between session-lease loss and user-initiated cancellation.

The `v1.2.5` source candidate introduces Full Session Handoff continuity with inspectable redacted
checkpoints, read-only recovery of omitted persisted session text, capability-based continuity
labels, reference-aware and context-window-adaptive retention for shorthand and named task cues,
and atomic provider/model transitions that retain the prior provider on failure. It adds a
selectable Desktop crash-recovery policy that defaults to
**Safe**. It makes `Enter` insert a newline and uses `Cmd+Enter` on macOS, `Ctrl+Enter` on
Windows/Linux, or three `Enter` presses within one second to send. Valid local files embedded in tool output open directly, workspace-output
aliases resolve correctly, and **Close all** clears artifact tabs. Internally, gosling now
standardizes its UI/server integration on ACP: the unused duplicate `gosling-server` REST crate,
Desktop OpenAPI surface, and obsolete provider paths were
removed, while CLI session selection was consolidated behind one resolver. Auto-compaction now
honors its threshold-relative reduction budget for short and tool-heavy sessions, and Desktop
distinguishes the active-context estimate from last-request usage.

The candidate also adds document and workspace surfaces: `write_document` on the always-available
developer extension turns Markdown into `.docx`, `.xlsx`, or `.pptx`; Office, OpenDocument, and PDF
files open in the system viewer instead of a pane tab that cannot render them; the Research Library
gains an **Add files** action for research produced elsewhere; a workspace can pin which MCP servers
and plugins its new chats start with, leaving built-in tools untouched; folders approved through a
file picker stay approved across windows and restarts, while a grant on the home directory or a
filesystem root is never retained; and **Settings → Chat → Trusted folders**
(`GOSLING_TRUSTED_DIRS`) lists folders that raise no scope-approval prompt in any session.

The 2026-09-13 audit-repair follow-up makes `doctor` verify the configured provider, preserves an
honest durable record for cancelled turns, keeps `--no-session` prompts and responses ephemeral,
deduplicates repeated subagent activity, and preserves structured recovery detail in Desktop.
Recent append-only memories remain available beyond the bounded read window, research completion
checks stay fail-closed, fresh session databases initialize safely across processes, and session
import/handoff storage avoids unnecessary whole-store or per-row work.

The current source also adds durable, host-enforced planning and Context History. A session-scoped
plan lifecycle keeps immutable, content-hashed revisions, binds feedback and approval to the exact
revision a user reviewed, and treats approval as a decision rather than as permission to start work;
while a plan is open, gosling denies app-direct actions, command-backed hooks, implicit hint-file
reads, provider-owned tool runtimes, and provider or model transitions. Context History appends one
independent, versioned record for each successful compaction, so a summary, the messages it covered,
its provider and model, and its token reduction can be inspected, compared, pinned, exported, or
deleted from Desktop (**View Context History** and **Settings → App → Context History**) or from
`gosling session context-history`. Both are source-candidate surfaces with recorded automated
validation, not published-release claims; see [ADR-0020](docs/adr/0020-host-enforced-plan-lifecycle.md),
[ADR-0021](docs/adr/0021-context-compaction-history.md), and
[Smart Context Management](documentation/docs/guides/sessions/smart-context-management.md#context-history).

The current source also adds an opt-in [Recall Brief ACP action](docs/RECALL_BRIEF.md)
for a selected enrolled Muninn extension. It returns a report with pinned
memory-revision citations, separates reported beliefs from world claims, and
shows partial or evidence-only outcomes when retrieval or synthesis cannot be
validated. This is an ACP integration surface in source, not a dedicated CLI
or Desktop workflow or a published-release claim.

## What's included

- **Workspace-aware Desktop chats** - workspace rows filter the chat list without changing the default for future chats. Starting a chat from a workspace action preselects that workspace, while the global New Chat flow preselects the active/default workspace and still allows a per-chat override.
- **Credential profiles in chat** - the chat composer exposes the credential-profile selector and manager, shows a session's pinned profile, and keeps missing-profile failures visible instead of silently choosing another credential.
- **Desktop lifecycle and windowing reliability** - startup, shutdown, backend cleanup, single-instance behavior, packaged loopback connectivity, and native multi-window actions have dedicated repair and replay evidence.
- **Session and CLI correctness** - persisted interrupted turns, provider failures, machine-readable output, malformed configuration, doctor behavior, empty-input rejection, and ACP lifecycle handling were repaired through the 2026-07-20 playtest campaign.
- **Context and memory** - local summarization, durable file-backed facts, backend-specific routing, compacted-session resume paging, bounded session handoff checkpoints, an append-only Context History of past compactions, and a Safe-by-default crash-recovery policy support longer-running work without raw-history replay.
- **Security hardening** - tool inspection fails closed, secret and session storage use restricted permissions, sensitive writes are atomic, provider clients are bounded, and plugin/cache/path handling rejects unsafe inputs.
- **ACP, MCP, and provider integration** - custom ACP requests, generated ACP SDK types, MCP app proxy routes, external extensions, and subscription-backed provider adapters remain part of the supported integration model. The removed REST/OpenAPI implementation is not a supported compatibility surface.
- **Independent project stewardship** - release, contributor, provenance, architecture, test-scenario, audit, and user-manual surfaces now identify gosling's independent maintenance boundary without erasing inherited authorship.

## What's new since the fork

- **New name, new mark** — the goose branding has been replaced by gosling: a fresh flying-gosling logo across the desktop app, tray, docs, and installers.
- **Runs side by side with goose** — gosling isolates its product-owned state from an existing goose install while intentionally sharing AAIF interoperability paths such as `~/.agents`:
  - separate config/data/state directories (`~/.config/goose` vs `~/.config/gosling`, etc.)
  - separate OS keyring service (`gosling`) for provider credentials
  - its own `gosling://` deep-link scheme (goose keeps `goose://`)
  - its own app identity (`Gosling.app` / `Gosling.exe` / `Gosling` packages) and updater feed
  - single-instance behavior is preserved per app: one running Goose and one running Gosling, each guarded by its own instance lock
- **Provenance in the app** - Help > About identifies gosling and its goose v1.38 lineage.

## Architecture

```mermaid
flowchart LR
    Desktop[Electron Desktop] --> ACP[ACP and local server]
    CLI[CLI and text UI] --> Core[gosling agent core]
    ACP --> Core
    Core --> Providers[Cloud, local, and ACP providers]
    Core --> MCP[MCP extensions and apps]
    Core --> State[(Sessions, workspaces, config)]
    State --> Secrets[OS keyring or protected fallback]
```

The Rust core owns agent execution, provider contracts, permissions, session persistence, and MCP integration. Electron and terminal interfaces use those shared contracts through ACP rather than maintaining separate agent or REST-server behavior. See the [architecture overview](docs/architecture.md) and [documentation architecture section](documentation/docs/gosling-architecture/) for deeper design material.

## Release validation status

The latest full campaign is the [2026-09-27 playtest](docs/cloud/2026-09-27-live-all-scenarios-playtest.md):
65 pass, 8 partial, 47 fail, 3 blocked, and 4 pending across 127 cards before the subsequent repairs.
Those historical card outcomes have not been replaced by a new full replay. The
[September 29 Desktop continuation](docs/logs/session/2026-09-29-remaining-playtest-repairs.md#resumed-desktop-backend-repairs)
repaired the eight remaining actionable Desktop findings and passed **211 test files / 1,628 tests**,
typecheck, ESLint, i18n checks, and focused reconnect, backend-isolation, and image/SVG browser replays.

A local **1.4.0 macOS arm64** package was rebuilt, ad-hoc signed, hash-verified, installed, and
successfully launched on September 29. The installed backend and chat interface were observed;
the September 13 Keychain startup wait did not recur in this launch. See the
[install record](docs/logs/session/2026-09-29-gui-install-documentation.md#gui-build-and-install-evidence).
Native fault dialogs, crash/recovery, folder-picker handoff, notification delivery, clean shutdown,
and the distributable signing/notarization, updater, and clean-machine matrix still need their
separate checks. Source and local-install evidence do not establish publication; confirm download
availability separately and follow the [release checklist](RELEASE_CHECKLIST.md).

## Known limits

- Local model runtimes are not bundled; use a supported provider or a separately managed local provider such as Ollama.
- Workspace management and credential profiles are currently Desktop features; the CLI uses its working directory and global provider configuration.
- Official Homebrew formula and cask distribution are not currently documented as available.
- Historical audit and playtest records describe the exact revision and environment they tested; they are evidence, not evergreen claims about every later build.

## Get started

Install a published build from the [latest GitHub release](https://github.com/cephalopod-ai/gosling/releases/latest), or follow the [installation manual](documentation/docs/getting-started/installation.md). Confirm Desktop in **Help > About**. Check a separately installed CLI with:

```bash
gosling --version
```

To build the desktop app or CLI from source:

```bash
source bin/activate-hermit
cargo build --release          # CLI
just run-ui                    # desktop app
```

Run these from the repository root. `just run-ui` rebuilds the embedded backend and opens the
development GUI. For a local installable macOS bundle, use the
[Desktop packaging guide](ui/desktop/README.md#local-macos-arm64-package); updating the GUI does
not replace a separately installed CLI.

See [BUILDING_LINUX.md](BUILDING_LINUX.md), [BUILDING_DOCKER.md](BUILDING_DOCKER.md), and [ui/desktop/README.md](ui/desktop/README.md) for platform-specific instructions.

### Add an MCP extension

The CLI can install a command-based MCP server and verify the resulting
configuration:

```bash
gosling mcp install memory --cmd "npx -y @modelcontextprotocol/server-memory"
gosling mcp list
```

This example downloads the server package when it first runs. Review extension
commands before installing them, and see [Using Extensions](documentation/docs/getting-started/using-extensions.md)
for configuration, trust, and removal guidance.

## Quick links

- [Documentation index](documentation/INDEX.md) - user manuals, architecture, publishing, and stewardship
- [v1.5.0 source notes](documentation/docs/release-notes/v1.5.0.md), [v1.4.0 source and build notes](documentation/docs/release-notes/v1.4.0.md), [v1.3.0 source notes](documentation/docs/release-notes/v1.3.0.md), and [release-note archive](documentation/docs/release-notes/)
- [Website logins](documentation/docs/guides/website-logins.md)
- [Release process](RELEASE.md) and [release checklist](RELEASE_CHECKLIST.md)
- [Context History and compaction](documentation/docs/guides/sessions/smart-context-management.md#context-history) and [CLI commands](documentation/docs/guides/gosling-cli-commands.md)
- [Known issues](documentation/docs/troubleshooting/known-issues.md)
- [Current validation ledger](docs/polish/test-ledger.md)
- [Custom Distributions](CUSTOM_DISTROS.md) - build your own distro with preconfigured providers, extensions, and branding
- [Contributing](CONTRIBUTING.md)
- [Contributors and upstream attribution](CONTRIBUTORS.md)

## Upstream compatibility notes

- CLI command names are renamed from goose's. Use `gosling` and `gosling serve`; the former standalone `goslingd` binary and duplicate REST server crate were removed. Scripts that call `goose`, `goosed`, or `goslingd` need updating.
- Environment variables and project files are renamed too (`GOSLING_*` instead of `GOOSE_*`; `.goslinghints`/`.gosling/` instead of `.goosehints`/`.goose/`) — see "Runs side by side with goose" above for why, and for the narrow DB/session migration spots that still read the old names during upgrade.

## a little gosling humor 🐥

> Why did the developer switch from goose to gosling?
>
> They wanted the same migrations with less honking! 🚀
