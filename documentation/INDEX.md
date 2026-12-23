# documentation index

This file is the durable map for the repository's documentation surface.

## authority and governance

- [repository instructions](../AGENTS.md)
- [architecture registry](../.architecture/README.md)
- [documentation style guide](./AGENTS.md)
- [root overview](../README.md)
- [docs-site workflow](./README.md)
- [structure compliance](../docs/polish/structure-compliance.md)
- [documentation inventory](../docs/polish/documentation-inventory.md)

## user-facing docs

- [quickstart](./docs/quickstart.md)
- [getting started](./docs/getting-started/)
- [installation](./docs/getting-started/installation.md) and [updating/reinstalling](./docs/guides/updating-gosling.md)
- [guides](./docs/guides/)
- [creating plans](./docs/guides/context-engineering/creating-plans.md)
- [session handoff](./docs/guides/sessions/session-handoff.md)
- [smart context management and Context History](./docs/guides/sessions/smart-context-management.md)
- [gosling CLI commands](./docs/guides/gosling-cli-commands.md)
- [workspaces guide](./docs/guides/workspaces.md)
- [website logins](./docs/guides/website-logins.md)
- [dedicated email](./docs/guides/dedicated-email.md)
- [Goose and gosling feature comparison](./docs/guides/goose-comparison.md) — Goose v1.64.0 / gosling v1.6.0 source, checked 2026-12-20
- [historical Goose v1.47 compatibility record](./docs/guides/goose-v1-47-compatibility.md)
- [troubleshooting](./docs/troubleshooting/)
- [v1.0.0 release notes](./docs/release-notes/v1.0.0.md)
- [v1.1.0 candidate notes](./docs/release-notes/v1.1.0.md)
- [v1.2.1 source notes](./docs/release-notes/v1.2.1.md)
- [v1.2.2 local build notes](./docs/release-notes/v1.2.2.md)
- [v1.2.3 local build notes](./docs/release-notes/v1.2.3.md)
- [v1.2.4 release notes](./docs/release-notes/v1.2.4.md)
- [v1.2.5 source-candidate notes](./docs/release-notes/v1.2.5.md)
- [v1.3.0 source notes](./docs/release-notes/v1.3.0.md)
- [v1.4.0 source and local build notes](./docs/release-notes/v1.4.0.md)
- [v1.5.0 source notes](./docs/release-notes/v1.5.0.md)
- [Selected v1.6.0 source changes and checks](../docs/logs/session/2026-12-20-upstream-adaptations.md)
- [release-note archive](./docs/release-notes/)
- [tutorials](./docs/tutorials/)
- [experimental](./docs/experimental/)
- [mcp catalog](./docs/mcp/)
- [architecture docs](./docs/gosling-architecture/)

## site content and publishing

- [blog](./blog/README.md)
- [automation](./automation/README.md)
- [sidebar config](./sidebars.ts)
- [docusaurus config](./docusaurus.config.ts)

## release and validation

- [release process](../RELEASE.md)
- [release checklist](../RELEASE_CHECKLIST.md)
- [current engineering TODO](../docs/TODO.md)
- [documentation TODO](./TODO.md)
- [test ledger](../docs/polish/test-ledger.md)
- 2026-09-29 GUI reinstall and documentation refresh (off-repository log `2026-09-29-gui-install-documentation.md`)
- 2026-09-29 Desktop repair continuation (off-repository log `2026-09-29-remaining-playtest-repairs.md`)
- [2026-09-27 live 127-card playtest](../docs/cloud/2026-09-27-live-all-scenarios-playtest.md)
- [2026-09-13 live 127-card playtest](../docs/archive/cloud/2026-09-13-live-all-scenarios-playtest.md)
- [2026-09-13 consolidated audit repair](../docs/archive/cloud/2026-09-13-consolidated-audit-repair.md)
- [110-card live playtest and repair closure](../docs/archive/cloud/2026-07-20-live-all-scenarios-playtest.md)
- [test scenario cards](../docs/test_scenarios/)

## stewardship notes

- User-facing site content is canonical under `documentation/`; engineering,
  architecture, audit, governance, and session evidence is canonical under
  `docs/`.
- Root `README.md` is the product entry point; `documentation/README.md` is the docs-site build and publishing guide.
- Session-share deep links are documented with the `gosling://` scheme only. Legacy `goose://` share-link compatibility is not part of the current docs contract.
- Durable documentation governance artifacts live in `../docs/polish/` as point-in-time records rather than a full log/archive program.
- The [Rust workspace](../Cargo.toml) and [Desktop package](../ui/desktop/package.json) declare `1.6.0`. The [September 29 build notes](./docs/release-notes/v1.4.0.md) record a successful local macOS arm64 launch of `1.4.0`. Verify publication, notarization and updater readiness separately through the release page and [release process](../RELEASE.md).

## follow-up disposition

- The durable test ledger and scoped documentation TODO now exist and are linked
  above without replacing their source reports.
- `.dory/` is ignored local operational state, not canonical documentation or
  repository evidence. Durable evidence must be written explicitly to a
  reviewed, committed repository log.
