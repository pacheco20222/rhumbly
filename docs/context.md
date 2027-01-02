# Context compilation (`rhumbly context`, `rhumbly expand`)

Version 0 of FR-07 (context compilation) with FR-11 grounding. **Unevaluated:** every constant below is a starting point, not a measured result. No accuracy, recall or performance claim is made for this command. Measure it through `eval/` before reporting any number.

```bash
rhumbly context "fix publish_generation when extraction times out" --budget 8000
rhumbly context "fix publish_generation" --tokenizer rhumbly-code-v1 --budget 5000
rhumbly expand <handle from an item or an omission> --tokenizer rhumbly-code-v1 --budget 1000
```

`rhumbly context TASK [--budget N] [--limit N] [--lang LANGUAGE] [--strict] [--timeout SECONDS]`
and `rhumbly expand HANDLE [--budget N]` accept `--tokenizer bytes|rhumbly-code-v1` and the global
`--repo` and `--format compact|json|jsonl`. The budget defaults to 20,000 for context and
8,000 for expand, with a maximum of 1,048,576. The item limit defaults to 40 and tops out at
500. The schemas are `rhumbly.context.v1` and `rhumbly.expand.v1`. stdout carries results and
stderr carries warnings, hints, and errors. Command failures exit nonzero.

## Budget units

- `bytes` is the default. Context's byte budget covers the complete serialized result in the
  selected format, including metadata, bounded omission details and the trailing newline.
  Expansion's byte budget covers the escaped expansion text and metadata. Context reports the
  existing conservative token estimate (`budget.token_estimate.exact: false`).
- `rhumbly-code-v1` is offline and counts runs of Unicode letters and underscores, runs of ASCII
  digits, and runs of whitespace as one token each. Punctuation and other scalars count separately,
  as does each invalid byte when counting raw input. The limit applies to the full serialized result
  in the selected format, including metadata, the usage section, and the trailing newline.
  The usage section reports `tokenizer`, `tokens_used`, `token_budget`,
  `exact_token_guarantee: true`, and the complete serialized `bytes_used`. The `budget` object
  still describes the retrieval byte accounting.
- Context keeps the highest-ranked prefix that fits, then lists budget or limit
  omissions as space allows. Under tight context budgets, channel, task-term and coverage details
  may be omitted and `truncation.metadata_reduced` is set. Token-budgeted expansion shortens the verified text on a UTF-8
  character boundary. Both retain the maximum legacy retrieval byte bound as a resource cap.
  If the mandatory result fields cannot fit, the command fails with an empty stdout.

## Pipeline

All stages are deterministic and bounded. One wall-clock `--timeout` covers the whole run; at expiry the command stops and reports `query_timeout` instead of failing.

1. **Terms.** The task (at most 4 KiB) yields up to 32 distinct terms in task order: identifiers (3+ characters, minus a fixed stopword list), qualified names (`A.b`, `A::b`, `A\B`), path-like tokens (contain `/` or end in a known source extension) and quoted literals (`"..."` or backticks; a quoted single token is classified as that token). Stopwords are function words plus `add`, `change`, `fix`, `implement`, `make`, `need`, `update`, `use` and similar task verbs; see `crates/context/src/terms/words.rs`. Terms are echoed in the Output. A task with four or more lowercase words reads as a sentence: a definition that happens to be spelled like one of those words gets half the list weight and no exact-name boost.
2. **Channels.** Each channel reuses the existing engine through `rhumbly-search`; none re-implements retrieval.
   - `symbol`: exact-case definition lookup per identifier and qualified term (20 per term), falling back to ASCII case folding for an identifier with no exact hit.
   - `callers` / `callees`: one hop from the top 5 callable definitions, up to 10 each. Qualified terms rank first, then non-generic terms, then lookup order. Link evidence preserves the call query’s certainty and resolution, including `inferred` for `own_type`, `receiver_type`, `same_file`, `same_package` and `imported`, and `candidate` for `name_match`. Links are taken least ambiguous first, links to a name with more than 20 definitions are skipped and counted in `channels.<name>.skipped_generic`, and a callee call with an explicit path qualifier (`HashSet::new()`) only reaches definitions in the container it names, by the rule `rhumbly callers` already applies.
   - `path`: path substring search for path and identifier terms (10 per term).
   - `words`: definitions that cover the task's plain words (identifiers split at `_` and camelCase, at most 16 words, plural `s` ignored). A definition is considered when a word matches a part of its name or container. Matching is by equal words, by a word of four or more letters that starts the other (`retry`, `retrying`), or by six shared leading letters (`register`, `registration`). The 400 best names are then scored on the distinct words they cover in the name, container, path, and their first 4,096 bytes with the comment lines above; rarer words count more, and fewer than two distinct words is no match. At most 20,000 rows are read and 20 definitions kept. Unless the task mentions tests, test definitions come after all others.
   - `lexical`: literal content search for identifiers, literals and the last segment of qualified terms (50 hits per search, at most 12 searches including sub-words; each scans the published files). Lowercase identifier terms without a matching definition are searched case-insensitively. All primary terms are searched first; camelCase and snake_case sub-words are then searched case-insensitively, within the remaining cap, only for an identifier with no symbol or lexical hit.
3. **Units.** A hit becomes a range of verified bytes. A definition is its own range. A match or call site becomes its smallest enclosing definition (modules and namespaces excluded) when that definition is at most 2,000 bytes or the match lies in its signature; otherwise a window of the matched line plus 3 lines each side (at most 2,000 bytes), labeled with the enclosing definition. A path hit becomes the whole file when at most 4,096 bytes, otherwise its first 40 lines (at most 4,096 bytes).
4. **Fusion.** Each ranked list (channel, term, via) contributes `weight / (60 + rank)` to every unit it contains; a unit keeps the best contribution per list, and each evidence entry reports its `weight`. Weights: a generic term (20 or more definitions of the name, or 200 or more call sites) halves its lists; a callers or callees list is weighted `1 / ambiguity` of the linked name (halved again when the expanded definition is generic); a lexical hit takes a flat rank of 10 (scan order carries no relevance) and weight 0.5 when its term is natural-language-looking (lowercase ASCII letters only) with no definition by that name. The fused sum is clamped below 1.0 and multiplied by 0.8 for test files unless the task mentions `test` or `tests` as a whole word. A test file is one under a `test` or `tests` directory, a stem of `test`/`tests` or starting `test_` or `tests_` or ending `_test`, `_tests`, `Test`, `Tests`, or a `.test.` name part; `latest` and `attestation` do not match. Config and documentation results supported only by path matches are multiplied by 0.25. Prose files (`.md`, `.mdc`, `.mdx`, `.rst`, `.adoc`, `.txt`) and agent instructions (`AGENTS.md`, `CLAUDE.md`, and the `.agents`, `.claude`, `.codex`, `.cursor`, `.gemini` folders) that only word matches selected are multiplied by 0.05, which puts them below source; they stay in the items or omissions. This does not apply when the task names the file by path or uses a word such as `docs`, `readme` or `changelog`. The `words` list has weight 4 times the definition's share of the best coverage. Boosts are added last: 1.0 when a qualified term names the definition (it always ranks first), and 0.05 when an exact-case plain identifier has at most 3 definitions and none is generic. Scores are rounded to 6 decimals. Ties break on path bytes, then start byte.
5. **Dedup.** Units whose shown bytes overlap merge: a nested unit folds into its container; partially overlapping windows and file heads merge into one union window when it stays within 2,000 bytes; any other partial overlap folds into the higher-scored unit. A file unit never absorbs a grounded definition selected by symbol or lexical search: the file unit is dropped and its evidence moves to the definitions it contained. Merging works on the bytes actually shown, so a large definition (shown as its signature) does not swallow units inside its body. No byte range is emitted twice.
6. **Packing.** Items are taken in score order under a conservative retrieval byte bound. Items are independent, so a unit that does not fit is skipped and later, smaller units may still fit (this differs from `rhumbly search`, where order is the contract). A definition above 2,000 bytes is shown as its signature (up to the opening brace, at most 400 bytes) with `view: signature`; a definition that does not fit in full is retried as its signature. Final serialization then enforces the requested byte or token budget across the complete result in all formats. If output metadata leaves less room, the highest-ranked item prefix is retained. At most 20 highest-scored omissions are listed; `truncation.omitted_total` and `omitted_by_reason` preserve bounded counts for all omissions. The task echoes at most four terms and sets `terms_capped` when more were searched. A unit whose file is stale or whose range can no longer be sliced is dropped and counted under `skipped`, never listed as a budget omission. The deadline is checked between files and between units; at expiry the result so far is returned with `query_timeout`.
7. **Grounding.** Every item's text is read from bytes whose BLAKE3 digest matches the pinned generation. A file that changed is excluded and counted in `skipped.stale_files`. The context query checks for added, modified and deleted files once for its pinned generation, using `--lang` when supplied. Drift makes the report `stale` and adds a notice. `--strict` refuses drift or incomplete verification.

## Output

Each item has `rank`, `path`, `byte_range` (the bytes in `text`), `line`, `view` (`full`, `signature`, `window`, `file_head`), `unit`, `text`, `score`, `evidence`, `provenance` and `handle`. `provenance.certainty` is `explicit`: the bytes are source facts. Relationship evidence carries its own `candidate` certainty. Rhumbly never emits `verified_static` here. `snapshot.freshness` is `fresh`, `partial` or `stale`; `partial_reasons` lists why (`stale_files`, `generation_changed`, `query_timeout`, `missing_extractions`, `partial_extractions`, `invalid_index_entries`). `truncation.reasons` lists every cause in fixed precedence (`limit`, `budget`, `query_timeout`, `term_cap`, `channel_cap`) and `truncation.reason` is the first. `truncation.omitted_total` and `omitted_by_reason` count omissions beyond the bounded detail list. `truncation.metadata_reduced` marks omission of channel/task/coverage metadata to honor a tight complete-output budget. `budget.token_estimate` is the used bytes divided by 3, rounded up, and is flagged `exact: false`.

Compact output is for reading; json and jsonl are for machines. It prints one block per item (`## rank path:line kind name [view] score N`, an `evidence:` line, a `handle:` line, then the text). Every source text line is escaped and prefixed with `  | `, so source can never forge a `## `, `evidence: `, `handle: `, `~ ` or `-- ` line; `rhumbly expand` prefixes its text the same way. Use `--format json` when exact bytes matter.

## Generation pinning

The library API reads each stage in its own transaction, so a stage that reports a different generation than the one pinned at the start is dropped, the snapshot is marked `partial` with `generation_changed`, and `--strict` fails. Files are always checked against the pinned generation's digests.

## Expansion handles

A handle is `ah1.` plus the unpadded base64url of: generation (i64), start (u64), end (u64), file digest (32 bytes) and the UTF-8 path, big-endian. It is **not** a security token and has no signature. `rhumbly expand` decodes it (at most 2,048 characters, canonical encoding only), validates the path as a relative path with no `.` or `..` components, requires the published generation to equal the handle's (otherwise `handle invalidated: generation changed; rerun rhumbly context`, exit 1), requires the index to still hold the same file digest, re-verifies the bytes on disk, and opens the file using the workspace’s regular-file checks. A valid expansion also reports worktree drift in its freshness and notices. Expansion cuts text to a prefix on a character boundary and reports `truncated: true` when the byte or token budget requires it. The handle identifies source and is independent of the tokenizer. Select `rhumbly-code-v1` again on expansion to apply a token limit. A handle names the whole unit, so expanding a signature item returns the full definition. A handle that would exceed 2,048 characters (a path over about 1,400 bytes) is emitted as `null` (compact: `none`) rather than as text `expand` would reject.

On Unix, Rhumbly opens each relative path component from a directory descriptor without following symlinks, and opens the final entry in nonblocking mode before requiring a regular file. On non-Unix platforms, the separate pathname checks can race parent replacement or a swap to a blocking special file where supported.

## Known limits (v0)

- Lexical hits carry no relevance rank; only list weights and the fusion across lists order results.
- Each lexical search scans every published file, so large repositories rely on `--timeout`.
- Name-matched callers and callees are candidates; a static target is not proof of runtime dispatch, and similarly named symbols are not connected without evidence.
- Rust, C#, PHP, TypeScript, JavaScript, Python and Go have structural definitions. Other files appear only as path or lexical windows.
- Word coverage is spelling only. It does not know synonyms, and a word that appears only deep inside a large body or in no definition name does not help to find it.
- Lexical hits are the first 50 per word in path order.
- The generic-name probe counts at most 200 call sites for up to 8 identifier terms.
- No semantic channel, no test or document discovery beyond path and lexical matches, and no Chronicle dependency.
- Fuzz targets `context_handle` and `context_terms` exist (see `docs/fuzzing.md`); no campaign has been run for them.
