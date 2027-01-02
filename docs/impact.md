# Change impact

`rhumbly impact` compares a Git base commit with the current working tree and follows indexed caller evidence to potentially affected tests (FR-09).

## Command

```sh
rhumbly impact
rhumbly impact --base HEAD~1 --depth 3 --limit 100 --budget 32768 --format json
```

- `--base` defaults to `HEAD`. It accepts Git refs and object IDs with bounded parent traversal (`~N`, `^N`) and commit peeling (`^{}`, `^{commit}`). Commit-message searches (`:/…`, `^{/…}`) are rejected because they can traverse history before the next timeout check. Object path expressions, reflog selectors and revision ranges are outside this bounded syntax. A workspace without Git or a base that cannot resolve to a commit returns an error.
- `--depth` defaults to 1 and accepts 1 through 3. `--limit` defaults to 50 and caps changed files, changed symbols, and distinct dependents. Tests and other dependents share it: other callers cannot take more than half while tests are waiting.
- `--budget` defaults to 16,384 bytes and covers the full output, including metadata and the closing newline. The budget is charged to the selected output. JSON may use compact whitespace to fit. A budget below the minimum report size returns an error.
- `--strict` requires a fresh index with extraction coverage. In ordinary mode, Rhumbly extracts changed source in memory if the matching index evidence is missing or stale. Caller discovery still uses the published generation. Run `rhumbly index` to refresh caller evidence after worktree changes.
- `--timeout` defaults to 10 seconds. Rhumbly checks the deadline between operations and reports `query_timeout` when it stops early. The timeout is soft per file because an individual diff cannot be interrupted.

The comparison uses Git blob and worktree bytes. A worktree file that differs only by the CRLF to LF conversion Git would apply to it (`core.autocrlf` and the `text`, `crlf` and `eol` attributes) is unchanged, and in an edited file of that kind only the edited lines are hunks and changed declarations. Content committed with CRLF is compared byte for byte. Hashes and byte ranges always describe the real bytes, so a same-content rename in a CRLF checkout has different `before` and `after` hashes. `status --git` follows the same rule. Clean and smudge filters, `ident` and `working-tree-encoding` are not applied, and no filter command runs. A tracked symlink is compared by its target text, as Git stores it, and is never followed: an unchanged link is no change, and a retargeted or removed one is reported with `changed_symlinks`. With `core.symlinks=false` the checked-out file is compared with that text. Untracked links, and on Windows real symlinks, are not compared. Worktree coverage includes staged, unstaged and untracked changes in Rhumbly scope. It uses the same file and traversal bounds as indexing. Text diffs cap the combined input at 50,000 newline bytes and retain up to 4,096 hunks per file. Rhumbly applies the workspace ignore rules and secret exclusions. A same-content rename stays a deletion and an addition whose file hashes match. Rhumbly does not emit a renamed kind or symbol lineage. Git trees are read through object access. The command caps each tree object at 8 MiB, each entry name and full path at 4,096 bytes, and total enumerated path bytes at 64 MiB. It stops comparison when a base tree exceeds a cap or contains duplicate entries. To identify staged gitlinks, Rhumbly reads the worktree’s Git index without following symlinks. If the index is unreadable, split or larger than 64 MiB, gitlinks are treated as unknown and the report includes `submodules_not_compared`; the command does not fail.

## Report

Compact output summarizes the result for readers. JSON and JSONL emit one `rhumbly.impact.v2` report, and MCP exposes the same report through the `impact` tool.

- `notices` appears when results are cut. Compact prints the same notice first. It gives the shown and known total counts, says “at least” when enumeration was incomplete, and identifies the flag to raise when one can recover results.
- `base_revision` identifies the resolved commit. `generation` identifies the pinned index, when present, and `freshness` describes its coverage.
- `changed_files` contains added, modified and deleted paths with applicable `before` and `after` evidence. Tracked files come first; files that are not in the Git index follow with `untracked: true`, those in a supported language before the rest, so scratch files do not use up `--limit` first. Compact output groups them under `untracked files: N`, shows every one in a supported language and names at most three others. Each text hunk contains half-open byte ranges on the base and current sides. Binary and non-UTF-8 content changes have whole-file evidence and an empty hunk list. Skipped worktree entries that cannot be confirmed absent are reported as `unreadable` or `unsupported` with no symbol or caller evidence.
- `changed_symbols` contains declaration additions, modifications and deletions. Modified declarations differ in their bytes or test-marker status. Changes inside nested declarations select the innermost changed symbol and include its containing type as context when found. A signature change is a modification. When classified, `contract_change` describes the syntactic change, including `body_only` for implementation edits with unchanged visibility and signature. Changing a non-constant initializer is an implementation edit. A compile-time constant value remains part of the signature. Evidence carries the Git base revision or `worktree`, BLAKE3 file hash, half-open byte range, extractor ID, and `explicit` certainty.
- `affected_contracts` lists `signature_changed`, `contract_removed`, `contract_added`, and `visibility_changed` for extracted surface declarations. Each entry includes the qualified `symbol`, change direction, path, and explicit byte evidence from the worktree or from the base for removals. Rhumbly checks Rust public and restricted-public items, traits, and struct and enum shape, C# public, protected and internal declarations and interface members, PHP class, interface and trait headers and public or protected members, Go exported variables and constants, and public or protected JavaScript and TypeScript fields. These are syntactic findings. Runtime compatibility and dispatch remain outside this evidence.
- `test_recommendation` includes a `scope` and a deterministic list of `reasons`. See [Affected tests](tests.md) for the scope values.
- `dependents` groups directly changed tests and direct or transitive callers. Each `impact_paths` entry starts with the changed symbol or test declaration and lists the call sites in order. Directly changed tests have a path with no call sites. Other paths retain the resolver and certainty of each call site. A path carries its weakest link's certainty. The grouped result carries the strongest reported path certainty. Directly changed tests come first. Callers are ordered by minimum depth, strongest certainty, then path and byte range.
- `type_usages` lists indexed symbols whose declared value type uses the plain name of a modified or deleted type. Each entry carries the symbol path, name, kind, stored `value_type`, evidence, `candidate` certainty, and the changed type's qualified name. A C# arity suffix and a PHP global `\` marker still match that plain name. The list is capped by `--limit`.
- `observed` may list runtime observations mapped to changed or dependent paths. These `observed_runtime` records are separate from static callers and dependents, retain their mapping certainty and staleness, and never contribute to static certainty counts.
- `tests` contains `dependent_key` references to entries in `dependents` and a `reason` of `marker` or `path`. Dependent keys are local to the report. Budget truncation drops dependents without test matches first. Marker checks use hash-verified bytes and recognize Rust `#[test]` and namespaced test attributes, C# `Fact`, `Theory`, `Test`, `TestMethod` and `TestCase`, PHP `@test`, `#[Test]` and `test*` methods in classes extending a `*TestCase`, Python test names and pytest markers, Go test, benchmark, fuzz and example functions in `*_test.go`, and plain JavaScript and TypeScript test registrations. Path matches include `test/`, `tests/`, directories ending in `Tests/`, `*Test.php` and `*_test.rs`. The path heuristic can flag helpers as tests and miss unmarked tests in unconventional paths.

## Uncertainty and limits

| Reason | Meaning |
|---|---|
| `changed_symlinks` | A tracked symlink was retargeted or removed. Its effect is not followed. |
| `candidate_links` | Some caller paths rely on name matches. |
| `unknown_receiver_calls` | Some calls use the name of a changed method on a PHP class that nothing states, so they are not among the dependents. `rhumbly callers` counts them. |
| `truncated` | A budget, limit, deadline, or incomplete extraction constrained the report. See `detail`. |
| `stale_index` | The published generation was unavailable or differed from the current worktree. |
| `dynamic_calls_in_changed_files` | Analysis of changed files found dynamic PHP calls on either side of the comparison. |
| `unsupported_language_files` | Some changed files have no structural extractor. |
| `unsupported_calls_in_changed_files` | A changed file contains call syntax outside the structural extractor’s supported named calls. |
| `binary_changed_files` | A changed file contains binary or non-UTF-8 content. |
| `deleted_symbols_have_no_current_callers_check` | Results can include candidate references using the deleted spelling. Current resolution of the deleted declaration cannot be verified. |
| `renames_not_detected` | A same-hash delete and add could not be reported uniquely. The file set was incomplete, one hash matched more than one path on a side, a path had no content hash while the other side had a candidate, an unreadable or unsupported path sat beside an added or deleted path (two such paths are enough on their own), or budget truncation dropped one side. |
| `submodules_not_compared` | Rhumbly skipped Git submodule paths found on either side, or could not read the worktree's Git index (unreadable, split or over 64 MiB), so gitlinks are unknown. |
| `type_usages_not_expanded` | A changed type was not followed through parameter annotations or through type names that are not one plain name. Declared field, property, constant, static, and return types whose plain name matches are listed in `type_usages` as `candidate` facts. |
| `no_test_markers_found` | The marker scan found no supported markers. Test path matches may still appear. |
| `test_markers_not_reached` | Supported markers were found, but the comparison did not reach a marked test. |
| `test_markers_unconfirmed` | The marker scan could not establish whether markers were present. |
| `no_changes` | Every tracked file was compared and none changed relative to the selected base. |
| `files_not_compared` | No compared file changed, but there are untracked symlinks, submodules, or tracked files that are ignored or secret, which Rhumbly does not compare. |

When every tracked file was compared and none changed, compact output says that
tracked file contents match the base revision. The test recommendation is
`targeted_with_caveats` with the sole reason `no_changes`. Index and coverage uncertainty is still visible. File modes are not
compared. With `files_not_compared`, the output says so and the
recommendation stays `full_suite_recommended`.

`rhumbly tests --affected` prints that test list as `rhumbly.tests.v1` and uses the same test recommendation. `--diff` is an alias of `--base`. The command does not run tests.

The test list is a set of potentially affected tests. The caller engine uses structural evidence and shares the limits in [Structural call sites](call-sites.md). Type impact covers method and constructor declarations found in the changed file, plus named calls to a constructible type. A modified or deleted type also follows methods and constructors in another indexed file when that file declares a type of the same language, kind, and qualified name. The match is that file's own declaration, not symbol lineage. Paths in the changed-file set are left out of this lookup, so a stale index row is not added beside the comparison. A changed file contributes those members only when its own comparison reports that type. Hitting the member cap reports truncation detail `partial_type_members`. An impl in another file that does not declare the type stays unfollowed. Build-graph dependents, semantic dispatch, and external contracts such as OpenAPI and protobuf remain outside this analysis.
