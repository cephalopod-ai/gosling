---
title: Goose and gosling feature comparison
description: Compare Goose v1.64.0 and gosling v1.6.0 source for MCP setup, model selection, commands, delegation, context and tool permissions.
---

# Goose and gosling feature comparison

Both projects let you chat from Desktop or a terminal, connect MCP servers and
choose a model provider. If you use both, check your command names, extension
setup and delegate limits before running the same workflow in each app.

This comparison uses two source snapshots checked on **2026-12-20**.

- **Goose v1.64.0** was [published on December 17][goose-tag]. Its tag points
  to [`360f14ee4`](https://github.com/aaif-goose/goose/tree/360f14ee4502bc815f57a632632dd516c983e816).
- **gosling v1.6.0** identifies the source at
  [`4c83926ef`](https://github.com/cephalopod-ai/gosling/tree/4c83926efc270041d7c16996b95061d03b548433).
  Both the [Rust workspace][gosling-rust] and [Desktop package][gosling-desktop]
  declare that version. The [December change record][gosling-validation]
  describes the checks run on selected features.

The tables cover these commits. Build options, provider capabilities and
extension versions can change what you see in an installation. The review
did not compare running builds or verify gosling release availability.
The [v1.47 compatibility record](goose-v1-47-compatibility.md) preserves an earlier import.

## Shared capabilities and differences

### Setting up extensions and models

| Task | Goose v1.64.0 | gosling v1.6.0 source |
|---|---|---|
| Find MCP servers | The [directory][goose-directory] still reads `servers.json`. The [submission policy][goose-registry] directs new servers to the official MCP Registry. | [Desktop import](../getting-started/using-extensions.md#import-an-mcp-server) accepts a file, pasted JSON or a Registry search. The [documentation site][gosling-directory] tries local and Goose catalogs first, then shows Registry metadata. |
| Register an OAuth client | [Streamable HTTP][goose-client] accepts `client_id`, `client_secret_key` and `scopes`. | The [same fields][gosling-client] are available. Put the lookup key in `client_secret_key` and store the secret separately. |
| Discover models | The [catalog][goose-models] loads cached metadata and refreshes it from models.dev when [online metadata][goose-build] is enabled. | [Discovery][gosling-models] can refresh models.dev with cached and bundled fallbacks. A compatible provider's [reported context limit][gosling-limits] takes precedence over catalog defaults. An explicit user override takes priority. |
| Run a local model | Supports [Ollama][goose-ollama] and [integrated inference][goose-local] with llama.cpp or optional MLX on Apple silicon. | Connect a [local service](../getting-started/providers.md#local-llms) such as Ollama. Install and manage the runtime separately. |
| Use a lighter model | Goose [removed fast-model routing][goose-fast] in v1.50.0. See the [v1.64.0 model configuration][goose-model-config]. | For naming, compaction and summaries, [model selection][gosling-fast] checks `GOSLING_FAST_MODEL`, then the provider's fast model, then the main model. |

In gosling, choose **Settings → Extensions → Import MCP server** and select
**Review**. The [importer][gosling-import] leaves credential fields blank.
It supports HTTPS Streamable HTTP endpoints and pinned npm or PyPI stdio
packages with literal arguments. **Test connection** can start the displayed
command or contact the endpoint with your credentials. Saving is a separate step.

To skip downloads from models.dev in gosling, set
[`GOSLING_MODELS_DEV_OFFLINE=1`](environment-variables.md#public-model-metadata).
Your configured provider can still receive model discovery requests.

### Running and continuing work

| Task | Goose v1.64.0 | gosling v1.6.0 source |
|---|---|---|
| Run a CLI workflow | [Commands][goose-cli] include `session`, `run`, `acp`, `recipe` and `gateway`. [Default features][goose-build] include `serve`, `schedule` and `local-models`. Enable `roaming` for [peer-to-peer ACP][goose-roaming]. | [Commands][gosling-cli] include `session`, `run`, `acp`, `serve`, `review`, `project`, `projects`, `secret` and `shell-validate`. The `tui` command requires its build feature. |
| Continue a delegate | Pass the previous subagent ID as [`resume`][goose-resume]. A completed task needs follow-up instructions. | Supply [`resume_id` and new instructions](context-engineering/subagents.mdx#continue-a-delegate) in the original chat. Foreground and background tasks share [checks on the parent, role, access and plan state][gosling-resume]. |
| Limit parallel delegates | [`GOOSE_MAX_CONCURRENT_SUBAGENTS`][goose-cap] defaults to five [per parent session][goose-limit]. Extra tasks [wait for capacity][goose-queue]. | [`GOSLING_MAX_CONCURRENT_SUBAGENTS`][gosling-cap] defaults to five per process. An excess request returns an error immediately. Zero disables new delegation. |
| Manage long chats | The [Context window][goose-window] dialog shows estimated token use by category for supported providers. [Compaction][goose-context] summarizes conversation history. | [Context History](sessions/smart-context-management.md#context-history) lets you compare summaries and inspect covered messages. [Session handoff](sessions/session-handoff.md) offers a checkpoint to review before switching models or providers. |
| Retrieve memory | The [memory MCP extension][goose-memory] stores and retrieves local or global categories. | The [context manager][gosling-memory] can select facts from a file-backed memory source. |
| Switch branches or models | Desktop offers a [branch switcher][goose-git] and keeps [five recent model and provider pairs][goose-recent]. | Desktop checks [access to the directory][gosling-git] before switching branches. Its [recent list][gosling-recent] also holds up to five pairs. |
| Run both apps | The [application paths][goose-paths] use `goose` for product state. | The [application paths][gosling-paths] use `gosling`. Both apps share agent and plugin directories under `~/.agents`. |

Check scripts before moving them. The Goose command list has no `review`
subcommand. The gosling command list has no `recipe`, `gateway`, `schedule`,
`local-models` or `roam` subcommand.

For integrations, Goose assembles its agent from [oi-kit state machine operations][goose-state]
and runs Code Mode JavaScript with [Boa][goose-engine]. gosling uses its own
[agent and session services][gosling-agent]. Its [Code Mode][gosling-engine] uses
PCTX and routes callbacks through host tool inspection.

## Security behavior checked

| Situation | Goose v1.64.0 | gosling v1.6.0 source |
|---|---|---|
| A tool inspector returns an error | The [manager][goose-inspection] logs the failure and continues with the other inspectors. | The [manager][gosling-inspection] requires approval for each affected request, including in [Autonomous mode][gosling-test]. |
| Both allow and deny entries match within one policy category | The [permission lookup][goose-permission] checks `never_allow` first. | The [permission lookup][gosling-permission] also checks `never_allow` first. |
| A plugin listens for a tool result | The [hook contract][goose-hooks] supports `PreToolUseResult` and a tool-call ID. [Post-tool hooks][goose-post] can receive output and failure details. | The [post-tool handler at this commit][gosling-hooks] distinguishes success from failure and supplies the tool name, input and working directory. Check what your plugin reads before reusing it. |

An inspector error alone cannot tell you whether a tool will run. Other
inspectors, permission checks and hooks can still block it. These observations
cover specific decisions and do not establish an overall security ranking.
For the current gosling fields and redaction rules, see [Hook payload](context-engineering/hooks.md#hook-payload).

## gosling Desktop outputs

[Workspaces](workspaces.md) associate a chat with a working folder, output
destination and credential profile. In **Outputs**, [Hide repository files](workspaces.md#filter-repository-files)
also hides reports saved inside a repository. Turn it off to see them again.
The filter leaves the files and their saved history intact.

Choose [History](workspaces.md#output-agents-and-revision-history) on a supported
document to check contributors and model attribution, compare text or export a
saved revision. A restore requires confirmation and preserves the current version.

## Refreshing this comparison

1. Select a Goose release, resolve its tag to a commit and record its publication date.
2. Pin the gosling commit and read both version manifests. Keep source, installation
   and publication evidence separate.
3. Check the command lists, build features, implementations and regression tests
   at those commits. Recheck any claim that a feature is absent.
4. Update this guide, the README table, both indexes and the documentation
   inventory together. Check the source links, headings and rendered tables.
   Record validation and any untested behavior in the session log.

[goose-tag]: https://github.com/aaif-goose/goose/releases/tag/v1.64.0
[goose-fast]: https://github.com/aaif-goose/goose/releases/tag/v1.50.0
[goose-cli]: https://github.com/aaif-goose/goose/blob/360f14ee4502bc815f57a632632dd516c983e816/crates/goose-cli/src/cli.rs#L1313-L1343
[goose-build]: https://github.com/aaif-goose/goose/blob/360f14ee4502bc815f57a632632dd516c983e816/crates/goose-cli/Cargo.toml#L101-L139
[goose-roaming]: https://github.com/aaif-goose/goose/blob/360f14ee4502bc815f57a632632dd516c983e816/crates/goose-roaming/README.md
[goose-registry]: https://github.com/aaif-goose/goose/blob/360f14ee4502bc815f57a632632dd516c983e816/AGENTS.md#L19-L28
[goose-directory]: https://github.com/aaif-goose/goose/blob/360f14ee4502bc815f57a632632dd516c983e816/documentation/src/utils/mcp-servers.ts#L1-L16
[goose-models]: https://github.com/aaif-goose/goose/blob/360f14ee4502bc815f57a632632dd516c983e816/crates/goose/src/model_catalog.rs
[goose-ollama]: https://github.com/aaif-goose/goose/blob/360f14ee4502bc815f57a632632dd516c983e816/crates/goose/src/providers/ollama_def.rs
[goose-local]: https://github.com/aaif-goose/goose/blob/360f14ee4502bc815f57a632632dd516c983e816/crates/oi-kit-local-inference/README.md
[goose-model-config]: https://github.com/aaif-goose/goose/blob/360f14ee4502bc815f57a632632dd516c983e816/crates/goose/src/model_config.rs
[goose-context]: https://github.com/aaif-goose/goose/blob/360f14ee4502bc815f57a632632dd516c983e816/crates/oi-kit-context-management/README.md
[goose-window]: https://github.com/aaif-goose/goose/blob/360f14ee4502bc815f57a632632dd516c983e816/ui/desktop/src/components/context_xray/ContextXrayDialog.tsx#L178-L222
[goose-resume]: https://github.com/aaif-goose/goose/blob/360f14ee4502bc815f57a632632dd516c983e816/crates/goose/src/agents/platform_extensions/summon.rs#L519-L543
[goose-cap]: https://github.com/aaif-goose/goose/blob/360f14ee4502bc815f57a632632dd516c983e816/crates/goose/src/agents/state_machine_builder.rs#L206-L212
[goose-queue]: https://github.com/aaif-goose/goose/blob/360f14ee4502bc815f57a632632dd516c983e816/crates/oi-kit-agent/src/subagent.rs#L252-L272
[goose-limit]: https://github.com/aaif-goose/goose/blob/360f14ee4502bc815f57a632632dd516c983e816/documentation/docs/guides/context-engineering/subagents.mdx#L274
[goose-memory]: https://github.com/aaif-goose/goose/blob/360f14ee4502bc815f57a632632dd516c983e816/crates/goose-mcp/src/memory/mod.rs#L59-L82
[goose-client]: https://github.com/aaif-goose/goose/blob/360f14ee4502bc815f57a632632dd516c983e816/crates/goose/src/agents/extension.rs#L114-L135
[goose-git]: https://github.com/aaif-goose/goose/blob/360f14ee4502bc815f57a632632dd516c983e816/ui/desktop/src/components/GitBranchIndicator.tsx
[goose-recent]: https://github.com/aaif-goose/goose/blob/360f14ee4502bc815f57a632632dd516c983e816/ui/desktop/src/utils/recentModels.ts
[goose-paths]: https://github.com/aaif-goose/goose/blob/360f14ee4502bc815f57a632632dd516c983e816/crates/goose/src/config/paths.rs#L20-L35
[goose-state]: https://github.com/aaif-goose/goose/blob/360f14ee4502bc815f57a632632dd516c983e816/crates/goose/src/agents/state_machine_builder.rs
[goose-engine]: https://github.com/aaif-goose/goose/blob/360f14ee4502bc815f57a632632dd516c983e816/crates/goose/src/agents/platform_extensions/javascript.rs
[goose-hooks]: https://github.com/aaif-goose/goose/blob/360f14ee4502bc815f57a632632dd516c983e816/crates/goose/src/hooks/mod.rs#L224-L260
[goose-post]: https://github.com/aaif-goose/goose/blob/360f14ee4502bc815f57a632632dd516c983e816/crates/goose/src/agents/state_machine/tool_hooks.rs#L285-L317
[goose-inspection]: https://github.com/aaif-goose/goose/blob/360f14ee4502bc815f57a632632dd516c983e816/crates/goose/src/tool_inspection.rs#L95-L119
[goose-permission]: https://github.com/aaif-goose/goose/blob/360f14ee4502bc815f57a632632dd516c983e816/crates/goose/src/config/permission.rs#L133-L156
[gosling-rust]: https://github.com/cephalopod-ai/gosling/blob/4c83926efc270041d7c16996b95061d03b548433/Cargo.toml#L13
[gosling-desktop]: https://github.com/cephalopod-ai/gosling/blob/4c83926efc270041d7c16996b95061d03b548433/ui/desktop/package.json#L4
[gosling-validation]: https://github.com/cephalopod-ai/gosling/blob/4c83926efc270041d7c16996b95061d03b548433/docs/logs/session/2026-12-20-upstream-adaptations.md
[gosling-cli]: https://github.com/cephalopod-ai/gosling/blob/4c83926efc270041d7c16996b95061d03b548433/crates/gosling-cli/src/cli.rs#L1596-L1624
[gosling-directory]: https://github.com/cephalopod-ai/gosling/blob/4c83926efc270041d7c16996b95061d03b548433/documentation/GOOSE_COMPATIBILITY.md
[gosling-import]: https://github.com/cephalopod-ai/gosling/blob/4c83926efc270041d7c16996b95061d03b548433/ui/desktop/src/components/extensions/RegistryImport.test.tsx
[gosling-models]: https://github.com/cephalopod-ai/gosling/blob/4c83926efc270041d7c16996b95061d03b548433/crates/gosling/src/providers/model_catalog.rs
[gosling-limits]: https://github.com/cephalopod-ai/gosling/blob/4c83926efc270041d7c16996b95061d03b548433/crates/gosling-providers/tests/model_catalog_discovery.rs#L180-L238
[gosling-fast]: https://github.com/cephalopod-ai/gosling/blob/4c83926efc270041d7c16996b95061d03b548433/crates/gosling/src/model_config.rs#L89-L123
[gosling-resume]: https://github.com/cephalopod-ai/gosling/blob/4c83926efc270041d7c16996b95061d03b548433/crates/gosling/src/agents/platform_extensions/summon/tests/follow_ups.rs
[gosling-cap]: https://github.com/cephalopod-ai/gosling/blob/4c83926efc270041d7c16996b95061d03b548433/crates/gosling/src/agents/subagent_handler.rs#L27-L49
[gosling-memory]: https://github.com/cephalopod-ai/gosling/blob/4c83926efc270041d7c16996b95061d03b548433/crates/gosling/src/context_mgmt/memory.rs
[gosling-client]: https://github.com/cephalopod-ai/gosling/blob/4c83926efc270041d7c16996b95061d03b548433/crates/gosling/src/agents/extension.rs#L334-L351
[gosling-git]: https://github.com/cephalopod-ai/gosling/blob/4c83926efc270041d7c16996b95061d03b548433/ui/desktop/src/main/gitIpc.ts#L160-L175
[gosling-recent]: https://github.com/cephalopod-ai/gosling/blob/4c83926efc270041d7c16996b95061d03b548433/ui/desktop/src/utils/recentModels.ts
[gosling-paths]: https://github.com/cephalopod-ai/gosling/blob/4c83926efc270041d7c16996b95061d03b548433/crates/gosling/src/config/paths.rs#L19-L36
[gosling-agent]: https://github.com/cephalopod-ai/gosling/blob/4c83926efc270041d7c16996b95061d03b548433/crates/gosling/src/agents/agent.rs
[gosling-engine]: https://github.com/cephalopod-ai/gosling/blob/4c83926efc270041d7c16996b95061d03b548433/crates/gosling/src/agents/platform_extensions/code_execution.rs
[gosling-hooks]: https://github.com/cephalopod-ai/gosling/blob/4c83926efc270041d7c16996b95061d03b548433/crates/gosling/src/agents/agent/hooks.rs#L366-L396
[gosling-inspection]: https://github.com/cephalopod-ai/gosling/blob/4c83926efc270041d7c16996b95061d03b548433/crates/gosling/src/tool_inspection.rs#L137-L172
[gosling-test]: https://github.com/cephalopod-ai/gosling/blob/4c83926efc270041d7c16996b95061d03b548433/crates/gosling/src/tool_inspection.rs#L684-L714
[gosling-permission]: https://github.com/cephalopod-ai/gosling/blob/4c83926efc270041d7c16996b95061d03b548433/crates/gosling/src/config/permission.rs#L50-L65
