# ADR-0019: Full session handoff continuity

Date: 2026-09-09
Status: accepted

## Decision

gosling uses its persisted session ledger as the source of truth when a live session changes
provider or model. Before a transition, core builds a versioned, deterministic
`SessionHandoffSnapshotV1`, redacts it, bounds it to the smaller of 64,000 tokens or 10% of the
target context window, and stores it in the schema-v33 `session_handoff_snapshots` table. Snapshot
coverage includes the last covered row, source hash, summary state, estimated size, redactions, and
truncations so the user can inspect what will cross the boundary.

One capability contract selects delivery without provider-name checks. A target can declare
gosling-, provider-, or hybrid-owned context plus native resume, history import, in-place model
change, session fork, bootstrap, and bootstrap-acknowledgement support. Delivery is classified as
seamless resume, summarized handoff, or new context only. No built-in provider currently claims a
native resume or history-import implementation; those hooks exist for adapters that can return a
provider session identity or acknowledgement.

Provider and model changes use one core transition operation. It prepares a generation, retains the
old live provider, initializes and validates the candidate, performs any supported native or
bootstrap delivery, and then commits provider configuration, snapshot activation, and the context
boundary in one SQLite transaction. The in-memory provider changes only after that commit. A stale
generation, changed message ledger, target failure, or commit failure marks the generation failed
and leaves the prior provider and stored configuration in place.

A preview may be created while a response is active. It records that run as a fence and hashes the
session's enabled extensions, working-directory scope, authorization mode, visible gosling tools,
and explicit user tool grants. Confirmation reserves the next session operation, waits for the fenced
run's terminal bookkeeping, revalidates tool and authorization state, and rebuilds the checkpoint
from the completed ledger. Prompts submitted after the reservation wait until the transition
finishes, so they cannot overtake it. The preview is rejected if another run or tool-policy change
made it stale.

At commit, covered messages remain user-visible but become agent-invisible. A single hidden,
agent-visible checkpoint becomes the new context root, except for explicitly confirmed new-context
delivery. This prevents later turns and application restarts from replaying the old raw transcript.
Restoring a provider-owned session creates a fresh `SessionResume` checkpoint; ordinary
gosling-managed API sessions can continue from their ledger directly. The ACP compatibility path is
also redacted and capped, but normal switches and resumes use the core checkpoint.

The December 2026 implementation also checks the message revision and saved workspace scope
at activation for versioned source hashes. Older snapshots retain the row high-water check.
Activation clears the pre-boundary rolling summary and its facts in the same transaction.
The approved checkpoint and original ledger remain available under their existing visibility
rules. A fresh-context switch injects no checkpoint. Paged resume scans at most one additional
page for agent-visible diagnostic and workflow evidence.

Handoff checks up to 200 recent rows for operation outcomes and the most recent recognized
compound request. It carries the requested sequence as historical evidence with progress
unverified. The provider-sized recent tail and approval window stay bounded independently.
An exact decision citation refers to its original row. A generated objective has no exact
row by default. An analysis invocation can return useful matches while the failure it
investigated remains open.

Checkpoint compression is a bounded delivery mechanism, not the only route to persisted context.
The structured checkpoint includes a backward-compatible `referencedContext` section. At the
16,000-token baseline, core derives up to six redacted excerpts from distinctive terms and quoted
labels in the latest user request, ranking rarer matches above generic recurrence and retaining the
immediately preceding assistant response as the fallback antecedent for pronoun-only requests.
Retention scales with the target-context budget to at most 24 reference excerpts and 200 candidate
tail messages, the ceiling the session message store returns in one page. This selector may read
user-visible rows behind a previous agent-context boundary, but it never replays those raw rows;
only the bounded selected excerpts cross the next boundary.
Generic structured history is trimmed oldest first, while reference matches are trimmed
least-relevant first.

The replacement model resolves shorthand and named task references against `referencedContext`
before planning. It preserves exact names, constraints, artifact paths, pending work, and requested
validation rather than silently substituting a generic interpretation. If a referent remains absent
or ambiguous, Session History remains the recovery route.

The default read-only Session History extension exposes `session_search` and `session_read` over the
current session and its bounded handoff-source lineage. A replacement agent uses those tools when a
checkpoint reports omitted or truncated detail. Reads are restricted to the session continuity
lineage, text is redacted and paged, and arbitrary session identifiers are never accepted from the
model; the message identifier itself is not bound to a prior search result. Retrieved history remains untrusted evidence and grants no authority to repeat a tool
call or side effect. Search excludes the active user turn, returns excerpts around matching text,
and uses a bounded default result set so the request itself and later failed recovery attempts do
not displace the older source material.

Providers that execute tools in their own runtime receive Session History through a private stdio
MCP bridge bound to the active session and its store. The bridge allowlists only `session_search` and
`session_read` for both discovery and calls. In normal host-managed sessions,
`session_read_tool_output` separately recovers redacted text from a unique, locally recorded
response matching a completed operation in that lineage. Planning excludes this capability. Persisted extension state carries a platform-catalog
revision so legacy sessions inherit this new default once while later intentional removals remain
stable.

Only the exact snapshot returned by pending-handoff resolution may be acknowledged by a reply.
Historical hidden checkpoint messages are durable context, not pending bookkeeping pointers; a
later turn must not infer an acknowledgement target by scanning message identifiers.

Transition commit replaces provider-specific current-context usage with the bounded checkpoint's
estimated size (or zero for new-context-only delivery), so an outgoing provider's token count cannot
be displayed against the target model's context limit. Accumulated session usage and cost remain
unchanged.

## Safety boundary

The checkpoint never stores chain-of-thought, raw image bytes, or raw tool arguments in its recent
tail. Authorization headers, cookies, tokens, API keys, passwords, private keys, and secret URL
query values are redacted on a best-effort pattern basis covering assignment forms (including
identifier-prefixed and JSON-quoted keys), known token prefixes, JWTs, and credentialed URLs;
redaction is defence in depth, not proof that an unknown secret format cannot appear. Historical tool output is quoted as untrusted context. Completed work requires successful
ledger evidence. Active and interrupted operations are recorded as non-retryable, and pending
approvals never transfer as approvals. A new-context-only target requires explicit confirmation;
automatic session restoration fails closed instead of silently discarding continuity.

Session extension enablement and authorization are separate. Enabled gosling extensions,
working-directory scope, and the session authorization mode persist across a transition, but the
target must still pass normal permission inspection. Provider-native tools are owned by their
adapter and cannot be transferred to another provider. The preview reports gosling tool and
extension counts and warns when provider-native tooling may change.

The target's first response acknowledges the objective, current state, and next safe action. For a
provider-managed bootstrap, gosling makes a bounded acknowledgement request before committing a
live switch. Native delivery must return a provider session identity or acknowledgement; when the
adapter also supports bootstrap, native failure falls back to that bounded path.

## User and API surface

Desktop obtains capability data from the server, previews a non-persisted checkpoint, and
shows continuity class, delivery strategy, row/message coverage, summary state, operation and
approval counts, tool-continuity and authorization warnings, and redaction/truncation counts before
confirmation. It submits one atomic request, which may remain queued behind the previewed active
turn, and reports that the previous provider remains active on failure. Stored checkpoints are
available from the session actions menu, and eligible provider errors offer **Continue with another
model using session checkpoint**.

The typed ACP methods are:

- `_gosling/unstable/session/handoff/checkpoint/preview`
- `_gosling/unstable/session/provider/transition`
- `_gosling/unstable/session/handoff/checkpoint/read`
- `_gosling/unstable/session/handoff` for a new checkpoint-backed session

## Consequences

Cross-provider continuity is deliberately a bounded reconstruction, not a promise to reproduce
provider-private state. Reference selection is lexical and can miss paraphrased antecedents;
redaction and truncation can also omit detail, so Session History remains available and the preview
makes losses visible. Provider-managed bootstrap can consume an extra model request and cannot prove that a
third-party agent followed its acknowledgement instruction. Keeping old messages user-visible also
retains their local storage cost. Snapshot retention therefore keeps the active generation and a
small configurable history (five generations by default) while pruning older terminal generations.

Transient handoff state remains in gosling's private session database. It is not written to project
instructions or exported with normal session export. Crash recovery policy is a separate Desktop
setting: it controls whether an interrupted task starts another turn, while this ADR controls what
context a replacement provider receives.
