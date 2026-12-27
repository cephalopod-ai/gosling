# Canonical Model System

Provides a unified view of model metadata (pricing, capabilities, context limits) across different LLM providers. 
Normalizes provider-specific model names (e.g., `claude-3-5-sonnet-20241022`) 
to canonical IDs (e.g., `anthropic/claude-3.5-sonnet`).

## Runtime metadata

The host can refresh [models.dev](https://models.dev/api.json) during model discovery.
`CanonicalModelRegistry::current()` reads the validated snapshot for the host's
runtime paths. It falls back to `bundled()` without making a network request.
Gosling retains its trusted provider definitions and curated request contracts.
The public feed supplies model metadata only.

The offline build compresses `data/canonical_models.json` into Cargo's output
directory. `data/compatibility_models.json` preserves six retired IDs from the
snapshot at `8bdf783e7` for existing sessions. Compatibility entries do not
appear in recommendations unless the active catalog lists them again.

## Refresh the bundled snapshot

Run the maintainer tool from the repository root when intentionally updating the
checked-in snapshot. It writes `canonical_models.json` and `provider_metadata.json`
under `crates/gosling-providers/src/canonical/data`. Review provider origins and
authentication settings before committing those files.

```bash
cargo run -p gosling --features rustls-tls --bin build_canonical_models
```

Pass `-- --do-check` to also query configured providers and write
`canonical_mapping_report.json`. A provider that cannot be queried keeps its
previous entries and is listed under `unchecked_providers`. Normal builds and runtime refreshes leave the
source files untouched.
