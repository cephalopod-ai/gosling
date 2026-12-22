# Upstream Goose Evaluation & Roadmap Overlap Report

**Date:** 2026-12-20  
**Upstream Repository:** `https://github.com/aaif-goose/goose` (checked at **v1.64.0**, published 2026-12-17, and `main` through `d7dcf763` on 2026-12-18)  
**Local Repository:** `gosling` (`main` at `6ed71bbe9`, source version `1.5.0`)  
**Previous Comparison Baseline:** [goose-comparison.md](../../../documentation/docs/guides/goose-comparison.md) (last checked 2026-09-16 against Goose **v1.50.1**)  
**Scope:** Read-only architectural, feature, vision, research, and TODO evaluation. No code or implementation changes were made.

---

## 1. Executive Summary

Since `gosling` forked from `aaif-goose/goose` at **v1.38**—and especially in the 14 releases since our last comparison at **v1.50.1** (2026-09-16) through **v1.64.0** (2026-12-17)—both projects have diverged substantially in architecture and product focus:

- **Upstream `goose`** has pivoted toward **modular SDK extraction and ubiquitous agent surfaces**: extracting its core into eight `oi-kit-*` crates (*Open Intelligence Kit*), replacing `Agent`/`AgentManager` with an unrolled, persistence-driven `StateMachineServices` loop, retiring its custom `servers.json` directory in favor of the official **MCP Registry (`server.json`)**, adopting live **`models.dev`** catalog discovery, and shipping `live_voice`, `goose-roaming` (iroh P2P), `gateway` (Telegram), and Boa JS `code_mode`.
- **`gosling`** has pivoted toward **local-first security, workspace isolation, epistemic provenance, and reusable project-shell productization**: Workspaces & Credential Profiles (`ADR-0001`–`0006`), Project-Shell substrate (`ADR-0007`–`0015`), Deep Research Library (`ADR-0016`), Output Contribution History (`ADR-0018`), Full Session Handoff Continuity (`ADR-0019`), Host-Enforced Plan Lifecycle (`ADR-0020`), Context Compaction History (`ADR-0021`), Provenance-Safe Recall Brief (`ADR-0022`), Evidence/Instruction Authority Boundary (`ADR-0023`), Meta Muse Code (`ADR-0024`), Dedicated Email, Website Logins, and Coding Agent Context/Analysis/Recovery (`2026-12-13`).

**Key Strategic Takeaway:** `gosling` should **not** re-merge or adopt `oi-kit` wholesale—doing so would collide with `gosling`'s bespoke security invariants (host-enforced planning, revision-bound skill ceilings, turn leases, and scoped workspace credentials). However, `gosling` would gain high leverage by **selectively porting** specific upstream capabilities—most urgently **MCP Registry `server.json` support** (because upstream is retiring `servers.json`, which `gosling` currently relies on as a fallback), **`models.dev` live model catalog discovery**, **targeted security/provider/compaction fixes**, **context-window/relevance tooling**, and **Desktop UX polish**.

---

## 2. Structural & Architectural Divergence (v1.50.1 → v1.64.0)

| Dimension | Upstream `aaif-goose/goose` (v1.64.0) | `gosling` (`6ed71bbe9`, source v1.5.0) | Assessment |
|---|---|---|---|
| **Agent Loop & Core** | Extracted into `oi-kit-agent` (`StateMachineServices`), unrolled into composable `Operation` steps driven by persisted conversation state; legacy agent loop deleted (`v1.55.0` #12760, `v1.58.0` #12880). | `Agent` + `ExtensionManager` + `ToolInspectionManager` + `gosling-providers` (`ARC-GSL-002` open in `TODO.md`). | Upstream's state-machine pattern is cleaner for pause/yield/resume, but `gosling` has deeper host-enforced policy hooks inside its loop. |
| **SDK / Bindings** | `oi-kit-acp`, `oi-kit-agent`, `oi-kit-bindings` (Python/Kotlin UniFFI), `oi-kit-context-management`, `oi-kit-providers`, `oi-kit-local-inference`, `oi-kit-download-manager`, `oi-kit-provider-types`; `wasm32` agent loop (`v1.53.0`). | `gosling-sdk`, `gosling-sdk-types`, `gosling-acp-macros`, `gosling-providers`. | `gosling` focuses on Rust + TypeScript ACP SDK for Desktop/Shells rather than multi-language UniFFI/WASM distribution. |
| **MCP Discovery** | Retiring `documentation/static/servers.json` in favor of official **MCP Registry `server.json`** (`AGENTS.md`, `v1.61.0` #11934). | Falls back to `https://goose-docs.ai/servers.json` via `GOOSE_COMPATIBILITY.md`. | **High-priority risk:** Upstream catalog retirement will eventually stale/break `gosling`'s fallback unless updated. |
| **Model Catalog** | Live **`models.dev`** metadata fetch with bundled fallback (`v1.53.0` #12560, `v1.64.0` #14122) + `/v1/models` context-window reading (`main` #13850). | Static/provider-specific catalogs + recent `2026-10-17` context-window metadata work. | **High-value adopt:** Eliminates manual model-list churn and improves token-limit accuracy. |
| **Code Mode** | Replaced PCTX with **Boa JavaScript runtime** (`v1.56.0` #12952); excluded `delegate` from code-mode scripts (`v1.55.0` #12711). | `platform_extensions/code_execution.rs`, recently hardened in `2026-12-20-gemini-repairs.md` (`CRIT-03`) to enforce host inspectors, hooks, and planning/skill ceilings. | `gosling`'s security wrapper is stronger; Boa runtime is worth evaluating only if JS execution ergonomics are needed. |
| **Subagents & Delegation** | Removed background subagents & orchestrator (`v1.55.0` #12729); added **resumable foreground delegates** (`v1.56.0` #13015, `v1.59.0` #13106) and `GOOSE_MAX_CONCURRENT_SUBAGENTS` (`v1.56.0` #12946). | Retains both `summon` and `orchestrator`, with strict parent-snapshot authority (`CRIT-04`) and `ADR-0023` skill-ceiling inheritance. | Adopt **resumable delegates** and **concurrency cap**; do **not** drop orchestrator/background patterns if needed for Deep Research. |
| **Planning & Modes** | Removed CLI `planning` mode (`v1.51.0` #12061), `chat` mode (`v1.60.0` #13571), `review` subcommand (`v1.60.0` #13469), and `fast_model` (`v1.50.0`). | Retains `GOSLING_FAST_MODEL`, `review`, `Chat` mode, and built **Host-Enforced Plan Lifecycle** (`ADR-0020`). | **Intentional divergence:** `gosling` is substantially ahead on planning safety and fast-model cost control. |
| **Voice & Remote** | `live_voice` (GPT-Live WebSocket voice conversations, `v1.52.0` #12093), `goose-roaming` (iroh P2P ACP, optional), `gateway` (Telegram + pairing). | `dictation` only; ACP server via `gosling serve`; no `roam`/`gateway`/`scheduler`/`recipe`. | Out of scope for `gosling`'s current workspace/research/coding mission. |

---

## 3. Upstream Features Worth Adopting in `gosling`

### Tier 1 — High Value & Strong Architectural Fit

1. **MCP Registry `server.json` Import & Discovery (`v1.61.0` #11934, `AGENTS.md`)**
   - **What it is:** Upstream is deprecating `servers.json` in favor of the official Model Context Protocol Registry (`server.json` format).
   - **Why `gosling` benefits:** Directly protects `documentation/GOOSE_COMPATIBILITY.md` from upstream catalog deprecation and modernizes extension onboarding.

2. **Live `models.dev` Catalog + OpenAI-Compatible `/v1/models` Context Window Discovery (`v1.53.0` #12560, `v1.64.0` #14122, `main` #13850, #14184)**
   - **What it is:** Fetches canonical model metadata (context windows, vision support, pricing tiers, reasoning capabilities) from `models.dev` with a compressed bundled fallback, plus `/v1/models` probing for OpenAI-compatible endpoints.
   - **Why `gosling` benefits:** Reduces maintenance burden for new models (Claude 5.5, GPT-6.x, Gemini 4, etc.), feeds accurate context limits into `gosling`'s Workspace model picker (`REQ-031`) and auto-compaction budget (`v1.2.4`), and complements `2026-10-17-model-context-window.md`.

3. **Security & Trust-Boundary Hardening Cherry-Picks**
   - **Sanitize Unicode tags in MCP tool definitions at discovery (`v1.64.0` #14059):** Prevents hidden prompt-injection characters in MCP tool schemas; pairs naturally with `ADR-0023`.
   - **Streamable-HTTP MCP redirect SSRF guard (`v1.53.0` #11501):** Blocks unsafe HTTP redirects during MCP client connections.
   - **MCP App proxy hardening (`v1.61.0` #13608, `v1.62.0` #13778):** Constant-time secret comparison and guest URL / `postMessage` origin scoping.
   - **Verified elicitation requester display in CLI & Desktop (`v1.62.0` #13922, #13926):** Shows *which* extension/server is requesting user input, reducing spoofing risk.
   - **Drop tool approval state from imported sessions (`v1.61.1`):** Prevents imported sessions from inheriting auto-execution grants (reinforces `gosling`'s `ADR-0023` import boundaries).
   - **Per-file lock + unique temp files for config writes (`main` #12989):** Eliminates concurrent-write races.

4. **Compaction, Context, and Provider Reliability Fixes**
   - **Claude/Opus compaction prompt compatibility (`v1.59.0` #13340, `v1.60.1` #13572):** Drops `<analysis>` scratchpad and rewords prompts that newer Claude/Opus models refuse as distillation.
   - **Odd tool-response filtering (`v1.64.0` #13920) & thinking-only turn recovery (`v1.61.0` #12499):** Prevents malformed tool histories and silent turn termination.
   - **Deliver subdirectory hints in tool results to preserve prompt cache (`v1.63.0` #14144) & avoid reloading ancestor hints (`v1.63.0` #13223):** Directly improves prompt-cache hit rates and token cost in coding sessions.
   - **Warn when reasoning consumes output-token budget (`v1.62.0` #11551):** Helps users diagnose truncated replies on reasoning models.
   - **Honor disabled extensions on session resume (`v1.62.0` #13958) & test MCP connections before saving (`v1.64.0` / `main` #14000):** Improves reliability of `Connections` and session restore.

5. **Resumable Delegates & Concurrency Bounds (`v1.56.0` #13015, #12946; `v1.59.0` #13106)**
   - **What it is:** Allows resuming failed, cancelled, or completed delegate subagents with a follow-up instead of starting from scratch, bounded by `GOOSE_MAX_CONCURRENT_SUBAGENTS`.
   - **Why `gosling` benefits:** Reduces wasted work in multi-step coding/research delegation while remaining compatible with `gosling`'s parent-snapshot authority (`CRIT-04`).

### Tier 2 — Medium Value (Worth Prototyping / Evaluating)

- **Context Window Report & Viewer (`v1.58.0` #10462) & Opt-in Context Relevance Operation (`v1.58.0` #12589):** Complements `gosling`'s Context History (`ADR-0021`) and `2026-12-13` execution-history selector/packet telemetry.
- **Hook Payload Extensions (`v1.50.1` `PreToolUseResult`/`tool_call_id`/`on_failure`; `v1.64.0` #13624 `PostToolUse` result + error):** Useful if `gosling` wants parity with external Open Plugins `hooks.json` specs, though `gosling` must preserve its planning-mode hook denial (`ADR-0020`).
- **Desktop UX Polish:**
  - Multiple chat attachments (`main` #13943)
  - Quoting selected conversation text into composer (`v1.53.0` #12536)
  - Self-contained HTML session export with interactive viewer (`v1.54.0` #11977)
  - Resizable Picture-in-Picture window for MCP Apps (`v1.53.0` #12417)
  - Collapse thinking blocks by default with a setting (`v1.58.0` #12660)
  - Bounded long conversation rendering (`v1.56.0` #12976) & IPC subscription cleanup (`v1.64.0` #14033)
  - ACP active-run status in `session/info` (`v1.62.0` #12095) and W3C `traceparent` propagation to MCP tool calls (`v1.55.0` #12697)
- **Lean ACP-only Sidecar Binary (`v1.53.0` #11961, `v1.63.0` #14117):** Could shrink `gosling` Desktop's bundled backend binary if CLI-only features are excluded from the Electron sidecar.
- **Post-quantum `rustls` key exchange (`v1.63.0` #14115):** Low-friction dependency/security upgrade.

### Tier 3 — Low Fit / Do Not Adopt

- **`oi-kit-*` crate adoption / `StateMachineServices` migration:** High rewrite cost; would require re-implementing `gosling`'s deeply integrated `ADR-0020` planning gate, `ADR-0023` skill-admission ceiling, workspace credential scoping, and turn-lease persistence. *(Study the state-machine pattern for `ARC-GSL-002`, do not adopt the crates directly.)*
- **`goose-roaming` (iroh P2P), `gateway` (Telegram), `live_voice` (GPT-Live), `oi-kit-local-inference` (llama.cpp/MLX), `scheduler`/`recipe`:** Explicitly outside `gosling`'s scope (`README.md`, `docs/INTENT.md`, `goose-comparison.md`).

---

## 4. Overlap with `gosling` Vision, Research Direction & TODOs

### 4.1 Vision (`README.md`, `docs/INTENT.md`, `docs/build/shell-productization/`)
- **Core alignment:** Both projects standardize on **ACP** (`@agentclientprotocol/sdk`) and **MCP** as the core extension/UI protocol.
- **Divergence:** Upstream's vision is an embeddable, cross-platform agent runtime (`oi-kit`, WASM, Python/Kotlin bindings, P2P roaming, voice). `gosling`'s vision is a **secure, repeatable, workspace-scoped local workbench** and **copy-free Project-Shell substrate** (`ADR-0010`–`0015`). Upstream's `oi-kit` work validates `gosling`'s earlier decision (`v1.2.5`) to standardize Desktop/UI communication on ACP and remove the duplicate REST/OpenAPI server.

### 4.2 Research Direction (`ADR-0016`, `ADR-0020`–`0023`, `2026-12-13-coding-agent-optimizations.md`)
- **`gosling` leads upstream** in **epistemic safety and provenance**:
  - Host-enforced, revision-hashed planning (`ADR-0020`) vs. upstream removing CLI planning mode.
  - Append-only Context Compaction History (`ADR-0021`) and Provenance-Safe Recall Brief (`ADR-0022`).
  - Turn-scoped, hash-verified Skill Admission ceilings (`ADR-0023`).
  - Deep Research dual-destination verification (`ADR-0016`).
- **Complementary upstream research:**
  - `v1.58.0` **Context Relevance Operation** (#12589) and **Context Window Viewer** (#10462) directly complement `gosling`'s `2026-12-13` `context_mgmt/{observation,selector,packet,telemetry}.rs` work.
  - `v1.63.0` **Prompt-cache-preserving subdirectory hints** (#14144) aligns with `gosling`'s `2026-12-13` token-efficiency measurements.

### 4.3 Open TODOs (`docs/TODO.md`, `2026-12-13` & `2026-12-20` logs)

| `gosling` TODO / Open Item | Upstream Goose Overlap | Recommendation |
|---|---|---|
| **`DOC-CMP-001` / `goose-comparison.md`** | Last checked `2026-09-16` (v1.50.1); upstream is now at **v1.64.0**. | Refresh `goose-comparison.md` and `README.md` matrix against v1.64.0 using this report's evidence. |
| **`GOOSE_COMPATIBILITY.md` (`servers.json`)** | Upstream `AGENTS.md` is retiring `servers.json` for MCP Registry `server.json` (`v1.61.0` #11934). | Add a TODO to support `server.json` discovery/import before `goose-docs.ai/servers.json` freezes or sunsets. |
| **`ARC-GSL-002`** (`gosling-providers` / `Agent` coupling) & **`2026-10-13` lifecycle/handoff** | Upstream extracted `ProviderManager` (`v1.55.0` #12745) and `StateMachineServices` (`v1.58.0` #12880). | Use upstream's `ProviderManager` + unrolled state-transition ideas as a design reference when decoupling `Agent`. |
| **`SUP-DISABLE-001/002`** (extension disable during restore/resume) | Upstream `v1.62.0` #13958 (*Honor disabled extensions on session resume*). | Inspect `#13958` to verify if any edge cases remain in `gosling`'s `SUP-DISABLE` repairs. |
| **`AUD-DAT-012`** (workspace lock contention) | Upstream `main` #12989 (*unique temp files and per-file lock for config writes*). | Compare `#12989` against `gosling`'s `WorkspaceStore` locking design. |
| **`WS-EXT-001` / Connections** | Upstream `main` #14000 (*test MCP connections before saving*) and `v1.52.0` #11908 (*start chat with no extensions when none selected*). | Adopt `#14000` test-before-save in `Connections` / Workspace extension config. |
| **Coding Agent Optimizations (`2026-12-13` follow-ups)** | Upstream `v1.63.0` #14144 (hints in tool results for prompt cache), `v1.58.0` #12589 (context relevance), `v1.56.0` #13015 (resumable delegates). | Evaluate `#14144` and `#13015` alongside `gosling`'s planned tool-free evidence delegate experiments. |

---

## 5. Recommended Action Plan (Non-Coding Next Steps)

1. **Immediate (Low-Risk, High-Protection):**
   - Update `documentation/docs/guides/goose-comparison.md` and `README.md` from `v1.50.1` to `v1.64.0`.
   - File a tracked TODO for **MCP Registry `server.json` migration** (`GOOSE_COMPATIBILITY.md` risk mitigation).
   - Cherry-pick high-signal security/provider fixes (`#14059` MCP Unicode tag sanitization, `#11501` SSRF redirect guard, `#13572`/`#13340` Claude compaction prompt fixes, `#13920` odd tool-response filter, `#14144` prompt-cache hint delivery).
2. **Near-Term (High User & Maintainer Leverage):**
   - Evaluate **`models.dev` live catalog + `/v1/models` context-window discovery** (`#12560`, `#14122`, `#13850`) to replace manual model metadata maintenance.
   - Evaluate **resumable delegate subagents** (`#13015`, `#13106`), **MCP connection test-before-save** (`#14000`), and **Desktop UX polish** (multi-attachment `#13943`, quote-to-composer `#12536`, HTML session export `#11977`, verified elicitation requester `#13922`).
3. **Defer / Avoid:**
   - Do not adopt `oi-kit-*`, `goose-roaming`, `live_voice`, `gateway`, or `oi-kit-local-inference`.
   - Preserve `gosling`'s `ADR-0020` planning lifecycle, `ADR-0023` skill-admission authority, `GOSLING_FAST_MODEL`, and workspace credential isolation.
