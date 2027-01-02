# Live semantic navigation, diagnostics and edit previews

Rhumbly runs live language-server requests against the current workspace. File-scoped
requests use source from disk. A published Rhumbly index is optional for
position-based requests. These commands cover
FR-03, FR-11 and FR-12.

```sh
rhumbly semantic definition --path src/main.rs --line 12 --col 5 --trust-lsp
rhumbly semantic hover --path src/main.rs --byte-offset 120 --trust-lsp
rhumbly semantic symbols --path src/main.rs --trust-lsp
rhumbly diagnostics --path src/main.rs --severity error --trust-lsp
rhumbly semantic call-hierarchy --symbol Handler.run --direction incoming --trust-lsp
rhumbly semantic type-hierarchy --symbol Handler --direction supertypes --trust-lsp
rhumbly semantic workspace-symbols --language rust --query Handler --trust-lsp
rhumbly diagnostics --workspace --language rust --trust-lsp
rhumbly diagnostics --changed --severity error --trust-lsp
```

Point operations are `definition`, `references`, `implementation`,
`type-definition`, `hover`, `call-hierarchy` and `type-hierarchy`. Give a
repository-relative `--path` with either a zero-based UTF-8 `--byte-offset`
or one-based `--line` and Unicode character `--col`. Alternatively, use
`--symbol <NAME>` to resolve a unique indexed definition and its position. An
optional `--path` restricts symbol lookup. Qualify ambiguous names.

- Call hierarchy accepts `--direction incoming|outgoing|both`.
- Type hierarchy accepts `--direction supertypes|subtypes|both`.
- `symbols` lists document symbols for `--path`.
- `workspace-symbols` accepts a search string via `--query`. Use `--language`
  when omitting `--path`.
- `references --include-declaration` includes the declaration when the server
  supports it.

Diagnostics use a valid pull report when the server provides one.
When the server reports that pull is unsupported, Rhumbly waits for a bounded
`publishDiagnostics` report for the requested file. An empty push report has a
brief grace period for a follow-up analysis report. The optional severity
filter matches exactly one of `error`, `warning`, `info` or `hint`.
csharp-ls reports a failed project load as finished and then returns results
that look clean. Before diagnostics or a rename in a C# file, Rhumbly therefore
opens a small document next to it that exists only in the server's memory and
holds a type error. When the server gives no answer there, because the folder
belongs to no project, Rhumbly repeats the check at the end of the server's copy
of the file itself and then restores that copy, so a file that a project
elsewhere links is accepted. If the server does not report the error, the
result is `project_not_loaded` with a nonzero exit, whatever `--severity` says.
That is also the result for a file outside every project, and can be for a
linked file whose own syntax is broken. Rhumbly writes no file. Other C# servers
are not checked.

### What C# servers write

csharp-ls and other MSBuild-based C# servers restore a project to load it. Left
alone, they write into its `obj/`, which can break a build that runs at the
same time (`NETSDK1064`). For csharp-ls, OmniSharp and the Roslyn language
server, Rhumbly therefore gives each server process a private temporary folder
and sets `DirectoryBuildPropsPath` to a wrapper there. The wrapper imports your
`Directory.Build.props` (or the file that `DirectoryBuildPropsPath` already
names), then moves the default intermediate folder to the temporary one. The
folder is deleted when the server stops; a killed process leaves it behind.

Limits:

- A project that sets `BaseIntermediateOutputPath` or
  `MSBuildProjectExtensionsPath` in its own `.csproj`, or in a props file that
  loads before the wrapper's properties, keeps it and is written to as before.
- Empty `bin/<configuration>/<framework>` folders can still appear.
- Every new server restores from scratch, from your NuGet cache and sources.
  If its SDK needs a package that neither has (for example the reference pack of
  an older target framework while offline), the result is `project_not_loaded`.

`diagnostics --workspace --trust-lsp` sweeps eligible files using their language
presets, groups findings by path, and reports checked and unavailable files by
language. `--budget <bytes>` caps the complete output including its envelope and
newline. The default is 65,536 bytes. Truncation drops whole file groups, and a
budget too small for report metadata returns an error. The sweep opens up to
64 files per language and checks its 30-second admission window between files.
Startup, individual exchanges, and shutdown use the configured LSP timeout.
When eligible files stay unchecked, `coverage.<language>.unchecked` names up to
20 of them and compact output prints `not checked (N): ...`. A small budget can
shorten these lists after all file groups were dropped.

`diagnostics --changed --trust-lsp` runs the same sweep over the files that
differ from HEAD: staged, unstaged and untracked. A renamed file counts under
its new path and deleted files are left out. Only files that the workspace walk
admits (ignore and secret rules) and with a supported language count. In a
repository without commits every file is changed. Outside a Git repository the
command fails. The report has `scope: "changed"`, compact output starts with
`N changed files`, and with none it prints `no changed files to check`, exits 0
and starts no server. A Git status cut at its limit of 10,000 paths marks the
report `truncated`. The admission window is 120 seconds. `--changed` conflicts
with `--path` and `--workspace` and is not available through MCP.

`--changed --base <REV>` instead takes the files whose worktree content differs
from that commit, plus untracked files, with the same `<REV>` forms and checks
as `impact --base`. The report adds `base_revision`.

`diagnostics --path <folder> --trust-lsp` sweeps the supported files below a
folder with the same budget, limits and coverage as `--workspace`. The report
has `scope: "path"` and `path`. `left_out` counts files of an unsupported
language and of a language that `--language` did not select. Ignored, secret and
symlinked files are never checked and are not counted.

One-shot semantic operations, diagnostics and edit previews default to a 30-second
LSP timeout; override with `--timeout <seconds>`. A `loading` result suggests
raising that timeout or using the MCP/daemon warm pool.

Use `--workspace --language <language> --budget <bytes>` for a language-scoped
sweep. With `--language` and no budget, the existing workspace mode requests the
server's `workspace/diagnostic` method. All modes depend on server capabilities
and project configuration.
An empty native C# workspace report has no such check. It reports
`project_load_unconfirmed`. In a sweep, files of a project that did not load
count as unavailable and the command exits nonzero.

The default compact format prints locations, hover text, a symbol tree or
diagnostic lines. Use `--format json` or `--format jsonl` for structured reports
(`rhumbly.semantic.v1` and `rhumbly.diagnostics.v1`). JSONL writes one report per
line. Reports include the workspace's HEAD revision when available. Facts
carry canonical UTF-8 byte ranges where available, source file hashes and the
`rhumbly.lsp.live/1` extractor. Definition and references retain `inferred`
certainty, implementations are `candidate`, and type definitions, hover,
symbols and diagnostics are `verified_static`.

## Edit previews

```sh
rhumbly semantic rename src/main.rs --line 12 --column 5 --new-name run --trust-lsp
rhumbly semantic code-actions src/main.rs --offset 120 --end-offset 150 --trust-lsp
rhumbly semantic quick-fix src/main.rs --byte-offset 120 --trust-lsp
rhumbly semantic organize-imports src/main.rs --trust-lsp
rhumbly semantic format src/main.rs --trust-lsp
```

Edit operations accept a positional path or `--path`. Rhumbly returns previews
and never writes source files. Rename, code actions and quick fixes use source
positions. Organize imports and format operate on the whole file. Code actions use a point unless `--end-offset` sets
an exclusive UTF-8 byte end. Rename names must be 1–256 bytes with no control
characters. Rhumbly calls `prepareRename` when the server supports it and
reports a null result, or an edit without any change, as a rejected rename.
It also rejects a rename that would change an installed dependency inside the
repository (`node_modules`, `site-packages`, or a `vendor` folder managed by
Composer or Go) and names the first such file in `dependency_file`: the name
belongs to that library, so changing only the project's own uses would break it.
A null C# rename or preparation first uses the same project check as
document diagnostics. A loaded project can still reject the position.

A language server can answer a rename from the open file alone, for example
when the file belongs to no project, and that short answer looks complete. Every
rename preview therefore carries a `completeness` object. Compact output
prints any name conflict first, then any reasons the proposed edits may be
incomplete.

| Reason | Meaning |
| --- | --- |
| `new_name_taken` | A container of a renamed declaration already declares the new name. `conflict` names the existing declaration, its file and line. For C# and TypeScript, check whether an overload makes the rename valid. |
| `project_load_unconfirmed` | The TypeScript server did not report that it loaded the file's project. Without a `tsconfig.json` or `jsconfig.json` it never does. A daemon started by an older Rhumbly does not say (restart it), and neither does another TypeScript server. |
| `name_in_other_files` | `other_files` files without any edit contain the old name as a whole identifier. `examples` lists up to five. |
| `name_in_edited_files` | A file with edits also has the old name outside them. `possible_uses` lists those lines. |
| `files_not_checked` | `unchecked_files` files or folders could not be searched: unreadable, larger than 8 MiB, too deep, UTF-16 or binary, changed since its edits, or left when the 10-second read limit passed. A renamed file with a secret-like name, in an ignored folder or in a language that Rhumbly does not index also counts as one. |
| `name_unknown` | The position is not on an identifier, so no name could be searched. |
| `preview_truncated`, `changes_left_out` | Rhumbly left out part of the server's answer: a bound, a rejected edit or a file operation. |

The search reads current files in the workspace scope, without an index, in the
languages of the same server plus `.vue`, `.svelte`, `.astro`, `.cshtml` and
`.razor` templates. It compares spelling only, so an unrelated identifier with
the same name also gives `unconfirmed`. Otherwise the status is `no_gaps_found`,
which is not proof of a complete rename. In a file with edits, occurrences that
an edit touches are skipped.

`possible_uses` lists up to 100 occurrences that no edit touches, ordered by
path and position, and `possible_uses_total` counts all of them in the searched
files. Each entry has `path`, a one-based `line`, the UTF-8 `byte_range`,
`file_hash`, the extractor `rhumbly.rename.names/1` and the certainty
`candidate`: check each one before you edit it. Compact output shows the source
line, cut to 160 characters; JSON and JSONL leave it out. When a PHP function or
method is renamed, `$name` is a variable and is not listed. Strings and comments
are listed.

The search also leaves out ignored files, HTML, PHP under other extensions such as `.inc`,
documents, other languages and names built at run time. It skips files and
folders whose names look like secrets, such as `secrets.*` or `*.keystore.*`,
even when they are source code, and does not count them. The rename itself
still reads the queried file and any file that the server proposes to edit.
Conflict detection looks at the declarations that the preview renames, in at
most 16 edited files, also when the rename starts at a use. It compares each
with the other declarations of its container in the same file, including
top-level functions. It skips inherited members, local variables and other
files, so no reported conflict is not proof that the name is free. Only kinds
that share a namespace in the language count: a PHP method can have the name of
a property or constant. PHP method, class and function names compare ASCII
case-insensitively.

Quick fixes request the `quickfix` kind and include overlapping pull or push
diagnostics, using the matching diagnostic range when available. Import
organization requests source actions for organization and supported removal of
unused imports. Formatting uses the advertised `textDocument/formatting`
provider and returns proposed replacements in `rhumbly.semantic.format.v1`.

Code actions use the server's available diagnostics for the requested range.
The result includes title, kind, preference, disabled reason and any proposed
edit. Rhumbly may resolve an enabled action to obtain a missing edit when the
server advertises support. Command IDs appear as `command_not_executed`
metadata. Rhumbly never executes commands or applies resource operations.
An unadvertised capability yields `unsupported`, and compact output says why.

Rhumbly grounds proposed replacements against disk content, with an inferred
certainty, revision, file hash, canonical UTF-8 byte range and extractor.
External grounding follows the read-only opt-in described below. File creation,
renames and deletion appear as unsupported resource operation kinds. Rejected
targets and truncation are explicit. Each workspace edit is bounded by file,
entry, replacement and serialized size limits. Code-action results also have
a shared output cap. Compact rename previews group edited lines by file,
combine edits on the same line, and elide long spans around edits. The line
number comes from the original source and the excerpt shows the proposed text.
When there are too many excerpts, the rest show only the new text (`=> name`).
JSON and JSONL add the one-based `line` to each rename edit and retain its
byte range and hash. The schemas are `rhumbly.semantic.rename.v1` and
`rhumbly.semantic.code_actions.v1`.

## Trust and language servers

Pass `--trust-lsp` only when you trust both the server executable and the
workspace. Language servers run with your user permissions and may read
project files, run build tools, or start other processes. Rhumbly launches the
server directly with a restricted inherited environment, bounds protocol
messages and waits. Returned locations are workspace-scoped by default.
Definition, reference, implementation and type-definition targets, and edits,
in another worktree of the same repository, such as `.claude/worktrees/x/`, are
copies: Rhumbly drops them and counts them as rejected, unless the queried file
is itself in such a worktree. Call and type hierarchy and symbol searches still
return them.
`--allow-external-targets` opts into read-only grounding of regular files
outside the workspace. Rhumbly still applies URI, symlink and size checks.

Rhumbly selects an installed server from absolute directories on `PATH` based on
the file extension. An override can be a bare program name or an absolute path.
Rhumbly resolves executable symlinks and rejects shells and executables whose
canonical path is inside the workspace.

| Language | Executable and default arguments |
| --- | --- |
| Rust | `rust-analyzer` |
| Go | `gopls` |
| TypeScript | `typescript-language-server --stdio` |
| JavaScript | `typescript-language-server --stdio` |
| Python | `pyright-langserver --stdio` |
| C# | `csharp-ls` |
| PHP | `intelephense --stdio` |

PHP also supports [Phpactor](https://github.com/phpactor/phpactor) (free, MIT):
pass `--server phpactor`, and Rhumbly supplies its `language-server` argument.
For rename, Rhumbly tries installed Phpactor when the default PHP server reports
rename unsupported and records `server: "phpactor"` in the result. An explicit
`--server` takes precedence. Existing trust flags authorize the fallback. If
the default server advertises no rename provider, Rhumbly skips opening the file
on that server.
See [PHP servers](#php-servers).

Override the executable with `--server <path-or-binary>` and supply its exact
arguments using repeatable `--server-arg` flags, for example
`--server custom-lsp --server-arg=--stdio`. Use `--timeout <seconds>` for the
per-exchange deadline and `--limit <count>` to cap returned facts.

For MCP, the operator must start `rhumbly mcp --trust-lsp`, and each call must
supply `trust_lsp: true`. Add `--allow-lsp-server-override` to the MCP startup
command to permit client-supplied executable or argument overrides.

Pyright answers before it has listed the files of the project. Rhumbly waits for
its `Found N source files` message, for ten seconds at most, so that references
and renames cover files that are not open. A project setting that hides Pyright's
log messages also hides this one, and results can then miss files.

## Readiness and unavailable results

Rhumbly waits after initialization and document sync before the first semantic
request. Rust-analyzer must report a quiescent server status. Rhumbly records
its reported health. Other servers can signal loading with work-done progress.
Rhumbly waits for all started work to finish, with a 100 ms settle window when
no work starts. The first operation shares its deadline with readiness.
Warm sessions retain readiness after the first successful wait.

The TypeScript server loads a project when one of its files is opened, so Rhumbly
tracks readiness for each `tsconfig.json` or `jsconfig.json`. It waits up to two
seconds, and at most half of the deadline, for the first load of a project to
start, and then until it ends. Files of a project opened before, and files
without a config, use the 100 ms window.

JSON and JSONL reports add an optional `reason` field to `rhumbly.semantic.v1`
and the diagnostics and edit-preview schemas. MCP returns the same field in
the tool's JSON report. The field is omitted when Rhumbly has no evidence for
one of these reasons.

| Reason | Meaning |
| --- | --- |
| `loading` | The deadline expired before the server became ready. |
| `server_missing_component` | A rustup proxy reported that the rust-analyzer component is unavailable. |
| `server_missing_runtime` | The .NET host reported a missing runtime. Check `DOTNET_ROOT`. |
| `server_cache_unwritable` | Phpactor could not write to its index cache folder. |
| `project_not_loaded` | csharp-ls did not report the planted error: it did not load the project of the file, or the file belongs to none. |
| `project_load_unconfirmed` | The native C# workspace diagnostics response was empty and project loading could not be verified. |
| `no_project` | The server reported that it could not discover a project. |
| `server_crashed` | The server exited during an exchange. |
| `unsupported_method` | The required capability was absent or the server returned JSON-RPC `-32601`. |

Unsupported methods return the normal empty result with a successful CLI
exit, as do `no_project` and `project_load_unconfirmed`. For single-server
requests, readiness timeouts, component and runtime failures, unwritable
caches, failed project loads and unexpected exits return a nonzero CLI exit
and an MCP tool error with the reason in the report. A diagnostics sweep
reports server failures in the affected language's coverage. Call and type hierarchy,
rename, and code actions require a matching advertised provider. The same
request gate checks formatting providers.

Intelephense 1.18.5 emits the PHP fixture's P1006
return-type error with `intelephense.diagnostics.strictTypes` enabled. With its
default scalar coercion the fixture returns no findings. The parity fixture
sets strict checking in its own `.rhumbly/config.toml`. C# live operations require
`csharp-ls` on PATH.

Laravel's `auth()` helper is declared to return `Factory|Guard`, so Intelephense
reports `auth()->user()` and other guard methods as undefined (P1013). Laravel
forwards these calls to the default guard. When the vendored framework is present,
Rhumbly keeps such a finding and its severity and adds a `note`,
`likely false: Laravel forwards auth() calls to the guard`. Unknown method names
get no note.

Compact `diagnostics` output, for one file or a sweep, leaves out findings whose
note starts with `likely false` and ends with
`N likely false findings left out (--all shows them)`. They do not count towards
`--limit`. `--all` prints them with their note. JSON and JSONL, and therefore MCP,
always keep them and add `likely_false`, the number of such findings in the
report, when it is not zero.

Intelephense rewrites its workspace cache in place, so two servers of one
workspace can read it half-written and report existing types as undefined.
Rhumbly gives each Intelephense process a private temporary cache, removes it
with the server, and ignores a configured `storagePath`. It also waits for the
index and drops the findings from before it. This applies when the executable is
named `intelephense`; a launcher with another name keeps the shared cache. Every new server therefore indexes
the workspace again. Raise `--timeout` if a large project reports that the
server is still loading.

### PHP servers

Neither free PHP server covers every operation, so choose one per request.
Checked with Intelephense 1.18.5 (free tier) and Phpactor 2026.11.22.0:

| Operation | `intelephense` (default) | `--server phpactor` |
| --- | --- | --- |
| Call hierarchy | unsupported | unsupported |
| Rename | unsupported | methods and variables; free functions are rejected |
| Unused-import quick fix and organize imports | no code actions | Rhumbly preview from Phpactor's diagnostic |
| Return-type mismatch diagnostic | reported in strict mode | not reported |

Phpactor's own unused-import fix is a server command, which Rhumbly never runs.
It renames a class only when the file path maps to the class name, because the
file moves too.

Phpactor needs PHP 8.2 or later. Its phar needs the `zlib` extension and checks
for `openssl`, which only its TCP mode uses. A launcher outside the workspace
can select a specific PHP:

```sh
#!/bin/sh
export BOX_REQUIREMENT_CHECKER=0 # skips the openssl check; Rhumbly uses stdio
exec /absolute/path/php /absolute/path/phpactor.phar "$@"
```

By default Phpactor runs the project's generated Composer files
(`vendor/composer/autoload_*.php`) to locate classes. Rhumbly starts it with
`composer.enable` off; Phpactor finds classes through its own index instead,
which it stores in the user cache directory. Rhumbly waits until
that index is built, because a rename before then covers only the open file.
Raise `--timeout` if a first run on a large project reports that the server is
still loading. Rhumbly also ignores
`[lsp.init_options.php]` for Phpactor, because those options could name programs
for the server to run. For PHP files and files with an
unknown extension, such as `.inc`, both protections apply to every server whose
executable is not named `intelephense`, so a launcher can have any other name.
For files in other languages they apply only to executables whose name starts
with `php`.

Phpactor ignores a project's `.phpactor.json` or `.phpactor.yml` until you run
`phpactor config:trust` for that directory. Trusting it lets project
configuration re-enable tools that run code. Your own user-level Phpactor
configuration always applies.

For any live rust-analyzer, whether a rustup symlink proxy or a direct
binary (its `cargo` and `rustc` may still be rustup proxies), Rhumbly validates
both toolchain filenames in the workspace and its ancestors using the same
policy as semantic indexing. It rejects path selections and invalid files,
pins the validated channel or configured rustup default in
`RUSTUP_TOOLCHAIN`, and disables rustup auto-install for the child. A proxy
without any channel is refused; a direct binary then runs unpinned.

## Warm sessions and settings

Rhumbly tries the workspace daemon first. A trusted daemon reuses language
servers in its bounded `LspPool`. MCP uses an embedded pool when the daemon is
unavailable or declines a request under its trust policy. A standalone CLI
call can fall back to a one-shot server.

Put per-language configuration under `[lsp.settings.<language>]` in
`.rhumbly/config.toml`. Rhumbly loads settings at startup and before each warm
request. On change, Rhumbly sends `workspace/didChangeConfiguration` and
answers subsequent `workspace/configuration` requests with the new settings.
Invalid configuration fails the request explicitly.

```toml
[lsp.settings.rust.rust-analyzer.check]
command = "clippy"
```

Set server startup options under `[lsp.init_options.<language>]`. Both tables
use the base `typescript` and `javascript` keys for React documents. The config
file is limited to 64 KiB, and each language table is limited to 8 KiB of
JSON and 16 levels of nesting. For TS/JS sessions without an explicit
`tsserver.path` or a workspace TypeScript installation, Rhumbly checks for
TypeScript alongside the resolved language-server installation.

## Indexed SCIP data

`rhumbly index --scip <PATH>` publishes the structural index and imports the
supplied SCIP protobuf into the workspace store. The file must already exist.
The MCP `index` tool accepts the same input as `scip`, restricted to a
repository-relative regular file that stays inside the repository after
symlink resolution.
Indexed retrieval can use the imported semantic edges. Live requests still use
the selected language server. A plain reindex keeps SCIP rows whose recorded
endpoint hashes belong to the same set of indexed paths in both generations.
It removes invalidated edges in the same publication transaction and marks
affected semantic imports partial. The structural index can still be fresh.
Endpoint matching uses content hashes and does not re-run the compiler or resolve
changes to dependencies and build configuration.

[MCP tool arguments](mcp.md#live-language-server-tools)

## Generate SCIP during indexing

Run `rhumbly index --semantic --trust-tool` to publish the structural index and
generate SCIP for the detected languages. Use `--semantic-languages rust,go`
to restrict execution. `--semantic-timeout <seconds>` sets a shared deadline
for external indexers and setup across all selected languages (600 seconds by
default). Structural indexing and local verification and import can add time.
Generated documents use the same generation and workspace checks as `--scip`.
Rhumbly reads SCIP occurrences using both the legacy and typed range fields.
[SCIP protocol](https://github.com/sourcegraph/scip/blob/main/scip.proto)
Indexed refs, callers, callees, path, impact and graph queries can use verified
static edges without a running language server.

| Language and detection | Executable | Project code and configuration considerations |
| --- | --- | --- |
| Rust, root `Cargo.toml` | `rust-analyzer scip .` | Cargo can execute `build.rs`, proc macros and tool wrappers configured in `.cargo/config.toml`. |
| C#, `.sln`, `.slnx` or `.csproj` | `scip-dotnet index` with discovered manifest paths | MSBuild targets, Roslyn analyzers and source generators can execute project-selected code. |
| PHP, root `composer.json` | `scip-php` | The indexer can load project or vendor autoloaders in the copy. Optional Composer setup disables scripts and plugins. |
| TypeScript, root `tsconfig.json` | `scip-typescript index` | The indexer reads project references and resolved packages. Rhumbly never installs JS/TS packages and sets package-manager script restrictions. |
| JavaScript, root `jsconfig.json` when TypeScript is not selected or has no config | `scip-typescript index jsconfig.json` | Uses the same JS/TS restrictions. When project inputs are present without either config, coverage is skipped with `no tsconfig`. |
| Python, root `pyproject.toml`, `setup.py` or `requirements.txt` | `scip-python index . --project-name <directory>` | Pyright interpreter selection can invoke a Python interpreter. Rhumbly disables user site packages and bytecode writes. |
| Go, root `go.mod` | `scip-go` | cgo is disabled and Go module mode is read-only. Go workspace mode and VCS fetching are disabled. Network-enabled Go uses the public module proxy without direct fallback. |

Rhumbly resolves tools using trusted absolute PATH directories outside the workspace
and Git metadata. Repository configuration cannot select executables. Put overrides
in `$XDG_CONFIG_HOME/rhumbly/config.toml` or, when XDG_CONFIG_HOME is unset or
relative, `~/.config/rhumbly/config.toml`, outside the workspace. An example follows.

```toml
[semantic.tools]
rust = "/opt/rhumbly-tools/bin/rust-analyzer"
go = "/opt/rhumbly-tools/bin/scip-go"
```

Override user settings on the CLI with repeatable
`--semantic-tool LANGUAGE=/absolute/path` flags. The basename of both the
provided path and its canonical target must match the expected executable.
One exception: a `rust-analyzer` rustup proxy (a link to the `rustup` binary)
is accepted, and Rhumbly runs the proxy path because rustup dispatches on the
name it is invoked as; the proxy directory must pass the same trust checks.
Because rustup reads `rust-toolchain(.toml)` from the workspace and every parent
directory, Rhumbly refuses the proxy when any of those files selects a toolchain
by `path`, names a channel that looks like a path, or cannot be parsed (a
channel name is fine); pass the toolchain's own `rust-analyzer` with
`--semantic-tool` instead. Rust tools run with `RUSTUP_TOOLCHAIN` pinned to the
validated channel (or rustup's default toolchain), so files written later
cannot redirect rust-analyzer's own `cargo`/`rustc` calls (this also takes
precedence over a `rustup override` for the workspace). On
Unix the executable must have an execute bit, and the file and its canonical
ancestors must be owned by the current user or root and have group and world
write permissions disabled. Rhumbly otherwise executes the validated canonical
path and includes resolved paths in the trust error and language report.

Homebrew installs under an admin-group-writable `Cellar`, so Homebrew tools
(and the `go` or `php` an indexer shells out to) fail these checks by design.
The error names the refused folder. For `rust-analyzer` and `scip-go`, which are
single files, it also prints the command that copies the binary to
`$HOME/.local/share/rhumbly/tools` and the `--semantic-tool` option for the copy.
Copy it again after an upgrade. A `rust-analyzer` from Homebrew `rustup` is a
proxy that resolves to a file named `rustup`, so a copy would not work. The
error then says to run `rustup which rust-analyzer` and to pass the toolchain
binary that it prints with `--semantic-tool rust=...`. Rhumbly does not run that
command, and the permission check applies to that binary too.
`--trust-lsp` does not apply this check.
Install the tool, or a small launcher script that runs it by absolute path, in
a directory you own and point `[semantic.tools]` at it. Interpreters and
toolchains an indexer needs (`go`, `php`, `node`) must also be on a trusted
PATH entry; Rhumbly drops untrusted PATH entries from the indexer environment.

For a user-local .NET install, set `DOTNET_ROOT` to it. When `DOTNET_ROOT` is a
trusted directory outside the workspace, Rhumbly passes it to `scip-dotnet` and
puts it first on the indexer's PATH, so the `dotnet` used for restore matches
the runtime that hosts the indexer. Indexing is offline by default with an
isolated NuGet cache, so the project must target a framework whose reference
pack ships with the installed SDK (or index with network enabled).

Only pass `--trust-tool` when you trust the executables, workspace and build
configuration. Tools run with your user permissions. Rhumbly restricts the
environment, uses fresh synthetic HOME and XDG directories, disables global
and system Git configuration, and terminates tool process groups. Rust can
access the selected toolchain and the user's real rustup directory, with
automatic toolchain installation disabled.

SCIP files are capped at 128 MiB and kept outside the source tree. A plain
workspace whose Rhumbly storage is inside the root uses the OS temporary
directory for artifacts. Rhumbly hashes each output after its indexer exits
and verifies the exact bytes passed to the importer. It also fingerprints
tracked and index-eligible files, `.rhumbly/config.toml`, Git configuration
and default Git hooks before execution and checks them after each language.
The source check follows the workspace ignore rules. It also skips untracked
files in `target/` beside `Cargo.toml`, `obj/` and `bin/` beside a .NET
project manifest, `.gradle/` beside a Gradle build or settings file, and
`__pycache__/`. New `Cargo.lock`, `package-lock.json`, `composer.lock` and
`go.sum` files require a corresponding manifest already present beside them
and must be regular files without execute bits. Changes to pre-existing
observed lockfiles, ignored lockfiles beside observed project manifests, and
tracked sources still abort generated SCIP import. This is a detection control. Rhumbly provides no sandbox to
prevent writes or network access.

`--allow-network` enables dependency resolution. Offline settings are
advisory and include skipping .NET restore and disabling Go's module proxy.
Provision needed toolchains and dependencies for offline runs. PHP needs
`vendor/`. With both `--semantic-setup` and `--allow-network`, Rhumbly may run
`composer install` in a bounded temporary copy with scripts, plugins and
audit disabled and distribution archives preferred. The optional `composer`
override follows the same executable rules.
[scip-php CLI](https://github.com/davidrjenni/scip-php/blob/main/bin/scip-php)

Compact output includes status, resolved paths and counts by language. JSON
and JSONL use `rhumbly.index.v2` with a `semantic` report, including tool
versions when available, duration, document and occurrence counts, and a
bounded stderr tail for failed or timed-out runs. Lines that look like
credentials (secret-named keys, bearer values, URL userinfo, common token
prefixes) are dropped; redaction is heuristic, so review output before sharing
it. Missing tools and
unsuccessful runs report partial coverage and leave the structural index
available. Generated SCIP with zero importable documents or occurrences is a
failed run.

For JavaScript, put the files in the project configuration's input set. With
`tsconfig.json`, set `"allowJs": true` under `compilerOptions` and include your
JS paths. With `jsconfig.json`, the indexer enables `allowJs` and you still
control the inputs through `include` or `files`. `checkJs` controls diagnostics.
When both configs exist, the default run uses `tsconfig.json`. Pass
`--semantic-languages javascript` to use `jsconfig.json` explicitly.
Rhumbly does not use `--infer-tsconfig`, which can write a new configuration into
the source tree. It does not install Node dependencies.

When Homebrew's PATH directory is group-writable, use
`--semantic-tool go=/absolute/path/scip-go` (or the corresponding user setting)
with an executable whose canonical path satisfies the permissions above. Go
also needs a `go` executable on the filtered PATH. Add the trusted canonical
Go installation's bin directory to PATH if the Homebrew shim directory was
rejected. npm's `node_modules/.bin/scip-typescript` can resolve to a script
named `main.js`, which fails the canonical basename check. For an existing
trusted installation, create a real executable launcher named `scip-typescript`
in a directory you control. Have it execute the installed Node binary and
indexer script by absolute path, forwarding `"$@"`. Set
`--semantic-tool javascript=/absolute/path/scip-typescript` or the corresponding
user setting. Use the `typescript` tool key for TypeScript projects.

### Unused-import previews

Quick fixes for Python, Go, C# and PHP and import organization for Rust, Python, C# and PHP can use an unused-import diagnostic when the server supplies no applicable edit. Rhumbly recognizes the LSP Unnecessary tag and known language-specific unused-import codes. It checks the import syntax and grounds the deletion against the current file hash. Shared statements are left alone when the diagnostic does not provide a safe standalone range. A fallback action has `source: "rhumbly"`, `synthesized_from_diagnostic` (the diagnostic code, or tag 1 when absent), the requested action kind and an `inferred` edit preview. Rhumbly leaves applying the preview to the caller.
