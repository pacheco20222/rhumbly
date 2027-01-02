# Graph queries

`rhumbly query` runs read-only Cypher over one published graph generation (FR-04, PRODUCT.md §5). CLI and MCP use the same graph projection. The daemon can reuse it for queries against the same verified workspace and generation. Index the workspace first with `rhumbly index`.

```sh
rhumbly query --match '(a:symbol)-[:calls]->(b:symbol {name: "save"})' --format json
rhumbly query --cypher "MATCH (a:symbol)-[r:calls]->(b:symbol) WHERE r.certainty = 'verified_static' RETURN a.name, b.name, r.certainty ORDER BY a.name LIMIT 20"
rhumbly query --cypher "MATCH (p:package) OPTIONAL MATCH (p)-[:depends_on]->(d:package) WITH p, COUNT(DISTINCT d) AS dependencies WHERE dependencies > 0 RETURN p.name, dependencies ORDER BY dependencies DESC"
```

## Patterns and clauses

```text
query      = initial (match | with)* [RETURN projection] [order] [LIMIT integer]
initial    = [MATCH | OPTIONAL MATCH] patterns [WHERE predicate]
match      = (MATCH | OPTIONAL MATCH) patterns [WHERE predicate]
patterns   = chain ("," chain)*
chain      = node (relationship node){0,3}
node       = "(" alias [":" label] ["{" filter ("," filter)* "}"] ")"
filter     = ("kind" | "language" | "name" | "path") ":" string
relationship = "-[" edge "]->" | "<-[" edge "]-" | "-[" edge "]-"
edge       = [alias] ":" type ("|" type)* ["*" [length]]
length     = N | N ".." [N] | ".." N
with       = WITH [DISTINCT] ("*" ["," items] | items) [order] [LIMIT integer] [WHERE predicate]
projection = [DISTINCT] items
items      = item ("," item)*
item       = expression [AS alias]
expression = access | COUNT "(" ("*" | [DISTINCT] access) ")"
                    | COLLECT "(" [DISTINCT] access ")"
access     = alias ["." property]
order      = ORDER BY expression [ASC | DESC] ("," expression [ASC | DESC])*
```

- Node labels are `:symbol`, `:file`, `:package`, `:route`, `:service`, and `:infrastructure`. Capitalized aliases map `:Function` and `:Method` to `:symbol` with matching kind filters; `:Class`, `:Interface`, `:Struct`, `:Enum`, and `:Trait` work the same way. `:File` maps to `:file`; `:Module` and `:Package` map to `:package`. An omitted label matches any node kind.
- Relationship types are `calls`, `extends`, `implements`, `defines`, `depends_on`, `tests`, `exposes_route`, `references`, and `imports`. Use `|` for alternatives. `->` follows the edge, `<-` follows it in reverse, and an undirected segment traverses either orientation.
- Each relationship segment defaults to one step. `*2` takes exactly two steps, `*..4` takes one to four, and `*2..` takes two to five. Bare `*` and `*1..5` take one to five. A chain with a variable-length segment excludes paths that revisit a node.
- A `MATCH` may contain comma-separated chains. Additional `MATCH` clauses extend the current rows. Reusing a node alias joins on the same node. Relationship aliases and output column names must be unique within their scopes. `OPTIONAL MATCH` retains an unmatched row with nulls for newly introduced aliases.
- `WITH` projects the bindings in scope for subsequent clauses. `WITH *` keeps all bindings. Use `AS` for property expressions and aggregates in `WITH`. A final `WITH` requires a subsequent `MATCH` or `RETURN`. `WITH WHERE` filters the projected bindings after its ordering and limit.
- Keywords, node labels, and relationship types are case-insensitive. Aliases start with an ASCII letter or underscore and may then contain digits. Node filters combine with AND and require unique keys and nonempty strings. `kind` matches an exact symbol kind. `language` accepts `rust`, `csharp`, `php`, `typescript`, `javascript`, `python`, or `go`. `name` and `path` use a case-sensitive whole-string glob in which `*` matches any characters, including slashes.

Queries that match only file and symbol nodes without traversing relationships use the pinned file and definition records directly. Relationship queries use the graph projection.

## Filters and projections

`WHERE` supports `=`, `!=` (also `<>`), `CONTAINS`, `STARTS WITH`, `ENDS WITH`, `=~` (regex search), `IN ['value', ...]`, and `IS [NOT] NULL`. Use single-quoted or JSON double-quoted strings. Nodes expose `name`, `qualified_name`, `kind`, `language`, and `path`. Relationships expose `kind`, `certainty`, and `path`. For relationship certainty, `>`, `>=`, `<`, and `<=` follow `unresolved < candidate < inferred < explicit < verified_static`. Scalar aliases from `WITH` also support comparisons to signed integers.

`NOT`, `AND`, and `OR` bind in that order. Parentheses override precedence. A filter keeps rows whose predicate evaluates to true. Use `IS NULL` or `IS NOT NULL` to test for missing bindings. Property comparisons against a variable-length relationship must hold for every edge in the segment.

`RETURN` projects aliases with their evidence or individual properties. Variable-length relationship aliases yield ordered lists of edges or property values. `COUNT(*)` counts rows, `COUNT(access)` counts non-null values, and `COLLECT(access)` gathers non-null values into a list. `DISTINCT` inside an aggregate deduplicates its input. Rhumbly groups by every non-aggregate projection. `RETURN DISTINCT` and `WITH DISTINCT` deduplicate rows.

`ORDER BY` defaults to ascending and accepts projected aliases or expressions. With `DISTINCT`, `COUNT`, or `COLLECT`, sort expressions must be projected. Sorts on certainty properties use certainty strength. The final `LIMIT` applies after grouping and sorting and can only narrow the CLI limit. `ORDER BY` and `LIMIT` also work without a final `RETURN`.

## Import edges

Index schema 11 and later stores written imports as `import_fact` rows (certainty
`explicit`) for Rust (`use`, out-of-line `mod`), C# (`using`), PHP (`use`,
`require`/`include`), TypeScript and JavaScript (`import`, re-export `export ... from`,
`require`), Python (`import`, `from ... import`), and Go (`import`). Each
extraction keeps at most 1,024 imports; duplicates or imports past the cap mark
the extraction `partial`.

An `imports` edge goes from the importing `:file` to an indexed local `:file`
when the written path resolves without guessing: relative paths next to the
importer, Rust `self::`/`super::`/`crate::` module files, and Python module paths.
A bare PHP include links only to a sibling file, and `crate::` inside Cargo
`bin`, `examples`, `tests`, or `benches` directories never resolves to the
library. Other non-relative targets become `:package` nodes. An in-repository
spelling that does not resolve produces no edge. The edge certainty is the
import's `explicit`; a resolved target is never `verified_static`.

## Evidence and freshness

- Graph projection includes SCIP `verified_static` calls and structural calls whose certainty comes from the available receiver and base-type evidence. Unresolved calls have no matching target node. Static resolution does not establish runtime dispatch. See [call-site evidence](call-sites.md).
- Base links are `candidate`. C# classifies links by compatible declaration kinds and grounds them at the declaring type. PHP checks the verified clause for its kind and range and excludes trait uses.
- Results carry the available path, half-open byte range, revision, file hash, extractor, and certainty. Some nodes, such as external packages, lack a source location. Path output lists nodes from left to right and marks edges traversed in reverse with `reversed: true`. Intermediate nodes in a variable-length segment have an empty alias. Separate call sites can yield separate rows.
- `--rev REV` selects the current published generation only if it matches the requested Git revision. Rhumbly verifies bytes against that generation. Plain workspaces may have a null revision.
- `fresh` means no freshness, coverage or grounding gap was found in scope. `partial` reports incomplete verification or coverage. `stale` means files in scope changed or HEAD differs from the published revision. `unavailable` means there is no applicable generation. `--strict` rejects drift, incomplete freshness verification, changed HEAD, or a missing generation or extraction. The report carries worktree change counts in `notices`. Use `rhumbly status` for repository-wide change detection.

`rhumbly callers`, `rhumbly callees`, and `rhumbly impact` may include a separate
`observed` section with `evidence_kind: "observed_runtime"`. It reports trace
observations for relevant paths; it is not a static edge and does not change
static certainty counts. A changed mapped file is marked `stale`, and strict
queries refuse stale runtime observations. See [trace ingestion](traces.md).

## Bounds and output

Queries accept up to 4,096 UTF-8 bytes, 32-byte aliases, 256-byte decoded strings, 32 levels of predicate nesting, and 16 chains across all match clauses. Each chain accepts up to three relationship segments of at most five steps each. Regex compilation and DFA caches each have a 1 MiB bound.

`--repo PATH` selects the workspace. `--limit N` defaults to 50 and accepts 1–10,000. `--budget BYTES` defaults to 16,384 and accepts 1–1,048,576. It bounds serialized rows or matches, excluding envelope metadata. `--timeout MS` defaults to 10,000 and accepts 1–300,000. Rhumbly checks the deadline between operations and uses a SQLite watchdog for the pinned snapshot. A timeout reports truncation. Strict mode fails if the query times out before it pins the generation.

The projection is bounded to 100,000 nodes and 250,000 edges. Query grounding checks up to 10,000 published file entries. Match evaluation caps stage rows at 100,000. Sorting, grouping, and deduplication use a bounded buffer. Results have a deterministic order within the scanned data. Aggregates describe the scanned data when a bound cuts the search. The `truncation` object reports observed reasons and whether the omitted count is a lower bound.

`--format compact|json|jsonl` emits `rhumbly.query.v1`. JSON and JSONL carry the same envelope, including generation, revision, freshness, coverage, results, truncation, and `budget_used`. JSONL writes one envelope on a single line. Without `RETURN`, `results` contains matches. With `RETURN`, `results` is empty, `columns` gives projection names in order, and `rows` contains objects keyed by those names. Compact output prints paths or tab-separated projected rows. The MCP `query` tool returns JSON for the server's fixed repository.

Graph projections exclude repository-root `vendor/` and `node_modules/`
directories by default. Nested `vendor/` requires a sibling `composer.json` or
`go.mod`, and nested `node_modules/` requires a sibling `package.json` in the
published index. Graph and query reports disclose the excluded roots and the
effective setting in `coverage_notes` with reason `dependency_trees_excluded`.
Set `RHUMBLY_GRAPH_INCLUDE_DEPENDENCIES=1` in the environment of the standalone
CLI, MCP server, or daemon to include these indexed files and relationships.
Search and indexing retain their usual file selection rules.
