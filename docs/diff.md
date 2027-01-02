# Generation diff

`rhumbly diff [FROM] [TO]` compares symbols and graph edges in
two retained generations (FR-09). With no IDs, it compares the previous
retained generation with the current one. Comparing a retained generation to
itself returns an empty diff. Generation IDs are the integer IDs
reported by indexing, status, and doctor.

```sh
rhumbly diff
rhumbly diff 12 13 --format json --limit 100 --budget 32768
```

The versioned `rhumbly.diff.v1` result contains added, removed, and changed
symbols; added and removed imported semantic and conservative structural call
edges with their stored certainty; and a
per-source-file summary. Local symbol identity uses exact path, language,
declaration kind, container, and name. Within each group, Rhumbly matches
identical occurrences one for one, pairs remaining occurrences with the same
stored signature, then pairs any leftovers in source order. Each leftover pair
with changed range, signature metadata, or file hash is listed as changed.
Unpaired occurrences are additions or removals. Pairing overloads uses the
stored metadata and source order, so it cannot establish declaration lineage.
Reindexing identical source produces an empty symbol diff.

Each symbol includes its file hash, revision (nullable for plain workspaces),
range, extractor, certainty, and `static` evidence kind. Edges include imported
semantic relationships and source-spelled call sites joined to same-language
definitions only as `candidate`. Rhumbly never promotes a name match to a
verified edge. Edges are compared by endpoints, source range and certainty;
the result marks truncation if the generation fact cap or requested
per-collection limit was reached.

Publication retains the two newest generations by default. Each generation
keeps its file manifest, while identical file content and extraction rows are
shared, so reindexing does not duplicate unchanged source facts. Older
generations are deleted atomically during publication; their file rows and
stale observations cascade, and unreferenced content and extraction rows are
collected in the same transaction. Observations mapped to unchanged files are
carried to the next generation; changed-file observations remain stale on the
older snapshot until that snapshot is collected. This bounds live snapshot data, but SQLite
may keep freed pages in the database file; run `rhumbly gc --vacuum` to compact
it. `rhumbly gc` may remove retained generations too. If either requested ID is
no longer retained, `diff` returns `status: unavailable` and does not substitute
current content; `unavailable_generations` identifies each missing ID. If older
facts may be incomplete because the extractor set changed, semantic indexes
were imported later, or a fact bound was reached, the report returns
`status: incomplete`, `older_incomplete: true`, and explicit reasons rather
than reporting spurious additions. Edges are then left out. Symbols are still
compared (`symbols_compared: true`) unless the extractor set changed or a
generation holds more than 100,000 symbols. The edge causes that a large
repository reaches are a call name with 65 or more definitions (the candidate
fan-out cap) and more than 100,000 call edges; use `rhumbly impact --base` for
the callers of a change. `truncated_reasons` says why a list is cut. Compact
output prints each cause and the next step. The default budget is 16 KiB, and the maximum is 1 MiB. If the
result exceeds the requested budget, Rhumbly retains a deterministic prefix of each
collection, recomputes the file summary and marks the result truncated. It fails
if the budget cannot fit the required metadata. The first compact line and the JSON, JSONL, and MCP `notices` report the cut and any flag that can expand the result.
