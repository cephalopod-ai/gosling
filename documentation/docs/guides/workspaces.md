---
title: Workspaces
sidebar_position: 31
sidebar_label: Workspaces
description: Create repeatable folders, output destinations, and provider credential profiles for gosling Desktop sessions
---

# Workspaces

:::info Desktop only
Workspace management is currently available in gosling Desktop. The CLI continues to use its
current working directory and global provider configuration.
:::

A workspace is a repeatable environment for new chats. It can define:

- one primary working folder;
- additional source or reference folders with read-only or read/write guidance;
- named product output folders for documents, spreadsheets, presentations, images, video, code,
  data, exports, or other deliverables;
- a credential-profile binding;
- optional default provider and model identifiers.

gosling creates a usable `Default` workspace automatically. Existing sessions remain valid and do
not need to be migrated manually.

The `Default` workspace is created the first time a gosling backend starts with a data directory
that has no workspaces yet, and its working folder is the directory that backend started in: usually
your home folder for gosling Desktop, or the current directory of `gosling acp` or `gosling serve`
(an absolute `GOSLING_WORKING_DIR` takes precedence). Start a server from the folder you want as
the default, or edit the workspace afterwards. `gosling shell-validate` never creates it.

Malformed workspace settings produce a load error that names the preserved settings file. Gosling
does not silently reset them to defaults. Restore a valid backup, or deliberately move the malformed
file aside to initialize fresh settings. A valid pending temporary snapshot can still be recovered;
the malformed original is retained as a private `workspaces.corrupt-*.json` backup.

## Start or filter workspace chats

Open the sidebar and expand **Workspaces**.

- Click a workspace row, or choose **Show its chats** from its menu, to filter the existing chat list.
- Choose the `+` action next to a workspace, or **New chat in this workspace** from its menu, to open New Chat with that workspace preselected.
- The global **New Chat** action preselects the active workspace, falling back to the default workspace. You can override it before starting the chat.
- Choose **All workspaces** to see sessions across every workspace.

Filtering workspaces does not move or restart the chat currently on screen and does not change
future-chat defaults. The chat header continues to show the session's pinned workspace.

A green dot beside a workspace means at least one of its chats has a new reply, matching the
green dot on the chat itself. It remains visible when you filter to another workspace or collapse
the Chats list. Selecting a workspace only filters the list; open each ready chat from the sidebar
to clear its indicator. The workspace dot clears after the last ready chat is opened, archived, or deleted.

The chat composer also exposes a credential-profile control. In New Chat, use it to choose from
available profiles or open **Manage credential profiles**. In an existing chat, it identifies the
pinned profile and keeps a deleted or unavailable profile visible as a relink problem; it does not
silently switch the session to another account.

Choose **Manage chat authentication** from that control to connect a compatible provider profile,
disconnect the provider, or manage MCP credentials for that chat. To set defaults for future chats,
choose **Authentication** from a workspace's actions menu. Workspace changes leave existing chats
with their saved authentication. Wait for an active run to finish before changing chat auth.

**Disconnect provider** pauses provider access for the selected target. It keeps the saved profile
available and does not fall back to app credentials. Choose a profile and **Connect profile** to
restore access. **Use app default** explicitly clears the pin and restores default credentials
for that provider. To move a connected chat to another provider, choose the destination model,
select a compatible account or the app default, and review the checkpoint. The backend commits
the selection with the model change after preparing the candidate provider.

MCP entries show where fields come from and whether a tool is running in the chat. A running
tool may still need authorization. Save or clear draft values before reconnecting. **Use extension
defaults** removes the scoped selection. MCP entries offer password fields for declared credentials, **Sign in** when OAuth
is available, and **Reconnect**/**Disconnect**. Disconnect stops that target's extension and retains
its account for reconnection. Replacing credentials creates a separate saved account reference,
so other chats keep their account. Imported workspace metadata requires reconnecting scoped MCP
accounts locally.

Providers that manage their own MCP connections outside gosling cannot change MCP authentication
in an active chat through these controls. Use a provider with gosling-managed tools for scoped MCP
sign-ins; workspace disconnection defaults still apply when starting a new chat with an external
tool provider. Authentication in provisioned shells continues to follow the shell's policy.

## Create a workspace

1. Select **Add workspace** next to the Workspaces heading.
2. Enter a name and, optionally, a description, icon label, provider, and model. Only providers
   you have set up are offered. A new workspace starts on **Use app default**, or on ChatGPT Codex
   `gpt-5.6-terra` with medium effort when ChatGPT Codex is already signed in.
3. Choose the primary working folder.
4. Add source or reference folders as needed and choose **Read only** or **Read/write** for each.
5. Add one or more product output destinations. Assign product types and select exactly one default
   output.
6. Optionally choose which extensions new chats start with (see below).
7. Optionally add a credential binding.
8. Select **Validate**, resolve any required errors, and save.

The primary folder must exist and be a directory before a new chat can start. A missing optional
reference or output folder produces a warning instead of disabling the entire app. If an output is
marked **Allow explicit creation if missing**, edit the saved workspace and choose **Create now**;
gosling asks for confirmation before creating it. Inside a Git repository, creation also adds the
folder to its adjacent `.gitignore` when needed; the confirmation discloses this change. Existing
ignore-file contents are preserved with an append-only write. Rust and Desktop serialize additions
using the same adjacent `.gitignore.lock` directory protocol. Research Library ignore rules require
a separate native confirmation.

If Desktop no longer recognizes a custom Research Library folder, select it again in the native
folder chooser. A saved path alone cannot grant access to a folder that moved or changed.

A folder whose path goes through a symbolic link that points outside the folder holding the link
(for example an output `project/out` linked to `/elsewhere`) produces a warning such as "folder
…/project/out resolves to /elsewhere outside …/project". The workspace stays usable, but sessions
are granted the resolved location, not the path you typed.

Removing a folder from a workspace removes only the reference. It never deletes, moves, or rewrites
the physical folder.

## Choose extensions for a workspace

A workspace can pin which MCP servers and plugins its new chats start with, so a workspace that
needs two servers does not load every one you have installed.

In the workspace editor, open **Extensions**. Leave **Use everything enabled** ticked to inherit
whatever is enabled globally; this is the default and leaves existing workspaces unchanged. Untick
it to choose from your installed MCP servers and plugins.

The list is a starting point, not a restriction. A new chat in the workspace begins with exactly
those extensions, and you can still enable another one for that single chat afterwards, the same
way **Default provider** and **Default model** seed a chat without constraining it.

Tools built into gosling — the developer tools, skills, todo, planning, session history, and the
rest of the platform set — are never filtered and are not listed. A workspace that names only MCP
servers still gets a chat that can read files, run commands, and load skills. Unticking everything
therefore yields a chat with the built-in tools and no MCP servers, not an inert one.

An extension that is disabled globally is shown as such. Pinning it records the choice, but the
chat only loads it once it is enabled in **Settings → Extensions**.

## Manage secure credential profiles

Open **Settings → Connections → Manage profiles** or use **Manage credential profiles** in the workspace editor.
**Check saved fields** reads local configuration without contacting the provider. A configured
Google API key profile using the default Google endpoint can then offer **Verify access**.
Review the destination and quota notice first. This separate request checks whether the profile
can list models. A successful result shows the time and destination. Model generation or tool
permissions may still be unavailable. Editing the profile invalidates the result. Other providers,
custom endpoints and app aliases currently support the local check only.

1. Choose **New profile**.
2. Select a provider and enter a profile name.
3. Enter the provider's required values. Secret fields use password inputs.
4. Save the profile, then add or update the workspace's credential binding.

After save, gosling displays only metadata and status. It never sends the stored value back to the
Desktop renderer. Editing a profile shows `Configured — enter a replacement` instead of the old
value. Canceling, succeeding, or failing clears secret form values.

Credential values use the backend's configured storage: the OS keyring by default, or an
owner-protected plaintext `secrets.yaml` when keyring storage is disabled or unavailable. File
permissions restrict access to that fallback; they do not encrypt it. With an external backend,
storage belongs to that backend rather than the Desktop machine. See
[Configuration Files](/docs/guides/config-files) for locations and configuration. Workspace metadata
stores only a profile UUID and configured-field metadata, using internal identifiers shaped like
`workspace-credential::<profile UUID>::<field>`.

Each provider you have set up on the Providers screen also appears as a read-only
`Current <provider> configuration` profile that references the saved values instead of copying
them. Only providers with values you actually saved (and that the provider list reports as
configured) appear; if such a provider is no longer set up, its profile is listed as missing.

Editing an existing profile updates its shared values. Use **New profile** to keep existing accounts
separate. Review workspace and saved-chat usage before replacing secrets or deleting a profile.
Deleting a referenced profile requires confirmation and leaves affected workspaces in a visible
relink-required state. gosling does not silently substitute another credential. Global-migration
aliases and distribution-managed profiles are read-only in the workspace profile manager; create a
new local profile and relink the workspace when you need different values.

## Session behavior

When a new chat starts, the backend:

1. validates the selected workspace and primary folder;
2. resolves the selected credential profile through secure storage;
3. pins the workspace/profile references, effective working folder, workspace name, and non-secret
   folder/output snapshot to the new session;
4. gives the agent the workspace's non-secret folder and output context.

Resuming a session uses that pinned snapshot and profile reference, not whichever workspace is
active now. A chat therefore keeps the folders it started with: if its working folder is moved or
deleted, reopening it fails with an error that names the folder, and it opens again once the folder
is back at that path. Relinking the workspace to the new location changes the folders of new chats
only. Deleting a workspace preserves its sessions and files; historical sessions continue to
show the saved workspace name. A missing profile produces a relink error instead of falling back to
another account.

Legacy sessions without a workspace ID remain resumable and appear with the default/unassigned
session behavior. Session search still works across workspaces when **All workspaces** is selected.

In an active chat, open **Working Directories** and choose **Add directory…** to add a folder.
The folder is saved with that chat and remembered as a working folder for future chats in the same
workspace. It survives reopening the chat or restarting the app, and the agent receives the saved
folder list even when a folder has no instruction files. Existing read-only folders keep their
access level; existing chats keep their own saved folder lists. To remove a remembered folder from
future chats, edit the workspace. The physical folder is not deleted.

Folders added through a tool-approval prompt or as a New Chat override remain specific to that chat.
A chat without a workspace, or whose workspace was deleted, also keeps additions in that chat only.

A workspace that pins extensions seeds the new chat with exactly those MCP servers and plugins;
built-in tools are unaffected. A workspace that pins none inherits the globally enabled set.

Folders listed in **Settings → Chat → Trusted folders** are in scope for every session, so routine
work in them raises no approval prompt. A workspace folder marked **Read only** still blocks
writes: the folder policy is judged before the trusted list. See
[`GOSLING_TRUSTED_DIRS`](/docs/guides/environment-variables) for the equivalent configuration key.

Temporary scratch files can be used without a workspace-scope approval when **Restrict tools to
working directories** is off. This includes the system temp folder, Unix `/tmp` and `/var/tmp`,
and their macOS aliases. Writes elsewhere still follow the workspace folder rules. Turning the
restriction on also restricts scratch access; read-only workspace folders remain protected.

## Product outputs and exports

The agent receives named output paths and product types as structured, non-secret session context.
Use specific destinations for their matching product types and the default destination otherwise.

The **Outputs** pane also shows a durable inventory for the visible session. Entries from
successful write/edit tools, local tool resources, explicit output metadata, and completed assistant
file references appear automatically as `Outputs N`; clicking a message chip is not required. The list
uses the extensions selected in **Settings → App → Output files**. The defaults are `.pdf`, `.md`,
`.txt`, `.doc`, `.docx`, `.jpg`, `.png`, `.yaml`, `.json`, `.markdown`, `.csv`, `.tsv`,
`.rtf`, `.odt`, `.xlsx`, `.pptx`, `.html`, `.htm`, `.jpeg`, `.svg`, and `.webp`.
The pane reports how many outputs the extension filter hides. Existing customized lists stay unchanged.
Add extensions such as `.rs`, `.ts`,
`.py`, `.sh`, or `.toml` to include code/configuration files. Files without an in-app preview can
still appear for reveal or external opening. Documents that a desktop application renders better
than gosling can — `.pdf`, `.doc`/`.docx`, `.xls`/`.xlsx`, `.ppt`/`.pptx`, `.odt`/`.ods`/`.odp`,
and `.rtf` — open in the system viewer when selected, from the Outputs and Library lists, message
links, and tool results alike. gosling reports a file it cannot hand to any application rather
than failing silently. Switching chats immediately switches the list. Missing
files that match the display filters remain named after restart or resume so they cannot be confused
with another file that shares a basename. When switching preview tabs, the pane waits for the
selected file's content rather than displaying an image from the previously selected tab. PNG and
SVG previews, including SVG text outside ASCII, follow the same selection boundary.

Inventory and preview are intentionally separate. Discovering an output does not open the pane, read
the file, create an output directory, or grant access. Selecting an item opens a session-scoped preview
tab through the same Electron authorization boundary used by **Reveal**, **Open externally**, and
**Save a copy**. Supported session-generated deliverables such as JSON, Markdown, PDF, and plain text
can be previewed directly through an exact-file capability. A file outside the session's approved
roots or validated workspace outputs remains blocked unless you
explicitly select it with the file picker; code, configuration (including `.env`), and MCP/tool
metadata never receive that automatic capability. Access is checked against the file a path
really resolves to: a symbolic link inside the workspace whose target lies outside the approved
roots and outputs is listed but not granted, so its preview and **Copy contents** report it as
outside the approved roots.

The session's specific working directories — the primary folder and additional folders, including
one chosen from the recent list — are readable in the pane without a separate approval. Ordinary
startup does not grant access to your entire home folder, a parent containing it, or a filesystem
root. To open a file outside the approved scope, select it through the native picker.

Specific folders you approve through a picker stay approved for later windows and launches. An
explicit native selection of home, its parent, or a filesystem root grants access only to the
selecting window; it is never retained. Broad grants recorded by earlier versions are removed on
startup. Session-folder grants are re-established when the session loads rather than written to
the durable picker-grant list. An optional Git branch probe outside the approved scope leaves the
branch unavailable without changing access or interrupting the chat.

### Filter repository files

In the Outputs pane, enable **Hide repository files** to hide:

- files inside Git, Mercurial, or Subversion repository directories, including Git worktrees.

The switch is off by default and remembers its setting. It applies after the extension filter and
updates the visible list/count, with a separate count of hidden entries. A report saved inside a
repository is hidden too; turn the switch off to see it again. Ordinary documents and data outside
repositories remain visible regardless of their extension.

Repository membership is checked only for files gosling is authorized to inspect. If it cannot be
checked, the pane shows a status and keeps those entries visible. Filtering preserves files, stored inventory, and open preview tabs.
It changes presentation only; it does not change file access or the agent's working folders.

### File timestamps

Rows in both **Outputs** and **Library** show **Created** and **Modified** dates and times
from the filesystem. They use your locale and local timezone, including seconds; hovering a
timestamp also shows its timezone. These are the file's timestamps, not the time it was mentioned
in a chat or added to the inventory. Copies in Outputs and Library can therefore have different times.

Timestamps refresh when the list opens, its file versions change, or the app regains focus.
If creation time is unavailable, **Created: Unavailable** is shown. Missing or inaccessible files
remain listed with **File timestamps unavailable**. Reading timestamps does not open the file or
grant additional access.

### Output agents and revision history

Supported document rows in **Outputs** show the latest saved version, agent, and selected model.
Choose **History** to see contributors, providers, selected and actual models when known, recording
times, and the originating chats. Multiple agents append revisions to the same output path. Old
products start with unknown attribution; reading or referencing a file does not claim authorship.

Select a revision to preview it, compare text with its previous revision, or **Export revision** to
save its original bytes. **Restore revision** asks for confirmation, preserves current contents, and
adds a new revision. If the file changed since you opened history, refresh before restoring. A
missing file can be exported from history but is not recreated by restore. After Trash, expand
**Saved history for removed outputs** to export revisions. Restore the live file from OS Trash
before using **Restore revision**. Saved history belongs to the path and can be available to later
authorized chats that register that same path. Deleting a chat preserves this path-wide history,
including the original file bytes. Chat deletion is not a purge of output revisions; see
`docs/adr/0018-output-contribution-history.md` in the source repository for the retention contract.

Saved revisions can also be exported when the current file is unreadable or exceeds the
8 MiB snapshot limit. Restore stays disabled until gosling can safely read the current file.

Markdown reports in configured output folders or the working directory's `Outputs` folder also
contain a contribution-history footer. Other formats retain their contents. History begins with new
successful changes made through gosling's hosted tools; externally executed agents and edits made
outside those observations are not continuously tracked. Observed attribution names the running
agent without claiming exclusive authorship. The limit is 8 MiB per revision and 1,000 revisions per
path; a capture failure appears in the tool result. Saved revisions remain in the local session
database after a chat is deleted or its output is trashed. This is local history, without Git commits
or cross-device synchronization.

### Save, export, and download

The preview toolbar has separate **Copy contents** and **Copy path** buttons. **Copy contents**
copies the complete UTF-8 text of the selected output or Library document, preserving Markdown,
code, or data formatting even when its preview is truncated. It also supports text sent directly
to the pane. Images, PDFs, and unsupported binary documents cannot be copied as text. Files over
20 MiB show an error instead of copying a partial document; use **Save a copy** for those files.

gosling's artifact router applies the same rule to every Desktop-owned save, export, and native
download. It recognizes documents, spreadsheets, presentations, images, video, code, data,
exports, and other files. Workspace and session exports use an `export` destination; **Save a
copy** in the Outputs pane uses the artifact's type; browser-style downloads are placed directly in
the matching folder with a collision-safe name. A save dialog still lets you deliberately choose a
different location.

Artifacts opened from a chat retain that session's pinned workspace, even after the active
workspace changes. An unavailable or deleted pinned workspace never silently redirects the save to
another workspace. Missing outputs show a relink error, or—when **Allow explicit creation if
missing** is enabled—ask before creating the directory. If a native download cannot be routed,
gosling shows a warning instead of silently claiming it used the workspace. Rapid workspace
switches are ordered so a slower validation of an older selection cannot restore its download
destination. A download's destination belongs to the chat it was set up for: one that starts while
you are switching to another chat, before that chat's destination is ready, is treated as unrouted
instead of landing in the previous chat's workspace.

The router never moves an already-generated file. **Save a copy** copies the complete source file,
not a truncated preview. Direct absolute-path writes performed inside an independent third-party
extension or agent tool remain controlled by that tool and the user's permissions; app updates,
automatic transcript archives, and configuration files keep their dedicated storage locations.

## Workspace actions

Open the actions menu next to a workspace to:

- open/switch or filter its chats;
- edit or duplicate it;
- set provider and MCP authentication for future chats;
- reveal its primary folder;
- export non-secret metadata;
- delete it.

The `Default` workspace cannot be deleted. Deleting another workspace preserves all sessions and
files. Exports never include credential values, keyring identifiers, or stored provider tokens.

## Persistence and recovery

The backend is the source of truth. Workspace metadata and the active workspace are stored in the
gosling data directory at `workspaces/workspaces.json` with schema version 1. Writes use an
owner-only directory/file, a lock, fsync, and atomic rename. Benign unknown future fields are
preserved; secret-shaped unknown fields are rejected.

If the current store is malformed, gosling preserves it as an owner-only
`workspaces.corrupt-<id>.json` recovery file and creates a usable `Default` workspace. It never reads
or modifies an upstream Goose workspace, config directory, or keyring namespace.

Workspace definitions and credentials do not live in browser local storage. Desktop does save UI
state there, including the workspace chat filter, preview tabs, and composer history. Backend-owned
state is separated by the local store or external backend URL, so matching session IDs on different
backends do not share it. Changing external-backend settings applies to new windows; restart to
update existing windows. Old state whose backend ownership is unknown is preserved without being
automatically restored into the new backend. Crash recovery also checks backend ownership before
resuming a session.

## Troubleshooting

| Symptom                                    | What to do                                                                                       |
| ------------------------------------------ | ------------------------------------------------------------------------------------------------ |
| Primary folder warning                     | Edit the workspace and choose a current directory. A new chat cannot start until it is relinked. |
| Optional folder warning                    | Relink or remove the reference; other workspace features remain usable.                          |
| Credential missing or needs authentication | Create/update a local secure profile and relink the default binding.                             |
| Deleted profile on resume                  | Relink the workspace/session dependency; gosling does not choose another profile automatically.  |
| Output folder missing                      | Enable explicit creation, save, then choose **Create now**, or select an existing folder.        |
| Chats seem hidden                          | Select **All workspaces** in the Workspaces section.                                             |

## Current limits

- Workspace definitions are local only; cloud/team synchronization is not included.
- Workspace extension defaults seed new chats; they do not change already-running sessions or
  override a globally disabled extension. Explicitly reconnecting an extension through workspace
  authentication selects it for future chats, including an installed extension disabled globally.
- An independent third-party tool that writes directly to an explicit absolute path does not pass
  through the Desktop save/download router; gosling-owned export, Outputs, and download surfaces do.
- Credential network testing is reported as unsupported unless a provider exposes a safe validation
  hook; configured status currently proves required secure values are present, not that a remote
  provider accepted them.
- The workspace manager does not clone repositories, create Git worktrees, or move existing files.
