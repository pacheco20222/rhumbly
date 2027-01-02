# Command reference

Run `rhumbly <command> --help` for exact options. Use `--format compact` for terminal reading or `--format json` for structured output on retrieval commands. On Windows, path arguments such as `outline PATH` and `--path` filters accept `\` as well as `/`. Paths written inside other arguments, such as a `search --mode path` pattern or an `implementations` `@path:byte` identity, still take `/` only.

| Task | Commands |
| --- | --- |
| Show usage and examples | `rhumbly help`, `rhumbly help COMMAND` |
| Update Rhumbly (uses the network) | `rhumbly update` runs `cargo install --locked --git https://github.com/pacheco20222/rhumbly --branch main rhumbly-cli`. It needs cargo and installs into cargo's bin directory. On Windows, restart running Rhumbly servers and watchers afterwards. |
| Prepare and monitor an index | `rhumbly index`, `rhumbly status --coverage`, `rhumbly watch` |
| Find text, paths, or syntax | `rhumbly search PATTERN --mode literal`. Other modes include `regex`, `path`, and `ast`. Pass `--path GLOB` in any mode; for AST search, pass `--language` with `rust`, `csharp`, `php`, `typescript`, `javascript`, `python`, or `go`. [AST search](search-ast.md) |
| Find definitions and call sites | `rhumbly symbol QUERY`, `rhumbly refs QUERY` |
| Read the source of a definition | [`rhumbly symbol QUERY --source`](symbol.md) |
| Trace relationships | `rhumbly callers QUERY --depth 2`, `rhumbly callees QUERY`, `rhumbly implementations QUERY`, `rhumbly path FROM TO --max-depth 5`, `rhumbly query --cypher QUERY`. [Call evidence](call-sites.md) · [Query grammar](query.md) |
| Navigate and check live source | `rhumbly semantic definition --path src/main.rs --line 1 --col 1 --trust-lsp`, `rhumbly diagnostics --path src/main.rs --trust-lsp`. [Language servers and trust](semantic.md) |
| Explore the published graph | `rhumbly graph`, `rhumbly graph --mode aggregate --depth 2`, `rhumbly graph --mode neighborhood --node NAME`, `rhumbly graph --mode cycles` |
| Map a repository | `rhumbly architecture --level module`, `rhumbly app`, `rhumbly deps`, `rhumbly targets`, `rhumbly knowledge`, `rhumbly workspace`. [Routes, dependency injection and Laravel facts](app.md) · [Targets](targets.md) |
| Inspect one file | `rhumbly outline PATH`, `rhumbly ast PATH`. [Syntax trees](ast.md) |
| Inspect working-tree impact | `rhumbly status --git`, `rhumbly diff`, `rhumbly impact --base HEAD`, `rhumbly tests --affected --base HEAD`. Test selection suggests scope for your test runner. [Impact](impact.md) · [Test scope](tests.md) · [Generation diff](diff.md) |
| Retrieve bounded task context | `rhumbly context TASK --tokenizer rhumbly-code-v1 --budget 5000`, `rhumbly expand HANDLE --tokenizer rhumbly-code-v1 --budget 1000`. [Budget and handle semantics](context.md) |
| Manage explicit repository registrations | `rhumbly registry --registry repos.json list` |
| Ingest local runtime traces | `rhumbly traces ingest FILE`, `rhumbly traces list`. [Trace evidence](traces.md) |
| Export and validate snapshots | `rhumbly export --format jsonl`, `rhumbly import --input input.jsonl --repo-id REPO_ID`. Import validates the versioned import format against an expected repository ID. [Export format](export.md) |
| Inspect and maintain the index | `rhumbly doctor`, `rhumbly gc`. [Operations](operations.md) |
| Start the agent transport | `rhumbly mcp --repo /path/to/target-worktree`. [MCP tool reference](mcp.md) |
| Run the optional local daemon | `rhumbly daemon start`, `rhumbly daemon status --socket PATH --token-file PATH`, `rhumbly daemon stop --socket PATH --token-file PATH` |
| Browse a local graph | `rhumbly ui --port 0` or `rhumbly ui --token-file NEW_PATH` |
| Work with development evaluation data | `rhumbly eval --help`. [Evaluation harness](../eval/README.md) |

## What compact output leaves out

- `index` prints only the counters that are not zero, and `status --coverage`
  only languages and columns with a count. JSON has all of them.
- `search` lists files in `.agents`, `.claude`, `.codex`, `.cursor` and
  `.gemini` folders after all others, so they do not fill `--limit` first. To
  leave a folder out of the index, list it in `.rhumblyignore`, which uses
  `.gitignore` syntax.
- `app --budget BYTES` (default 65536) is a hard limit on the printed result.
  A cut answer starts with `showing N of M facts`.

## Freshness of indexed results

Run `rhumbly index` to publish the first index or refresh it after edits.
Queries check the current worktree against the generation they read. Added,
modified and deleted files in scope make the result `stale`, even when
there are zero matches. Renames count as a deletion and an addition. The
first compact notice and the JSON `notices` list explain what changed and how
to refresh. Where supported, `--strict` returns an error for drift or an
incomplete freshness check. Queries never refresh the index on their own.

Lexical and path search check eligible files under `--path`, if supplied.
Structural lookups check supported source languages and honor their language
and path filters. Other queries check the files used by their facts. Use
`status` for the whole worktree. The check uses file size and modification
time to skip hashing files with matching metadata. An edit that preserves
both stamps may still be caught when the query verifies source bytes.

`rhumbly graph` reads a pinned SQLite generation and supports `compact`, `json`,
and `jsonl`. The default summary reports node and edge counts, certainty, and
file and module hotspots ranked by incident edge count. Use `--strict` to
require a fresh generation, `--timeout` in seconds to set a query deadline,
and `--limit` to cap each result collection. The read-only MCP `graph` tool
uses the same command. [Graph arguments and defaults](mcp.md#graph)

Find callers within three hops and return their names and paths.

```sh
rhumbly query --cypher "MATCH (a:symbol)<-[:calls*1..3]-(b:symbol) WHERE a.name = 'RefreshToken' RETURN DISTINCT b.name, b.path ORDER BY b.name LIMIT 20"
```

The daemon runs in the foreground and is optional for every one-shot CLI
query. It prints its socket and token file paths to stderr. Use those paths
with `daemon status` and `daemon stop`. The default socket is
`daemon/socket` under the workspace index directory, with the token at the
socket path plus `.token`. Use `--socket` to select a shorter path if needed.
The UI also runs in the foreground and prints its `127.0.0.1` URL and session
token to stderr. Both servers handle Ctrl-C. Token files are created with
owner-only permissions on Unix and must be new paths. Remove an old token
file after its session ends before reusing its path.

### Daemon and UI on Windows

Windows is not supported yet; this describes the current behavior.

The loopback TCP transport is temporary. It protects requests with a session
token, which differs from the "OS access controls" wording in `PRODUCT.md`
section 6. It must be revisited before Windows is declared supported.

- The daemon listens on loopback TCP (`127.0.0.1`, random port). The socket
  path names a file that holds the address, and `<socket>.lock` beside it
  prevents a second daemon from taking over a running one.
- The default socket is
  `%LOCALAPPDATA%\rhumbly\run\<hash of the index directory>\socket`, not the
  index directory, which may be on a drive that other users can write.
- Socket and token files, including `--socket` and `--token-file` paths, must
  be inside `%USERPROFILE%`. Rhumbly relies on the ACL they inherit there (the
  user, `SYSTEM` and administrators). It does not read or change ACLs, so do not
  use a profile folder that you have shared with other accounts.
- Other local users can open a connection to the port, but every request needs
  the session token. A connection that sends a frame without it is closed at
  once, and a silent one after the request timeout (30 seconds). Unlike with
  the Unix socket, a process that keeps reconnecting can still occupy the
  daemon's request slots. Commands that find the daemon busy run locally.
- A new daemon replaces the previous token file at the default path. A path
  given with `--token-file` must be new.
