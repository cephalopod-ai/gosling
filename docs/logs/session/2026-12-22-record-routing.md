# Provider and archive checks, 2026-12-22

- At `c9e51e190`, picker filtering retains the legacy routing test cases. Formatting, 527 provider library tests and Clippy with warnings denied passed locally.
- [PR 86](https://github.com/cephalopod-ai/gosling/pull/86) also reported cargo-machete installation, Windows pnpm and Linux shell startup failures. Provider tests do not cover these jobs.
- The [archive ledger](../../archive/LEDGER.md) distinguishes five relocated copies from their originals. All 146 original hashes were recoverable. Preserve both digests when fixing links in a copy.
