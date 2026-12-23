# Documentation inventory

Date: 2026-12-22

Consolidated 2026-12-22: this record supersedes `documentation/DOCUMENTATION_INVENTORY.md` (removed); it merges the engineering-surface inventory (2026-09-15, focused refresh 2026-09-29) and the documentation-surface inventory (run 2026-08-23, focused refresh 2026-09-29, comparison refresh 2026-12-20) into one canonical record. Other rows retain their original evidence dates; this is not a new repository-wide audit.

This inventory follows the repository's existing documentation layout. User-facing
site content lives under `documentation/`; engineering, architecture, audit,
governance, and session evidence lives under `docs/`.

## Repository root and engineering surfaces

| Path | Type | Status | Owner/Authority | Last evidence | Action |
|---|---|---|---|---|---|
| `README.md` | Root overview | current | Repo root | Updated 2026-12-20; 2026-09-29 source version, repair summary, and installed launch evidence | Compares Goose v1.64.0 with gosling v1.6.0 source, preserves the separate September 29 local 1.4.0 installation record, and stays concise with procedures routed outward. |
| `CONTRIBUTORS.md` | Attribution boundary | current | Repo root | Created 2026-07-20 | Preserve inherited authorship while explaining the independently maintained fork boundary. |
| `AGENTS.md` | Agent/developer instructions and operating contract | canonical | Repo root / repository maintainers | 2026-08-27 authority read (reviewed 2026-07-03) | Preserve required clauses literally. |
| `GOVERNANCE.md` | Governance | removed | Project governance | Removed 2026-07-04 | Deleted: was upstream goose's LF Projects/AAIF governance charter with names swapped, falsely implying this unaffiliated fork is LF/AAIF-governed. No replacement written; add a fork-specific governance page if/when this project has outside contributors. |
| `CONTRIBUTING.md` | Contributor guide | current | Repo root | Discovered 2026-07-03 | Keep as contribution authority; not deeply audited in this pass. |
| `SECURITY.md` | Security policy | current | Repo root | Discovered 2026-07-03 | Keep as security authority; not deeply audited in this pass. |
| `CUSTOM_DISTROS.md` | Distribution guide | current | Repo root | Discovered 2026-07-03 | Keep as canonical custom-distribution guidance. |
| `BUILDING_LINUX.md` | Build guide | current | Repo root | Discovered 2026-07-03 | Keep linked from root README. |
| `BUILDING_DOCKER.md` | Build guide | current | Repo root | Discovered 2026-07-03 | Keep linked from root README. |
| `RELEASE.md` | Release process | 1.6.0 source baseline | Release owner | Updated 2026-09-29 against 1.4.0; baseline reconciled to workspace 1.6.0 on 2026-12-22 | Separates local packaging/launch from the maintainer's release-target and publication decisions. |
| `RELEASE_CHECKLIST.md` | Release gate | active for 1.6.0 source | Release owner | Updated 2026-09-29 against 1.4.0; baseline reconciled to workspace 1.6.0 on 2026-12-22 | Checkboxes remain open; local evidence does not complete the signed-release matrix, and local build/launch does not close publication gates. |
| `plan.md` | Engineering master plan | archived 2026-12-22 | Repo root → `docs/archive/plan.md` | Archived 2026-12-22 | Moved to `docs/archive/plan.md`; retained for provenance only. `docs/TODO.md` is the current backlog. |
| `ui/desktop/README.md` | Developer setup | current in focused scope | Manifests, justfile, Forge and install evidence | 2026-09-29 arm64 package/reinstall; Linux path correction and removed-script cleanup | Documents prerequisites, tested arm64 packaging/checks and source-reviewed platform paths; recheck prerequisites and platform commands when build configuration changes. |
| `docs/INDEX.md` | Engineering-doc index | canonical | Repository maintainers | 2026-09-29 install log and current build-note links | Keep current as repo-local surfaces change. |
| `docs/architecture.md`, `docs/architecture/`, `docs/adr/` | Architecture and decisions | current | Accepted ADRs and source | 2026-09-15 plan/Context History/Recall Brief sections and schema v36 correction | Distinguish current, intended, and historical claims. |
| `docs/TODO.md` | Repository backlog | canonical | Repository maintainers | 2026-09-29 focused repair/install reconciliation | Keep as the source of truth and current backlog (plan.md archived 2026-12-22); mirror only active items. |
| `docs/polish/` | Governance evidence | dated | Dated run evidence | 2026-09-29 focused ledger/inventory/report refresh; 2026-12-22 consolidation pass | Refresh ledgers without rewriting historical reports. |
| `docs/polish/documentation-inventory.md` | Stewardship inventory | canonical (consolidated 2026-12-22) | governance-doc-stewardship | Consolidated 2026-12-22 | Single canonical inventory; supersedes the removed `documentation/DOCUMENTATION_INVENTORY.md`. Keep linked from `docs/INDEX.md` and `documentation/INDEX.md`. |
| `docs/polish/structure-compliance.md` | Stewardship compliance record | canonical (consolidated 2026-12-22) | governance-doc-stewardship | Consolidated 2026-12-22 | Single canonical structure-compliance record; supersedes the removed `documentation/STRUCTURE_COMPLIANCE.md`. Keep linked from `docs/INDEX.md` and `documentation/INDEX.md`. |
| `docs/logs/session/` | Session records | historical | Original run evidence | Through 2026-09-29 | Retain flat dated files; do not use as current truth without reconciliation. |
| `docs/logs/session/2026-12-20-upstream-adaptations.md` | Engineering record | selected 1.6.0 source changes | Engineering | Dated 2026-12-20 | Covers the registry, model discovery, delegation, Desktop changes and focused checks. |
| `docs/cloud/` | Current playtest and assessment records | historical plus dated addenda | Original audit evidence | September 27 campaign and September 29 repair addendum; 2026-12-13 aggregated code audit moved to `docs/archive/cloud/` on 2026-12-22 | Preserve original card outcomes; normal install is not a full replay. |
| `docs/archive/` | Superseded audits, campaigns and plans | historical | Indexed by `LEDGER.md` | 2026-12-22 archive pass (`plan.md`, `cloud/2026-12-13-aggregated-code-audit.md`) | Open only for provenance. |
| `.architecture/*.yaml` | Architecture registry | current | Registry rules in `.architecture/README.md` | 2026-09-15 Context History component registration | Register new ownership, dependency, or privilege boundaries in the same change. |
| `.giles/`, `.giles/*.yaml` | Advisory governance state / generated governance metadata | blocked / stale | Giles, advisory under `AGENTS.md` | July 2026 failed audit; observed 2026-07-20 | Latest audit is blocked by a Giles internal uniqueness-constraint crash; leave advisory artifacts unchanged, do not add a repository workaround, and do not promote or edit until a fresh successful scan. |
| `.github/workflows/` | CI/test evidence | current | GitHub Actions | Discovered 2026-07-03 | Use as source for future test ledger. |
| `.dory/` | Session memory/checkpoints | local-only operational state | Local agent memory | Decided 2026-08-27 | Keep ignored; it is not canonical evidence and must not feed documentation automatically. |

## User-facing documentation surfaces

| Path | Type | Status | Owner/Authority | Last evidence | Action |
|---|---|---|---|---|---|
| `documentation/README.md` | Docs-site workflow | canonical | Docusaurus docs | Reviewed 2026-07-03 | Keep as local docs build/readme. |
| `documentation/INDEX.md` | Documentation index / user-doc index | canonical, current | Documentation governance / repository maintainers | Updated 2026-12-20 (comparison and 1.6.0 change record); 2026-09-29 repair/install evidence | Retain as the Docusaurus manual entry point; links the comparison and 1.6.0 change record alongside dated build notes and installation evidence. |
| `documentation/AGENTS.md` | Documentation style guide | canonical | Docusaurus docs | Reviewed 2026-07-03 | Enforce lowercase `gosling` in docs edits. |
| `documentation/sidebars.ts` | Docs navigation config | canonical | Docusaurus docs | Reviewed 2026-07-03 | Autogenerated sidebar is active. |
| `documentation/package.json` | Docs validation/build scripts | canonical | Docusaurus docs | Reviewed 2026-07-03 | Source of docs commands: `build`, `test`, `typecheck`. |
| `documentation/docs/` | User manual | current in focused scope | Source, tests, and maintainers | 2026-09-29 installation/update, workspace, notifications, backend and isolation guidance | Other manuals retain their existing evidence; review when their behavior changes. |
| `documentation/docs/getting-started/` | User docs | current in focused scope | Docusaurus docs | Updated 2026-09-29 | Installation distinguishes 1.4.0 local build/launch evidence from unverified download and platform paths. |
| `documentation/docs/guides/` | User guides | current | Docusaurus docs | Discovered 2026-07-03 | Keep as primary feature guide section. |
| `documentation/docs/guides/goose-comparison.md` | Feature comparison | current dated source comparison | Documentation governance | Checked 2026-12-20 | Pins Goose v1.64.0 and gosling v1.6.0 source, links feature evidence and records refresh steps. |
| `documentation/docs/guides/goose-v1-47-compatibility.md` | Compatibility guide | historical import snapshot | Documentation governance | Marked historical 2026-09-08 | Preserves the gosling v1.1.0 Git branch, static OAuth, and recent-model import record. |
| `documentation/docs/guides/workspaces.md` | User guide | current in focused scope | Desktop source | Updated 2026-09-29 | Clarifies storage, startup/picker grants, preview selection, backend state and workspace extension defaults. |
| `documentation/docs/guides/updating-gosling.md` | Update manual | current in focused scope | Build/install evidence | Updated 2026-09-29 | Separates embedded/global backends; gives a local reinstall procedure preserving user data. |
| `documentation/docs/gosling-architecture/` | Architecture docs | current | Docusaurus docs | Discovered 2026-07-03 | Review naming during branding/provenance audit. |
| `documentation/docs/mcp/` | MCP extension docs | current | Docusaurus docs | Discovered 2026-07-03 | Large category; maintain through generated/autogenerated sidebar. |
| `documentation/docs/troubleshooting/` | Troubleshooting docs | current in focused scope | Desktop and compaction source | Updated 2026-09-29 | Adds backend failure/reconnect guidance and marks the old provider-owned countdown defect as repaired. |
| `documentation/docs/tutorials/` | Tutorials | current | Docusaurus docs | Discovered 2026-07-03 | Keep as learning/task-oriented docs. |
| `documentation/docs/experimental/` | Experimental docs | current | Docusaurus docs | Discovered 2026-07-03 | Keep clearly marked experimental. |
| `documentation/docs/release-notes/v0.0.6.md` | Release notes | historical | Release archive | Preserved 2026-07-20 | Do not rewrite as current v1.0.0 evidence. |
| `documentation/docs/release-notes/v1.0.0.md` | Release notes | historical | Release owner | Reviewed 2026-08-23 | Preserve as a point-in-time record; do not treat it as the current release target. |
| `documentation/docs/release-notes/v1.1.0.md` | Release notes | candidate, unpublished | Release owner | Created 2026-08-23 | Derive final claims and validation from the candidate commit before publication. |
| `documentation/docs/release-notes/v1.2.1.md` | Source notes | publication claim corrected | Release owner | GitHub readback 2026-09-08 | No v1.2.1 release was listed; preserve the feature record without claiming published assets. |
| `documentation/docs/release-notes/v1.2.2.md` | Local build notes | preceding local build | Release owner | Updated 2026-09-08 | Outputs repository filter; local macOS build/install evidence is distinct from publication. |
| `documentation/docs/release-notes/v1.2.3.md` | Local build notes | preceding local build | Release owner | Updated 2026-09-08 | Copy contents, output history, timestamps, workspace readiness, and modal/scratch fixes; scoped validation and local installation. |
| `documentation/docs/release-notes/v1.2.4.md` | Release notes | published release | Release owner | GitHub readback 2026-09-09 | Published release named v1.2.4 is attached to `release_v1.2.4`; a separate `v1.2.4` tag points to the same source commit. |
| `documentation/docs/release-notes/v1.2.5.md` | Source-candidate notes | historical | Release owner | Updated 2026-09-13 | Retains the handoff, recovery, composition, ACP cleanup and earlier repair/install record. |
| `documentation/docs/release-notes/v1.3.0.md` | Source notes | preceding source baseline | Release owner | Updated 2026-09-27 | Retains website-login, folder-approval and handoff changes. |
| `documentation/docs/release-notes/v1.4.0.md` | Source/local build notes | historical | Source and dated validation | Created 2026-09-29 | Desktop fixes, regression evidence, successful local launch and remaining native/release gaps. |
| `documentation/docs/release-notes/v1.5.0.md` | Source notes | preceding source baseline | Source and dated validation | Dated 2026-10-12 | Records the October version, repairs and validation limits. |
| `documentation/blog/` | Blog posts | historical | Docusaurus blog | 102 tracked blog markdown files counted 2026-07-03 | Treat as historical unless explicitly updating a post. |
| `documentation/automation/` | Docs automation | current | Docusaurus docs tooling | Discovered 2026-07-03 | Keep separate from user-facing docs. |
| `documentation/src/pages/prompt-library/data/prompts/` | Prompt-library data | generated/current | Docusaurus app pages | 46 tracked prompt JSON files counted 2026-07-03 | Exclude from generic TODO scans unless auditing prompt content specifically. |

No duplicate user manual, specification, or architecture tree was created. The
existing repository-specific layout takes precedence over generic stewardship
directory defaults.

## Evidence Summary

- The 2026-07-03 tracked-file counts in the prior inventory were not recomputed during this focused release-documentation pass.
- The 2026-12-22 consolidation merged the documentation-surface inventory into this canonical record; `documentation/DOCUMENTATION_INVENTORY.md` was removed and its unique rows, evidence notes, and dispositions are preserved above.
- Canonical release-process surfaces are README, `RELEASE.md`, `RELEASE_CHECKLIST.md`, `docs/TODO.md` (current backlog; `plan.md` archived 2026-12-22 at `docs/archive/plan.md`), and the release-notes archive.
- The 2026-07-20 live report executed all 110 scenario cards and retains its original outcome plus a repair-closure appendix; it is linked rather than summarized as a clean full replay.
- The September 13 record had 1.2.5 source and a local package blocked before rendering in macOS Keychain; it remains historical evidence. The September 29 1.4.0 rebuild/reinstall passed normal GUI/backend launch, signature and hash checks. The install record (off-repository log `2026-09-29-gui-install-documentation.md`) records its exact scope.
- The September 9 GitHub readback recorded the release named v1.2.4 on `release_v1.2.4`; preserve that history. Publication/download status was not checked in this refresh and is not inferred from source or local installation.

## Stale / Conflicting / Unknown Areas

- `GOVERNANCE.md` was removed 2026-07-04 (see row above). A follow-up rebrand audit (2026-07-04) swept `documentation/docs/**` for the same upstream governance/AAIF-affiliation pattern ("AAIF", "Agentic AI Foundation", "LF Projects", "Linux Foundation") and found zero hits — this item is resolved.
- The active documentation TODO is `documentation/TODO.md`; validation evidence is in `docs/polish/test-ledger.md`. The earlier missing-ledger observations are superseded.
- `.giles/` now exists, but its latest structural audit is blocked by an internal Giles crash and is not authoritative evidence of release readiness.
- `.dory/` is ignored local operational state. Durable evidence is recorded
  explicitly in reviewed, committed repository logs rather than imported from
  transient agent memory.

## Recommended Disposition

1. Maintain the existing `docs/polish/test-ledger.md`; avoid a duplicate documentation test ledger.
2. Maintain `documentation/TODO.md` for documentation-specific follow-ups.
3. Keep `.dory/` local-only; add durable summaries only as explicit reviewed
   repository logs.
4. Keep `documentation/INDEX.md` in sync when adding or relocating major docs/governance artifacts.
5. Complete the release gates for the selected version before publication; a local build/version bump does not complete `RELEASE_CHECKLIST.md`.
