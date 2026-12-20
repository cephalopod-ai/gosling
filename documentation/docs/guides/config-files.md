---
sidebar_position: 10
title: Configuration Files
sidebar_label: Configuration Files
---

# Configuration Overview

gosling uses YAML [configuration files](#configuration-files) to manage settings and extensions. The primary config file is located at:

* macOS/Linux: `~/.config/gosling/config.yaml`
* Windows: `%APPDATA%\Block\gosling\config\config.yaml`

The configuration files allow you to set default behaviors, configure language models, set tool permissions, and manage extensions. While many settings can also be set using [environment variables](/docs/guides/environment-variables), the config files provide a persistent way to maintain your preferences.

## Configuration Files

- **config.yaml** - Provider, model, extensions, and general settings
- **permission.yaml** - Live tool and egress permission decisions, including levels configured via `gosling configure`. If this file cannot be read or parsed, gosling still starts but denies tool calls until it is fixed or removed; the CLI, `gosling doctor`, and each denial name the file
- **secrets.yaml** - API keys and secrets (when gosling is using [file-based secret storage](#security-considerations))
- **secrets.backend** - Records `file` or `keyring` when gosling selects a store for a secret edit with keyring support enabled. This marker contains no credentials. It helps detect [conflicting stores after an outage](/docs/troubleshooting/known-issues#keyring-cannot-be-accessed-automatic-fallback).
- **permissions/tool_permissions.json** - Legacy public `ToolPermissionStore` API storage; the app does not read or write this file. Live decisions use `permission.yaml`
- **prompts/** - Customized [prompt templates](/docs/guides/context-engineering/prompt-templates)
- **data directory/workspaces/workspaces.json** - Versioned, non-secret Desktop [workspace metadata](/docs/guides/workspaces) and active selection (auto-managed)

In addition to editing configuration files directly, many settings can be managed from gosling Desktop and gosling CLI:
- **gosling Desktop**: From the `Settings` page and the bottom toolbar
- **gosling CLI**: Run the `gosling configure` command

## Global Settings

The following settings can be configured at the root level of your config.yaml file:

| Setting | Purpose | Values | Default | Required |
|---------|---------|---------|---------|-----------|
| `active_provider` | Primary [LLM provider](/docs/getting-started/providers) (see [Provider and Model](#provider-and-model)) | "anthropic", "openai", etc. | None | Yes |
| `providers.<name>.model` | Default model for that provider | Model name (e.g., "claude-3.5-sonnet", "gpt-4") | None | Yes |
| `GOSLING_FAILOVER_PROVIDER` | Optional fallback for transient outages or an unavailable selected model on Gosling-managed API turns | "ollama", "openrouter", etc. | Disabled | No |
| `GOSLING_FAILOVER_MODEL` | Model paired with `GOSLING_FAILOVER_PROVIDER` | Provider model name | Disabled | No |
| `GOSLING_TEMPERATURE` | Model response randomness | Float between 0.0 and 1.0 | Model-specific | No |
| `GOSLING_MAX_TOKENS` | Maximum number of tokens for each model response (truncates longer responses) | Positive integer | Model-specific | No |
| `GOSLING_MODE` | [Tool execution behavior](/docs/guides/managing-tools/gosling-permissions). An unrecognized value (for example a typo) makes new sessions use "approve" until it is corrected | "auto", "approve", "chat", "smart_approve" | "auto" | No |
| `GOSLING_CODE_EXECUTION_RUNTIME` | Allow or block [Code Mode](/docs/guides/managing-tools/code-mode) runtime loading for new gosling processes | "enabled", "disabled" | "enabled" | No |
| `GOSLING_MAX_TURNS` | [Maximum number of turns](/docs/guides/sessions/smart-context-management#maximum-turns) allowed without user input | Integer (e.g., 10, 50, 100) | 1000 | No |
| `GOSLING_PLANNER_PROVIDER` | Legacy CLI planning compatibility assertion | Exact active `GOSLING_PROVIDER` value | Unset; planning uses the active provider | No |
| `GOSLING_PLANNER_MODEL` | Legacy CLI planning compatibility assertion | Value resolving to the active model and thinking setting | Unset; planning uses the active model | No |
| `GOSLING_TOOLSHIM` | Enable tool interpretation | true/false | false | No |
| `GOSLING_TOOLSHIM_OLLAMA_MODEL` | Model for tool interpretation | Model name (e.g., "llama3.2") | System default | No |
| `GOSLING_INPUT_LIMIT` | Override input token limit for Ollama (maps to `num_ctx`) | Positive integer | Model default | No |
| `GOSLING_CLI_MIN_PRIORITY` | Tool output verbosity | Float between 0.0 and 1.0 | 0.0 | No |
| `GOSLING_CLI_THEME` | [Theme](/docs/guides/gosling-cli-commands#themes) for CLI response  markdown | "light", "dark", "ansi" | "dark" | No |
| `GOSLING_CLI_LIGHT_THEME` | Custom syntax highlighting theme for light mode | [bat theme name](https://github.com/sharkdp/bat#adding-new-themes) | "GitHub" | No |
| `GOSLING_CLI_DARK_THEME` | Custom syntax highlighting theme for dark mode | [bat theme name](https://github.com/sharkdp/bat#adding-new-themes) | "zenburn" | No |
| `GOSLING_CLI_SHOW_COST` | Show estimated cost for token use in the CLI | true/false | false | No |
| `GOSLING_ALLOWLIST` | URL for allowed extensions | Valid URL | None | No |
| `GOSLING_AUTO_COMPACT_THRESHOLD` | Set the percentage threshold at which gosling [automatically summarizes your session](/docs/guides/sessions/smart-context-management#automatic-compaction). | Float in [0.0, 1.0), excluding 1.0 (disabled at 0.0)| 0.8 | No |
| `GOSLING_AUTO_COMPACT_REDUCTION` | Fraction of threshold usage removed by [auto-compaction](/docs/guides/sessions/smart-context-management#automatic-compaction) in a single pass, instead of always fully collapsing the eligible history | Float in [0.0, 1.0) (0.0 always fully collapses) | 0.15 | No |
| `GOSLING_COMPACTION_HISTORY_POLICY` | Capture, expiration, grace, count, and storage limits for [Context History](/docs/guides/sessions/smart-context-management#context-history) | Versioned object; see [Context History policy](#context-history-policy) | 90-day retention, 7-day grace, 100 per session, 256 MiB | No |
| `SECURITY_PROMPT_ENABLED` | Enable [prompt injection detection](/docs/guides/security/prompt-injection-detection) to identify potentially harmful commands | true/false | true | No |
| `SECURITY_PROMPT_THRESHOLD` | Sensitivity threshold for prompt injection detection (higher = stricter) | Float between 0.01 and 1.0 | 0.8 | No |
| `SECURITY_PROMPT_CLASSIFIER_ENABLED` | Enable ML-based prompt injection detection for advanced threat identification | true/false | false | No |
| `SECURITY_PROMPT_CLASSIFIER_ENDPOINT` | Classification endpoint URL for ML-based prompt injection detection | URL (e.g., "https://api.example.com/classify") | None | No |
| `SECURITY_PROMPT_CLASSIFIER_TOKEN` | Authentication token for `SECURITY_PROMPT_CLASSIFIER_ENDPOINT` | String | None | No |
| `GOSLING_TELEMETRY_ENABLED` | Enable [anonymous usage data](/docs/guides/usage-data) collection | true/false | false | No |

Additional [environment variables](/docs/guides/environment-variables) may also be supported in config.yaml.

### Provider and Model

`gosling configure` and gosling Desktop store the active provider in `active_provider` and each
provider's model under `providers:`, as in the example below. Older configurations use root-level
`GOSLING_PROVIDER` and `GOSLING_MODEL` keys instead. gosling still reads those keys when
`active_provider` or the provider's `model` is not set, and moves them into the `providers:` block
the next time it saves settings.

Once `active_provider` and a model under `providers:` exist, root-level `GOSLING_PROVIDER` or
`GOSLING_MODEL` values that differ from them have no effect: new sessions, `gosling doctor`, and
`gosling info -v` report them as ignored, and gosling removes them the next time it saves settings.
Edit `active_provider` or `providers.<name>.model` instead, or run `gosling configure`. The
`GOSLING_PROVIDER` and `GOSLING_MODEL` environment variables still override the file.

## Example Configuration

Here's a basic example of a config.yaml file:

```yaml
# Model Configuration
active_provider: "anthropic"
providers:
  anthropic:
    enabled: true
    configured: true
    model: "claude-4.5-sonnet"
GOSLING_FAILOVER_PROVIDER: "ollama"
GOSLING_FAILOVER_MODEL: "qwen3-coder:latest"
GOSLING_TEMPERATURE: 0.7

# Tool Configuration
GOSLING_MODE: "smart_approve"
GOSLING_CODE_EXECUTION_RUNTIME: "enabled"
GOSLING_TOOLSHIM: true
GOSLING_CLI_MIN_PRIORITY: 0.2

# Context History Configuration
GOSLING_COMPACTION_HISTORY_POLICY:
  version: 1
  capture_enabled: true
  retention_days: 90
  purge_grace_days: 7
  max_revisions_per_session: 100
  max_total_bytes: 268435456

# Search Path Configuration
GOSLING_SEARCH_PATHS:
  - "/usr/local/bin"
  - "~/custom/tools"
  - "/opt/homebrew/bin"

# External skill catalogs remain in their owning repositories
GOSLING_SKILL_CATALOGS:
  - "/path/to/private-catalog/gosling-skill-catalog.json"

# Security Configuration
SECURITY_PROMPT_ENABLED: true

# Extensions Configuration
extensions:
  developer:
    bundled: true
    enabled: true
    name: developer
    timeout: 300
    type: builtin
  
  memory:
    bundled: true
    enabled: true
    name: memory
    timeout: 300
    type: builtin
```

## Context History Policy

`GOSLING_COMPACTION_HISTORY_POLICY` is stored as one versioned object so its retention
rules are reviewed and applied together. The Desktop exposes the same policy under
**Settings → App → Context History** and previews its effect on existing unpinned
snapshots before saving.

| Field | Purpose | Supported value | Default |
|---|---|---|---|
| `version` | Policy schema version | `1` | `1` |
| `capture_enabled` | Save new successful compaction snapshots | Boolean | `true` |
| `retention_days` | Age at which an unpinned snapshot expires | `null` or 1–3650 days | `90` |
| `purge_grace_days` | Time an expired snapshot remains recoverable before automatic cleanup | 0–365 days | `7` |
| `max_revisions_per_session` | Target retained count per session; pins count toward it but are never removed automatically | 1–10000 | `100` |
| `max_total_bytes` | Global payload budget across all sessions | 1–17179869184 bytes | `268435456` (256 MiB) |

Changing the policy recalculates expiration for existing unpinned snapshots, then applies
the time, per-session count, and global byte limits. Pinned snapshots remain; if they alone
exceed the byte budget, the preview reports the excess. `capture_enabled: false` stops new
snapshots but does not erase existing history.

If `GOSLING_COMPACTION_HISTORY_POLICY` is set in the process environment, it takes
precedence over `config.yaml` and the Desktop policy controls are read-only. Invalid policy
objects fail validation rather than silently weakening the configured limits.

## Extensions Configuration

Extensions are configured under the `extensions` key. Each extension can have the following settings:

```yaml
extensions:
  extension_name:
    bundled: true/false       # Whether it's included with gosling
    display_name: "Name"      # Human-readable name (optional)
    enabled: true/false       # Whether the extension is active
    name: "extension_name"    # Internal name
    timeout: 300              # Tool-call timeout in seconds (also caps startup when below GOSLING_EXTENSION_STARTUP_TIMEOUT)
    type: "builtin"/"stdio"   # Extension type
    available_tools: []       # Filter to specific tools (empty = all)
    
    # Additional settings for stdio extensions:
    cmd: "command"            # Command to execute
    args: ["arg1", "arg2"]    # Command arguments
    description: "text"       # Extension description
    env_keys: []              # Required environment variables
    envs: {}                  # Environment values
```

### Tool Filtering

Use the `available_tools` field to limit which tools are loaded from an extension. List the tool names you want — only those will be available to gosling. Leave it empty (the default) to load all tools. This can help reduce token overhead in sessions where you only need a subset of an extension's capabilities.

## Extension Secrets

`env_keys` names the secrets an extension needs. Values you supply for an
extension — `gosling mcp install --secret`, the environment variables entered in
`gosling configure`, or inline `env` values sent with an ACP
`config/extensions/add` request — are stored in gosling's secret store (keyring
or `secrets.yaml`) for that extension only. Installing another extension that
uses the same variable name, or a variable named like a provider key such as
`OPENAI_API_KEY`, never replaces another extension's or the provider's value,
and removing an extension deletes the values stored for it.

When an extension starts, gosling resolves each `env_keys` entry in this order:

1. The process environment of gosling itself.
2. The value stored for this extension.
3. A value stored under the bare variable name by an earlier gosling version, or
   one saved through the Desktop extension form. These keep working, are shared
   by every extension that names them, and are not deleted when an extension is
   removed.
4. A declared [secret source](#secret-sources).

Credentials gosling keeps for its own use are never passed to an extension just
because its configuration names them: provider keys (for example
`OPENAI_API_KEY` or `ANTHROPIC_API_KEY`, whether stored or exported in the
environment), dictation keys, saved website-login passwords, MCP OAuth tokens,
workspace credential profiles, and other extensions' stored values. An extension
that needs such a variable fails to start and names it. To give an extension its
own value, store it for that extension, for example
`gosling mcp install <name> --cmd <command> --secret OPENAI_API_KEY` after
exporting the value you want it to use, or use a declared secret source.

## Secret Sources

When the credential belongs to another program, `secret_sources` lets gosling
read it from that program's OS keychain item instead of holding a second copy:

```yaml
secret_sources:
  MUNINN_MCP_BEARER_TOKEN:
    keychain_service: ai.muninn.mcp
    keychain_account: alice      # optional, defaults to $USER

extensions:
  muninn:
    type: streamable_http
    uri: http://127.0.0.1:8765/mcp
    env_keys: [MUNINN_MCP_BEARER_TOKEN]
    headers:
      Authorization: "Bearer $MUNINN_MCP_BEARER_TOKEN"
```

The map is keyed by the same names the extension lists in `env_keys`. A source
is consulted only when the environment and gosling's own store have nothing,
so it never overrides a value you set explicitly, and a missing or malformed
`secret_sources` block leaves every other extension unaffected. Because you
declare a source explicitly, it is also used for names that gosling would
otherwise keep from extensions (see [Extension Secrets](#extension-secrets)).

Prefer this over the two alternatives when another program owns the credential.
Copying the value into gosling's keyring makes each rotation a two-step
operation that silently half-fails, and relying on the process environment makes
the value depend on where gosling sits in the login sequence — on macOS a
`launchctl setenv` from a login agent reaches only processes started after it,
so the same machine can succeed or fail from one boot to the next.

If the item cannot be read, gosling reports which keychain item it tried rather
than the generic "secret not found", because a server answers a missing header,
an empty one, and a wrong one with the same 401.

## Search Path Configuration

Extensions may need to execute external commands or tools. By default, gosling uses your system's PATH environment variable. You can add additional search directories in your config file:

```yaml
GOSLING_SEARCH_PATHS:
  - "/usr/local/bin"
  - "~/custom/tools"
  - "/opt/homebrew/bin"
```

These paths are prepended to the system PATH when running extension commands, ensuring your custom tools are found without modifying your global PATH.

## Observability Configuration

Configure gosling to export telemetry to [OpenTelemetry](https://opentelemetry.io/docs/) compatible platforms. Environment variables override these settings and support additional options like per-signal configuration. See the [environment variables guide](/docs/guides/environment-variables#observability-configuration) for details.

| Setting | Purpose | Values | Default |
|---------|---------|--------|---------|
| `otel_exporter_otlp_endpoint` | OTLP endpoint URL | URL (e.g., `http://localhost:4318`) | None |
| `otel_exporter_otlp_timeout` | Export timeout in milliseconds | Integer (ms) | 10000 |

```yaml
otel_exporter_otlp_endpoint: "http://localhost:4318"
otel_exporter_otlp_timeout: 20000
```

## Configuration Priority

Settings are applied in the following order of precedence:

1. Environment variables (highest priority)
2. Config file settings
3. Default values (lowest priority)

## Check a connection

In Desktop, open **Settings → Connections** to review app credentials, configure providers or
open tool setup. The key beside the prompt shows the selected chat account. Chat authentication
shows field sources and tool status without displaying saved secrets. Check the environment of
the backend process when a saved value appears to have no effect. A profile can pin specific
fields and bypass the usual environment lookup.

A named value under **Add credential** can be shared by tools requesting that name. Save private
values in the extension editor. Edited fields go into extension-specific storage. A process
variable can still override an ordinary unscoped field. On save, HTTP header values such as
Authorization are replaced with references to extension secrets. Ordinary content negotiation
headers and the user agent stay in configuration. Review legacy files and backups separately.
Rotate any key that was previously exposed. No existing files are migrated on startup.

For a named CLI server, `gosling secret status NAME` shows each field's source without printing
values. `gosling secret list` describes stored groups. `gosling secret get NAME` prints effective
values in clear text. Removing a stored copy leaves environment values in effect. Pipe a password
from a trusted source into `gosling secret set NAME --password-stdin` to keep it out of command
arguments. This reads one line. Avoid interactive typing into an unmasked terminal.

## Security Considerations

- Avoid storing sensitive information (API keys, tokens) in the config file
- Workspace JSON and workspace exports contain only non-secret profile references and metadata;
  never place API keys or tokens in workspace names, paths, templates, or export files.
- Use the system keyring (keychain on macOS) for storing secrets. When available, this is the recommended option.
- If gosling is using file-based secret storage, secrets are stored in a separate `secrets.yaml` file (in plain text). This can happen when:

  - Your environment does not provide a desktop keyring service (for example: headless servers, CI/CD, containers)
  - You disable the keyring explicitly (via [GOSLING_DISABLE_KEYRING](/docs/guides/environment-variables#security-and-privacy))
  - gosling cannot access the keyring and falls back to file-based secret storage

  For a managed installation, set `GOSLING_REQUIRE_KEYRING=1` to refuse file storage and fallback.
  This policy covers the gosling secret store. It does not disable process variables or control
  independent provider caches. Keep the existing file secure and review it before switching stores.

  For troubleshooting keyring failures and automatic fallback behavior, see [Known Issues](/docs/troubleshooting/known-issues#keyring-cannot-be-accessed-automatic-fallback).

## Updating Configuration

Direct edits to config files usually require restarting gosling to take effect for existing sessions. Gosling2 provider credential/config saves made through Settings use ACP/core to update storage and refresh provider inventory without restarting the app, but currently active chat sessions continue using the provider instance they started with. You can verify your current configuration using:

```bash
gosling info -v
```

This shows the values in your config files, the provider and model gosling will actually use, and
any root-level `GOSLING_PROVIDER` / `GOSLING_MODEL` values that are being ignored.

## See Also

- **[Multi-Model Configuration](/docs/guides/multi-model/)** - For multiple model-selection strategies
- **[Environment Variables](./environment-variables.md)** - For environment variable configuration
- **[Using Extensions](/docs/getting-started/using-extensions.md)** - For more details on extension configuration
