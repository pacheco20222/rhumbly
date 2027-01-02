# Implementation navigation

FR-03 and PRODUCT.md §5. Index the worktree with `rhumbly index`, then query a
type or an owned method.

```sh
rhumbly implementations IService --depth 2 --format json
rhumbly implementations Service.Run --repo /abs/path --rev HEAD --strict
rhumbly implementations '@src/service.rs:42' --timeout 500
```

Use an exact name or qualify it with dots, double colons, or backslashes. PHP
names are matched case-insensitively. A source identity `@path:name_byte_start`
selects a declaration by repository-relative path and the start of its
`name_range` from `rhumbly symbol`. These coordinates are scoped to the indexed
source. More than one target yields `ambiguous` with up to eight grounded
examples. A complete miss yields `unresolved`. A lookup that cannot establish
uniqueness or absence yields `incomplete`, and still lists the implementations
it found when exactly one target matched. A resolved target can have zero
implementations. Coverage counts only files in the target's language, so an
unread JavaScript file does not affect a PHP class. When no target matched, any
unread file counts.

Results follow written base hints breadth-first in deterministic generation
order. C# and PHP results anchor the derived declaration. Rust trait
implementations anchor the `impl Trait for Type` block, and supertraits are
traversed through trait declarations. Method results anchor same-named
declarations directly owned by a derived type or impl. C# matches also
respect known parameter counts. Compiler overload resolution, aliases,
extensions, inherited method bodies and methods in separate partial-class
declarations are outside this lookup. Short-name hints can match more than
one namespace.

Go types satisfy an interface without naming it, and Rhumbly does not match
method sets. A Go interface or method target is therefore `incomplete`, with
the notice `Go implicit interface implementations are not resolved`, never a
resolved zero.

Every implementation link is `candidate`. Each result has canonical
half-open byte ranges and provenance with revision, file hash and extractor.
Rhumbly checks the source bytes of the target, visited declarations and returned
methods against one pinned generation. Run `rhumbly status` for whole-worktree
freshness. The report can be `fresh`, `partial` or `stale`. Changed candidate files
are excluded. Strict mode refuses stale evidence or missing extractions, and
an unavailable index is a command error. With `--rev`, the full object ID or
`HEAD` must match the current worktree and its published generation. This
lookup has access to the current worktree generation only. Existing Rust
indexes require reindexing to load the new extractor's base facts.

Depth defaults to 1 and accepts 1–8. The traversal visits each declaration
once, with at most 1,024 nodes and 1,024 rows per lookup. `--limit` defaults
to 50 and accepts 1–10,000. `--budget` defaults to 16,384 bytes and caps the
results in the format being printed. `--timeout` is in milliseconds, from 1 through 300,000, with
a 10,000 ms default. The deadline interrupts active SQL and is checked
between source reads. Reported truncation distinguishes timeout, lookup
caps, result limit and byte budget.

JSON and JSONL use the `rhumbly.implementations.v1` envelope with `snapshot`,
`query`, `resolution`, `targets`, `results`, `truncation`, `coverage`, `budget`
and `skipped`. Each result adds `depth` to the grounded symbol fields.
JSONL emits one complete envelope per line. Compact output groups results into
sections by depth, symbol kind and certainty (`N <kinds> at depth D  certainty`),
with one directory line per directory in first-result order (trailing `/` or
`(root)`) followed by indented `FILE:LINE QUALIFIED_NAME` rows without columns.
Ambiguous and incomplete lookups still emit `target ...` lines, followed by the
resolution and snapshot summary footer.
