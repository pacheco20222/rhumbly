# Automatic coding agent setup

Install Rhumbly, index the target worktree, and add the standing rule for your agent. The rule tells the agent when to use Rhumbly during ordinary coding tasks. The skill supplies the routing and evidence checks. MCP and the CLI use the same retrieval engine (FR-12).

## Choosing CLI vs MCP

Prefer the **CLI (`--format compact`, the default) + skill** for shell-capable agents (Claude Code, Codex CLI, Antigravity, Cursor, Grok Build):

- **Lower context overhead:** Installing the skill alone loads routing instructions on demand, without registering every MCP tool schema in each session prompt.
- **Compact responses:** `--format compact` emits concise plain text instead of full JSON envelopes, leaving more context window for code.
- **Worktree and subagent friendly:** Passing `--repo <PATH>` (or running from the active worktree) works across branches, git worktrees, and subagents without restarting a pinned server.

Configure **MCP (`rhumbly mcp --repo <PATH>`)** when:

- The host has no shell tool or restricts shell execution.
- The host lazy-loads MCP tool schemas and you prefer typed JSON tool arguments over shell quoting.

When an agent reads MCP results, add `"--format", "compact"` to the server arguments (`rhumbly mcp --repo <PATH> --format compact`): results are then the [compact text](mcp.md#compact-results), many times smaller than JSON. The examples below keep the default JSON.

You can install the skill and standing rule alone for CLI-first use, and add the MCP server entry below only if your host needs it.

## 1. Install the CLI and index the target repository

Clone the Rhumbly source:

```sh
git clone https://github.com/pacheco20222/rhumbly.git
cd rhumbly
```

Then, in that checkout, using the Rust toolchain in [rust-toolchain.toml](../rust-toolchain.toml):

```sh
cargo install --locked --path crates/cli
export PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$PATH"
```

Alternatively, build the release binary and put its directory on your `PATH`:

```sh
cargo build --release --locked -p rhumbly-cli
export PATH="$PWD/target/release:$PATH"
```

Make the path available to the process that launches your agent. For GUI clients that use a different environment, set the MCP `command` to the absolute path to the binary.

Rhumbly indexes untracked files too. It honors `.gitignore` and skips common secret files such as `.env`, but it cannot recognize a secret kept in an ordinary file such as `passwords.md`. Before the first index, move such files out of the repository or list them in `.gitignore` or `.rhumblyignore`.

From the repository or worktree the agent will explore:

```sh
cd /path/to/target-worktree
rhumbly --version
rhumbly init && rhumbly index
rhumbly doctor
rhumbly status --coverage
```

`rhumbly init` stores the index inside the repository's Git directory, or in `.rhumbly/` when the directory is not a Git repository. It does not change source files. Run `rhumbly index` again after large changes.

### Language servers (optional)

Search, symbols, callers, impact and context need no other tools. Live diagnostics, navigation and rename previews use a language server that you install, and run only with `--trust-lsp`. [Servers for each language](semantic.md)

C# needs `csharp-ls` and a .NET runtime it can find. For a per-user .NET installation, start the agent with:

```sh
export DOTNET_ROOT="$HOME/.dotnet"
export PATH="$HOME/.dotnet:$HOME/.dotnet/tools:$PATH"
```

### Update Rhumbly

`rhumbly update` installs the latest `main` from GitHub with cargo, which uses the network. It does not copy the skill.

To update from your checkout instead, or to update the skill, go to the Rhumbly checkout, update the source, reinstall the CLI, and copy the skill again. For a global Claude Code setup:

```sh
git pull --ff-only
cargo install --locked --path crates/cli
cp skills/rhumbly/SKILL.md ~/.claude/skills/rhumbly/SKILL.md
```

Then run `rhumbly index` in each worktree. Queries refuse an index with an older schema until it is rebuilt.

## 2. Configure your agent

In the copy commands below, replace `/path/to/rhumbly` with the absolute path to the Rhumbly source checkout containing the [skill](../skills/rhumbly/SKILL.md). Merge snippets into existing agent configuration and instruction files. In MCP arguments, `.` means the server process's working directory. Use the absolute target worktree path if the client starts elsewhere or if you switch between worktrees. Each server stays bound to its startup worktree.

### Claude Code

Claude Code has a shell, so use the CLI with the skill. No MCP server is needed.

**For every project.** From the Rhumbly checkout, install the skill for your user:

```sh
mkdir -p ~/.claude/skills/rhumbly
cp skills/rhumbly/SKILL.md ~/.claude/skills/rhumbly/SKILL.md
```

Add the standing rule to `~/.claude/CLAUDE.md`. If that file already prefers another code-intelligence tool, skip this step and see [Alongside other code-intelligence tools](#alongside-other-code-intelligence-tools).

```markdown
For codebase discovery, load the `rhumbly` skill and use the Rhumbly CLI (`rhumbly --format compact`) in the active worktree first. If the worktree has no index, run `rhumbly init && rhumbly index`. Read known source locations directly.
```

**For one project.** Copy the skill to `.claude/skills/rhumbly/SKILL.md` in the target worktree and add the same rule to its `CLAUDE.md`.

Start a new session from the target worktree. The `rhumbly` skill should be listed, and exploration questions should produce `rhumbly` shell commands. [Claude Code skills](https://code.claude.com/docs/en/skills)

**Optional MCP server.** Only for a setup where Claude Code cannot run shell commands:

```sh
claude mcp add rhumbly -- rhumbly mcp --repo .
```

For shared project configuration, use this entry in the target worktree's `.mcp.json` instead, then approve the server and check `/mcp`:

```json
{
  "mcpServers": {
    "rhumbly": { "type": "stdio", "command": "rhumbly", "args": ["mcp", "--repo", "."] }
  }
}
```

[Claude Code MCP](https://code.claude.com/docs/en/mcp)

### OpenAI Codex CLI

Codex has a shell, so queries use the CLI. Its sandbox makes `.git` read-only, which is where Rhumbly keeps the index, so `rhumbly init` and `rhumbly index` fail there. A small MCP server, which runs outside the sandbox, takes over indexing. Add to `~/.codex/config.toml` or the target project's trusted `.codex/config.toml`:

```toml
[mcp_servers.rhumbly]
command = "rhumbly"
args = ["mcp"]
enabled_tools = ["index", "status"]
```

Codex asks before each `index` call. Non-interactive runs (`codex exec`) cannot ask, so they need a standing approval:

```toml
[mcp_servers.rhumbly.tools.index]
approval_mode = "approve"
```

With this configuration the tool writes only the Rhumbly index. It can run project build code only if you start the server with `--trust-semantic-index`.

Install the skill for every project, from the Rhumbly checkout:

```sh
mkdir -p ~/.agents/skills/rhumbly
cp skills/rhumbly/SKILL.md ~/.agents/skills/rhumbly/SKILL.md
```

Add to `~/.codex/AGENTS.md`, or to the target project's `AGENTS.md`:

```markdown
For codebase discovery, load the `rhumbly` skill and use the Rhumbly CLI in the active worktree first. The sandbox blocks writes to `.git`, so do not run `rhumbly init` or `rhumbly index` in the shell. When Rhumbly reports a missing or stale index, call the `index` tool of the `rhumbly` MCP server without arguments, then use the CLI for all queries.
```

Start a new Codex session and check `/mcp`. [Codex MCP](https://developers.openai.com/codex/mcp) · [Codex skills](https://developers.openai.com/codex/skills)

### Antigravity

In Manage MCP Servers, merge this into `~/.gemini/config/mcp_config.json`. For workspace scope, use `.agents/mcp_config.json` in the target project.

```json
{
  "mcpServers": {
    "rhumbly": { "command": "rhumbly", "args": ["mcp", "--repo", "/path/to/target-worktree"] }
  }
}
```

Install the shared Antigravity skill:

```sh
mkdir -p ~/.gemini/config/skills/rhumbly
cp /path/to/rhumbly/skills/rhumbly/SKILL.md ~/.gemini/config/skills/rhumbly/SKILL.md
```

Add to `~/.gemini/GEMINI.md`:

```markdown
For codebase discovery in projects with Rhumbly, load the Rhumbly skill and use Rhumbly first. Prefer the Rhumbly CLI (`rhumbly --format compact`) in the active worktree; use Rhumbly MCP tools only if shell access is unavailable and the server is bound to the active worktree. Read known source locations directly.
```

Open the target workspace and check that Rhumbly appears in Manage MCP Servers. [Antigravity MCP](https://antigravity.google/docs/mcp/) · [Antigravity customization discovery](https://antigravity.google/docs/customization-discovery/)

### Cursor

Add to `.cursor/mcp.json` in the target project:

```json
{
  "mcpServers": {
    "rhumbly": { "command": "rhumbly", "args": ["mcp", "--repo", "."] }
  }
}
```

Copy the [Rhumbly skill](../skills/rhumbly/SKILL.md) to `.cursor/skills/rhumbly/SKILL.md` in the target project. Create `.cursor/rules/rhumbly.mdc`:

```markdown
---
description: Use Rhumbly for codebase discovery
alwaysApply: true
---

For codebase discovery, follow .cursor/skills/rhumbly/SKILL.md and use Rhumbly first.
Prefer the Rhumbly CLI (`rhumbly --format compact`) in the active worktree; use Rhumbly
MCP tools only if shell access is unavailable and the server is bound to this
worktree. Read known source locations directly.
```

Open the target workspace and check that the Rhumbly server is enabled in Cursor's MCP settings. [Cursor MCP configuration](https://cursor.com/guides/coding-agent-mcp)

### GitHub Copilot

For Copilot CLI, register Rhumbly with the CLI or merge a server entry into
`~/.copilot/mcp-config.json`. Check `copilot mcp --help` for the installed
version's exact syntax:

```sh
copilot mcp add rhumbly -- rhumbly mcp --repo .
```

The equivalent JSON configuration is:

```json
{
  "mcpServers": {
    "rhumbly": { "type": "stdio", "command": "rhumbly", "args": ["mcp", "--repo", "."] }
  }
}
```

For VS Code Copilot agent mode, add this server to `.vscode/mcp.json` in the
target project:

```json
{
  "servers": {
    "rhumbly": { "type": "stdio", "command": "rhumbly", "args": ["mcp", "--repo", "."] }
  }
}
```

Add a repository rule in `.github/copilot-instructions.md` (or `AGENTS.md`):

```markdown
For codebase discovery, prefer Rhumbly search, symbol, callers/callees, query,
impact and context tools when the repository has a published Rhumbly index. Use
the active worktree and verify that results identify the intended repository
and generation. Read known source locations directly; do not use Rhumbly as a
substitute for tests, builds or source editing.
```

Start a new Copilot CLI or VS Code agent session, verify Rhumbly is listed among
available MCP tools, then ask a normal codebase question without naming Rhumbly.
Confirm the tool trace shows an Rhumbly call and the result belongs to the active
worktree. These instructions describe repository setup only; they do not
modify a user's Copilot configuration.

### Grok

For Grok Build CLI, add this to the target project's `.grok/config.toml`:

```toml
[mcp_servers.rhumbly]
command = "rhumbly"
args = ["mcp", "--repo", "/path/to/target-worktree"]
```

For another Grok-powered host that accepts local stdio MCP servers, use the same executable and arguments in its server config. The JSON examples above show the layout for hosts that use `mcpServers`.

Copy the [Rhumbly skill](../skills/rhumbly/SKILL.md) to `skills/rhumbly/SKILL.md` in the target project. Add this rule to its `AGENTS.md` or your host's system or project instructions:

```markdown
For codebase discovery, follow skills/rhumbly/SKILL.md and use Rhumbly first. Prefer the Rhumbly CLI (`rhumbly --format compact`) in the target worktree when a shell is available; use the Rhumbly MCP tools when shell access is unavailable and the server is bound to this worktree. Read known source locations directly.
```

In Grok Build, use `/mcps` to check whether Rhumbly is enabled. For a CLI fallback, run from the target worktree:

```sh
rhumbly --format compact status --coverage
rhumbly --format json search 'refresh token' --mode literal
```

With custom instructions alone, the agent needs a filesystem tool to read the skill and either MCP or a shell to invoke Rhumbly. You can run the CLI yourself and provide selected results to a chat-only host. [Grok Build MCP](https://github.com/xai-org/grok-build/blob/main/crates/codegen/xai-grok-pager/docs/user-guide/07-mcp-servers.md) · [Grok Build project rules](https://docs.grok.com/build/agents-window/rules)

### Alongside other code-intelligence tools

If your global instructions already name another tool, the agent receives conflicting rules. To try Rhumbly without changing them, say so at the start of a session:

```markdown
For this session, load the `rhumbly` skill and use the Rhumbly CLI for codebase discovery. This overrides instructions to use another code-intelligence tool first.
```

Replace the older rule once you have decided to switch. Subagents start without the session's instructions, so include the override in their prompts.

## 3. Verify automatic use

Start a new session and ask a normal exploration question about a symbol in the target repository without mentioning Rhumbly. Check the tool trace for an Rhumbly MCP call or CLI invocation and confirm the result identifies the intended worktree or its source. A request to read a known file can go straight to the file.

## Troubleshooting

| Symptom | Check |
| --- | --- |
| The client cannot start Rhumbly | Run `rhumbly --version` in the agent's environment or set an absolute binary path. Restart the client after changing its server configuration. |
| Results come from a different worktree | Check the `workspace` MCP tool or `rhumbly --repo /path/to/target-worktree workspace`. Update the server's `--repo` argument and restart it. |
| Snapshot is missing or unhealthy | Run `rhumbly doctor` and `rhumbly status --coverage` from the target worktree. Initialize if needed, then run `rhumbly index`. |
| A strict query rejects stale data | Run `rhumbly status --coverage`, refresh with `rhumbly index`, and retry with `--strict` or MCP `strict: true` on a supported query. Use direct source reads if refresh is blocked. |
| A symbol or relationship is missing | Check language and extraction coverage with `rhumbly status --coverage`. Inspect query truncation and verify relevant source directly. |
| An expansion handle stopped working | Rerun `context` and expand a handle from the current generation. |
| Rhumbly is connected but the agent skips it | Confirm the standing rule and skill are visible in a fresh session, then check the client tool permissions and trace. |

See the [MCP tool reference](mcp.md) for arguments and [Rhumbly operations](operations.md) for index health.
