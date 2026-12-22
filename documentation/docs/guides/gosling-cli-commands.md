---
sidebar_position: 7
title: CLI Commands
sidebar_label: CLI Commands
toc_max_heading_level: 4
---

import Tabs from '@theme/Tabs';
import TabItem from '@theme/TabItem';

gosling provides a command-line interface (CLI) with several commands for managing sessions, configurations and extensions. This guide covers all available CLI commands and interactive session features.

## Flag Naming Conventions

gosling CLI follows consistent patterns for flag naming to make commands intuitive and predictable:

- **`--session-id`**: Used for session identifiers (e.g., `20251108_1`)
- **`-n, --name`**: Used for human-readable names
- **`--path`**: Used for file paths (legacy support)
- **`-o, --output`**: Used for output file paths
- **`-r, --resume` or `-r, --regex`**: Context-dependent (resume for sessions, regex for filters)
- **`-v, --verbose`**: Used for verbose output
- **`-l, --limit`**: Used for limiting result counts
- **`-f, --format`**: Used for specifying output formats
- **`-w, --working_dir`**: Used for working directory filters

### Core Commands

#### help
Display the help menu.

**Usage:**
```bash
gosling --help
```

---

#### configure
Configure gosling settings - providers, extensions, etc.

**Usage:**
```bash
gosling configure
```

:::tip Type to Filter
When selecting from menus in `gosling configure`, start typing to filter options in real-time. This works for lists of providers, extensions, and tools.
:::

---

#### info [options]
Shows gosling information, including the version, configuration file location, session storage, and logs.

**Options:**
- **`-v, --verbose`**: Show detailed configuration settings, including environment variables and enabled extensions

**Usage:**
```bash
gosling info
```

---

#### doctor
Check that your gosling setup is usable. `doctor` prints system information and the configuration
file location, then verifies that a provider and model are configured and that the configured
provider answers a live check. It exits non-zero and names the problem when no provider or model is
set, when the provider is not in the registry, or when the provider check fails.

**Usage:**
```bash
gosling doctor
```

---

#### version
Check the current gosling version you have installed. Prints the program name and version, for
example `gosling 1.3.0`. `-V` is a short form.

**Usage:**
```bash
gosling --version
```

---

#### update [options]
Update the gosling CLI to a newer version.

**Options:**
- **`--canary, -c`**: Update to the canary (development) version instead of the stable version
- **`--reconfigure, -r`**: Forces gosling to reset configuration settings during the update process

**Usage:**
```bash
# Update to latest stable version
gosling update

# Update to latest canary version
gosling update --canary

# Update and reconfigure settings
gosling update --reconfigure
```

---

#### completion
Generate shell-specific scripts to enable tab completion of gosling commands, subcommands, and options. The script is printed to stdout, so you need to redirect it to the appropriate location for your shell and then reload or source your shell configuration.

Once installed, you can:
- Press Tab to see available commands and subcommands
- Complete command names and flags automatically
- Discover options without checking `--help`

**Arguments:**
- **`<SHELL>`**: The shell to generate completions for. Supported shells: `bash`, `elvish`, `fish`, `nu`, `powershell`, `zsh`

**Usage:**
```bash
# Generate completion script for your shell (outputs to stdout)
gosling completion bash
gosling completion zsh
gosling completion fish
gosling completion nu
```

**Installation by Shell:**

<Tabs groupId="shells">
<TabItem value="zsh" label="Zsh" default>

Add this line to your `~/.zshrc`:

```bash
eval "$(gosling completion zsh)"
```

Then reload your shell:
```bash
source ~/.zshrc
```

</TabItem>
<TabItem value="bash" label="Bash">

Add this line to your `~/.bashrc` or `~/.bash_profile`:

```bash
eval "$(gosling completion bash)"
```

Then reload your shell:
```bash
source ~/.bashrc
```

</TabItem>
<TabItem value="fish" label="Fish">

```bash
gosling completion fish > ~/.config/fish/completions/gosling.fish
```

Then restart your terminal or run `exec fish`.

</TabItem>
<TabItem value="nu" label="Nushell">

```nu
let autoload_dir = ($nu.user-autoload-dirs | first)
mkdir $autoload_dir
gosling completion nu | save --force ($autoload_dir | path join "gosling.nu")
```

Then restart Nushell or run:
```nu
source (($nu.user-autoload-dirs | first) | path join "gosling.nu")
```

</TabItem>
<TabItem value="powershell" label="PowerShell">

Add this line to your PowerShell profile:

```powershell
gosling completion powershell | Out-String | Invoke-Expression
```

Then reload your profile:
```powershell
. $PROFILE
```

</TabItem>
</Tabs>

:::tip Testing
After installing and reloading your shell, test completion by typing `gosling ` and pressing Tab to see available commands, or `gosling session --` and Tab to see available options.
:::

---

### Session Management

:::info Session Storage Migration
Starting with version 1.10.0, gosling uses a SQLite database (`sessions.db`) instead of individual `.jsonl` files.
Your existing sessions are automatically imported to the database. Legacy `.jsonl` files remain on disk but are no longer managed by gosling.
:::

#### session [options]
Start or resume interactive chat sessions.

**Basic Options:**
- **`--session-id <session_id>`**: Specify a session by its ID (e.g., '20251108_1')
- **`-n, --name <name>`**: Give the session a name
- **`--path <path>`**: Legacy parameter that takes the session ID from the file name (`20250325_200615.jsonl` → `20250325_200615`). It does not read the file; to resume an exported session, [import it](#session-import-options) first
- **`-r, --resume`**: Resume a previous session
- **`--edit`**: Open the session's conversation in your editor (`$VISUAL` / `$EDITOR` / `vi`) as YAML. Edit, trim, or rewrite messages, then save and close to continue the session with the edited conversation. Must be used with `--resume`. Can be combined with `--fork` to create a new session from the edited result; the editor runs first, so if it fails or the YAML is invalid, no fork is created.
- **`--fork`**: Create a new duplicate session with copied history, named `branch: <original name>` like a Desktop branch. Must be used with `--resume` and an interactive terminal. Provide `--name` or `--session-id` to fork a specific session. Otherwise, forks the most recent session. Non-interactive invocation exits before copying the source session.
- **`--history`**: Show previous messages when resuming a session
- **`--container <container_id>`**: Run extensions inside a [Docker container](/docs/tutorials/gosling-in-docker#running-extensions-in-docker-containers).
- **`--debug`**: Enable debug mode to output complete tool responses, detailed parameter values, and full file paths
- **`--max-tool-repetitions <NUMBER>`**: Set the maximum number of times the same tool can be called consecutively with identical parameters within one turn (default: 3). Further repeats are refused, and a turn that keeps repeating refused calls stops after three refusals. Helps prevent infinite loops.
- **`--max-turns <NUMBER>`**: Set the maximum number of turns allowed without user input (default: 1000)

**Extension Options:**
- **`--with-extension <command>`**: Add stdio extensions
- **`--with-streamable-http-extension <url>`**: Add remote extensions over Streamable HTTP
- **`--with-builtin <id>`**: Enable built-in extensions (e.g., 'developer', 'computercontroller')

**Usage:**
```bash
# Start a basic session
gosling session -n my-project

# Resume a previous session
gosling session --resume -n my-project
gosling session --resume --session-id 20251108_2
gosling session --resume --path ./20251108_2.jsonl   # legacy: ID taken from the file name

# Resume an exported session: import it, then resume the ID that import prints
gosling session import ./session.json
gosling session --resume --session-id <id printed by import>

# Fork a specific session by name
gosling session --resume --fork --name my-project

# Fork the most recent session and show message history
gosling session --resume --fork --history

# Edit a session's conversation in your editor
gosling session --resume --session-id 20251108_2 --edit

# Edit and fork — create a new session from the edited conversation
gosling session --resume --session-id 20251108_2 --fork --edit --history

# Start with extensions
gosling session --with-extension "npx -y @modelcontextprotocol/server-memory"
gosling session --with-builtin developer
gosling session --with-streamable-http-extension "http://localhost:8080/mcp"

# Advanced: Mix multiple extension types
gosling session \
  --with-extension "echo hello" \
  --with-streamable-http-extension "http://localhost:8080/mcp" \
  --with-builtin "developer"

# Control session behavior
gosling session -n my-session --debug --max-turns 25
```

---

#### session list [options]
List all saved sessions: CLI chats, scheduled runs, and sessions started over ACP (`gosling acp`, `gosling serve`, editors). Internal subagent, hidden and terminal sessions are not listed. In JSON output, `session_type` says where each session came from (`user`, `scheduled` or `acp`). Sessions that never recorded a message (for example a chat closed before anything was sent) are not listed, the same rule ACP `session/list` uses; `session remove --session-id` or `--name` still removes them.

**Options:**
- **`-f, --format <format>`**: Specify output format (`text` or `json`). Default is `text`
- **`--ascending`**: Sort sessions by date in ascending order (oldest first)
- **`-w, --working_dir <path>`**: Show only sessions whose working directory is `<path>` or a directory inside it (whole path components; a trailing slash is ignored)
- **`-l, --limit <number>`**: Limit the number of results

**Usage:**
```bash
# List all sessions in text format (default)
gosling session list

# List sessions in JSON format
gosling session list --format json

# Sort sessions by date in ascending order
gosling session list --ascending

# Filter sessions by working directory
gosling session list -w ~/projects/myapp

# List only the 10 most recent sessions
gosling session list --limit 10
```

---

#### session remove [options]
Remove one or more saved sessions.

**Options:**
- **`--session-id <session_id>`**: Remove a specific session by its session ID
- **`-n, --name <name>`**: Remove a specific session by its name
- **`-r, --regex <pattern>`**: Remove every session whose session ID (for example `20251108_3`) matches the regex. Session names are not matched; use `--name` to remove a session by name. The pattern is not anchored, so add `^` and `$` to match whole IDs
- **`--path <path>`**: Remove a specific session by its legacy file path; the session ID is taken from the file name (for example `/path/to/20251108_3.jsonl` removes `20251108_3`)
- **`-y, --yes`**: Skip the confirmation prompt; required for non-interactive removal

**Usage:**
```bash
# Interactive removal (prompts you to choose sessions)
gosling session remove

# Remove a specific session by ID
gosling session remove --session-id 20251108_3

# Remove a specific session by name
gosling session remove -n my-project

# Remove all sessions whose ID starts with 20251108_ (started on 2025-11-08)
gosling session remove -r "^20251108_"

# Remove sessions 20251108_2 and 20251108_5
gosling session remove -r "^20251108_(2|5)$"

# Remove a named session from automation without prompting
gosling session remove -n my-project --yes
```

:::caution
Session removal is permanent and cannot be undone. By default, gosling shows which sessions will be removed and asks for confirmation before deleting. Non-interactive callers must pass `--yes`; without it, gosling exits before announcing or deleting any session.
:::

---

#### session export [options]
Export sessions in different formats for backup, sharing, migration, or documentation purposes.

**Options:**
- **`--session-id <session_id>`**: Export a specific session by ID
- **`-n, --name <name>`**: Export a specific session by name
- **`--path <path>`**: Export a specific session by file path (legacy)
- **`-o, --output <file>`**: Save exported content to a file (default: stdout)
- **`--format <format>`**: Output format: `markdown`, `json`, `yaml`, `json-pages`. Default is `markdown`
- **`--nostr`**: Publish the JSON export as an encrypted Nostr event and print a `gosling://` share link
- **`--relay <url>`**: Nostr relay to publish to; repeat the flag to use several relays
- **`--no-redact`**: Keep secrets as they are instead of replacing them with `[REDACTED]` (for local backups; not allowed with `--nostr`)

**Export Formats:**
- **`json`**: Complete session backup preserving all data including conversation history, metadata, and settings
- **`yaml`**: Complete session backup in YAML format
- **`markdown`**: Default format that creates a formatted, readable version of the conversation for documentation and sharing
- **`json-pages`**: Bounded native acquisition including internal messages and plan history. Requires `--output DIRECTORY`; emits owner-only UTF-8 parts and a final completion manifest. The snapshot limit is 256 MiB, each part at most 1 MiB. Rerunning with the same snapshot verifies and resumes existing parts; changed or corrupt snapshots require a fresh directory. Nostr sharing is unavailable. Ordinary JSON import/export keeps its 16 MiB limit.

Exports and share links are redacted the same way as [diagnostics reports](#session-diagnostics-options):
every value in gosling's secret store, provider keys set in the environment, and credential-shaped text
(API keys, bearer tokens, `password=`-style assignments) are replaced with `[REDACTED]`, and so are the
values of extension environment variables recorded in the session (for example a token passed with
`--with-extension "TOKEN=... command"`). Redaction is pattern-based and can miss a secret with no
recognizable shape, so review an export before sharing it. Use `--no-redact` when you need a faithful
local backup.

If gosling cannot read the secret store, redacted exports and share links stop before writing or publishing session data. Restore access to the store and retry.

**Usage:**
```bash
# Interactive export
gosling session export

# Export specific session as JSON for backup
gosling session export -n my-session --format json -o session-backup.json

# Export specific session as readable markdown
gosling session export -n my-session -o session.md

# Export to stdout in different formats
gosling session export --session-id 20251108_4 --format json
gosling session export -n my-session --format yaml

# Bounded native acquisition for a registered memory adapter
gosling session export --session-id 20251108_4 --format json-pages --output session-bundle

# Export session by path (legacy)
gosling session export --path ./my-session.jsonl -o exported.md
```

---

#### session import [options]
Import a session into the local database. The input can be a gosling JSON session export, a Claude
Code, Codex, or Pi `.jsonl` transcript, or a `gosling://sessions/nostr` share link.

**Arguments and options:**
- **`<input>`**: Path to the export or transcript, or the share link to import
- **`--nostr`**: Treat the input as an encrypted Nostr share link
- **`--working-dir <dir>`**: Trusted working directory for the imported session. Defaults to the current directory

Import is history transfer, not authority transfer. Imported messages are marked as untrusted
history, the new session starts in Approve mode with tools restricted to its working directory, and
provider, model, workspace, credential profile, and folder grants stay at safe new-session defaults
until you select them locally. Resuming the imported session from another directory does not move its
working directory; gosling switches to that directory instead.

**Usage:**
```bash
# Import a gosling JSON export into the current directory's context
gosling session import session-backup.json

# Continue the imported session, using the ID that import printed
gosling session --resume --session-id 20251108_7

# Import a foreign transcript and pin the session to a specific directory
gosling session import ~/transcripts/claude-code-run.jsonl --working-dir ~/projects/api

# Import from an encrypted share link
gosling session import --nostr "gosling://sessions/nostr/..."
```

---

#### session context-history [command]

Inspect and manage the independent summaries saved after successful context compaction.
`compactions` is an alias for `context-history`.

**Commands:**

- **`list`**: List snapshot metadata. Use `--include-expired` to include snapshots still
  in their cleanup grace period; supports `--limit`, `--before`, and `--format text|json`.
- **`show <GENERATION>`**: Show one exact saved summary as Markdown or JSON.
- **`export`**: Export one generation or the complete available history as JSON or Markdown.
  Use `--generation`, `--format`, and `-o, --output` as needed.
- **`pin <GENERATION>`** / **`unpin <GENERATION>`**: Exempt a snapshot from retention or
  return it to the configured policy.
- **`delete <GENERATION>`**: Delete one snapshot.
- **`prune`**: Delete expired snapshots, or use `--all-unpinned` to delete every unpinned
  snapshot for the selected session.

Every command accepts the normal session selectors, including `--session-id` and `--name`.
Destructive and sensitive non-interactive operations require `--yes`.

**Usage:**

```bash
# Browse metadata, then inspect one exact summary
gosling session context-history list --session-id 20251108_4
gosling session context-history show --session-id 20251108_4 3

# Preserve an important walkthrough snapshot
gosling session context-history pin --session-id 20251108_4 3

# Explicitly export all available Context History
gosling session context-history export --session-id 20251108_4 \
  --format json --output context-history.json --yes

# Clean expired snapshots, preserving pins
gosling session context-history prune --session-id 20251108_4 --yes
```

:::caution Sensitive local history
Context History exports can contain sensitive session details. They are separate from normal
session exports and sharing, and export requires an explicit acknowledgement. Files created
with `--output` are owner-only. Context History is designed for coding and brainstorming
walkthroughs, not tamper-proof compliance auditing.
:::

---

#### session diagnostics [options]
Generate a comprehensive diagnostics JSON report for troubleshooting issues with a specific session.

**Options:**
- **`--session-id <session_id>`**: Generate diagnostics for a specific session by ID
- **`-n, --name <name>`**: Generate diagnostics for a specific session by name
- **`--path <path>`**: Generate diagnostics for a specific session by file path (legacy)
- **`-o, --output <file>`**: Save diagnostics report to a specific file path (default: `diagnostics_{session_id}.json` in the current directory)

Without `--session-id`, `--name` or `--path`, gosling prompts you to choose a session.

**What's included:**
- **System Information**: App version, operating system, architecture, and timestamp
- **Session Data**: Complete conversation messages and history for the specified session
- **Configuration Files**: Your [configuration files](/docs/guides/config-files) (if they exist)
- **Log Files**: Recent application logs for debugging

**Usage:**
```bash
# Generate diagnostics for a specific session by ID
gosling session diagnostics --session-id 20251108_5

# Generate diagnostics for a session by name
gosling session diagnostics -n my-project-session

# Save diagnostics to a custom location
gosling session diagnostics --session-id 20251108_5 -o /path/to/my-diagnostics.json

# Interactive selection (prompts you to choose a session)
gosling session diagnostics
```

:::warning Privacy Notice
Diagnostics reports contain your session messages and system information. Values in gosling's secret store, provider keys set in the environment, and credential-shaped text are replaced with `[REDACTED]`, but redaction cannot recognize every secret or personal detail. Review the contents before sharing publicly.
:::

:::tip
Generate diagnostics before reporting bugs to provide technical details that help with faster resolution. The JSON file can be attached to GitHub issues or shared with support.
:::

---

### Task Execution

#### run [options]
Execute commands from an instruction file or stdin. Check out the [full guide](/docs/guides/running-tasks) for more info.

**Input Options:**
- **`-i, --instructions <FILE>`**: Path to instruction file containing commands. Use `-` for stdin
- **`-t, --text <TEXT>`**: Input text to provide to gosling directly
- **`--system <TEXT>`**: Provide additional system instructions to customize the agent's behavior

**Session Options:**
- **`-s, --interactive`**: Continue in interactive mode after processing initial input
- **`-n, --name <name>`**: Name for this run session (e.g. `daily-tasks`)
- **`-r, --resume`**: Resume from a previous run
- **`--path <PATH>`**: Path for this run session (e.g. `./playground.jsonl`). Used for legacy file-based session storage.
- **`--container <container_id>`**: Run extensions [inside a Docker container](/docs/tutorials/gosling-in-docker#running-extensions-in-docker-containers).
- **`--no-session`** uses temporary storage and leaves no resumable session. Normal completion, startup failure and Ctrl+C trigger cleanup. Headless runs also handle SIGTERM on Unix. A forced kill or crash can leave temporary files behind.

**Extension Options:**
- **`--with-extension <COMMAND>`**: Add stdio extensions (can be used multiple times)
- **`--with-streamable-http-extension <URL>`**: Add remote extensions over Streamable HTTP (can be used multiple times)
- **`--with-builtin <name>`**: Add builtin extensions by name (e.g., 'developer' or multiple: 'developer,github')

**Control Options:**
- **`--debug`**: Output complete tool responses, detailed parameter values, and full file paths
- **`--max-tool-repetitions <NUMBER>`**: Maximum number of times the same tool can be called consecutively with identical parameters (default: 3). Further repeats are refused; a run that keeps repeating refused calls stops after three refusals and exits non-zero. Helps prevent infinite loops
- **`--max-turns <NUMBER>`**: Maximum number of turns allowed without user input (default: 1000)
- **`--stats`**: After the run, print generation statistics (time to first token, tokens per second, output tokens) to stderr, in every output format
- **`-q, --quiet`**: Quiet mode. Suppress non-response output, printing only the model response to stdout: the banner, tool calls, tool output and status notices are left out, and the text of a provider failure goes to stderr
- **`--output-format <FORMAT>`**: Output format (`text`, `json`, or `stream-json`). Default is `text`. Use JSON structured output for automation and scripting: `json` for results after completion, `stream-json` for events as they occur. Error messages are written to stderr in every format; a run that cannot start (for example an unknown provider or a session that does not exist) writes nothing to stdout and exits non-zero
- **`--provider`**: Specify the provider to use for this session (overrides environment variable)
- **`--model`**: Specify the model to use for this session (overrides environment variable)

**Usage:**
```bash
# Run from instruction file
gosling run --instructions plan.md

# Run from instruction file and stay in an interactive session
gosling run --instructions plan.md --interactive

# Run instructions from a file without session storage
gosling run --no-session -i instructions.txt

# Run with a specified provider and model
gosling run --provider anthropic --model claude-sonnet-5-6 -t "initial prompt"

# Run with limited turns before prompting user
gosling run --instructions plan.md --max-turns 10
```

---

#### plugin
Install and update git-backed plugins that provide skills or other Open Plugins components.

**Commands:**
- **`install [OPTIONS] <URL>`**: Install a plugin from a git repository URL
  - **`--auto-update`**: Automatically check for updates before plugin skills are loaded
- **`update <NAME>`**: Update an installed git-backed plugin by name

**Usage:**
```bash
# Install a plugin from a git repository
gosling plugin install https://github.com/example/my-gosling-plugin.git

# Install a plugin and enable automatic update checks
gosling plugin install --auto-update https://github.com/example/my-gosling-plugin.git

# Update an installed plugin manually
gosling plugin update my-plugin
```

Installed plugins are stored under `~/.agents/plugins/<plugin-name>/`. For more about plugin-provided skills, hooks, and update behavior, see the [Plugins guide](/docs/guides/context-engineering/plugins).

---

#### mcp
Run a bundled MCP server or manage MCP server extensions.

**Usage:**
```bash
# Run a bundled server. The legacy `gosling mcp <server>` form also works.
gosling mcp serve <server>

# Install a stdio MCP server.
gosling mcp install my-server --cmd "npx -y @scope/server"

# Store ordinary environment values in config.yaml and secrets separately.
# After setting API_TOKEN in the environment:
gosling mcp install my-server --cmd "server" --env MODE=local --secret API_TOKEN

# Import an existing Goose extension configuration.
gosling mcp install my-server --from-goose

# Inspect or remove configured extensions.
gosling mcp list
gosling mcp remove my-server
```

`--env KEY=VALUE` writes the value to `config.yaml`. For credentials, export the
value and use the repeatable `--secret KEY` option; only the key name is written
to the extension entry. `--secret KEY=VALUE` is also supported, but can expose
the value through shell history or process listings.

A `--secret` value is stored for this extension only: installing another
extension with the same variable name, or naming a provider key such as
`OPENAI_API_KEY`, never replaces another extension's or the provider's
credential, and `gosling mcp remove` deletes the values stored for the removed
extension. Credentials gosling keeps for its own use (provider keys, website-login
passwords, OAuth tokens) are not passed to an extension that only names them; see
[Extension Secrets](/docs/guides/config-files#extension-secrets).

`--from-goose` imports extension configuration, but it does not copy values
from Goose's keyring. If the imported entry references `env_keys` that are not
already available in gosling's environment or secret store, the command lists
the missing keys and exits without changing the configuration. Supply each
value in the environment, pass `--secret KEY`, and retry. Use
`--goose-config PATH` to import from a nonstandard Goose configuration file.

---

#### acp
Run gosling as an Agent Client Protocol (ACP) agent server over stdio. This enables gosling to work with ACP-compatible clients like Zed.

ACP is an emerging protocol specification that standardizes communication between AI agents and client applications, making it easier for clients to integrate with various AI agents.

**Usage:**
```bash
gosling acp
```

:::info
This command is automatically invoked by ACP-compatible clients and is not typically run directly by users. The client manages the lifecycle of the `gosling acp` process. See [Using gosling in ACP Clients](/docs/guides/acp-clients) for details.
:::

---

#### shell-validate [options]
Check a shell provisioning document against this installation's settings (workspaces, credential
profiles, providers, extensions, skills) without starting a server. gosling prints a JSON report
(`valid`, `issues`, `resolution`) and exits non-zero when the document is invalid. It does not create
a `Default` workspace.

**Options:**
- **`--shell-id <ID>`**: Shell identity to validate as: 1-64 lowercase letters, digits, `-` or `_` (required)
- **`--shell-display-name <NAME>`**: Display name for the shell identity (required)
- **`--shell-version <VERSION>`**: Version string for the shell identity. Default is `1`
- **`--shell-provisioning <PATH>`**: The provisioning document (JSON) to validate (required)
- **`--with-builtin <NAME>`**: Builtin extensions the shell server would run with, as for `gosling serve --with-builtin`; comma-separated or repeated. Unknown names are reported as issues

The document must contain an `identity` object, but the identity passed on the command line replaces
it for validation.

**Usage:**
```bash
gosling shell-validate --shell-id my_shell --shell-display-name "My Shell" \
  --shell-provisioning ./shell.json --with-builtin developer
```

---

#### review [range] [options]
Review the current diff with gosling. `review` assembles a review request from the working tree (or
an explicit diff range), discovers `**/.agents/checks/*.md` subagent reviewers and
`**/.agents/REVIEW.md` scoped prompt overrides, and runs the main correctness pass together with
those checks.

**Arguments and options:**
- **`<range>`**: Diff range to review, such as `main...HEAD`. Defaults to the working tree against `HEAD`
- **`--prompt <file>`**: Markdown file that replaces the embedded base review prompt
- **`--provider <provider>` / `--model <model>`**: Provider and default model for the main review agent and for checks that declare no `model:`
- **`--override-model <model>`**: Force every discovered check to use this model
- **`--turn-limit <n>`**: Default turn limit for orchestrated subprocesses and for checks that declare none
- **`-i, --instructions <text>`**: Extra free-form context prepended to the review
- **`-f, --files <file>...`**: Limit findings and configured checks to matching paths. The cross-file pass retains the remaining changes as context.
- **`-c, --check-filter <name>...`**: Run only the checks with these names
- **`-s, --check-scope <dir>`**: Search this directory for `.agents/checks/*.md` instead of the repository root
- **`--checks-only`**: Skip the main correctness pass and run only the check subagents
- **`--summary-only`**: Print the tracked diff stats and list untracked paths
- **`--severity <level>`**: Minimum severity to display. Default is `medium`; pass `low` to surface every finding
- **`--dry-run`**: Print the prompts the review would send without running it: one main-pass prompt per selected file, a cross-file prompt when multiple files changed, and a prompt per applicable check. Each includes `--instructions`. `--checks-only` previews the checks. With `--no-orchestrate` (and without `--checks-only`) it prints the single assembled prompt
- **`--no-orchestrate`**: Disable the parallel orchestrator and use the single-prompt delegation path
- **`-q, --quiet`**: Suppress non-result output from the underlying agent

By default, the orchestrator runs up to four review subprocesses at a time and prints
JSON Lines as jobs complete. Each subprocess has a 15-minute deadline. Worker failures
appear at every severity threshold and make the command exit with an error after the
other jobs finish. An explicit check filter with no matching check also returns an error.
Before the first commit, the default review compares the working tree with an empty Git tree.
The CLI rejects a patch larger than 2 MiB with an error.

**Usage:**
```bash
# Review uncommitted work
gosling review

# Review a branch against main and show every finding
gosling review main...HEAD --severity low

# Inspect what would run, without calling a model
gosling review --dry-run
```

---

### Project Management

#### project
Start working on your last project or create a new one. For detailed usage examples and workflows, see [Managing Projects Guide](/docs/guides/managing-projects).

**Alias**: `p`

**Usage:**
```bash
gosling project
```

---

#### projects
Choose one of your projects to start working on.

**Alias**: `ps`

**Usage:**
```bash
gosling projects
```

---

### Terminal Integration

#### @gosling / @g
Ask gosling questions directly from your shell prompt, with command history included in the context. These aliases are created when you set up [terminal integration](/docs/guides/terminal-integration.md).

**Examples:**
```bash
# Ask questions with command history context
@gosling create a python script to process these files
@gosling create a PR description summarizing these changes
@g how do I fix these permission denied errors?
```

---

#### tui [args...]
Launch the gosling terminal UI, a full-screen alternative to the line-based interactive session.
Extra arguments are forwarded to the TUI unchanged.

gosling resolves the TUI in this order:

1. `GOSLING_TUI_SCRIPT`, when it points at an existing `dist/tui.js`
2. A local checkout's `ui/text/dist/tui.js`, for development
3. `npx --yes --package <spec> -- gosling-tui` for installed builds, where the spec defaults to
   `@repo-makeover/gosling@latest` and can be overridden with `GOSLING_TUI_NPM_SPEC`

Local script mode needs `node` on `PATH`; the npx path needs `npx`. gosling names the missing
executable instead of failing silently.

**Usage:**
```bash
gosling tui
```

---

## Interactive Session Features

### Slash Commands

Once you're in an interactive session (via `gosling session` or `gosling run --interactive`), you can use these slash commands. All commands support tab completion. Press `/ + <Tab>` to cycle through available commands.

**Available Commands:**
- **`/?` or `/help`** - Display the help menu
- **`/builtin <names>`** - Add builtin extensions by name (comma-separated)
- **`/clear`** - Clear the current chat history
- **`/endplan`** - Leave planning; asks before abandoning a reviewable plan
- **`/exit` or `/quit`** - Exit the session
- **`/extension <command>`** - Add a stdio extension (format: ENV1=val1 command args...)
- **`/mode <name>`** - Set the gosling mode to use ('auto', 'approve', 'chat', 'smart_approve')
- **`/model`** - Show the session's current model and provider
- **`/model <name>`** - Switch this session to another model from the same provider. Providers that manage their own conversation context reject the switch
- **`/edit [text]`** - Compose the next message in your configured external editor, optionally prefilled. See [External Editor Mode](#external-editor-mode)
- **`/plan [prompt]`** - Start or resume a durable plan and optionally submit one planning prompt
- **`/plan-status`** - Show the current plan generation, status, revision, and content
- **`/plan-feedback <text>`** - Record feedback against the exact review revision and request an update
- **`/plan-comment <start>-<end> <text>`** - Attach line-scoped feedback to the exact review revision
- **`/plan-approve`** - Approve the exact current revision without starting implementation
- **`/plan-approve-and-run`** - Approve, then submit a separate implementation turn in the current mode
- **`/plan-abandon`** - Abandon the current open plan
- **`/plan-export`** - Print the exact current revision as Markdown with provenance
- **`/prompt <n> [--info] [key=value...]`** - Get prompt info or execute a prompt
- **`/prompts [--extension <name>]`** - List all available prompts, optionally filtered by extension
- **`/compact`** - Compact and summarize the current conversation to reduce context length while preserving key information
- **`/r`** - Toggle full tool output display (show complete tool parameters without truncation)
- **`/skills [<name> [args]]`** - List available skills, or load one by name (same as `/<name> [args]`); unknown names are reported without contacting the model
- **`/status`** - Show the session's provider, model, mode, token usage, context usage, and any open plan
- **`/t`** - Toggle between `light`, `dark`, and `ansi` themes. [More info](#themes).
- **`/t <name>`** - Set theme directly (light, dark, ansi)

**Examples:**
```bash
# Create a plan for triaging test failures
/plan let's create a plan for triaging test failures

# List all prompts from the developer extension
/prompts --extension developer

# Switch to chat mode
/mode chat

# Add a builtin extension during the session
/builtin developer

# Clear the current conversation history
/clear
```

---

### Themes

The `/t` command controls the syntax highlighting theme for markdown content in gosling CLI responses. This affects the styles used for headers, code blocks, bold/italic text, and other markdown elements in the response output.

**Commands:**
- `/t` - Cycles through themes: `light` → `dark` → `ansi` → `light`
- `/t light` - Sets `light` theme (subtle light colors)
- `/t dark` - Sets `dark` theme (subtle darker colors)
- `/t ansi` - Sets `ansi` theme (most visually distinct option with brighter colors)

**Configuration:**
- The default theme is `dark`
- The theme setting is saved to the [configuration file](/docs/guides/config-files) as `GOSLING_CLI_THEME` and persists between sessions
- The saved configuration can be overridden for the session using the `GOSLING_CLI_THEME` [environment variable](/docs/guides/environment-variables#session-management)

**Custom Syntax Highlighting:**

You can customize the underlying syntax highlighting theme used for code blocks by setting:
- `GOSLING_CLI_LIGHT_THEME` - Theme used when in light mode (default: "GitHub")
- `GOSLING_CLI_DARK_THEME` - Theme used when in dark mode (default: "zenburn")

These accept any [bat theme name](https://github.com/sharkdp/bat#adding-new-themes). Popular options include "Dracula", "Nord", "Solarized (light)", "Solarized (dark)", "OneHalfDark", and "Monokai Extended". Run `bat --list-themes` to see all available themes.

:::info
Syntax highlighting styles only affect the font, not the overall terminal interface. The `light` and `dark` themes have subtle differences in font color and weight.

The gosling CLI theme is independent from the gosling Desktop theme.
:::

**Examples:**
```bash
# Set ANSI theme for the session via environment variable
export GOSLING_CLI_THEME=ansi
gosling session --name use-custom-theme

# Toggle theme during a session
/t

# Set the light theme during a session
/t light
```

---

## Navigation and Controls

### Keyboard Shortcuts

**Session Control:**
- **`Ctrl+C`** - Clear the current line if text is entered, interrupt the current request if processing, or exit the session if line is empty
- **`Ctrl+J`** - Add a newline. Can customize the character via `GOSLING_CLI_NEWLINE_KEY` in the [config file](/docs/guides/config-files) (e.g. `GOSLING_CLI_NEWLINE_KEY: n`) or as an [environment variable](/docs/guides/environment-variables#session-management). Avoid "c" and common terminal shortcuts like "r", "w", "z".

**Navigation:**
- **`Cmd+Up/Down arrows`** - Navigate through command history
- **`Ctrl+R`** - Interactive command history search (reverse search). [More info](#command-history-search).

---

### External Editor Mode

For composing longer prompts or working with complex code snippets, you can configure gosling to use your preferred text editor instead of CLI input. This replaces the standard CLI input and keyboard shortcuts for the entire session.

**How it works:**
1. gosling opens your configured editor with a template file
2. Type your prompt after the `# Your prompt:` heading (conversation history is shown below for context)
3. Save the file and close/exit the editor to send your prompt to gosling
4. gosling processes your prompt and reopens the editor with the response added to the conversation history
5. Repeat steps 2-4 for each message in the conversation

You can use any editor that accepts a file path argument, such as vim, nano, emacs, and VS Code.

**Configuration:**

<Tabs>
  <TabItem value="envvar" label="Environment Variable" default>

  Applies to the current session only.

  ```bash
  # For terminal editors like vim or nano
  export GOSLING_PROMPT_EDITOR=vim

  # Or for GUI editors like VS Code (use --wait flag)
  export GOSLING_PROMPT_EDITOR="code --wait"
  ```

  </TabItem>
  <TabItem value="config" label="Config File">

  Persists across all sessions unless overridden by the environment variable.
  
  1. Navigate to the gosling [configuration file](/docs/guides/config-files). For example, navigate to `~/.config/gosling/config.yaml` on macOS.
  2. Add `GOSLING_PROMPT_EDITOR` and set it to your preferred editor:
  
  ```yaml
  # For terminal editors like vim or nano
  GOSLING_PROMPT_EDITOR: vim

  # Or for GUI editors like VS Code (use --wait flag)
  GOSLING_PROMPT_EDITOR: code --wait
  ```

  </TabItem>
</Tabs>

**Using GUI Editors:**

GUI editors require a `--wait` or equivalent flag to ensure gosling waits for you to finish editing before continuing. Without this flag, the editor opens but gosling immediately proceeds as if you're done. Terminal editors like vim and nano don't need this flag.

---

### Command History Search

The `Ctrl+R` shortcut provides interactive search through your stored CLI [command history](/docs/guides/logs#command-history). This feature makes it easy to find and reuse recent commands without retyping them. When you type a search term, gosling searches backwards through your history for matches.

**How it works:**
1. Press `Ctrl+R` in your gosling CLI session
2. Type a search term
3. Navigate through the results using:
   - `Ctrl+R` to cycle backwards through earlier matches
   - `Ctrl+S` to cycle forward through newer matches
4. Press `Return` (or `Enter`) to run the found command, or `Esc` to cancel

For example, instead of retyping this long command:

```
analyze the performance issues in the sales database queries and suggest optimizations
```

Use the `"sales database"` or `"optimization"` search term to find and rerun it.

**Search tips:**
- **Distinctive terms work best**: Choose unique words or phrases to help filter the results
- **Partial matches and multiple words are supported**: You can search for phrases like `"gith"` and `"run the unit test"`
