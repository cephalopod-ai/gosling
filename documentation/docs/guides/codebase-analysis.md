---
title: Codebase Analysis
sidebar_label: Codebase Analysis
description: Find definitions, candidate callers, tests, and configuration in your workspace
sidebar_position: 111
---

The [Developer extension](/docs/mcp/developer-mcp) includes `analyze` for normal coding sessions. Ask gosling to “Find the definition of refreshSession and its callers under src, then show the nearby tests.” The tool searches the current workspace without running the project or modifying files. Planning sessions use their existing workspace tools.

## Choose a search

| Operation | What to look for |
| --- | --- |
| `locate_symbol` | Named definitions and candidate Rust implementations |
| `find_references` | Uses of a name outside its definition |
| `trace_callers` | Calls to the name and their enclosing symbols when available |
| `trace_dependencies` | Calls inside the named definition and imports matching the query |
| `find_related_tests` | Matches in likely test paths or test functions |
| `trace_configuration` | Definitions and uses of a configuration key |
| `assess_change_impact` | Potentially affected definitions, references, calls and tests |
| `locate_issue` | Lines matching words in a short issue description, ignoring case |

Use an exact, case-sensitive name for symbol searches. For example, gosling can send this request to `analyze`.

```json
{
  "operation": "trace_callers",
  "query": "refreshSession",
  "path": "src",
  "max_results": 10
}
```

## Read the evidence

Each anchor includes a workspace-relative path, one-based line range, excerpt, relationship, evidence type and SHA-256 of the source file. Rust, TypeScript and TSX use Tree-sitter syntax. Other file types use lexical matches. A name can refer to different implementations. Check the source before changing a caller or treating a related test as coverage.

To revisit a result, pass the same `root_id`, the individual file as `path`, and its `content_sha256` as `expected_content_sha256`. If the file changed, search again. A hash applies to that one file at read time.

## Narrow large searches

The default root is `primary`. Use a relative path inside a configured workspace root. Scoped reads apply protected-path checks, ignore rules and credential redaction. Files must be UTF-8 text up to 1 MiB each.

The candidate search is limited to 100 hits, 10,000 files and 16 MiB. Analysis has a two-second time budget and a separate 16 MiB source budget. It returns up to 20 anchors by default, with `max_results` from 1 to 50. Check `partial` and `limits` before interpreting an empty or short result. Retry in a smaller directory or a specific file if a limit was reached.

## Resume an interrupted check

A successful call can still return partial evidence. gosling keeps the readable report and records bounded coverage details for that call, including the limits and the revisions of individual files. A legacy text-only analysis has unknown coverage. A narrower search may help diagnose a failure, but closing it requires a complete, applicable retry of the matching operation.

When you resume, check the historical request for outstanding steps such as a second review. Check the files again under the saved roots. A later Developer edit or a newly observed revision can invalidate an earlier conclusion. Handoff itself does not read your files.

In a normal host-managed session, ask gosling to recover the diagnostic by its message ID with `session_read_tool_output`. The tool requires a unique retained result and matching local operation in this session or its handoff lineage. It reports the observation separately from the redacted text page. Missing or imported records cannot prove local execution. Recovery grants no permission to repeat an operation.
