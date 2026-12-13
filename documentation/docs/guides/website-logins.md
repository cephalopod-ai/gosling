---
title: Website logins
sidebar_position: 32
description: Save website credentials for approved browser tool calls without exposing passwords to the model or transcript
---

# Website logins

Website logins let gosling sign in through a browser-capable tool without sending the saved password
to the model. After you share a login, the agent can see its name, site origin and a placeholder such as
`{{login:Work GitHub}}`; gosling replaces that placeholder only when it dispatches an approved tool
call.

:::info Desktop only
Website-login management is currently available under **Settings → Connections** in gosling
Desktop.
:::

## Save a login

1. Open **Settings → Connections → Website Logins**.
2. Select **Add login**.
3. Enter a unique name, the HTTPS login URL, the username or email, and the password. Remove
   embedded credentials, query parameters and fragments. HTTP is limited to localhost, 127.0.0.1
   and IPv6 loopback. Edit older incompatible entries before sharing them.
4. Select **Save**.

The name is how the agent refers to the login. It may contain letters, numbers, spaces, `_`, `-`,
`.` or `@`. When editing an existing login, leave the password blank to keep its current value.
You can edit the path on the same site. For a different host, scheme or port, add a new login
and choose which chats can use it. Deleting a login removes its metadata and saved password.

## Use a login

Open the key beside the prompt and choose **Manage chat authentication**. Under **Website logins**,
check the login you want to share. Uncheck it to stop further use. Local copies and handoffs inherit
the chat’s saved authentication. A new workspace chat starts with no shared logins.

Ask gosling to sign in and name the account. If the site needs a username, provide it separately.
The built-in `website_logins` tool lists only eligible shared aliases, site origins, password
availability and placeholders. When the agent passes a placeholder to another tool, gosling takes four steps.

1. Checks that the tool call's declared `url` origin matches the saved login.
2. Asks for approval, including in Auto mode.
3. Substitutes the password immediately before dispatch.
4. Replaces the password with its placeholder in the tool result and progress notifications.

:::warning Match the saved website
A password placeholder is restricted to the saved website's origin. Save the actual sign-in URL,
and review the declared destination shown in the approval prompt before allowing the call.
The call must supply a full destination in its `url` argument. Calls without a destination,
calls naming multiple origins, and code or file-writing calls are refused. Browser tools that
fill the current page without a URL cannot use saved passwords through this interface.
:::

## Security boundary

- Passwords use gosling's secret store; login names, URLs, and usernames use ordinary
  configuration.
- The model and conversation transcript receive the placeholder, not the stored password.
- Substitution applies to a single approved tool call. gosling redacts that password from the
  call's returned content, including structured values and progress notifications.
- Desktop excludes security prompts from **Auto approve tool requests**, including pending
  prompts when you turn the setting on. The terminal client declines security prompts in
  `--text` mode, even with `--yes`. Run matching client and backend versions. Other ACP
  clients must honor the interaction requirement themselves. The origin check covers the tool's
  declared destination. Only grant access to trusted browser tools that honor it and handle
  redirects safely.
- Redaction protects gosling's tool-output path; it cannot control what the destination website or
  an external browser tool records after receiving the credential.

If a password is missing, edit the login and enter a replacement. gosling will not dispatch a
placeholder for a login that has no saved password.
