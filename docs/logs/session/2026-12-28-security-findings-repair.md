# Security findings repair, 2026-12-28

Repairs a supplied five-lens security audit summary of `fea9777ee`. Each item was rechecked against source. The per-lens reports were not available, so only items named in the summary were assessed.

## Repaired

| Audit ID | Defect | Repair |
| --- | --- | --- |
| SEC-GOS-103, CSEC-GOS-006 | LLM request logs kept conversations unredacted. | Each logged line passes through the redactor that session export uses. A secret split across two streamed chunks can still be missed. |
| SEC-GOS-102, LLM-GOS-005 (dispatch part) | Auto mode approved a pending call unless the prompt had a message. | An approval demand from any inspector other than the permission baseline now holds, with or without a message. No current path was shown to reach this. |
| SEC-GOS-104, CSEC-GOS-001, CSEC-GOS-002, SECN-GOS-001, CORS | The OIDC proxy skipped checks when variables were unset, budgeted per token, accepted a missing `iat`, echoed claims and allowed any origin. | Required variables must be set, budgets follow the workflow run, `exp` and `iat` must be numbers, error text is fixed, and CORS is off unless `CORS_ORIGIN` is set. |
| SEC-GOS-108 | The Ask AI bot followed links out of `ui/` and `crates/`. | The link target is held to the same rule, and search skips links. |
| SEC-GOS-107, RST-PUBLISH-002 | `download_cli.sh` extracted into a guessable directory. | It uses `mktemp -d`. |
| RST-ACTIONS-001 (part) | The test finder's agent step could read the write token from the checkout. | The checkout no longer stores it. The container still runs as root and the job still holds write permission. |
| Workflow interpolation | Inputs and a branch name were pasted into script text. | They are passed as environment variables. |

The proxy changes take effect only when the Worker is redeployed. A run that makes more than `MAX_REQUESTS_PER_TOKEN` requests across several tokens now gets `429`.

## Not changed

- **SEC-GOS-101, LLM-GOS-001, LLM-GOS-003.** Autonomous mode approving tools without prompting, including extension management and a saved Ask Before, is the decision recorded in `86dcb031c` and pinned by tests. The escalation described for SEC-GOS-101 does not hold: `manage_extensions` refuses subagent sessions, and only an Auto session can delegate.
- **LLM-GOS-002, LLM-GOS-004.** Repository hint files reaching the model, and the instruction not to mention compaction, are product behavior.
- **CSEC-GOS-004.** The network check reads literal destinations. Requiring approval whenever none is found would prompt for ordinary commands such as `git push`, including in Autonomous mode.
- **SEC-GOS-106.** The installers already say when provenance is unverified and accept `GOSLING_REQUIRE_PROVENANCE=true`. Making `gh` mandatory is a release decision.
- **SECN-GOS-002, SECN-GOS-005, SECN-GOS-007.** The secret stays in the URL fragment, Flatpak keeps home access, and the proxy has no path allowlist. Each needs a design choice.
- Dependabot auto-merge scope, single code owner and the tracked `ui/desktop/.env` (configuration keys only) are left to the owner.

One item that depends on repository settings was reported to the owner directly.

## Validation

- `cargo clippy -p gosling --all-targets -- -D warnings` passes. `cargo test -p gosling --lib`: 2,553 passed, 4 ignored, with `RUST_MIN_STACK=8388608`. Other crates and integration tests were not run.
- OIDC proxy: 16 tests pass in a scratch copy with freshly resolved dependencies.
- Bot: a scripted link check refused an escaping link and allowed ordinary paths. The bot was not run.
- Workflows parse as YAML and `download_cli.sh` passes `bash -n`. Neither was run.
