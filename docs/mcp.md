# MCP server

`rhumbly mcp` runs a Model Context Protocol server over stdio so agents can call Rhumbly. It is a thin transport: each tool call is parsed with the CLI's own argument definition and run by the CLI's command handlers, so a tool result is identical to `rhumbly <command> --format jsonl` (same versioned Rhumbly schemas as `--format json`, on one line, with byte budgets charged for that line). With `rhumbly mcp --format compact`, recommended for agents, a result is instead the [compact text](#compact-results) of the CLI. Requirement: FR-12.

Indexed query results carry worktree drift notices in `notices`, including
when there are zero matches. For tools that accept `strict: true`, drift or
an incomplete freshness check returns an error. Run `index` to publish or
refresh the index for the server's worktree. Retrieval tools never refresh
it automatically.

## Setup

Register the server with an absolute repository path. Run `rhumbly index` before using indexed retrieval tools. The `workspace` tool is available before indexing. The MCP `index` tool publishes the structural index. To also import an existing SCIP protobuf, pass `scip` with a repository-relative path to an existing file (the MCP form of `rhumbly index --scip <PATH>`). Absolute paths, `..` components, and symlinks that resolve outside the repository are rejected as invalid params.

To generate SCIP with the MCP `index` tool, start the server with
`rhumbly mcp --trust-semantic-index` and supply
`{"semantic": true, "semantic_languages": ["rust", "go"]}`. Omitting
`semantic_languages` selects all detected languages. The server returns invalid
params for semantic indexing without the startup opt-in. SCIP indexers can
execute project and build code with the server user's permissions. The startup
opt-in trusts both the workspace configuration and its indexer executables.
MCP uses the offline defaults and exposes no dependency setup or executable
overrides in tool arguments. The request blocks the stdio server until it
finishes. All selected languages share the default 600-second subprocess
budget, with structural indexing and local verification and import taking
additional time. See [semantic indexing](semantic.md#generate-scip-during-indexing).


Claude Code:

```bash
claude mcp add rhumbly -- rhumbly mcp --repo /abs/path
```

Codex, in `~/.codex/config.toml`:

```toml
[mcp_servers.rhumbly]
command = "rhumbly"
args = ["mcp", "--repo", "/abs/path"]
```

## Compact results

`rhumbly mcp --format compact` (or `rhumbly --format compact mcp`) returns what `rhumbly --format compact <command>` prints, which is many times smaller than the JSON envelope. Use it when a model reads the results. Keep the default when your client parses JSON.

- Warnings that the CLI prints to stderr and that change how an answer must be read (stale or excluded files, invalid index entries, missing extractions, a deadline, a budget that admits nothing, maintenance warnings of `index`) come first in the result text.
- `budget` and `tokenizer` bound the compact output, as in the CLI. Like stderr, the warning lines are outside that bound.
- Source text lines are prefixed with `  | `, so source cannot pass for a notice.

## Tools

| Tool | Purpose | Required argument |
|---|---|---|
| `search` | Search content, paths, or [AST patterns](search-ast.md) | `pattern` |
| `app` | Discover framework and infrastructure facts in the published snapshot | none |
| `symbol` | Find explicit definitions; `source: true` adds the [source with line numbers](symbol.md), `snippet: true` its first 400 bytes | `query` |
| `outline` | Indexed definitions in one source file, in source order | `path` |
| `refs` | Find explicit call sites by callee name, and [other lines](call-sites.md#text-references) that name a type or value | `query` |
| `callers` | Candidate callers, up to ten levels (`depth`, default 1) | `query` |
| `callees` | Direct calls and candidate targets | `query` |
| `implementations` | [Candidate implementations and overrides](implementations.md) | `query` |
| `path` | [Shortest directed path through structural call edges](call-sites.md#bounded-call-paths) | `from`, `to` |
| `query` | [Read-only Cypher over symbols and relationships](query.md) | `match` |
| `architecture` | [Suggested modules, dependencies, cycles, and entrypoints](architecture.md) | none |
| `impact` | [Changed symbols, callers, and potentially affected tests](impact.md) | none |
| `diff` | [Compare two retained symbol and semantic-edge generations](diff.md) | none |
| `tests` | [Potentially affected tests](tests.md). Does not run them. Pass `affected: true`. | `affected` |
| `context` | Ranked, source-grounded context within a byte or token budget | `task` |
| `expand` | Verified bytes behind a `context` handle | `handle` |
| `status` | Freshness of the published generation, optional [coverage](status-coverage.md), or per-file `paths` status | none |
| `status_git` | Git staged, unstaged, and untracked paths, via `rhumbly status --git` | none |
| `traces_ingest` | Ingest bounded OTLP JSON into separate observed-runtime evidence | `file` |
| `traces_list` | List recent observed-runtime evidence | none |
| `workspace` | [Read-only Git and build topology](workspace.md), via `rhumbly.workspace.v1` | none |
| `targets` | [Read-only build, test, run, and CI target discovery](targets.md), via `rhumbly.targets.v1` | none |
| `deps` | [Indexed package dependencies and service contracts](deps.md) | none |
| `index` | Publish a new generation and optionally import `scip` or run trusted semantic indexers | none |
| `knowledge` | Documents, contracts, config keys, and candidate symbol citations | none |
| `graph` | Graph summary, schema, path-prefix aggregation, neighborhood, cycles, or code health | `node` for neighborhood |
| `semantic` | [Live LSP navigation, inspection and edit previews](semantic.md) | `operation`, `trust_lsp: true`, operation-specific target |
| `diagnostics` | [Live compiler and language server diagnostics](semantic.md) | `trust_lsp: true`, `path` or workspace mode |

For `app`, omit `query` to list facts. The optional `adapter`, `category`, `path`, and `rev` arguments mirror the CLI flags. Responses list supported adapter constructs and declare the indexed scope inspected for freshness.

Optional arguments mirror the CLI flags (`limit`, `budget`, `strict`, `timeout`, `lang`, `ignore_case`, and per tool `mode`, `kinds`, `qualifier`, `depth`, `max_depth`, `base`, `rev`). The `implementations`, `query`, and `architecture` tools take `timeout` in milliseconds. Integer arguments must be JSON integers (`2.0` is rejected) within the schema's `minimum`/`maximum`. `tools/list` returns the exact JSON Schemas and tool annotations: `index`, `semantic`, `diagnostics`, and `traces_ingest` are marked `readOnlyHint: false`. `index` also declares `destructiveHint: true`, `openWorldHint: true` and
`idempotentHint: false`. MCP annotations are static per tool, so clients see
these hints for every `index` call, including structural-only requests.

When `impact`, `tests`, or `diff` cuts results, the tool payload includes a `notices` array with counts and any applicable retry flag. Use the corresponding MCP argument, such as `budget` or `limit`.

For example, call `path` with `{"from":"checkout","to":"PaymentService.Refresh","max_depth":3}`. The depth defaults to 5 and accepts 1–10. Deep `callers` and `path` results can exceed the default byte budget; raise `budget` when truncation reports `budget`.

Pass `{"coverage": true}` to the `status` tool to include the same extraction
coverage and manifest discovery as `rhumbly status --coverage --format json`.
Pass `{"paths": ["src/lib.rs", ...]}` (1 to 100 repository-relative paths,
incompatible with `coverage: true`) to run `rhumbly status --path ...` and return
the `rhumbly.status_paths.v1` per-file index and syntax extraction report.
Omitting `coverage` and `paths` (or passing `coverage: false`) returns the
default status response.
`callers`, `callees`, and `impact` keep runtime trace observations in a
separate `observed` section tagged `observed_runtime`; static result certainty
never includes those observations. Trace ingestion and listing are currently
available as `traces_ingest` and `traces_list` MCP tools. `traces_ingest.file`
must name an existing repository-relative file; absolute paths, `..`, and
symlink escapes are rejected. `status_git` returns the same bounded Git
working-tree status as the CLI and performs no network access or Git writes.

The `architecture` tool accepts optional `level: "module"`, `rev`, `limit`,
`timeout` (milliseconds), and `strict`. It returns the same
`rhumbly.architecture.v1` envelope as the CLI.

The optional `path` is a repository-relative glob available in every search
mode. For AST search, pass `mode: "ast"` with `language: "rust"`, `"csharp"`,
`"php"`, `"typescript"`, `"javascript"`, `"python"`, or `"go"`. For example:

```json
{"pattern":"(function_item name: (identifier) @name)","mode":"ast","language":"rust","path":"src/**/*.rs"}
```

The `context` and `expand` tools accept an optional `tokenizer` argument with values `bytes`
(default) and `rhumbly-code-v1`. In token mode, `budget` limits the complete Rhumbly JSON result
in the MCP text content (the compact text when the server runs with `--format compact`). The surrounding JSON-RPC response is transport framing. Pass the
tokenizer to each tool call that needs a token budget. See [context budgets](context.md#budget-units).

## Cypher queries

Pass the full query in the MCP `match` argument. The CLI accepts the same string with `--match` or `--cypher`.

```json
{"match":"MATCH (save:symbol)<-[:calls*1..3]-(caller:symbol) WHERE save.name = 'save' RETURN DISTINCT caller.name AS caller ORDER BY caller LIMIT 10","strict":true}
```

Use the `infrastructure` node label to inspect Docker image and port facts
and GitHub Actions workflow facts. For example,
`MATCH (f:file)-[:defines|depends_on]->(i:infrastructure) RETURN f.path, i.name`.

The `rhumbly.query.v1` result includes `columns` and `rows` when the query has a `RETURN` clause. A bare pattern yields source-grounded paths in `results`.

## Graph

The read-only `graph` tool returns the same `rhumbly.graph.v1` JSON as
`rhumbly graph --format json`. All modes share one pinned published generation.

| `mode` | Result | Options |
| --- | --- | --- |
| `summary` (default) | Node and edge counts by kind and certainty. Top files and top-level directories by incident edge count. | `limit` per hotspot list |
| `schema` | Cypher labels and relationship types with node and edge counts per kind in the projection. | `path`, `min_certainty` |
| `aggregate` | Path-prefix clusters and grouped directed edges with certainty counts. | `depth` (default 2), `limit` per collection |
| `neighborhood` | Breadth-first node expansion with source metadata. | `node` (ID, exact name, or qualified name), `direction` (`outbound`, `inbound`, or default `both`), `depth` (default 2), `limit` including the start node |
| `cycles` | Directed cycles as node ID sequences. | `depth` (maximum cycle length, default 6), `limit` (default 20) |
| `health` | Call cycles plus additive `dead_code`, `fan_in`, `fan_out`, `unused_imports` and `candidate_coverage` fields. | `depth` (maximum cycle length), `limit` per collection, `path`, `min_certainty` |

`limit` defaults to 50 in the other modes and accepts 1–500. `depth`
accepts 1–32. In every mode, `path` accepts a repository-relative file, directory
or glob. If it matches no indexed file, the response includes a notice.
`min_certainty` filters edges. Allowed certainty values are
`unresolved`, `candidate`, `inferred`, `explicit`, and `verified_static`.
`timeout` is in seconds. `strict: true` requires verified freshness.

In `health` mode, `dead_code` and `unused_imports` entries carry name, path,
file hash, byte range, extractor and certainty. Their certainty is always
`candidate` (absence of evidence is never verified), so `min_certainty:
"verified_static"` omits them. `candidate_coverage` states which languages and
declarations are eligible (currently private top-level Rust and Go functions,
and simple private Rust imports). Suggestions are suppressed when the graph is
truncated or stale. See [parity.md](parity.md#m4-graph-health) for the
eligibility rules.
For example, `{"mode":"neighborhood","node":"RefreshToken","direction":"inbound","strict":true}`.

The standalone CLI also offers `rhumbly daemon start|status|stop` for local IPC
and `rhumbly ui` for the authenticated loopback explorer. See the
[CLI reference](../README.md#cli-reference).

## Scope and safety

- The repository is fixed when the server starts. Tools take no repository override. Path/glob arguments filter indexed files inside that repository (including `deps`'s `path` filter).
- Client strings are single argv elements: flags use `--name=value` and positionals follow `--`, so no value can be read as a flag. Unknown arguments are rejected with JSON-RPC error `-32602`.
- Input lines over 1 MiB are rejected; tool output over 8 MiB is an error result.
- Tool results are JSON unless the server is started with `--format compact`. `--format json` and `jsonl` leave them unchanged.
- `eval` is not exposed. Command failures return `isError: true`.
- stdout carries only JSON-RPC messages; diagnostics go to stderr, and so do command warnings unless `--format compact` puts them in the result.

## Live language server tools

`semantic` accepts `operation` (`definition`, `references`,
`implementation`, `type-definition`, `hover`, `symbols`, `call-hierarchy`,
`type-hierarchy`, `workspace-symbols`, `rename`, `code-actions`, `quick-fix`,
`organize-imports` or `format`). Point operations take a `path` and
`byte_offset` or the pair `line` and `col`. Alternatively, pass `symbol` to
resolve an indexed definition, with an optional `path` to narrow matches.
`include_declaration` applies to references. `direction` accepts
`incoming`, `outgoing` or `both` for call hierarchy, and `supertypes`,
`subtypes` or `both` for type hierarchy. `workspace-symbols` accepts `query`.

`rename` requires `new_name`. `code-actions` and `quick-fix` accept an optional
`end_byte_offset` for a range. `organize-imports` and `format` take a file
`path` with no position. All edit operations return bounded previews with
target file hashes and UTF-8 byte ranges. Rhumbly never writes source files, performs
resource operations or executes action commands. A `rename` report has a
`completeness` object that says when edits
[may be missing](semantic.md#edit-previews). Action command IDs appear
as `command_not_executed` metadata. Servers that lack the capability return
an explicit `unsupported` result. Live results carry an additive `reason`
field (`loading`, `server_missing_component`, `no_project`, `server_crashed`,
`unsupported_method`) when Rhumbly has evidence for one; see
[semantic.md](semantic.md).

`diagnostics` takes `workspace: true` for workspace diagnostics and accepts a
`severity` of `error`, `warning`, `info` or `hint`. Pass `language` for
workspace-level operations when omitting `path`. Both tools accept an optional
`server` and `server_args` array, a result `limit`, and a `timeout` in seconds.
Successful text content matches the corresponding CLI `--format jsonl` output.
The multi-language diagnostic sweep is available through the CLI.

Start the MCP process with `rhumbly mcp --trust-lsp` to enable both tools. Each
call also requires `trust_lsp: true`. By default the tools use the language
preset. Start MCP with both `--trust-lsp` and `--allow-lsp-server-override` to
accept a client-supplied `server` or `server_args`. Enable those flags only when
you trust the workspace and, for overrides, the client.

Rhumbly tries the workspace daemon first, where trusted requests reuse its warm
`LspPool`. If the daemon is unavailable or declines
the LSP request because of its trust flags, MCP uses its own bounded pool.
Language server processes can serve consecutive calls in the same MCP session
and are shut down when stdio closes. External targets still require both the MCP
`--allow-external-targets` flag and the call's `allow_external_targets: true`.

Place workspace-wide server settings under `[lsp.settings.<language>]` in
`.rhumbly/config.toml`. For example,
rust-analyzer can request the `rust-analyzer.check` section of these settings.

```toml
[lsp.settings.rust.rust-analyzer.check]
command = "clippy"
```

Rhumbly loads settings at startup and before every request that reuses a warm
language server. Changed settings trigger `workspace/didChangeConfiguration`
and are used for subsequent `workspace/configuration` replies. Invalid
configuration fails the request. An omitted or empty section
returns the whole object for that language. Unknown sections return JSON
`null`. The config file is limited to 64 KiB and each language's settings to
8 KiB of JSON and 16 nested levels. Values must be JSON-compatible.

[Trust model and presets](semantic.md#trust-and-language-servers)

Use `ast` for a bounded, hash-grounded syntax tree from a current workspace file. See [syntax trees](ast.md) for its arguments and output.
