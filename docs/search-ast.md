# AST search

AST search (FR-02) matches Tree-sitter S-expressions against source files in the
published index. Run `rhumbly index` to publish a generation. Select one grammar
with `--language rust|csharp|php|typescript|javascript|python|go`. Each pattern needs a named capture such as
`@name`. Rhumbly returns one result per captured node, including when one match
has multiple captures. Tree-sitter text predicates such as `#eq?` are supported.
Client-defined predicates, property predicates, and directives produce an error.

```sh
rhumbly search '(function_item name: (identifier) @name)' --mode ast --language rust
rhumbly search '(method_declaration name: (identifier) @name)' --mode ast --language csharp
rhumbly search '(function_definition name: (name) @name)' --mode ast --language php --path 'src/**/*.php'
```

`--path` accepts a repository-relative file, directory or glob in every search
mode. Use `.` for the entire repository. A single `*` stays within a path component.
Use `**/` to match across directories. Quote the glob and query to pass them
through the shell unchanged. A notice appears if the filter matches no indexed file.

Results use the existing `rhumbly.search.v1` envelope with `compact`, `json`, and
`jsonl` output. Each hit carries the pinned revision, verified BLAKE3 hash,
a half-open UTF-8 byte range, and the grammar's versioned AST extractor ID.
Certainty is `explicit` because the range comes from the syntax tree. The
snippet shows the capture's first source line. Files with NUL bytes or invalid
UTF-8 are skipped. Changed files are excluded. Additions, edits and deletions
in the selected language and path scope make the report `stale` and add a
notice, including when there are no captures. With `--strict`, drift or an
incomplete freshness check fails the query. If the index is missing, run
`rhumbly index`.

Queries are capped at 4 KiB, 64 patterns, and 64 distinct capture names. Files
larger than 1 MiB are skipped. Rhumbly stops with `candidate_cap` if a file
exceeds 4,096 captures or the Tree-sitter cursor exceeds 256 in-progress
capture lists. `--limit` caps returned hits and `--budget` caps the
bytes of the results in the format being printed. The envelope is outside that budget. The
`--timeout` deadline is checked between files and during Tree-sitter parsing
and query traversal. Query compilation and file reads are synchronous and
bounded by their input sizes. An expired search reports `query_timeout` with
results collected so far. `--repo` selects the workspace.

The existing MCP `search` tool accepts the same mode, grammar, and path filter.
See [MCP server](mcp.md).
