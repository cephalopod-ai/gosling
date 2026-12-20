# 2026-12-20 — Selected Goose recommendations for Gosling

Starting point was Gosling `main` at `6ed71bbe9` on macOS arm64.
The supplied *Upstream Goose Evaluation & Roadmap Overlap Report* refers to
Gosling 1.5.0. The workspace and Desktop manifests both say 1.6.0.
The operator chose Tier 1 and only the Desktop UX subsection of Tier 2.
That subsection includes session status and trace propagation. The earlier
compacted-session repair and the original evaluation were preserved.

## Tier 1 decisions

1. **MCP Registry.** Desktop Extensions accepts a local `server.json`, pasted
   metadata or an explicit search of the [official Registry](https://modelcontextprotocol.io/registry/about).
   Select **Review** to inspect the exact command or endpoint in the existing
   editor. Local inspection is offline. Search checks the first 30 latest-version
   matches. The supported subset covers HTTPS Streamable HTTP and pinned npm
   and PyPI stdio packages with literal arguments. Other runtimes, transports
   and templates need manual configuration. Incoming credentials are discarded.
   The documentation site keeps local and Goose catalogs first and uses
   Registry metadata as a fallback. A listing conveys no publisher endorsement.
   See the [import guide](../../../documentation/docs/getting-started/using-extensions.md)
   and [compatibility contract](../../../documentation/GOOSE_COMPATIBILITY.md).
2. **Model metadata.** Model discovery can fetch the [public models.dev feed](https://models.dev/api.json)
   with a separate client, no provider credentials, no redirects, an eight-second
   timeout and a 16 MiB cap. Only model metadata is admitted. The host caches
   a valid snapshot for 24 hours, backs off for 15 minutes after failure, and
   falls back to stale or compressed bundled data. Set `GOSLING_MODELS_DEV_OFFLINE=1`
   to disable public refresh. The configured provider can still receive model
   queries. `gosling-providers` now probes the configured OpenAI-compatible
   models endpoint and scopes results to the authenticated provider instance.
   Explicit overrides take priority over deployment limits, public and bundled
   metadata, and defaults. The model picker, context meter and compaction use
   that distinction. Older saved positive values stay pinned because their
   origin is unknown. New name-only custom provider entries use automatic
   limits. Set `context_limit` to zero in an existing custom provider model
   entry to opt into discovery. Six retired IDs remain available for older
   sessions through a compatibility lookup. See the [catalog notes](../../../crates/gosling-providers/src/canonical/README.md).
3. **MCP and storage boundaries.** Discovery strips Unicode tags from display
   text and omits definitions with hidden characters in names or keys. HTTP
   and OAuth transports reject cross-origin redirects, URL credentials and
   excessive hops. The app proxy already compared secrets in constant time.
   Applications now use a single-use guest URL and validate message origin
   and window identity. CLI and Desktop show the host-correlated requester
   alongside elicitation text, with an explicit unverified state. This
   identifies the configured extension or provider. Publisher identity remains
   unverified.
   Import strips approval records and executable flags before decoding.
   Existing YAML writes already had per-file locking and private temporary
   files. The workspace writer now atomically stages a unique private file
   under the existing lock and retains its established recovery filename.
4. **Turn and session reliability.** The built-in compaction prompt requests a
   bounded continuation summary without a private analysis section. Invalid
   summaries cannot replace useful history. The existing odd-pair filtering
   passed a new five-exchange regression. Clean thinking-only responses can
   receive up to three continuations within the existing turn limit. Explicit
   token exhaustion surfaces a warning or failure and external tool runners
   are excluded from replay. [Nested project hints](../../../documentation/docs/guides/context-engineering/using-goslinghints.md)
   travel in the successful tool result as untrusted model-only context.
   Sibling directories share ancestor hints and resume recognizes older
   hidden messages as well as new tool results. ACP hides these blocks from
   live and historical displays.

   Reload drops disabled configuration-owned extensions even with a cached
   agent. Dedicated session additions and legacy snapshots without ownership
   information retain their prior behavior. **Test connection** in the
   extension editor and workspace authentication dialog uses an isolated MCP
   handshake with unsaved fields. It never saves the draft, calls tools or
   opens a browser. Testing stdio starts the displayed command, which can
   download or run third-party software. Testing HTTP contacts the endpoint
   with the chosen credentials. Protected endpoints can request sign-in
   because probes skip saved OAuth grants. The new ACP request is defined in
   `gosling-sdk-types` and included in the generated schema and TypeScript SDK.
5. **Delegation.** [Summon follow-ups](../../../documentation/docs/guides/context-engineering/subagents.mdx)
   accept a saved `resume_id` and new instructions after completion, failure
   or cancellation. The original parent, child, role, model, tools, directory,
   authentication, plans, skill restrictions and exclusive turn lease are
   checked before reuse. A follow-up sends a new message. It cannot undo or
   safely repeat earlier side effects. Imported, copied and pre-feature
   sessions lack reusable checkpoints. `GOSLING_MAX_CONCURRENT_SUBAGENTS`
   defaults to five per process. Zero disables new work. The limit spans
   foreground and background delegates, follow-ups and Orchestrator turns.

## Tier 2 Desktop UX

- The composer combines multiple selected or dropped files and pasted images.
  It accepts ten images per message and sends other files as local paths.
  **Quote selection** appends editable text to the current draft. Thinking
  starts collapsed. **Settings → Chat → Response Styles** includes the
  **Auto-expand thinking blocks** switch.
- **Export session as HTML** in a chat or history card produces a single
  offline file from the server-redacted saved session. It supports search,
  sender filters and expandable messages. It omits raw tool payloads,
  attachment bytes and private context. Users should review visible text
  before sharing. JSON remains the import format.
- Picture-in-picture supports pointer and keyboard movement and resizing
  without replacing the app frame. The SDK receives the accepted display mode.
  Normal transcript rendering is bounded to 80 messages plus open editors and
  pending requests. Active Find temporarily renders loaded history. Session
  cards keep focus through redraws. IPC and Find listeners are disposed
  independently.
- ACP session info exposes `_meta.gosling.activeRunId` as a string or null.
  The Activity check can distinguish active, idle and older servers lacking
  this field. A run can be active during setup. Steering remains restricted
  to the owner and the reply's acceptance window. With OpenTelemetry enabled,
  MCP tool calls carry the active [W3C traceparent](https://www.w3.org/TR/trace-context/)
  in request metadata without forwarding baggage or trace state.

## Recommended follow-ups, left unimplemented

| Priority | Proposal | Reason and first check |
| --- | --- | --- |
| 1 | Read-only context breakdown | Reuse the existing context observations, selectors, packets and telemetry. Distinguish estimated input from billed usage. Measure waste and lost evidence before experimenting with opt-in relevance filtering. |
| 2 | Refresh the comparison and operator docs | Resolve the 1.5.0 versus 1.6.0 mismatch and recheck the old Goose 1.50.1 matrix against the report's 1.64.0 baseline. Record feature differences with links to the tested behavior. |
| 3 | Narrow provider lifecycle extraction | Study upstream provider management for ARC-GSL-002. Begin with tests for profile switches, leases and handoffs before moving ownership out of Agent. Keep Gosling's host policy and session model. |
| 4 | Scoped hook diagnostics | A tool-call ID and a redacted failure category would help correlate failures. Require a concrete integration need before emitting result content. Preserve planning restrictions and workspace credential isolation. |
| 5 | Measure sidecar size and startup | Compare the packaged backend and startup time with the CLI-dependent built-ins included. A separate ACP binary would require its own packaging and compatibility coverage. |
| 6 | Review TLS dependency upgrades separately | Check provider and platform compatibility in the regular dependency cycle. Keep this separate from the MCP redirect and origin fixes. |

Tier 3 runtime replacement, roaming, gateways, voice, local inference and
scheduling add maintenance cost outside the current workbench scope. The
operator's request leaves these out. Other follow-ups include true locale
translations and an accurate per-request breakdown for tiered pricing.
The accumulated estimate uses tier pricing, while the itemized Desktop
tooltip still has only the base rates and aggregate counts.

## Verification

Hermit, Rust 1.92.0, locked offline Cargo, isolated test roots and local
fixtures. Targeted checks only. Counts below exclude repeated runs.

| Area | Passed | Evidence |
| --- | ---: | --- |
| Rust core library | 358 | 348 selected tests across the five groups plus 10 steering, provider transition and lifecycle tests. Core features included code mode, rustls, system keyring, telemetry and OpenTelemetry. |
| Provider library and discovery | 248 | 239 catalog, model, streaming and output-limit cases plus 9 discovery integrations. |
| ACP, compaction and hints | 20 | 7 ACP custom requests, 5 ACP server cases, 6 compaction cases and 2 real developer-tool hint cases. |
| CLI | 3 | Elicitation rendering and input parsing without the optional OpenTelemetry feature. |
| Desktop | 420 | Focused Vitest run across 36 files, including the real MCP UI SDK display-mode handler. |
| SDK, localization and documentation | 36 | 4 SDK callback tests, 21 locale-sync tests and 11 compatibility and Registry tests. |

The initial delegate tests counted deployment lookups as prompts. They now
check GET and POST separately and assert zero traffic on refused follow-ups.
The connection tests create their own workspace and verify credentials in
the ACP server's store. The extension and steering tests synchronize with the
actual local provider request. Both passed three more runs. A redraw race
caused intermittent archived export failures. Stable keyed cards passed
five repeated runs including focus retention.

Rust formatting, `git diff --check`, new-file whitespace checks and local
evidence links passed. The earlier session repair diff matched the starting
copy. The ACP schema and SDK regenerated identically on a second run. Desktop,
SDK and documentation TypeScript checks, scoped ESLint and Prettier, locale
validation for 15 non-English catalogs and MDX parsing of the eight changed
guide pages passed. New locale keys use the repository's English fallback.
Extraction also reconciled a previously stale TLS help key with the existing
source. The bundled gzip matched the source JSON byte for byte. Read-only
Registry and models.dev samples parsed successfully. Isolated Electron checks
covered development and packaged origins, IPC teardown and an offline HTML
viewer with inert markup and no network requests.

No paid provider calls, live OAuth, native file-dialog or manual scrolling
tests, full CI, cross-platform builds, packaging, installation or production
data changes were performed. Claude compatibility and prompt-cache savings
remain unmeasured against live services. No database migration is required
for these adaptations.
