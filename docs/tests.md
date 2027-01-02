# Affected tests

`rhumbly tests --affected` lists tests whose definitions changed and tests that `rhumbly impact` can reach from the working-tree diff (FR-09). It does not run them.

```sh
rhumbly tests --affected
rhumbly tests --affected --diff HEAD~1 --depth 2 --format json
```

`--diff` is an alias of `--base`. The other flags match `rhumbly impact`: `--depth`, `--limit`, `--budget`, `--strict`, and `--timeout`. Here `--limit` counts tests only; other callers do not use it up. When no test is found, the first line says `no tests found within --depth N`, and adds that deeper callers exist when a larger `--depth` (at most 3) would reach further. The byte budget covers the rendered test report in the selected format, including metadata and its final newline. It does not pay for evidence that only `impact` shows.

JSON and JSONL emit one `rhumbly.tests.v1` object. MCP exposes it through the `tests` tool, which requires `affected: true`.

- When the results are cut, the first line in compact output and `notices` in JSON, JSONL, and MCP give the shown count and the known total. “At least” means the search did not establish the total. Follow the suggested flag when present.
- `tests` contains `path`, `name`, `reason` (`marker` or `path`), and `certainty`.
- `uncertainty` is the impact report's uncertainty list.
- `test_recommendation.scope` is `full_suite_recommended` when Rhumbly finds a contract change, incomplete evidence, or no impacted tests. The structured `reasons` include `contract_breaking_change` for signature, removal, and visibility findings, `partial_or_stale_index`, `unsupported_language_or_dynamic_calls`, `truncated_dependents`, `untracked_or_deleted_files` (including paths added relative to the base), `files_not_compared`, and `no_impacted_tests_found`.
- `targeted_with_caveats` applies when Rhumbly finds tests with no uncertainty or a comparison of every tracked file finds no change. The latter reports only the reason `no_changes`, with an empty `reported_tests` recommendation. Real index or coverage uncertainty stays in `uncertainty`.
- The legacy JSON and JSONL `recommendation` field projects the same scope as `reported_tests` or `full_suite`.

When a changed source file has a stale indexed hash, Rhumbly can re-extract its current call sites and apply the same test-marker rules used for published files. Links from current syntax carry candidate certainty. For Rust, an explicit local import alias can connect an unqualified call to a changed function in the imported file. The published index still reports stale coverage, so the suite recommendation reflects that uncertainty.
