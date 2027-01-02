# Slice 10 spec: change impact (FR-09, first increment)

## Goal

`rhumbly impact` answers "what does this change touch?" for a coding agent:
- the changed symbols between a base revision and the working tree;
- their direct and transitive callers;
- the tests among those callers.

Every fact carries its certainty and the reason it may be incomplete. The command never claims that a test set is complete or safe (PRODUCT.md FR-09).

Out of scope for this increment:
- contracts (OpenAPI, protobuf);
- build-graph dependents;
- semantic adapters;
- comparing two historical revisions where neither is the working tree;
- `rhumbly watch` (FR-10).

## Command

```
rhumbly impact [--base <rev>] [--depth 1..3] [--limit N] [--budget BYTES] [--strict] [--timeout S]
```

- `--base` defaults to `HEAD`. It accepts Git refs and object IDs with bounded parent traversal (`~N`, `^N`) and commit peeling (`^{}`, `^{commit}`). Revision expressions are capped at 4,096 bytes and can read up to 256 commit or tag objects, each capped at 8 MiB.
- Without Git, or with an unresolvable base, the command exits non-zero with a typed error.
- The comparison is between the base revision's tree and the current working-tree content. The working-tree side covers staged, unstaged and untracked files inside Rhumbly's file scope, which is `.gitignore` plus the Rhumbly exclusions.
- Output formats are `compact | json | jsonl` with a versioned schema, `rhumbly.impact.v2`. Ordering is deterministic. stdout carries results only.

## Pipeline (one retrieval core; CLI and MCP are thin transports)

1. **Changed files.** Walk the working tree with the same file scope and limits as `rhumbly index`.
   - Compare each file's content hash with the base tree's blob for that path, read through `gix`.
   - Classify each file as added, modified or deleted. Confirm absence with a no-follow metadata lookup before reporting deletion. Existing skipped files are unreadable or unsupported and carry no declaration or caller evidence. Submodule paths are omitted. Detect staged gitlinks using a no-follow read of the worktree’s Git index, capped at 64 MiB. An unreadable, split or oversized index makes gitlinks unknown and reports `submodules_not_compared`; it never fails the command.
   - A same-content rename stays a deleted path plus an added path that share one content hash. The report does not add a renamed kind and does not claim symbol lineage. `renames_not_detected` is omitted when every such pair is unique and the file set is complete. It stays when a hash matches more than one path on a side, a path has no content hash while the other side has a candidate, an unreadable or unsupported path sits beside an added or deleted path (two such paths are enough on their own), the file set is incomplete, or budget truncation drops one side of a pair. Different bytes stay an ordinary delete and add.
   - The list of changed files is bounded by `--limit`. Hitting the limit is a truncation reason.
2. **Changed ranges.** For each modified file:
   - Line-diff the base blob against the current content. Use Gitoxide’s imara-diff integration. Enabling `blob-diff` and `revision` adds 10 transitive crates. The dependency graph passes `cargo deny check`.
   - Map hunks to canonical byte ranges on both sides. Cap the combined input at 50,000 newline bytes and retain up to 4,096 hunks per file. An invalid hunk mapping is reported as truncation.
   - Binary or non-UTF-8 files count as changed as a whole, with no symbols.
3. **Changed symbols.** The current side uses the published index generation when it is fresh for that file, determined by comparing content hashes. Otherwise, and always for the base side, run the same Tree-sitter extractor in memory on the bytes. Never index or persist base content.
   - Pair declarations by language, kind and qualified name, matching byte-identical overloads first and pairing remaining overloads in source order.
   - **Modified:** a paired declaration whose bytes differ. Use hunks to select the innermost changed declaration, with containment as a fallback for changes outside the retained hunks. Include its containing type as context.
   - **Added:** a current symbol with no base symbol of the same (language, kind, qualified name).
   - **Deleted:** a base symbol with no current counterpart.
   - Signature-only changes are reported as modified. There is no separate class for them.
   - Every changed symbol carries the revision (the base, or `worktree`), the file hash, its range, the extractor, and certainty `explicit`.
4. **Dependents.** For each modified or deleted callable, run the existing callers traversal (`find_calls`, `CallQuery::Callers`) up to `--depth`.
   - Each link keeps the certainty and resolver the engine gave it (`candidate`, `inferred`, …).
   - For a modified or deleted type, call sites of its methods and constructors are dependents.
   - For a modified or deleted type, report indexed symbols whose declared value type uses that type's plain name (`type_usages`, certainty `candidate`). This covers fields, properties, constants, statics, and return types. Parameter annotations and any type name that is not one plain name stay unfollowed, so the report still includes `type_usages_not_expanded`. Caller expansion uses the members available in the changed file and named calls to constructible types.
   - For a modified or deleted type, methods and constructors in another indexed file are also dependents when that file declares a type with the same language, kind, and qualified name. The other file's declaration is the evidence. An impl block that does not declare the type is not associated. This is not symbol lineage. Paths in the changed-file set are excluded so a stale index row is not added beside the comparison. A changed file contributes those members only when its own comparison reports that type. Hitting the member cap is a truncation reason (`partial_type_members`).
   - Duplicates merge, keeping the strongest certainty and every retained path. Visit all roots at each depth. Before applying the dependent limit, order by minimum depth, strongest certainty, then path and byte range.
   - Each dependent records its *impact path*: the changed symbol, then each caller in turn, down to the dependent.
5. **Tests.** A dependent is a *test* when:
   - it carries a test marker in the source: Rust `#[test]`, `#[tokio::test]` or similar `*::test`; C# `[Fact]`, `[Theory]`, `[Test]`, `[TestMethod]`, `[TestCase]`; PHP a `test*` method in a class extending a `*TestCase`, or the `@test` / `#[Test]` attribute; or
   - its file sits under a conventional test path (`tests/`, `test/`, `*Tests/`, `*.Tests/`, `*Test.php`, `*_test.rs`).

   Markers are recorded at extraction if they are cheap. Otherwise the current file is re-read under the hash check. Each test records the dependent key and the match reason (`marker` or `path`). Tests reached through `candidate` links stay `candidate`.
6. **Uncertainty.** The report always includes an `uncertainty` list. Each entry is drawn from:
   - `candidate_links`
   - `truncated` (the reason)
   - `stale_index`
   - `dynamic_calls_in_changed_files`
   - `unsupported_language_files`
   - `deleted_symbols_have_no_current_callers_check`
   - `renames_not_detected`
   - `no_test_markers_found`, `test_markers_not_reached`, or `test_markers_unconfirmed`, depending on what a bounded marker scan established
   - `submodules_not_compared`
   - `type_usages_not_expanded`

   The report never states that the test set is complete.

## Bounds

- `--timeout` (default 10 s) is checked between operations. It is soft per file because an individual line diff cannot be cancelled.
- The byte `--budget` is a hard limit across all sections. Charge the selected encoding. Budget truncation drops dependents without test matches first, then removes test references together with their dependents. A cut appears on the first compact line and in structured `notices` with retained and known total counts.
- The base-side extraction uses the existing per-file node, time and size limits.
- A changed-files cap and a changed-symbols cap apply. Hitting either is a truncation reason.
- Traversal depth is at most 3, and the existing `CallLimits` apply.

## Security

- The base revision is read only through `gix` object access. Rhumbly does not check out, run hooks, or follow symlinks outside the repository scope.
- Gitoxide resolves the ref or object ID. Commit-message searches (`:/…`, `^{/…}`) are rejected because they can traverse history before a deadline check. Tree and index path expressions, reflog selectors and revision ranges are excluded from bounded commit resolution.
- Paths are repository-relative and validated against path traversal. Each tree object is capped at 8 MiB before decoding. Entry names and full paths are each capped at 4,096 bytes, and total enumerated path bytes at 64 MiB. A cap or duplicate tree entry stops comparison with explicit truncation. Non-UTF-8 paths are skipped with `unsupported_path`.
- Secrets exclusions apply to both sides.

## Tests

- **Fixtures, using a temporary Git repo built with `gix` or with `git` in tests only:**
  - modified function body, which produces dependents and tests;
  - added and deleted symbols;
  - a signature change;
  - a same-content rename, reported as a delete plus an add that share a content hash, without `renames_not_detected`;
  - an ambiguous same-hash delete and add, which keeps `renames_not_detected`;
  - a binary file;
  - an untracked file;
  - an excluded secret file;
  - a stale index, where the extractor falls back and `stale_index` is reported;
  - an unresolvable base, which gives a typed error;
  - the depth and limit caps;
  - deterministic ordering;
  - a changed type whose method lives in another file that declares the same type, whose caller is reported;
  - an impl in another file that does not declare the type, whose callers stay unreported.
- **Test detection:** one test per language marker and per path rule.
- **Budget:** budget compliance and the output schema snapshot fields, tested on behaviour, not as a dump.
- **Byte ranges and symbols:** a proptest for hunk byte ranges and focused tests for overload pairing, nested declarations, Rust impl context, identical-byte additions and deletions, and separate declarations on one line.

## Affected-tests command

`rhumbly tests --affected` is a thin view of this report, schema `rhumbly.tests.v1`. It lists directly changed test definitions and tests reached through caller evidence. The projection shows each test’s path, name, match reason, and certainty. Its budget covers the test view. `--diff` selects the same base revision as `--base`. When `uncertainty` is empty the recommendation is `reported_tests`. Any uncertainty recommends `full_suite`, except `no_changes`: a comparison of every tracked file that found no change leaves nothing to test. Neither value claims that the suite is a complete safe subset. The command does not execute tests.

## Evaluation

There are no accuracy claims. Record the latency of `rhumbly impact` on the dev corpus pins, using a synthetic edit per repository, as a dev signal. Any number that leaves the repo follows rhumbly-eval.
