# Slice 8 spec: MCP stdio transport (`rhumbly mcp`)

Status: implemented (slice 8). Requirements: FR-12 (optional MCP transport reusing the core), PRODUCT.md §5 (one retrieval core; stdout results only; versioned schemas), AGENTS.md security (repository scope, untrusted input, no shell).

## Goal

`rhumbly mcp [--repo PATH]` runs a Model Context Protocol server over stdio so agents (Claude Code, Codex, others) can call Rhumbly. It is a **thin transport**: every tool call is executed by the existing CLI command handlers, so results are byte-identical to `rhumbly <command> --format jsonl`. When the server is started with an explicit `--format compact`, a result is the CLI's compact text, preceded by the warnings the CLI would print to stderr. No retrieval, validation or output logic is forked.

## Protocol

- JSON-RPC 2.0, one message per line (UTF-8, `\n`-delimited) on stdin/stdout. stdout carries only protocol messages; diagnostics (including the warnings the command handlers print) go to stderr.
- Bounded input: a line longer than 1 MiB is answered with a JSON-RPC parse error (`-32700`, `id: null`) and discarded without buffering the remainder in memory; invalid JSON → `-32700`; a request that is not a JSON object or lacks `"jsonrpc":"2.0"` → `-32600`. Batches (JSON arrays) → `-32600`.
- Methods:
  - `initialize` → `{"protocolVersion": <the client's requested version if it is one of "2025-06-18","2025-03-26","2024-11-05", else "2025-06-18">, "capabilities": {"tools": {"listChanged": false}}, "serverInfo": {"name": "rhumbly", "version": <crate version>}, "instructions": <short usage guidance, below>}`.
  - `notifications/initialized` and any other notification (no `id`) → no response.
  - `ping` → `{}`.
  - `tools/list` → the tool table below (stable order). Ignore `cursor`.
  - `tools/call` → `{"content":[{"type":"text","text":<JSON envelope text>}],"isError":false}`; on a command failure (validation, engine error) → `{"content":[{"type":"text","text":"error: <message>"}],"isError":true}`. Unknown tool or non-object `arguments` → JSON-RPC error `-32602`.
  - Any other method → `-32601`.
- Requests are processed sequentially. EOF on stdin ends the server with exit 0.
- Server instructions text (keep short): "Rhumbly returns source-grounded code facts for this repository. Use `search` for literals, paths and regex; `symbol` for a known identifier's definition; `refs`/`callers`/`callees` for call relationships (name-matched links are `candidate`, not verified); `context` for task-level discovery within a byte budget, then `expand` a handle for more. Run `index` after edits; results report `fresh|partial|stale`."

## Scope and safety

- The repository is fixed at server start (`--repo`, default `.`). Tools take **no path or repo argument**, so a client cannot widen scope.
- Each tool argument maps to one argv element of an internal invocation: `["rhumbly", "--format", "json", "--repo", <fixed repo>, <subcommand>, <flags as --name=value>..., "--", <positional>]`. The positional always follows `--`, and flag values use the `--name=value` form, so no client string can be parsed as a flag. Booleans add `--name` only when `true`. Arrays (`kinds`) repeat `--kind=value`. Integers must be JSON non-negative integers; strings must be JSON strings; unknown argument names → `-32602` (do not silently drop).
- Parse the argv with the same clap `Cli` definition (`try_parse_from`); a clap error becomes `isError: true` with clap's message (no ANSI colour).
- Run the command with an `Output` writing JSON into an in-memory `Vec<u8>` (output cap: 8 MiB; larger → `isError: true`). In compact mode the output is charged against compact budgets, and warnings that change how the answer must be read are collected and put before it. In JSON mode, command handlers' stderr warnings continue to go to the process stderr.
- `eval` is **not** exposed.

## Tools

| Tool | Subcommand | Arguments (JSON Schema `properties`; `required`) |
|---|---|---|
| `search` | `search` | `pattern` string (req), `mode` enum auto/literal/regex/path, `ignore_case` bool, `limit` int, `budget` int, `strict` bool, `timeout` int (seconds) |
| `symbol` | `symbol` | `query` string (req), `kinds` array of the CLI `--kind` values, `lang` enum rust/csharp/php, `ignore_case`, `limit`, `budget`, `strict`, `timeout` |
| `refs` | `refs` | `query` (req), `qualifier` string, `lang`, `ignore_case`, `limit`, `budget`, `strict`, `timeout` |
| `callers` | `callers` | `query` (req), `depth` int 1–3, `lang`, `ignore_case`, `limit`, `budget`, `strict`, `timeout` |
| `callees` | `callees` | `query` (req), `lang`, `ignore_case`, `limit`, `budget`, `strict`, `timeout` |
| `tests` | `tests` | `affected` bool (req), `base` string, `depth` int 1–3, `limit`, `budget`, `strict`, `timeout` |
| `context` | `context` | `task` string (req), `budget`, `limit`, `lang`, `strict`, `timeout` |
| `expand` | `expand` | `handle` string (req), `budget` |
| `status` | `status` | none |
| `index` | `index` | none (publishes a new generation; never edits source) |

Each tool has a one-sentence `description` from the CLI help text, or a shorter wording (`mcp/tools/brief.rs`) that keeps units, defaults and trust warnings, and `inputSchema` `{"type":"object","properties":{...},"required":[...],"additionalProperties":false}`. Enum and range constraints are stated in the schema where the CLI has them (limit/budget minimum 1; depth 1–3; timeout ≥1).

## Code layout

- `crates/cli/src/mcp.rs` (+ `mcp/` submodules: `protocol.rs` framing/JSON-RPC, `tools.rs` table + argv mapping, `tests.rs`). Keep files ≤ 300 lines, functions ≤ 40.
- Refactor `main.rs::run` minimally so a parsed `Cli` can run against any `Output<impl Write>` (it currently locks stdout). `rhumbly mcp` itself is a new `Command::Mcp` variant; its handler owns stdin/stdout.
- No new dependencies (serde_json + clap suffice).

## Docs

`docs/mcp.md`: what it is; `claude mcp add rhumbly -- rhumbly mcp --repo /abs/path`; Codex `~/.codex/config.toml` `[mcp_servers.rhumbly] command = "rhumbly" args = ["mcp", "--repo", "/abs/path"]`; tool list; scope and safety notes; results identical to CLI JSON schemas. Update AGENTS.md status line (MCP transport implemented).

## Tests

- Protocol unit tests: initialize version negotiation; notification produces no output; ping; unknown method; invalid JSON; non-2.0; batch rejected; oversized line rejected and the next line still served.
- Argv mapping: a `query` of `--strict` or `-h` is treated as data (positional after `--`); unknown argument → -32602; wrong types → -32602; `kinds` repetition; booleans.
- Integration (`crates/cli/tests/mcp.rs`, assert_cmd with stdin script): init + index a temp repo containing a Rust fixture, then `initialize`, `tools/list` (11 tools, names stable), `tools/call symbol` returns text whose JSON equals `rhumbly symbol ... --format json` output for the same query, `tools/call context` returns an `rhumbly.context.v1` envelope, a failing call (`expand` with a garbage handle) returns `isError: true`, and stdout contains only JSON-RPC lines.
