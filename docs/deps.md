# Indexed dependencies and service contracts

`rhumbly deps [QUERY]` reads Cargo, Composer, .NET and npm manifests and lockfiles, Go module manifests (`go.mod`), and explicit Rhumbly service manifests. `QUERY` is a case-sensitive package or service name substring. `--ecosystem` and `--path` narrow results, and `--unresolved` shows local references whose targets could not be established. JSON and JSONL use `rhumbly.deps.v1`. The MCP tool `deps` uses the same query and result schema.

`--path` accepts a repository-relative file, directory or glob. A notice
appears if the filter matches no indexed file of any type. The compact header
gives the reason for a partial result and names example paths when available.

`--rev` takes the full Git object ID of the published generation. In schema 8, Rhumbly verifies current file bytes against that generation's hashes. A changed revision or an added, modified or deleted manifest in scope makes the result stale. Changed manifests are omitted. `--strict` rejects drift and incomplete freshness checks. Run `rhumbly index` to refresh the manifest inventory. Unsupported input, parse failures, and scan limits can produce partial results. An index with no published generation is unavailable.

Registry requirements and locked versions are explicit declarations. Direct local path references can link to an indexed identity in the same ecosystem. Cargo aliases use their declared `package` name when checking the target. Workspace and repository patterns are extracted as declarations. MSBuild extraction reads literal project-file declarations and captures projects without an explicit package or assembly name by their project filename.

Each fact includes a 1-based `line` and a byte range in the verified file. Compact results show `path:line` followed by the byte range. Direct Cargo, Composer, and npm declarations include a `dependency_group` when applicable (`runtime`, `dev`, `build`, `peer`, or `optional`). Go facts include the module identity and single-line or grouped `require` entries. Go requirements use the groups `require` and `indirect`. Without `--path`, manifest facts appear before lockfile facts. Within each group, results are ordered by path and byte offset.

## Service manifest

Name the manifest `rhumbly-services.json`. The workspace walker reserves `.rhumbly/` for index state. Each service has a `name`, optional `bindings`, and optional `contracts`. A single binding can also be declared directly on the service with `repo`, `package`, and `ecosystem`.

```json
{
  "services": [
    {
      "name": "billing",
      "bindings": [
        {
          "repo": "https://git.example.org/apps/billing",
          "ecosystem": "npm",
          "package": "@example/billing"
        }
      ],
      "contracts": [
        {"kind": "openapi", "path": "api/billing.yaml"},
        {"kind": "protobuf", "id": "billing.v1"}
      ]
    }
  ]
}
```

Contract kinds are `openapi`, `protobuf`, and `graphql`. A contract entry can specify a `path`, an `id`, or both. Rhumbly reports the declared bindings and contract references as evidence from the manifest.

## Lockfile evidence

Rhumbly reads Cargo.lock, packages.lock.json, project.assets.json, composer.lock,
package-lock.json, pnpm-lock.yaml, yarn.lock, poetry.lock, uv.lock, exact
requirements.txt pins, and go.sum. A locked fact's `version` is the recorded
version and its `path` identifies the source. A dependency fact keeps its
declared constraint in `version`. Where Rhumbly can link a declaration to lock
evidence it also reports `resolved_version`, `resolved_from` and
`resolution_certainty`. Unestablished resolution is reported as `unresolved`.
Go requires a matching module and version in a neighboring go.sum. Go replacement
directives suppress that association. Lockfiles may contain multiple versions
and transitive dependencies. Rhumbly preserves those records individually.

Text lockfile parsers recognize literal records and skip dynamic or unsupported
constructs. Rhumbly performs no package installation, restore, lockfile
regeneration or project execution. Inputs use the published generation's file
hashes, the workspace's path and ignore rules, and bounded parsing.
