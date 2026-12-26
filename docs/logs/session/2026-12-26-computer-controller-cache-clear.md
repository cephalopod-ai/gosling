# Computer-control cache clear, 2026-12-26

Repairs **NEG-GOS-001**, the only Critical finding in the [2026-12-13 audit](../../archive/cloud/2026-12-13-aggregated-code-audit.md).

- **Defect.** When the platform cache location could not be found, the computer-control extension used the system temporary root as its cache. The `cache` tool's `clear` command then removed that whole directory, including other programs' files. `view` and `delete` were confined to the same root, so they could also reach any file in it.
- **Selection.** The fallback is now a new private directory under the temporary root. A cache that cannot be created keeps its resolved path and does not fall back.
- **Clear.** The cache is refused if it is, or contains, the temporary root or the home folder, whichever path selected it. Otherwise it is moved aside, replaced by an empty directory, then removed. A failed removal leaves the cache empty and reports where the old files are.
- **Tests.** `cache_dir_tests` in `crates/gosling-mcp/src/computercontroller/mod.rs` cover lookup failure, the normal path, creation failure, a refused protected directory and a link to one. Each uses a stand-in root with another program's file and checks that it survives.
- **Limits.** Each process that hits the fallback leaves its own cache directory in the temporary root; nothing removes it automatically. The tests did not run on Windows or Linux. CON-GOS-007, about cache file names, is still open.
