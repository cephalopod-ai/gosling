---
sidebar_position: 90
title: Running a Separate Local gosling Server
sidebar_label: Local External Server
---

# Running a Separate Local gosling Server

gosling Desktop normally launches and owns a `gosling serve` child process. Advanced local setups
can run that ACP backend separately and point Desktop at its HTTP(S) base URL. The old standalone
`goslingd` binary and duplicate `gosling-server` REST API were removed in v1.2.5; they are not part
of this setup.

This server is a single-operator control plane. Keep it on a loopback address unless you have
designed a separate network and authentication boundary around it. Never expose
`--dangerously-unauthenticated` beyond loopback; gosling rejects that combination.

## Start the ACP server

Choose a long random secret and use the same value for the server and Desktop:

```bash
export GOSLING_SERVER__SECRET_KEY='YOUR_LONG_RANDOM_SECRET'
gosling serve --host 127.0.0.1 --port 3284 --platform desktop
```

The supported command and security controls are:

| Option | Purpose |
|---|---|
| `--host` | Address to bind; defaults to `127.0.0.1`. |
| `--port` | TCP port; defaults to `3284`. |
| `--platform desktop` | Identifies requests as coming from gosling Desktop. |
| `--tls` | Serves ACP over TLS. Without certificate paths, gosling creates or reuses a local self-signed certificate. |
| `--tls-cert-path` and `--tls-key-path` | Use a specific PEM certificate and private key. Both are required together. The server refuses to start with an expired certificate and warns when the certificate is not valid yet. |
| `GOSLING_SERVER__SECRET_KEY` | Requires the matching token on ACP connections and authenticated MCP app access. |
| `--allowed-origin` | Replaces the default loopback CORS origins with one or more exact origins (`scheme://host[:port]`, or `null`/`file://`). Wildcards and values with a path, query or trailing slash are rejected at startup. Refused origins are logged as warnings. |

`gosling serve` refuses to start without `GOSLING_SERVER__SECRET_KEY` unless
`--dangerously-unauthenticated` is present. The unauthenticated mode is for deliberate loopback
development only and cannot bind to a non-loopback address.

On `SIGTERM` or `Ctrl+C` the server first stops every prompt that is still running: each client gets
its `session/prompt` answer with `stopReason: cancelled`, and the turn is recorded as interrupted
(`Run interrupted before completion.`), the same as a turn cut short by a crash. The server then stops
accepting connections and waits up to 5 seconds for open ones to close before it exits. A server that
was killed outright (`SIGKILL`, a crash) cannot do this; the next `gosling serve` or `gosling acp` on the
same data directory records its unfinished turns as interrupted when it starts.

Several connections can load the same session, but a session runs one prompt at a time. A
`session/prompt` for a session whose prompt is running on another connection is refused with
`-32600 Invalid request` (`session <id> already has a prompt running on another connection to this
server`) and changes nothing. Updates from a prompt stream only to the connection that sent it; other
connections see the new messages when they load the session again.

### Optional TLS

For a self-signed local certificate:

```bash
export GOSLING_SERVER__SECRET_KEY='YOUR_LONG_RANDOM_SECRET'
gosling serve --host 127.0.0.1 --port 3284 --platform desktop --tls
```

At startup, the server prints `GOSLINGD_CERT_FINGERPRINT=...`. The variable name is retained in the
log format for compatibility even though the `goslingd` executable no longer exists. For a
self-signed certificate, copy the SHA-256 fingerprint from the server console into Desktop's
**Certificate Fingerprint** field. Desktop checks the pin for that HTTPS host and port.
Without a pin, Desktop requires a certificate trusted by the platform.

## Verify the listener

Confirm that the process is listening:

```bash
lsof -nP -iTCP:3284 -sTCP:LISTEN
```

Then check the readiness route. `/health` reports process liveness without checking the
database; `/status` checks session database readiness. Neither route requires a token.
Keep these routes behind your network boundary when using a
non-loopback listener. Add `-k` only when using the generated self-signed TLS
certificate:

```bash
curl -i http://127.0.0.1:3284/status
```

For TLS, use `https://127.0.0.1:3284/status -k`. A successful status response proves that the
listener and session database are ready. Desktop performs a separate authenticated ACP probe before
opening a chat.

## Configure Desktop

Open **Settings → External Backend (ACP)** and set:

| Setting | Value |
|---|---|
| **Use external backend** | Enabled |
| **Backend Base URL** | `http://127.0.0.1:3284` or the matching `https://` URL |
| **Secret Key** | The server's `GOSLING_SERVER__SECRET_KEY` value |
| **Certificate Fingerprint** | Required for a self-signed certificate the platform does not trust. HTTPS only. |

Enter the base URL before `/acp`, without query parameters or a fragment. Desktop keeps the secret
in memory for the current app launch. Enter it again after restarting Desktop or changing the URL
or certificate fingerprint. Setting changes apply to new chat windows. Restart gosling to update
existing windows.

Desktop can also be launched with an explicit external backend environment:

```bash
export GOSLING_EXTERNAL_BACKEND=true
export GOSLING_EXTERNAL_BACKEND_URL='http://127.0.0.1:3284'
export GOSLING_SERVER__SECRET_KEY='YOUR_LONG_RANDOM_SECRET'
```

Set `GOSLING_EXTERNAL_BACKEND_URL` explicitly. The legacy fallback used when that variable is
omitted still points to port `3000`, while `gosling serve` now defaults to `3284`.

## Troubleshooting

- **Unauthorized or unreachable:** confirm the base URL, protocol, port, and shared secret. Desktop
  sends the secret to `/status` in the `X-Secret-Key` header and offers it as the ACP connection
  token through the `gosling.token.<secret>` WebSocket subprotocol. It never puts the secret in a URL.
- If the certificate check fails, verify the host, port and `https://` base URL. After a planned
  certificate change, confirm the new fingerprint at the server console before replacing the pin.
- **Existing windows use the old backend:** open a new chat window or restart Desktop.
- **Custom web origin is blocked:** pass each exact origin with `--allowed-origin`; do not use a
  wildcard.

## Related

- [Environment Variables](/docs/guides/environment-variables)
- [Configuration Files](/docs/guides/config-files)
- [ACP Providers](/docs/guides/acp-providers)
