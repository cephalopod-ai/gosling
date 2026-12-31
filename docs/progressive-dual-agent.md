# Progressive dual-agent responses

Gosling normally uses one responder. Enable progressive responses to get an early **Quick answer** while the regular tool-capable agent works on a **Detailed answer**. Both start from the same prompt and conversation. The quick answer is preliminary. Wait for the detailed response and **Reconciliation** before relying on it.

## Enable or disable

Set the following in Gosling’s existing `config.yaml` and start a new process. Only the first line is required. The other values shown are defaults.

```yaml
GOSLING_RESPONSE_MODE: progressive_dual_agent
GOSLING_PROGRESSIVE_DUAL_AGENT:
  quick_effort: low
  quick_tokens: 256
  quick_seconds: 12
  deep_effort: high
  deep_tokens: 8192
  deep_seconds: 300
  reconcile: true
  automatic: false
  serial_providers: [ollama]
```

Remove `GOSLING_RESPONSE_MODE` to disable. The mode also accepts the usual environment override. Model choices are per turn and leave the saved session model unchanged. Additional keys belong under `GOSLING_PROGRESSIVE_DUAL_AGENT`.

| Key | Behavior |
| --- | --- |
| `quick_provider`, `quick_model` | Defaults to the session provider and its fast model. Gosling checks `GOSLING_FAST_MODEL`, then the provider default, then the session model. Even the last case makes two independent requests. |
| `deep_provider`, `deep_model` | Defaults to the session provider and model. Choose a model capable of using the session’s tools. |
| `quick_effort`, `deep_effort` | Use `off`, `low`, `medium`, `high`, `max` or `ultra`. Gosling flags unrecognized reasoning support in the response metadata and headings. Individual providers can further limit effort levels. |
| `quick_tokens`, `deep_tokens` | Output budgets of 1–2,048 and 1–1,000,000 tokens respectively. Each detailed call uses the smaller of the model limit and the remaining turn budget. Provider-reported output and the local visible-text count both count toward that budget, using the larger number per call. |
| `quick_seconds`, `deep_seconds` | Limits of 1–300 and 1–86,400 seconds. Quick time starts with the shared snapshot. Deep time covers the reply loop, including time spent awaiting permission. |
| `reconcile`, `reconciliation_model` | Set `reconcile` to false to skip comparison. The optional model uses the configured deep provider and defaults to its selected model. Semantic review gets one tool-free call of at most 1,536 output tokens and 30 seconds. |
| `max_cost_usd` | Optional nonnegative combined admission budget in US dollars, for example `0.25`. By default no cost ceiling is set. |
| `automatic` | When true, limit progressive turns to prompts containing a question mark or at least eight whitespace-separated words. |
| `serial_providers` | Use one ordinary responder when both routes would use the same listed provider. Include local backends or accounts limited to one concurrent request. A supplied list replaces the default. |

Use the same provider names and model IDs as ordinary Gosling configuration. Changing provider requires an explicit model. **Selecting a second provider shares the session context with it.** Credential-pinned sessions and sessions with scoped authentication, including extension bindings and website logins, keep their provider. Automatic failover is disabled for these progressive turns. A failed quick route leaves the detailed response running. An invalid deep route or invalid configuration fails before dispatch.

## What to expect

Desktop and the interactive terminal keep the thinking indicator active through review. The detailed stream can start before the quick answer. If the detailed agent finishes first, Gosling drops the unfinished quick request and skips comparison. Ordinary CLI output uses labeled sections. Quiet text output keeps the primary reply. Stream JSON and ACP carry structured metadata.

Only normal user, ACP and terminal turns on host-managed providers are eligible. Slash commands, planning, bounded-client sessions, tool shims, external agent loops and provider-owned context retain their usual behavior. The quick responder and reviewer have no tools. The detailed responder runs inside the original turn lease with the parent’s tool checks, approvals and working directories. There is no new autonomous session. A process admits at most four simultaneous quick calls. Excess quick calls fail promptly.

Gosling checks identical text and simple measurements with recognized units locally, including exact decimal conversions. It sends other cases, such as different version strings or indentation, to semantic review with the original request and both completed answers. The reviewer checks assumptions, changed evidence, numerical conflicts, risks and missing qualifications. Results are `consistent`, `expanded`, `qualified`, `corrected`, `contradicted` or `unresolved`. Each material difference records the original claim, the revision, the change and evidence or uncertainty. A comparison cannot edit either answer or independently verify sources. A truncated, malformed or timed-out comparison leaves the detailed answer intact and displays a notice.

A provider cutoff on the quick call makes the preliminary answer unavailable. If the detailed responder fails or is interrupted, a visible quick answer remains unverified. The last lifecycle event carries the failure so clients receive that notice before closing the prompt. Cancelling drops outstanding inference and review and signals the parent tool workflow. Reopening a session restores saved answers and closes interrupted work. It does not restart a cancelled model call.

## Usage and cost

Progressive turns can make two simultaneous paid calls plus review and ordinary tool-loop requests. The session totals include usage reported for each call. Auxiliary usage does not overwrite the primary context measurement. A cancelled stream may provide no final usage.

With a cost ceiling, Gosling reserves estimated input and the full output allowance against canonical model pricing before each coordinated request. The first detailed call reserves first. Unknown prices block dispatch. Reservations remain spent even if the response is short or cancelled. This can stop a later tool-loop request or review early. Tokenizer differences, retries inside a provider, auxiliary work such as compaction and costs of tools or delegated work can affect actual charges. Use provider-side controls for a hard billing limit.

## Client integration

The Rust event contract lives in [conversation/progressive.rs](../crates/gosling-providers/src/conversation/progressive.rs). Each event includes the original message’s `parentTurnId`, turn sequence, role, segment, status and independent quick and deep states. Errors and structured comparison data are optional. Thinking denotes progress. Private reasoning is excluded from visible sections.

ACP delivers `_meta.gosling.progressive` on message chunks and session information updates. Replayed sections have `_meta.gosling.snapshot` set. Replace the corresponding message with a newer snapshot, append only newer live deltas for that message, and ignore stale parent IDs. The transcript stores section snapshots and terminal outcomes. The quick and comparison rows are user-only. Later model context uses the detailed answer.
