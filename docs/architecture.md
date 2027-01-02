# Module architecture discovery

FR-08 and the CLI contract in [PRODUCT.md](../PRODUCT.md) §5.

```sh
rhumbly architecture --level module --repo /path/to/repo
rhumbly architecture --level module --full --repo /path/to/repo
rhumbly architecture --rev HEAD --limit 40 --timeout 2500 --strict --format json
```

Run `rhumbly index` to publish the workspace generation. The command reads one
pinned generation and shares the same retrieval API with the MCP
`architecture` tool. The optional `--rev` resolves a Git commit and requires
it to match the published generation's revision. The generation may include
an indexed working-tree overlay. Only the currently published generation
can be selected.

## Graph and evidence

Every indexed file contributes to its immediate repository-relative parent
directory. Root-level files belong to `.`. Definitions and call sites
inherit the module of their file. These groupings are inferred suggestions
for exploring a codebase. Interpret them as directory-based views of the
pinned snapshot.

An edge points from the enclosing symbol's module to a possible target
definition's module. Intra-module calls and calls without a grounded target
contribute no edges. The shared call resolver supplies the certainty:
`candidate` for name matches and `inferred` for supported syntactic evidence.
Each observed call-site/target pair contributes once to its edge. Counts
preserve both certainty classes. Each edge includes the first evidence
sample per present class, with the versioned resolver and the call and target
paths, BLAKE3 hashes, half-open byte ranges, and extractors. The envelope's
revision applies to both anchors.

Cycles are multi-module strongly connected components found with iterative
Kosaraju traversal. Each cycle lists its members in lexical order. An
entrypoint is a returned module with zero incoming edges, including isolated
modules. Fan-in and fan-out list modules with nonzero degree, in descending
degree order with path order as the tiebreaker. These properties describe
the returned graph. Truncation, coverage gaps, and call ambiguity can affect
them.

## Freshness and bounds

`fresh` means the workspace paths and file evidence matched and extraction
coverage was complete. `partial` means freshness or extraction coverage
was incomplete. `stale` means the published revision, path set, or file
evidence differed from the worktree. In a stale report, module counts
describe the published snapshot and call evidence comes from files whose
bytes still match it. `unavailable` means no published snapshot could be
read. Strict mode fails for stale or unavailable data, incomplete workspace
verification, or missing extraction attempts.

A stale report gives any known counts of added, modified and deleted files in a notice. A partial report gives its reason in compact output and in JSON. It names
example paths when available.

Without an explicit `--limit`, the default compact summary analyses up to 256
modules and edges. With an explicit `--limit`, with `--full`, or in JSON and
JSONL, `--limit` defaults to 50 and bounds modules and edges independently, up
to the hard cap of 256. When modules are cut, the first compact line and
`notices` in JSON say how many are shown, `coverage.modules` holds the total,
and the compact summary counts line notes `at least`. Cycles, entrypoints and
fan counts then describe only those shown: the summary marks them `so far` and
leaves out a count of zero, because the missing dependencies can hide some. The view keeps modules in path order
and admits edges in call scan order, then emits edges sorted by source and
target.
The command limits the snapshot to 25,000 files, verification to 512 MiB,
paths to 512 bytes, and call scans to 20,000 sites overall and 512 per
file, with bounded target lookups. An oversized snapshot returns its
metadata and a `file_cap` reason. Evidence counts on truncated reports
are counts of examined evidence.

`--timeout` uses milliseconds and defaults to 10,000. The deadline
interrupts SQLite work and is checked between filesystem reads and scan
steps. A timeout reports `query_timeout` in a non-strict result, with
derived graph summaries omitted if the graph scan was interrupted.

## Output

The `rhumbly.architecture.v1` envelope contains `level`, `grouping`,
`generation`, `revision`, `freshness`, `coverage`, `modules`, `edges`,
`cycles`, `entrypoints`, `fan_in`, `fan_out`, and `truncation`.
`truncation.truncated` and its sorted `reasons` describe caps,
timeouts, and scan omissions. `coverage` records workspace verification
and extraction and call-scan counts. JSONL emits one complete envelope per
line. Compact output prints a summary of module, dependency (noting name-only
edges), cycle and entrypoint counts, up to 8 largest modules by source files
(folders with none are counted on a `without code:` line; each JSON module has
`files` and `code_files`), 5 most-used
modules, 5 modules that use the most others, up to 3 longest cycles (3 modules
each), and up to 5 entrypoints. Pass `--full` for the complete compact listing
of every module, dependency, cycle, entrypoint, fan-in and fan-out (`--full` is
accepted with `--format json` and changes nothing).
Results go to stdout and diagnostics to stderr.
