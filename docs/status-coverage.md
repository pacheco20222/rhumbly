# Status coverage

`rhumbly status --coverage --repo PATH --format json` reports structural extraction
coverage (FR-14) and discovers package and project manifests (FR-01). It uses the
existing `rhumbly.status.v1` envelope (§5). The optional `coverage` section appears
in compact, JSON and JSONL output when requested.

`coverage.languages` is sorted by language label. Each row includes the versioned
`extractor` ID, `indexed_files`, `extracted_files`, `partial_files`, `symbols`,
`references`, `skipped_files`, `unsupported_files`, and `error_files`.
Counts come from the same pinned published generation as the status comparison,
including when the workspace is stale. Files with identical content each
contribute their own counts. References are syntactic call sites.

- Extracted files include complete and partial results. Partial results can
  contain recovered facts.
- Error files have a persisted failed or timed-out extraction. Skipped files
  are supported paths without a stored result for the active extractor version.
  Schema 8 does not distinguish unpersisted timeout, resource-limit, or read
  failure reasons in this count.
- Rows with incomplete files add `partial_paths` and `failed_paths`: the first
  100 of each in path order, against the totals `partial_files` and
  `error_files`. Compact output names 20 per language, then `and N more`.
- The `unsupported` row groups indexed paths without a structural extractor,
  including non-source files. Its extractor ID is null.

`coverage.manifests` lists up to 256 repository-relative paths from the current
workspace, sorted by path. `manifests_truncated` indicates additional matches
within the walk. The walk applies the same ignore, secret, symlink, file-count
and depth rules as status. Discovery uses filenames and never parses manifest
contents or resolves package membership.

Recognized filenames are `Cargo.toml`, `*.csproj`, `*.sln`, `composer.json`,
`package.json`, `tsconfig.json`, `jsconfig.json`, `pyproject.toml`, `go.mod`, `pom.xml`, `build.gradle`,
`build.gradle.kts`, `CMakeLists.txt`, `Makefile`, `Dockerfile`,
`docker-compose*.yml` and `compose*.yml`.

When the index is unavailable, manifest discovery still runs and the language
list is empty. Status opens the index read-only and never publishes a generation.

## Git working-tree changes

Add `--git` to include staged, unstaged, and untracked path arrays in the same
`rhumbly.status.v1` result. The bounded, read-only gix comparison and its
`--limit`/`git_truncated` behavior are documented in
[index operations](operations.md#git-working-tree-status).

## Per-file status (`--path`)

`rhumbly status --path FILE [--path FILE ...]` checks whether 1 to 100
repository-relative files are up to date and structurally parsed in the pinned
published generation (FR-10, FR-11). It cannot be combined with `--coverage` or
`--git`. Duplicate paths are answered once in asked order. Absolute paths, `..`,
NUL bytes, and symlinks leaving the repository are rejected with an error before
any file is read.

JSON and JSONL output use schema `rhumbly.status_paths.v1` with `generation`,
`revision`, and `files: [{path, state, freshness, language, extractor,
unparsed_lines: [{start, end}], unparsed_truncated, reason}]`.

States are evaluated first-match-wins:

- `not_indexed`: absent from the pinned generation (`reason`: `no such file`,
  `is a directory`, `ignored or excluded`, `added since the index`, or
  `no published index`).
- `deleted`: in the generation, missing on disk.
- `changed`: on disk with different content than the generation.
- `not_extracted`: file state `oversized` or `unstable`, or active-extractor
  status `extraction failed`, `extraction timeout`, or `extraction missing` for
  a supported language.
- `partial`: extraction status `partial`. Verified source bytes are reparsed
  with the extractor parser and limits to report up to 20 merged 1-based
  inclusive line ranges of `ERROR` and `MISSING` nodes (`unparsed_truncated`
  marks omitted ranges). If extraction was partial due to a cap rather than
  syntax errors, `reason` is `extraction limit reached`; if reparsing hits its
  limit, `state` stays `partial` with empty `unparsed_lines`.
- `complete`: syntax extraction succeeded (`ok`). This describes syntactic
  parsing only and does not imply semantic resolution or runtime behavior.
- `text_only`: indexed without a structural extractor for its language; only
  lexical search covers it.

Only the requested files are read and hashed; the workspace walk runs at most
once lazily when needed to distinguish `ignored or excluded` from
`added since the index`. The command exits 0 whenever the status question is
answered, including for `not_indexed` files and when no index is published.
