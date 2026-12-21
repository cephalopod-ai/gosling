---
title: Smart Context Management
sidebar_position: 3
sidebar_label: Smart Context Management
---

import Tabs from '@theme/Tabs';
import TabItem from '@theme/TabItem';
import { ScrollText } from 'lucide-react';
import { PanelLeft } from 'lucide-react';

When working with [Large Language Models (LLMs)](/docs/getting-started/providers), there are limits to how much conversation history they can process at once. gosling provides smart context management features to help handle context and conversation limits so you can maintain productive sessions. Here are some key concepts:

- **Context Length**: The amount of conversation history the LLM can consider, also referred to as the context window
- **Context Limit**: The maximum number of tokens the model can process
- **Context Management**: How gosling handles conversations approaching these limits
- **Turn**: One complete prompt-response interaction between gosling and the LLM

## How gosling Manages Context
gosling uses a two-tiered approach to context management:

1. **Auto-Compaction**: Proactively summarizes conversation when approaching token limits
2. **Context Strategies**: Backup strategy used if the context limit is still exceeded after auto-compaction

This layered approach lets gosling handle token and context limits gracefully.

## Automatic Compaction
gosling automatically compacts (summarizes) older parts of your conversation when approaching token limits, allowing you to maintain long-running sessions without manual intervention. 
Auto-compaction is triggered by default when you reach 80% of the token limit in gosling Desktop and the gosling CLI.

Control the auto-compaction behavior with the `GOSLING_AUTO_COMPACT_THRESHOLD` [environment variable](/docs/guides/environment-variables.md#session-management). 
Disable this feature by setting the value to `0.0`. Values must be finite and less than `1.0`;
`1.0` is rejected by preference/config saves. Reduction is a proportion of threshold usage,
not a number of percentage points, so any reduction from `0.0` up to (but not including) `1.0`
is valid whatever the threshold. Preference and config saves reject out-of-range values. If an
environment variable or hand-edited config file holds one anyway, the CLI warns at startup and
the runtime does not fail: an invalid threshold disables auto-compaction until it is corrected
(a value that is not a number falls back to the default `0.8`), and an invalid reduction falls
back to the default `0.15`.

```
# Automatically compact sessions when 60% of available tokens are used
export GOSLING_AUTO_COMPACT_THRESHOLD=0.6
```

When you reach the auto-compaction threshold:
  1. gosling reports the active-context estimate, threshold, target, and that it is compacting the oldest safe prefix.
  2. Once complete, you'll see the measured starting estimate, configured raw-context target, and resulting active-context estimate. These estimates include the system prompt and tool definitions that every request carries, and the notice says how many tokens they account for; Context History snapshots count the conversation only.
  3. Continue the session. Your previous conversation remains visible, but only the compacted conversion is included in the active context for gosling.

Auto-compaction targets a level below the threshold rather than fully collapsing the conversation every time — controlled by `GOSLING_AUTO_COMPACT_REDUCTION` (default `0.15`, meaning 15% of threshold usage). With the example above, crossing 60% usage selects the oldest safe prefix whose raw token count is enough to target 51%, leaving the remainder untouched. At the default 80% threshold, a 25% reduction targets 60% (`80% × 75%`). Generated summary and continuation framing also occupy context, so the completion notice reports the resulting estimate rather than claiming it landed exactly on the raw-context target. The budget is computed from the same snapshot that triggered compaction, even if one tool-heavy turn caused usage to jump far past the threshold. Set the reduction to `0.0` to fully collapse the eligible history on every auto-compaction, matching the previous behavior:

```
# Always fully collapse on auto-compaction instead of a partial, threshold-relative trim
export GOSLING_AUTO_COMPACT_REDUCTION=0.0
```

A manual `/compact` (below) always fully collapses the conversation regardless of this setting.

Gosling preferentially keeps the most recent turns verbatim — by default the last 10 real turns (a turn starts with a genuine user prompt). This is a best-effort fidelity preference, not permission to ignore the reduction budget: if a short session or an earlier large tool loop contains the required reduction inside that region, gosling advances through complete messages and completed tool request/response pairs until the budget is met. The latest text prompt is restored literally if the cutoff must cross it.

The reply that is still in progress is never folded into the summary. When auto-compaction or context-limit recovery runs in the middle of a tool loop, only history before the current request is summarized; the request and the tool calls already completed for it stay verbatim after the summary, so the model does not repeat them. If the current turn alone no longer fits the context window, the run stops with a message instead, and a follow-up message continues from a compacted context.

Adjust the preferred tail with `GOSLING_COMPACT_PROTECT_LAST_N_TURNS`:

```
# Keep the last 20 turns verbatim instead of the default 10
export GOSLING_COMPACT_PROTECT_LAST_N_TURNS=20
```

History older than the protected turns isn't compressed evenly either. It's summarized in fixed-size blocks going backward from that cutoff, and each block gets progressively less summarization budget the further back it is — so turns from a few blocks ago keep noticeably more detail than turns from deep in the session's past, instead of the whole history being diluted to one flat, evenly-terse summary.

Compaction requests are bounded independently from the conversation that triggered
them. Gosling sends fixed-size instructions, splits large histories into ordered
chunks, summarizes those chunks, and reduces the summaries into one continuation
context. Provider context-limit errors cause smaller bounded retries. Original
history is replaced only after the final summary succeeds and cancellation is checked.
For a compacted Desktop resume, the loaded tail is compacted in memory only; it never replaces
the full stored transcript. A failure after a durable replacement explicitly reports that compaction
was saved, rather than claiming the original session is intact.

If every bounded retry is rejected, Gosling leaves the original session intact.
You can switch to another configured provider, run `/compact`, and then switch back;
or start a new session with the essential context. Switching providers does not
repair damaged session data—it simply lets a route with different request limits
perform the same provider-neutral compaction.

### Context History

After a successful manual or automatic compaction, gosling saves the exact compacted
summary and compact provenance as an independent Context History snapshot. It does not
duplicate the original transcript, and snapshots do not depend on a chain of deltas, so
one old snapshot can be inspected or removed without reconstructing the others.

Use Context History for a step-by-step walkthrough of how a coding or brainstorming
session evolved:

- In gosling Desktop, open the session menu and choose **View Context History**. Select a
  snapshot to read its exact summary, inspect token reduction and provenance, or pin it.
  Enable **Compare with previous available** for a changes-only walkthrough, then choose
  a word- or line-level diff; unchanged text stays collapsed. Choose **View source
  messages** to load the recorded transcript rows on demand. If a row no longer exists or
  did not have a stable ID when captured, the viewer reports it as unavailable.
- In the CLI, use `gosling session context-history list --session-id <ID>` and
  `gosling session context-history show --session-id <ID> <GENERATION>`.

By default, gosling keeps snapshots for 90 days, waits another 7 days before automatic
cleanup, targets 100 snapshots per session, and limits all snapshot payloads to
256 MiB. Pinned snapshots are exempt from expiration and automatic cleanup, so pins can
raise actual usage above either limit. You can
review and change the policy under **Settings → App → Context History**; gosling previews
how many existing snapshots would expire or be deleted before applying a change.

Set `retention_days` to `null` to disable time-based expiration. Count and storage limits
still apply. See [Configuration Files](/docs/guides/config-files#context-history-policy)
for the complete policy and supported ranges.

:::caution Local walkthrough history
Context History can contain sensitive session details. It is not tamper-proof or a
compliance-grade audit log. Deletion removes logical database rows but does not guarantee
secure erasure from SQLite pages, WAL files, backups, or filesystem snapshots. Normal
session exports and sharing exclude these snapshots; explicit Context History export
requires a warning acknowledgement.
:::

:::tip Customize Compaction
You can customize how gosling summarizes conversations during compaction by editing the `compaction.md` [prompt template](/docs/guides/context-engineering/prompt-templates).
:::

:::tip Tool Output Summarization
To help maintain efficient context usage, gosling summarizes older tool call outputs in the background while keeping recent calls in full detail. By default, this happens when you have more than 10 tool calls in a session. For advanced tuning, see [`GOSLING_TOOL_CALL_CUTOFF`](/docs/guides/environment-variables#session-management).
:::

### Manual Compaction
You can also trigger compaction manually before reaching context or token limits:

<Tabs groupId="interface">
  <TabItem value="ui" label="gosling Desktop" default>

  1. Hover over the token meter at the bottom of the chat or press **Tab** until the meter has focus.
  2. Choose <ScrollText className="inline" size={16} /> **Compact now** in the popover. With a keyboard, press **Tab** to move through the settings to **Compact now**, then press **Enter**.
  3. Once complete, you'll see a confirmation message that the conversation was compacted and summarized.
  4. Continue the session. Your previous conversation remains visible. Gosling uses the summary and any retained messages as active context.

  :::info 
  You must send at least one message in the chat before the `Compact now` button is enabled. 
  :::

</TabItem>
<TabItem value="cli" label="gosling CLI" default>

To proactively trigger summarization before reaching context limits, use the `/summarize` command:

```sh
( O)> /summarize
◇  Are you sure you want to summarize this conversation? This will condense the message history.
│  Yes 
│
Summarizing conversation...
Conversation has been summarized.
Key information has been preserved while reducing context length.
```

</TabItem>
</Tabs>

## Context Limit Strategies

When auto-compaction is disabled, or if a conversation still exceeds the context limit, gosling offers different ways to handle it:

| Feature | Description | Best For | Availability | Impact |
|---------|-------------|-----------|-----------|---------|
| **Summarization** | Condenses conversation while preserving key points | Long, complex conversations | Desktop and CLI | Maintains most context |
| **Truncation** | Removes oldest messages to make room | Simple, linear conversations | CLI only | Loses old context |
| **Clear** | Starts fresh while keeping session active | New direction in conversation | CLI only | Loses all context |
| **Prompt** | Asks user to choose from the above options | Control over each decision in interactive sessions | CLI only | Depends on choice made |

<Tabs groupId="interface">
  <TabItem value="ui" label="gosling Desktop" default>

gosling Desktop exclusively uses summarization by compacting the conversation to manage context, preserving key information while reducing size.

  </TabItem>
  <TabItem value="cli" label="gosling CLI">

The CLI supports all context limit strategies: `summarize`, `truncate`, `clear`, and `prompt`. 

The default behavior depends on the mode you're running in:
- **Interactive mode**: Prompts user to choose (equivalent to `prompt`)
- **Headless mode** (`gosling run`): Automatically summarizes (equivalent to `summarize`)

You can configure how gosling handles context limits by setting the `GOSLING_CONTEXT_STRATEGY` environment variable:

```bash
# Set automatic strategy (choose one)
export GOSLING_CONTEXT_STRATEGY=summarize  # Automatically summarize (recommended)
export GOSLING_CONTEXT_STRATEGY=truncate   # Automatically remove oldest messages
export GOSLING_CONTEXT_STRATEGY=clear      # Automatically clear session

# Set to prompt the user
export GOSLING_CONTEXT_STRATEGY=prompt
```

When you hit the context limit, the behavior depends on your configuration:

**With default settings (no `GOSLING_CONTEXT_STRATEGY` set)**, you'll see this prompt to choose a management option:

```sh
◇  The model's context length is maxed out. You will need to reduce the # msgs. Do you want to?
│  ○ Clear Session   
│  ○ Truncate Message
// highlight-start
│  ● Summarize Session
// highlight-end

final_summary: [A summary of your conversation will appear here]

Context maxed out
--------------------------------------------------
gosling summarized messages for you.
```

**With `GOSLING_CONTEXT_STRATEGY` configured**, gosling will automatically apply your chosen strategy:

```sh
# Example with GOSLING_CONTEXT_STRATEGY=summarize
Context maxed out - automatically summarized messages.
--------------------------------------------------
gosling automatically summarized messages for you.

# Example with GOSLING_CONTEXT_STRATEGY=truncate
Context maxed out - automatically truncated messages.
--------------------------------------------------
gosling tried its best to truncate messages for you.

# Example with GOSLING_CONTEXT_STRATEGY=clear
Context maxed out - automatically cleared session.
--------------------------------------------------
```
  </TabItem>
</Tabs>

## Maximum Turns
The `Max Turns` limit is the maximum number of consecutive turns that gosling can take without user input (default: 1000). When the limit is reached, gosling stops and prompts: "I've reached the maximum number of actions I can do without user input. Would you like me to continue?" If the user answers in the affirmative, gosling continues until the limit is reached and then prompts again.

A headless `gosling run` has nobody to answer that question, so it instead ends with a non-zero exit code and a message naming the limit that stopped it. ACP clients (including gosling Desktop) receive the stop reason `max_turn_requests` instead of `end_turn`.

gosling also stops a turn early when the model keeps repeating tool calls it has been refused. Within one turn, a tool call is refused when it repeats, with identical arguments, a call that already failed in that turn, or when the same call is repeated more times in a row than the repetition limit allows (default 3, `--max-tool-repetitions`). After three such refusals the turn stops and is reported the same way as the turn limit. A declined approval does not count as a failure: asking for the same call again asks you again. Your next message starts a new turn, so a call that failed earlier can be run again, for example after you fix what made it fail.

This feature gives you control over agent autonomy and prevents infinite loops and runaway behavior, which could have significant cost consequences or damaging impact in production environments. Use it for:

- Preventing infinite loops and excessive API calls or resource consumption in automated tasks
- Enabling human supervision or interaction during autonomous operations
- Controlling loops while testing and debugging agent behavior

This setting is stored as the `GOSLING_MAX_TURNS` environment variable in your [config.yaml file](/docs/guides/config-files). You can configure it using the Desktop app or CLI.

<Tabs groupId="interface">
    <TabItem value="ui" label="gosling Desktop" default>

      1. Click the <PanelLeft className="inline" size={16} /> button in the top-left to open the sidebar
      2. Click the `Settings` button on the sidebar
      3. Click the `Chat` tab 
      4. Scroll to `Conversation Limits` and enter a value for `Max Turns`
        
    </TabItem>
    <TabItem value="cli" label="gosling CLI">

      1. Run the `configuration` command:
      ```sh
      gosling configure
      ```

      2. Select `gosling settings`:
      ```sh
      ┌   gosling-configure
      │
      ◆  What would you like to configure?
      │  ○ Configure Providers
      │  ○ Add Extension
      │  ○ Toggle Extensions
      │  ○ Remove Extension
      // highlight-start
      │  ● gosling settings (Set the gosling mode, Tool Output, Tool Permissions, Experiment and more)
      // highlight-end
      └ 
      ```

      3. Select `Max Turns`:
      ```sh
      ┌   gosling-configure
      │
      ◇  What would you like to configure?
      │  gosling settings
      │
      ◆  What setting would you like to configure?
      │  ○ gosling mode 
      │  ○ Router Tool Selection Strategy 
      │  ○ Tool Permission 
      │  ○ Tool Output 
      // highlight-start
      │  ● Max Turns (Set maximum number of turns without user input)
      // highlight-end
      │  ○ Toggle Experiment 
      └ 
      ```

      4. Enter the maximum number of turns:
      ```sh
      ┌   gosling-configure 
      │
      ◇  What would you like to configure?
      │  gosling settings 
      │
      ◇  What setting would you like to configure?
      │  Max Turns 
      │
        // highlight-start
      ◆  Set maximum number of agent turns without user input:
      │  10
        // highlight-end
      │
      └  Set maximum turns to 10 - gosling will ask for input after 10 consecutive actions
      ```

      :::tip
      In addition to the persistent `Max Turns` setting, you can provide a runtime override for a specific session or task via the `gosling session --max-turns` and `gosling run --max-turns` [CLI commands](/docs/guides/gosling-cli-commands).
      :::

    </TabItem>
    
</Tabs>

**Choosing the Right Value**

The appropriate max turns value depends on your use case and comfort level with automation:

- **5-10 turns**: Good for exploratory tasks, debugging, or when you want frequent check-ins. For example, "analyze this codebase and suggest improvements" where you want to review each step
- **25-50 turns**: Effective for well-defined tasks with moderate complexity, such as "refactor this module to use the new API" or "set up a basic CI/CD pipeline"
- **100+ turns**: More suitable for complex, multi-step automation where you trust gosling to work independently, like "migrate this entire project from React 16 to React 18" or "implement comprehensive test coverage for this service"

Remember that even simple-seeming tasks often require multiple turns. For example, asking gosling to "fix the failing tests" might involve analyzing test output (1 turn), identifying the root cause (1 turn), making code changes (1 turn), and verifying the fix (1 turn).

## Token Usage
After sending your first message, gosling Desktop and gosling CLI display token usage.

<Tabs groupId="interface">
    <TabItem value="ui" label="gosling Desktop" default>
    The meter at the bottom of a chat shows usage against the effective context
    limit. That limit can differ between a public API and a subscription route
    for the same model. A dash means usage is unknown. A narrow toolbar shows
    just the limit until usage is available, then shows the percentage used.

    - **est** marks an active-context estimate. Gosling uses this estimate for
      its auto-compaction check. After a provider switch, the estimate can
      include a handoff summary even if the new provider manages its own context.
    - **req** marks the last measured request when there is no active estimate.
      The tooltip can show both counts when available. Switching providers
      clears the previous provider's request count.

    In a saved chat, click the meter or focus it and press **Enter** to open
    a read-only breakdown. Choose **Refresh** to update it after another reply.
    Press **Escape** to return to the meter. Inspecting the counts leaves the
    session unchanged and makes no model requests.

    - **Local message estimate** shows how much of the estimate comes from your text,
      assistant replies, tool calls, tool results, model-only background text and
      message framing. Images and other non-text content can cost extra. The viewer
      counts model-visible messages from at most the latest 200 saved rows. A chat
      resumed with a shorter history also includes its summary or history notice.
      The viewer shows how many older rows it left out.
    - **Provider-reported tokens** cover the last measured request and cumulative input and
      output when available. A session can use more tokens across many requests than
      fit in one context window. The saved-message estimate cannot predict your bill.
    - **Latest context checks** are available while the agent retains the last budget check
      or context selection. The budget includes system instructions and tool definitions.
      A shadow selection shows what the context manager would have chosen. It leaves
      the provider input unchanged. These figures describe earlier processing, so
      adding them to the saved-message total would count some tokens twice.

    For gosling-managed contexts, the meter turns orange above 75% and red above 90%
    of the displayed limit. Hover over the meter or focus it to see compaction
    settings when supported. Press **Tab** to reach the controls. While editing
    a percentage, **Enter** saves and **Escape** cancels the edit. Press **Escape**
    again to dismiss the popover. With a provider-managed context, the meter stays neutral.
    Gosling can inspect the locally saved messages even when the provider keeps its
    own context private.
        
    </TabItem>
    <TabItem value="cli" label="gosling CLI">
    The CLI displays a context label above each command prompt, showing:
      - A visual indicator using dots (●○) and colors to represent your token usage:
        - **Green**: Below 50% usage
        - **Yellow**: Between 50-85% usage
        - **Red**: Above 85% usage
      - Usage percentage
      - Current token count and context limit

    </TabItem>
</Tabs>

## Model Context Limit Overrides

For OpenAI-compatible providers, Gosling reads the selected model’s context window
from the configured models endpoint, typically `/v1/models`. A gateway can serve
the same model with a different limit for each deployment. Gosling uses the active
provider’s limit for the context meter and automatic compaction. If the endpoint
omits it, Gosling checks [public model metadata](/docs/guides/environment-variables#public-model-metadata)
and bundled defaults before falling back to 128,000 tokens.

You can override the limit in Desktop or through configuration.

| Model | Description | Best For | Setting |
|-------|-------------|----------|---------|
| **Active session model** | Set the context limit for the session model, including host-enforced planning turns | LiteLLM proxies, custom models with non-standard names | `GOSLING_CONTEXT_LIMIT` |

:::info
This setting supplies a fallback or explicit model configuration. Providers that
report route-specific capabilities can supply a lower effective limit for request
budgeting and display. The provider still enforces the final request limit.
:::

This feature is particularly useful with:

- **LiteLLM Proxy Models**: When using LiteLLM with custom model names that don't match gosling's patterns
- **Enterprise Deployments**: Custom model deployments with non-standard naming  
- **Fine-tuned Models**: Custom models with different context limits than their base versions
- **Development/Testing**: Temporarily adjusting context limits for testing purposes

gosling resolves context limits with the following precedence (highest to lowest):

1. Explicit context limit in the session model configuration, including Desktop overrides
2. Global environment variable (`GOSLING_CONTEXT_LIMIT`)
3. Saved context limit for the provider's selected default model
4. Provider metadata or model-specific defaults
5. Global default (128,000 tokens)

The automatic value shown in Desktop can change after a provider refresh or
account switch. Explicit overrides persist with the session. For compatibility,
older sessions without a record of how the limit was chosen keep their saved limit.
When resuming from the CLI, `GOSLING_CONTEXT_LIMIT` can replace that value.

When editing a custom provider JSON file, set a model’s `context_limit` to `0`
for automatic discovery. A positive value in that file pins the deployment limit
unless you provide an explicit session or default override.

Host-enforced planning uses this same active-session limit. The CLI treats
`GOSLING_PLANNER_CONTEXT_LIMIT` only as a legacy compatibility assertion: if set, it must be at
least 4,096 and exactly equal the resolved active limit. It does not create a separate planning
context. See [Creating Plans](/docs/guides/context-engineering/creating-plans).

**Configuration**

<Tabs groupId="interface">
  <TabItem value="ui" label="gosling Desktop" default>

     Open **Switch models** and edit **Context window (tokens)**. Leave the field
     blank to use the automatic value. If the context window cannot be discovered,
     the dialog warns that the automatic fallback is 128,000 tokens. Invalid values
     show an error and prevent submission.

     Use the context limit supported by your provider's deployment. A value that is
     too high can cause context-length errors; a lower value causes earlier
     compaction. Changing this setting does not expand the model's capacity.
     ChatGPT Codex applies the route's advertised maximum with its token headroom
     when computing the effective budget for a manual setting.

     Within a chat, the limit is saved with that session and used for its context
     meter and compaction budget. From Settings, it is saved with the selected
     provider and default model for future chats. Selecting another model clears
     the previous model's override. Providers that manage their own context do not
     expose this control.

  </TabItem>
  <TabItem value="cli" label="gosling CLI">

    Set `GOSLING_CONTEXT_LIMIT` through an
    [environment variable](/docs/guides/environment-variables#model-context-limit-overrides)
    or the same key in `config.yaml`.

    ```bash
    export GOSLING_CONTEXT_LIMIT=1000
    gosling session
    ```

  </TabItem>
    
</Tabs>

**Scenarios**

1. LiteLLM proxy with custom model name

```bash
# LiteLLM proxy with custom model name
export GOSLING_PROVIDER="openai"
export GOSLING_MODEL="my-custom-gpt4-proxy"
export GOSLING_CONTEXT_LIMIT=200000  # Override the 32k default
```

## Credit Balance Monitoring

gosling monitors your API provider balance and warns you when credits are running low or exhausted. When this happens, you'll see an **Insufficient Credits** notification.

For providers that support it (such as [Tetrate Agent Router Service](https://router.tetrate.ai)), the notification includes an **Add credits** button that takes you directly to your provider's billing page.

**What to do:**
1. Click the **Add credits** button (if available) to top up your account
2. Or visit your provider's dashboard manually to add credits
3. Once credits are added, resend your message to continue the conversation

:::tip
gosling detects low balance conditions automatically, so you won't lose your conversation context—just add credits and pick up where you left off.
:::

**Supported providers:** Tetrate Agent Router Service, OpenRouter, and other providers that report balance information via HTTP 402 responses.

## Cost Tracking
Display real-time estimated costs of your session.

<Tabs groupId="interface">
    <TabItem value="ui" label="gosling Desktop" default>
To manage live cost tracking:
  1. Click the <PanelLeft className="inline" size={16} /> button in the top-left to open the sidebar
  2. Click the `Settings` button on the sidebar
  3. Click the `App` tab 
  4. Toggle `Cost Tracking` on/off

The session cost is shown at the bottom of the gosling window and updates dynamically as tokens are consumed. Hover over the cost to see a detailed breakdown of token usage. If multiple models are used in the session, this includes a cost breakdown by model. Ollama and local deployments always show a cost of $0.00.

Pricing data is regularly fetched from the OpenRouter API and cached locally. The `Advanced settings` tab shows when the data was last updated and allows you to refresh. 

These costs are estimates only, and not connected to your actual provider bill. The cost shown is an approximation based on token counts and public pricing data.
</TabItem>
    <TabItem value="cli" label="gosling CLI">
    Show estimated cost in the gosling CLI by setting the `GOSLING_CLI_SHOW_COST` [environment variable](/docs/guides/environment-variables.md#session-management) or including it in the [configuration file](/docs/guides/config-files.md). Before each prompt the CLI prints the session's accumulated cost (the value session exports report) and, labelled "last request", the cost and tokens of the most recent model request, for example `Cost: $0.2564 USD this session · last request $0.2200 USD (102000 tokens: in 100000 (40000 cache read), out 2000)`.

  ```
  # Set environment variable
  export GOSLING_CLI_SHOW_COST=true

  # config.yaml
  GOSLING_CLI_SHOW_COST: true
  ```
  </TabItem>
</Tabs>
