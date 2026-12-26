# Computer-control cache, 2026-12-26

Repairs **NEG-GOS-001**, the only Critical finding in the [2026-12-13 audit](../../archive/cloud/2026-12-13-aggregated-code-audit.md).

- **Defect.** When the platform cache location could not be found, the computer-control extension used the system temporary root as its cache. The `cache` tool's `clear` command then removed that whole directory, including other programs' files. `view` and `delete` were confined to the same root, so they could also reach any file in it.
- **Selection.** The fallback is now a new private directory under the temporary root. A cache that cannot be created keeps its resolved path and does not fall back.
- **Clear.** The cache is refused if it is, or contains, the temporary root or the home folder, whichever path selected it. Otherwise it is moved aside, replaced by an empty directory, then removed. A failed removal leaves the cache empty and reports where the old files are.
- **Tests.** `cache_dir_tests` in `crates/gosling-mcp/src/computercontroller/mod.rs` cover lookup failure, the normal path, creation failure, a refused protected directory and a link to one. Each uses a stand-in root with another program's file and checks that it survives.
- **Limits.** Each process that hits the fallback leaves its own cache directory in the temporary root; nothing removes it automatically. The tests did not run on Windows or Linux.

## Cache file names (CON-GOS-007)

- **Defect.** Every server instance named its cache files from the time in seconds and a counter that started at zero. Gosling starts a separate instance per session, so two sessions saving output in the same second wrote to the same file, and `fs::write` replaced the first one's bytes.
- **Files Gosling writes.** Web pages and script output now get a random part in their names and are created exclusively; on a name collision `tempfile` picks another. They are readable only by the owner, as `tempfile` creates them.
- **Screenshots.** peekaboo writes these itself, so each capture gets a new folder of its own, which also holds the `_annotated` copy.
- **Clear stays global.** It removes every instance's files, as the tool describes. Other sessions may still list those files as resources; resources carry no stored content, so nothing stale is returned.
- **Tests.** `cache_path_tests` writes 16 payloads at once into one shared folder and reads each back unchanged. On macOS it also checks that two captures get separate empty folders.
