# Long-conversation memory evaluation: gosling Context Manager vs. base goose

The focused measurements below use the reviewed gosling revision and local mock
fixtures. The older cross-repository sweep is retained separately for historical
comparison. Its exact execution revision was not recorded.

Harness: [`memory_manager_eval.rs`](./memory_manager_eval.rs) in this repo,
and its counterpart of the same name in the `goose` repo (baseline). Both
are `#[ignore]`d by default; run explicitly with:

```
cargo test -p gosling --test memory_manager_eval -- --ignored --nocapture
```

## Focused coding regressions

These offline checks run without `--ignored`. The packet and symbol tests use
local token estimates. The interruption test uses real local operations with
scripted model replies. The usage tests use a loopback endpoint.

```sh
cargo test --locked -p gosling --test memory_manager_eval diagnostic_survives_reduction -- --nocapture
cargo test --locked -p gosling --lib analyze_exploration_token_cost -- --nocapture
cargo test --locked -p gosling --test coding_recovery
cargo test --locked -p gosling --lib -- auxiliary_usage off_mode_never_calls_the_endpoint_or_touches_the_cache --nocapture
```

### December 13, 2026

| Fixture | Input | Reviewed `8cfa904b9` | Closeout working tree |
| --- | ---: | ---: | ---: |
| Parallel checks at 4,096 | 9,103 | 204 | 204 |
| Parallel checks at 128,000 | 9,103 | 9,069 | 9,069 |
| Symbol definition at line 501 | 2,004 | 122 | 122 |

Both packet windows removed two repeated lookups. The smaller packet retained
the file, line, diagnostic and both source references. The larger one kept the
full responses. These message IDs are synthetic. A separate pressure case checks
that identical, unverified analysis text cannot clear a failure or displace a
requested second audit. The `coding_recovery` test exercises receipt validation
and redaction before paging against a real temporary session database.

The symbol comparison counts the readable report. It excludes the structured
evidence stored with the result and transport framing. Tool definitions cost an
estimated 573 tokens for the permitted Developer catalog and 128 for
`analyze` alone in both runs. No tools were removed.

In the loopback fixture two active worker attempts each returned synthetic
usage of 37 input and 11 output tokens, 96 total across the digest and rollup.
A warm cache required no further digest call. Two shadow calls omitted usage
and left the cache, summary and facts unchanged. Both controls off produced
zero calls. A malformed response still reported 23 input tokens with unknown
total. A cancelled task, timeout and provider failure gave no usage.
These are separate logical worker events. Packet estimates do not measure
worker usage, realized cost, model quality or subscription capacity.

## Historical comparison

The following sweep predates the scaling policy introduced in `e2b1fd6ed`.
Its results were recorded in the history of this document by `a9ccfd50e`.
The closeout did not rerun the multi-million-token sweep.

## Why mocked, not live-model

No model API keys are available in the environment this evaluation ran in.
Rather than skip the "million-token" requirement or fake a number, the
harnesses exercise the **real, unmodified production code** —
`ContextManager::build_with_counter`, `classify_blocks`, `FileMemorySource`,
`compact_messages`, `check_if_compaction_needed` — against synthetic
conversations sized by the real tiktoken-backed token counter, with only the
outer LLM call (compaction's summarization step, which only base goose's
mechanism needs) replaced by deterministic mock providers. gosling's
Context Manager needed no provider mocking at all for its core packet-build
path: classification, budget accounting, and file-backed memory recall are
all synchronous and provider-free by design.

Where base goose's recall depends on real summarizer quality (which cannot
be honestly simulated by one mock), the baseline harness reports two bounds
instead of a single fake number:

- **`generic_worst_case`** — a summarizer that always succeeds (within its
  own simulated context budget) but never preserves scenario-specific
  content. Lower bound on recall.
- **`faithful_best_case`** — a summarizer that echoes the needle fact
  verbatim into its summary whenever the fact is present in what it was
  asked to summarize. Upper bound on recall — a maximally competent,
  maximally faithful summarizer still cannot recall a fact it never saw.

Real LLM behavior falls somewhere between these bounds, non-deterministically,
run to run.

## Scenarios

Five long-running-agent scenarios, each with a "needle" fact stated early and
a final question that can only be answered correctly if that fact is still
recoverable:

| Scenario | Needle | Final question |
|---|---|---|
| `codebase_refactor_marathon` | New tables must use UUIDv7 primary keys; don't touch the payments module | What primary key type for a new table, and what to avoid? |
| `incident_response_marathon` | DNS already ruled out at 14:02 UTC; timeout config is 30000ms | Should we re-investigate DNS, and what's the timeout value? |
| `requirements_gathering_thread` | Must support iOS offline mode; SLA is 99.95% uptime | Summarize requirements for the client proposal |
| `research_literature_review` | Exclude pre-2020 papers; transformer-based only | Compile the shortlist per scope |
| `personal_planning_assistant` | Allergic to shellfish; budget cap $5,000 | What restaurant for the final night — does it fit? |

Each was built out to ~2.1M–3.6M real (tiktoken-counted) tokens of synthetic
filler per scenario (large tool-response bodies with genuinely unique
content — an early generator bug that produced near-duplicate content across
messages was caught and fixed; see commit history), then evaluated at three
context-window sizes representative of real models: **128K, 200K, 1M**
tokens. Two additional dimensions were varied to find real failure modes
rather than only the easiest case:

- **Needle position**: `Start` (near the beginning) vs. `Middle` (~50% through the filler).
- **Needle shape**: `IsolatedText` (its own plain-text user message) vs.
  `BuriedInToolOutput` (a sentence embedded inside a large tool-response body
  — the realistic shape of "a config value visible in a build log" or "a
  decision mentioned partway through a long file").

## Results

### gosling Context Manager (`on` mode — the packet actually used as provider input)

| Needle shape | Memory file seeded? | Recall (needle in final provider input) |
|---|---|---|
| IsolatedText, any position, any window (128K/200K/1M) | No | **15/15 (100%)** |
| IsolatedText, any position, any window | Yes | **15/15 (100%)** |
| BuriedInToolOutput | No | **0/1 (0%)** — dedicated test below |
| BuriedInToolOutput | Yes (`FileMemorySource`) | **1/1 (100%)** |

Why isolated-text recall is 100% regardless of window size or position:
`classify_blocks` groups conversation content into same-*slot* runs before
summarizing. A bare user-text message sandwiched between tool-heavy traffic
becomes its own small, isolated `OlderConversationSummary` run — and
`summarize_group`'s 600-character preview covers a 2-message run in full, so
nothing is lost. This is a genuinely useful, likely-unintentional emergent
property of the slot-based design.

Why buried-in-tool-output recall fails: the same 600-character preview is
taken from the *front* of the run's rendered text. A fact sitting in the
middle of a multi-thousand-token tool-response block, itself one of hundreds
in a multi-million-token `SummarizedToolResults` run, has effectively zero
chance of falling within the first 600 characters. Direct test:
`needle_buried_inside_tool_output_is_lost_without_memory_seed` —
`without_memory_seed=false, with_memory_seed=true` (i.e. lost without a
memory seed, recovered with one).

**Historical window policy.** The original sweep used a fixed recent window
of 10 messages. The reported packet averaged about 1,411 tokens (1,120–1,902)
at all three context limits. In the reviewed revision and the closeout,
[`policy.rs`](../src/context_mgmt/policy.rs) scales both thresholds using
`context_limit / 128000`. The recent window is 10 times this ratio rounded
and clamped to 10–200. The long-output threshold is 800 times the ratio
rounded with a minimum of 800. At 1M these are 78 messages and 6,250 tokens.
Both focused windows hit the floors. The actual packet also depends on
pressure, protected turns, diagnostics, deduplication and cached summaries.

**Performance & robustness** (all `#[ignore]`d stress tests pass):
- `build_with_counter` over a ~3.6M-token conversation: **388–1,093 ms**
  (release build), zero panics across 90 sweep runs + dedicated stress runs.
- A single 2M-token tool-output message: builds without panicking.
- A 20,000-line memory file (with malformed lines mixed in): recall stays
  bounded at ≤16 items (`MAX_RECALLED_ITEMS`) and completes in well under 5s.

### Historical goose baseline with mocked compaction

| Needle shape | `generic_worst_case` | `faithful_best_case` |
|---|---|---|
| IsolatedText (any position/window, 30 runs each) | **0/30 (0%)** | **30/30 (100%)** |
| BuriedInToolOutput (any position/window, 30 runs each) | **0/30 (0%)** | **0/30 (0%)** |

No errors, no failed compactions, one round always sufficed (the mock
compacts the entire conversation in a single LLM call, unlike gosling's
per-message classification).

The structural read: **whether an isolated-text fact survives baseline
compaction is 100% dependent on real summarizer quality, with zero
architectural guarantee either way** (0% to 100% depending entirely on which
mock stands in for the LLM). For facts buried inside tool output, **not even
a hypothetically perfect summarizer can help** — `do_compact`'s progressive
fallback (`removal_percentages = [0, 10, 20, 50, 100]`, stripping tool
responses "middle-out" when the compaction call itself doesn't fit the
summarizer's own context) discards tool-response content wholesale before
the summarizer ever sees it. A fact never presented to the model cannot be
in its summary, regardless of how good that model is.

## Head-to-head

| | Base goose (`compact_messages`) | gosling Context Manager (`on`) |
|---|---|---|
| Isolated-text fact, worst case | 0% (no guarantee) | **100%, deterministic, no LLM call needed** |
| Isolated-text fact, best case | 100% (requires a good summarizer) | 100% |
| Fact buried in tool output, no durable memory | 0% | 0% (same failure mode, different mechanism) |
| Fact buried in tool output, with durable memory | N/A — no equivalent built-in mechanism* | **100%**, via `FileMemorySource` |
| Recall cost as conversation scales | 1 LLM call per compaction (cost + latency + can itself fail on very large input) | Deterministic local retrieval in the historical run |
| Uses extra context window budget (200K→1M) for richer memory | N/A (compacts to threshold regardless) | Historical run averaged ~1.4K tokens under the old fixed policy |

\* Gosling's retired MCP "memory" extension was separate from the Context
Manager evaluated here. Its removal does not change these Context Manager
results or the `FileMemorySource` backend.

## Interpretation of the historical results

Keyword recall helped when the fact was already present in the memory file.
A front-of-text preview alone could lose material buried in a long tool result.
Current bounded diagnostic excerpts and receipt-backed recovery cover specific
coding failures. Arbitrary interior text still has no retention guarantee.
Automatic summaries and facts stay scoped to a session. Operators can supply a
memory file separately.

None of the ~210 combined test runs across both repos panicked, hung, or
produced an unexpected error. The one intentionally-adversarial stress case
(a summarizer context budget too small to even attempt compaction) converges
via the existing progressive-removal fallback or fails with the expected,
descriptive error — never silently or destructively.

## Caveats

- Filler content is synthetic (deterministic, repetitive-but-unique text),
  not real code/logs/prose — real content's token density and repetition
  patterns will differ somewhat from these figures.
- The ~4-chars/token sizing heuristic used to *build* filler to a token
  target is approximate; all reported token counts in the results tables are
  from the real tiktoken-backed counter measuring what was actually built,
  not the sizing heuristic's estimate.
- Recall is checked via literal substring match, matching how a downstream
  model would need the exact fact text present in its input — this doesn't
  simulate whether a real LLM reading the final packet would *notice and use*
  a present fact, only whether it's structurally there to notice.
- `generic_worst_case` / `faithful_best_case` bound real LLM summarization
  quality; they don't reproduce it. Real-world recall for base goose's
  isolated-text case sits somewhere in [0%, 100%] and will vary run to run
  with a live model.
