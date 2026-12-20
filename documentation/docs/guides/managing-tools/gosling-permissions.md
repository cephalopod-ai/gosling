---
sidebar_position: 20
title: gosling Permission Modes
sidebar_label: gosling Permissions
---

import Tabs from '@theme/Tabs';
import TabItem from '@theme/TabItem';
import { PanelLeft, Tornado } from 'lucide-react';

gosling’s permission mode controls the default treatment of tool calls. It is
one layer in the authorization pipeline: saved tool policy, security checks,
network-egress checks, policy hooks, workspace restrictions, and any active
host-enforced planning boundary can still deny a request or require review.

<details>
  <summary>Permission Modes Video Walkthrough</summary>
  <iframe
  class="aspect-ratio"
  src="https://www.youtube.com/embed/bMVFFnPS_Uk"
  title="gosling Permission Modes Explained"
  frameBorder="0"
  allow="accelerometer; autoplay; clipboard-write; encrypted-media; gyroscope; picture-in-picture"
  allowFullScreen
  ></iframe>
</details>

## Orchestrator scope

The optional Orchestrator extension is a single-operator session management capability. Its
`list_sessions`, `view_session`, `send_message`, and `interrupt_agent` tools can act on sessions
throughout the operator's local store; they do not enforce ownership by the current parent agent.
Ordinary permission inspection still applies to each call. Enabling this extension in an autonomous
chat grants the model broad session-management power, including sending work to an existing agent
with that agent's own mode and authorized folders. This surface is not a multi-user isolation boundary.

Subagents and Chat Only sessions cannot manage sessions. In Manual Approval and Smart Approval,
sending a message or interrupting another agent requires confirmation for that call. The target
must still have access to its saved provider and credentials. Managed messages use the configured
subagent turn limit and synchronous delegation timeout. A missing or zero timeout gives a
managed message 30 minutes.

`start_agent` requires an Autonomous parent, refuses nested starts from subagents, and confines the
new working directory to the parent's directory. It inherits folder policy, admitted-skill limits,
extensions and scoped sign-ins. A different child directory that invalidates a scoped extension's
destination is refused. Providers that execute their own tools use a Chat-mode child. A separate
provider instance is restored from the child snapshot.

## Permission Modes

| Mode | Description | Best For |
|------|-------------|----------|
| **Completely Autonomous** | The ordinary permission layer does not prompt for unknown or `Ask Before` tools. Saved `Never Allow` rules and stricter security, egress, hook, workspace, and planning decisions still apply. | Users who accept tool execution without routine confirmation |
| **Manual Approval** | gosling asks for confirmation before each ordinary tool call. A confirmation cannot override a denial from a stricter policy layer. | Users who want to review every ordinary tool call |
| **Smart Approval** | Without an explicit user grant, auto-approval requires both a read-only classification and a verified non-mutating in-process tool identity. Unknown and external tools require approval; familiar names and MCP read-only annotations do not establish that identity. | Users who want verified host reads automated while retaining review gates |
| **Chat Only** | gosling does not publish gosling-hosted tools to the model. | Users who want a conversational session without gosling-hosted automation |

:::warning
`Autonomous Mode` is the default for new gosling sessions. It is not a promise
that every request will execute: the stricter checks described above remain in
force.

If `GOSLING_MODE` is set to a value gosling does not recognize (for example a
typo such as `aprove`), new sessions start in Manual Approval instead, and the
CLI prints a warning naming the invalid value, until the setting is corrected.
:::

:::caution
Some CLI-backed providers manage and execute their own tools outside gosling.
gosling cannot apply its normal tool-inspection pipeline to those provider-owned
actions. Chat Only therefore suppresses gosling-hosted tools but cannot by
itself make an externally managed provider read-only. Use that provider's own
permission controls, or choose a provider whose tools are executed by gosling.
:::

## Configuring gosling mode

Here's how to configure:

<Tabs groupId="interface">
  <TabItem value="ui" label="gosling Desktop" default>

    You can change modes before or during a session and it will take effect immediately.

     <Tabs groupId="method">
      <TabItem value="session" label="In Session" default>

      Click the <Tornado className="inline" size={16} /> mode button from the bottom menu. 
      </TabItem>
      <TabItem value="settings" label="From Settings">
        1. Click the <PanelLeft className="inline" size={16} /> button on the top-left to open the sidebar.
        2. Click the `Settings` button on the sidebar.
        3. Click `Chat`.
        4. Under `Mode`, choose the mode you'd like.
      </TabItem>
    </Tabs>   
  </TabItem>
  <TabItem value="cli" label="gosling CLI">

    <Tabs groupId="method">
      <TabItem value="session" label="In Session" default>
        To change modes mid-session, use the `/mode` command.

        * Autonomous: `/mode auto`
        * Smart Approve: `/mode smart_approve`
        * Approve: `/mode approve`
        * Chat: `/mode chat`     
      </TabItem>
      <TabItem value="settings" label="From Settings">
        1. Run the following command:

        ```sh
        gosling configure
        ```

        2. Select `gosling settings` from the menu and press Enter.

        ```sh
        ┌ gosling-configure
        │
        ◆ What would you like to configure?
        | ○ Configure Providers
        | ○ Add Extension
        | ○ Toggle Extensions
        | ○ Remove Extension
        // highlight-start
        | ● gosling settings (Set the gosling mode, Tool Output, Tool Permissions, Experiment and more)
        // highlight-end
        └
        ```

        3. Choose `gosling mode` from the menu and press Enter.

        ```sh
        ┌   gosling-configure
        │
        ◇  What would you like to configure?
        │  gosling settings 
        │
        ◆  What setting would you like to configure?
        // highlight-start
        │  ● gosling mode (Configure gosling mode)
        // highlight-end
        │  ○ Router Tool Selection Strategy 
        │  ○ Tool Permission 
        │  ○ Tool Output 
        │  ○ Max Turns 
        │  ○ Toggle Experiment 
        └
        ```

        4.  Choose the gosling mode you would like to configure.

        ```sh
        ┌   gosling-configure
        │
        ◇  What would you like to configure?
        │  gosling settings
        │
        ◇  What setting would you like to configure?
        │  gosling mode
        │
        ◆  Which gosling mode would you like to configure?
        // highlight-start
        │  ● Auto Mode (Full file modification, extension usage, edit, create and delete files freely)
        // highlight-end
        |  ○ Approve Mode
        |  ○ Smart Approve Mode    
        |  ○ Chat Mode
        |
        └  Set to Auto Mode - full file modification enabled
        ```     
      </TabItem>
    </Tabs>
  </TabItem>
</Tabs>

:::info
In Manual Approval and Smart Approval modes, a tool request that needs your
decision appears with Allow and Deny controls. Manual Approval asks for every
ordinary tool call. Smart Approval uses a model-assisted read-only judgment,
but that judgment cannot grant tools that gosling recognizes as having side
effects. Tool annotations may force more review; they cannot grant execution.
:::

Desktop's **Settings → App → Auto approve tool requests** setting automatically selects
**Allow once** on incoming ACP tool requests that offer it. Gosling still applies host-side
denials and session restrictions. This setting applies to Desktop chats and leaves operating
system dialogs, provider-native prompts, and plan decisions with their respective controls.

## Host-enforced planning

Host-enforced planning is separate from the four permission modes. While a
session has an open plan, gosling publishes a fixed set of bounded read and plan
lifecycle capabilities and checks the same capability again immediately before
dispatch. Ordinary permission grants, tool names, annotations, extensions, and
provider output cannot widen this set. Shell, network, file mutation,
delegation, frontend tools, and direct app tool calls are unavailable during the
planning turn.

Providers that execute tools outside gosling cannot enter host-enforced
planning. Approval applies only to the exact persisted plan generation,
revision, content hash, conversation source, and workspace scope that you
reviewed. Approving a plan records the decision; implementation requires a
separate explicit action.

## CLI Provider Permission Integration

When using [CLI providers](/docs/guides/cli-providers) like Claude Code, gosling integrates with the provider's native permission system. In approve mode, permission requests from Claude Code are routed through gosling's confirmation interface, giving you a unified experience.

For example, with Claude Code in approve mode:
- Claude Code detects sensitive operations (file writes, shell commands, tool calls)
- The permission prompt appears in gosling's interface (CLI or Desktop)
- Your allow/deny decision is sent back to Claude Code
- Claude Code proceeds or adapts based on your response

This integration uses the same mechanism as the official Claude Agent SDKs, ensuring compatibility and consistent behavior.

Claude Code's clarifying questions travel over the same channel but are not approvals: gosling shows them as a question form in every mode, including auto and chat, and sends your choices back as the answers. An unanswered form (declined, dismissed, or left for five minutes) tells Claude Code that no answer arrived, so it does not proceed as if you had been asked and stayed silent.

See [CLI Providers - Claude Code Configuration](/docs/guides/cli-providers#claude-code-configuration) for setup details.
