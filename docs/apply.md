# Harness config: `weft apply`

`weft build` and `weft install` produce harness plugins. `weft apply` is the other
mode: it writes a plugin straight into each harness's own config files, the way a
dotfiles repo or a project would by hand, so one `weft.yaml` keeps your skills,
agents, instructions, MCP servers and hooks the same in every harness. It works at
two scopes: your user config (the default), and a project's.

```sh
weft apply ~/code/dotfiles --dry-run   # show every change, write nothing
weft apply ~/code/dotfiles             # apply it
weft apply ~/code/dotfiles --target claude,codex
weft unapply com.me/dots               # remove everything it placed
weft unapply                           # list the plugins applied here
```

## Project scope

In a repo, `--scope project` writes the project-level files each harness reads
(`.claude/`, `.mcp.json`, `.codex/`, `.pi/`, `.omp/`, `AGENTS.md`), from a
`weft.yaml` that usually lives in the same repo:

```sh
weft apply --scope project            # from the repo root
weft apply --scope project --check    # CI: exit 1 if the files are stale or hand-edited
```

Commit the generated files along with `.weft/applied.json`. Its paths are relative
to the repo, and the next apply uses it to remove what `weft.yaml` dropped.
`.weft/backup/` is gitignored. weft rewrites the ledger on every apply, so exclude
`.weft/` from formatters (Biome, Prettier) as you would other generated files. This repo
applies its own `AGENTS.md`, `CLAUDE.md` and Claude hook this way; see its `weft.yaml`.

When the plugin lives in the repo it configures, skills and Markdown agents and
commands are placed as relative symlinks to their source (`.claude/skills/review ->
../../.agents/skills/review`) rather than copies, so the commit doesn't duplicate
them and an edit to the source is live in every harness. A placement that lands on
its own source is left alone: a skill in `.agents/skills` is already where Codex and
pi look, and a `.claude/skills` that is itself a symlink to the skills directory
already covers Claude. A plugin outside the repo is copied, as at the user scope.

Instructions go to the repo's `AGENTS.md`, which Codex, pi and omp read, and
`CLAUDE.md` becomes the one line `@AGENTS.md`, so the text lives in one file. If
`weft.yaml` points `instructions` at `AGENTS.md`, that file is left as it is.
Project-scope paths differ from the user table below as follows:

| kind           | Claude Code          | Codex           | Cursor              | pi                | oh-my-pi          | Antigravity         |
|----------------|----------------------|-----------------|---------------------|-------------------|-------------------|---------------------|
| `skill`        | `.claude/skills/`    | `.agents/skills/` | `.agents/skills/`*  | `.agents/skills/` | `.omp/skills/`  | `.agents/skills/`   |
| `agent`        | `.claude/agents/`    | `.codex/agents/`  | `.cursor/agents/`*  | -               | `.omp/agents/`    | `.agents/agents/`   |
| `command`      | `.claude/commands/`  | - (user only)   | `.cursor/commands/` | `.pi/prompts/`    | `.omp/commands/`  | `.agents/skills/`** |
| `instructions` | `AGENTS.md` + `CLAUDE.md` | `AGENTS.md` | `AGENTS.md`        | `AGENTS.md`     | `AGENTS.md`       | `AGENTS.md`         |
| `mcp`          | `.mcp.json`          | `.codex/config.toml` | `.cursor/mcp.json` | `.pi/mcp.json` | `.omp/mcp.json` | `.agents/mcp_config.json` |
| `hook` (.json) | `.claude/settings.json` | `.codex/hooks.json` | `.cursor/hooks.json`* | -          | -                 | `.agents/hooks.json` |

\* Cursor also reads Claude Code's skills, agents and hooks and the shared
`.agents/skills` (its third-party import setting, on by default and always on in its
CLI). When the same apply writes those for Claude, Codex, OpenCode or pi, Cursor gets
nothing extra, or it would list each skill twice and run each hook twice. Hooks are translated
to Cursor's event names (`Stop` -> `stop`, `PreToolUse` -> `preToolUse`, ...) and tool
names in matchers (`Bash` -> `Shell`, `Edit` -> `Write`); `Notification` has no Cursor
event. Cursor's `.cursor/rules/*.mdc` files are left to you: weft has no equivalent of
their glob and description modes.

\*\* Antigravity has no commands, so a command becomes a skill that runs only when you
type its name. In a project that skill would sit in `.agents/skills`, where Codex,
Cursor, OpenCode, pi and oh-my-pi would load it as one of theirs, so weft skips it when
the same apply writes for any of them.

A plugin's hooks reach its own files through `${CLAUDE_PLUGIN_ROOT}`, which a harness
sets only for a plugin it installed. `weft apply` points those commands at the plugin's
directory instead: by absolute path for the user and for `--scope local`, and relative
to the project (`./agents/hooks/guard.sh`) in a project's committed config. The files
run from where the plugin lives, so keep it there.

Claude Desktop is user scope only. Codex, pi and omp only read a project's config once
you trust the project, as Antigravity does its sub-agents, hooks and MCP servers.

## Local scope: one developer's config for a project

Some config is personal: which MCP servers you run (a local database, a service only
you have access to), a hook only you want. `--scope local` writes a plugin into a
project's uncommitted config, and `--only` picks the components:

```sh
weft apply agents/mcp --scope local --only linear,postgres-localhost
weft apply agents/mcp --scope local     # later: refresh the same selection
weft unapply ai.acme/mcp --scope local  # remove them all
```

The selection is remembered in `.weft/applied.local.json`, which weft keeps out of git
(through `.weft/.gitignore`); pass `--only` again to change it. Keep these components in
their own plugin (here `agents/mcp/weft.yaml`), apart from the one the project scope
applies.

| kind           | Claude Code                                           | Codex, Cursor, pi, oh-my-pi, Antigravity |
|----------------|-------------------------------------------------------|-----------------------------|
| `mcp`          | `~/.claude.json` under `projects.<repo path>` (Claude's own local scope) | the project file, if git-ignored |
| `hook` (.json) | `.claude/settings.local.json`                         | the project file, if git-ignored (Codex, Cursor, Antigravity) |
| `instructions` | `CLAUDE.local.md`                                     | -                           |
| `settings`     | `.claude/settings.local.json`                         | the project file, if git-ignored (not Antigravity) |

Only Claude has per-developer variants of its files. For the others, the local scope
writes the project file (`.codex/config.toml`, `.cursor/mcp.json`, `.pi/mcp.json`,
`.omp/mcp.json`, `.agents/mcp_config.json`, `.codex/hooks.json`, `.cursor/hooks.json`,
`.agents/hooks.json`) only when git ignores it, and otherwise skips it with the reason,
so a personal server never lands in a commit. Codex's `AGENTS.override.md` replaces
`AGENTS.md` rather than adding to it, so local instructions have no Codex place. Cursor runs Claude's `settings.local.json` hooks too.

## Project-scoped components

Some of your own skills, agents and commands only make sense in one codebase: a
company's house style, a monorepo's test runner. `projects` limits a component to the
projects it names (an absolute path, or one starting with `~/`):

```yaml
- skill: skills/house-style
  projects: [~/code/acme]
- agent: agents/migrations.md
  projects: [~/code/acme, ~/code/acme-infra]
```

A user-scope apply doesn't place these in the user's config. It asks git for each
project's worktrees and places the component in every one, where the harness reads a
project's own skills, agents and commands (the project column of each adapter, such as
`.claude/skills/<leaf>/` and `.agents/skills/<leaf>/`). So the component loads in those
projects and nowhere else, in every harness, including the ones with no setting to turn
a user-level skill off per project.

- What weft places is kept out of git by a `.gitignore` beside it, so it never shows in
  `git status`: a skill's directory gets its own (`*`), and an agent or command gets a
  line in its directory's `.gitignore`. That outranks a repository `.gitignore` that
  re-includes committed skills (`!.agents/skills/**`), which `.git/info/exclude`
  doesn't. If that directory's `.gitignore` is committed, weft skips the component
  rather than edit it.
- A file git tracks there is never overwritten: weft skips it and says so.
- A project not on this machine is skipped without a message, so one plugin serves
  machines with and without it. One that exists but isn't a git checkout is reported.
- The placements are recorded in the user ledger (`~/.weft/applied.json`) by absolute
  path, so dropping a project or the component removes them on the next apply.
- weft places files only when it runs: a worktree created later gets the component on
  the next `weft apply`. Run it from your worktree tool's post-create hook to have new
  worktrees covered right away.
- Project and local applies skip these components, and plugin builds ignore the field.


A `settings` component (see [authoring.md](authoring.md#settings-components)) writes
the permission mode and rules, model, effort, env and attribution into each harness's
own settings. A value is written only where the harness means the same thing, or
something stricter; anything else is skipped and reported with the reason
(`weft apply` prints it), never mapped to something looser.

| mode           | Claude Code `permissions.defaultMode` | Codex `config.toml` | Cursor CLI `approvalMode` | oh-my-pi `tools.approvalMode` | Antigravity |
|----------------|---------------------------|----------------------------------------------------|----------------|---------------|-------------|
| `ask`          | `default`                 | `on-request` + `read-only` + `approvals_reviewer = "user"` | `allowlist`    | `always-ask`  | `agentMode ""` + `request-review` |
| `accept-edits` | `acceptEdits`             | - (no edits-only mode)                              | -              | `write`       | `accept-edits` + `request-review` |
| `auto`         | `auto` (user only)        | `on-request` + `workspace-write` + `approvals_reviewer = "auto_review"` | `auto-review` | - | `agentMode auto` |
| `bypass`       | `bypassPermissions` (user only) | `never` + `danger-full-access`                | `unrestricted` | `yolo`        | `accept-edits` + `always-proceed` |

pi has no approval system (it runs every tool), so a mode other than `bypass` is
reported as not enforceable. Cursor's approval mode is user-wide (the editor's is set
in its UI).

Where each harness keeps them:

- Claude Code: `.claude/settings.json` (project), `.claude/settings.local.json`
  (local), `~/.claude/settings.json` (user). Rules go to `permissions.allow/ask/deny`
  as `Bash(git diff)` + `Bash(git diff *)`, `Read(...)`, `Edit(...)`,
  `WebFetch(domain:...)`, `mcp__server__tool`. A user-scope `effort` goes under
  `modelSettings.<model.claude>`, since Claude ignores a user-wide `effortLevel` for
  current models; `max` has no Claude equivalent.
- Codex: `config.toml` (`approval_policy`, `sandbox_mode`, `model`,
  `model_reasoning_effort`, `shell_environment_policy.set`). `ask` and `deny` command
  rules go to `.codex/rules/<plugin>.rules` as `prefix_rule(...)` with `prompt` and
  `forbidden`. `allow` rules aren't written: a Codex allow runs the command outside
  the sandbox, which is more than other harnesses' allow.
- Cursor: allowed commands and MCP tools go to the editor's `permissions.json`
  allowlists; the CLI's `cli-config.json` (user) or `.cursor/cli.json` (project) gets
  `permissions.allow/deny` for one-word commands, paths, domains and MCP tools.
  Cursor has no ask list, model, effort or env setting.
- pi: `settings.json` `defaultProvider`/`defaultModel` (from `provider/model`) and
  `defaultThinkingLevel`.
- oh-my-pi: `config.yml` `tools.approvalMode`, `bash.patterns` (deny first, as the
  first match wins), `tools.approval.mcp__<server>_<tool>`, `modelRoles.default`,
  `defaultThinkingLevel`.
- OpenCode: the `permission` object in weft's `opencode.json`, written whole so
  its order is the rule order (OpenCode applies the last matching rule): the mode first
  (`ask` is `"*": "ask"` with reads allowed, `accept-edits` also allows edits, `bypass`
  is `"*": "allow"`; there's no `auto`), then allow, ask and deny rules. Commands go to
  `bash` as `"git diff *"`, paths to `read`/`edit` relative to the project (`./.env` is
  `.env`; absolute paths are skipped), MCP tools to `<server>_<tool>`. Domains are
  skipped (OpenCode's `webfetch` takes no pattern), as are effort, env and attribution.
  `model.opencode` is written as `model` (`provider/model`). OpenCode 2 also has a
  native `permissions` list; weft writes the V1 `permission` object, which both versions
  read.
- Antigravity: `~/.gemini/antigravity-cli/settings.json`, user scope only. Path rules
  that are globs and allowed domains are skipped, since Antigravity would match whole
  directories and subdomains.

## Where things go (user scope)

| kind           | Claude Code                       | Codex                                  | Cursor                       | pi                         | oh-my-pi                    | Antigravity                     | Claude Desktop |
|----------------|-----------------------------------|----------------------------------------|------------------------------|----------------------------|-----------------------------|---------------------------------|----------------|
| `skill`        | `~/.claude/skills/<leaf>/`        | `~/.agents/skills/<leaf>/`             | `~/.agents/skills/<leaf>/`*  | `~/.agents/skills/<leaf>/` | `~/.omp/agent/skills/`      | `~/.gemini/config/skills/<leaf>/`*** | -              |
| `agent`        | `~/.claude/agents/<leaf>.md`      | `~/.codex/agents/<leaf>.toml`          | `~/.cursor/agents/<leaf>.md`* | -                         | `~/.omp/agent/agents/`      | `~/.gemini/config/agents/<leaf>.md` | -              |
| `command`      | `~/.claude/commands/<leaf>.md`    | - (removed in 0.118)                   | `~/.cursor/commands/<leaf>.md` | `~/.pi/agent/prompts/`   | `~/.omp/agent/commands/`    | `~/.gemini/config/skills/<leaf>/` | -              |
| `instructions` | `~/.claude/CLAUDE.md`             | `~/.codex/AGENTS.md`                   | - (settings UI only)         | `~/.pi/agent/AGENTS.md`    | `~/.omp/agent/AGENTS.md`    | `~/.gemini/GEMINI.md`           | -              |
| `mcp`          | `~/.claude.json`                  | `~/.codex/config.toml`                 | `~/.cursor/mcp.json`         | `~/.pi/agent/mcp.json`     | `~/.omp/agent/mcp.json`     | `~/.gemini/config/mcp_config.json` | `claude_desktop_config.json` (stdio only) |
| `hook` (.json) | `~/.claude/settings.json`         | `~/.codex/hooks.json`                  | `~/.cursor/hooks.json`*      | -                          | -                           | `~/.gemini/config/hooks.json`   | -              |

\*\*\* Antigravity also reads `~/.agents/skills`, so it gets no copy of a skill the same
apply writes there for another harness.

Antigravity's sub-agents, commands and hooks are translated as they are in its plugins:
its own tool names, only its own model tiers, and only the hook events it has
(`SessionStart`, `PreToolUse`, `PostToolUse`, `Stop`). It runs a hook in the directory
that holds `hooks.json`, not in the project, so a hook that needs the project should use
`$CLAUDE_PROJECT_DIR`.

Antigravity's hooks also get different JSON on stdin and answer in different JSON, so weft
runs each one through a small script (`weft-hooks/<plugin>.sh`, next to `hooks.json`; it
needs `sh` and `awk`). A hook written for Claude Code then works as it does there:

- It gets `tool_name` and `tool_input` (for `Bash`, `Read`, `Write` and `Edit`, with
  Claude Code's argument names) and `$CLAUDE_PROJECT_DIR`.
- In `PreToolUse`, exit code 2 or a `permissionDecision` of `deny` blocks the call, and
  `ask` asks the user.
- In `Stop`, exit code 2 or `"decision": "block"` keeps the agent going.
- In `SessionStart`, what it prints, or its `additionalContext`, reaches the model.

What a `PostToolUse` hook prints is ignored, a changed input (`updatedInput`) is too, and a
matcher for MCP tools (`mcp__...`) doesn't match. On Windows, Antigravity runs hooks with
`cmd.exe`, so `weft apply` writes the command as it is: a guard doesn't block there.

A component a harness has no place for is skipped and listed with `--verbose`.
Notable gaps: Codex, pi and Antigravity don't speak SSE MCP servers; pi and omp hooks are
TypeScript extensions, not config; Claude Desktop takes only stdio servers (remote
ones are connectors added in the app), lives in `~/Library/Application Support/Claude`
on macOS, and is configured from WSL in the Windows profile, where its commands run
on Windows.

## OpenCode

OpenCode has no plugin system to install into, so `weft apply` is how a plugin reaches
it (`weft install` skips it and says so).

| kind           | user scope                            | project scope                |
|----------------|---------------------------------------|------------------------------|
| `skill`        | `~/.agents/skills/<leaf>/`            | `.agents/skills/<leaf>/`     |
| `agent`        | `~/.config/opencode/agents/<leaf>.md` | `.opencode/agents/<leaf>.md` |
| `command`      | `~/.config/opencode/commands/<leaf>.md` | `.opencode/commands/<leaf>.md` |
| `instructions` | `~/.config/opencode/AGENTS.md`        | `AGENTS.md`                  |
| `mcp`          | `~/.config/opencode/opencode.json`    | `opencode.json`              |

Skills share the `.agents/skills` path with Codex and pi. Agents and commands keep only
the frontmatter OpenCode reads (`description`, and `mode: subagent` for an agent): a
Claude Code `tools` list or model id means something else there. MCP servers go in an
`opencode.json` weft owns; OpenCode merges it with an `opencode.jsonc` beside it, so a
commented config of yours is never rewritten. OpenCode has no command hooks; settings
are covered under [Settings](#settings).

## Harness versions

Apply runs each harness's version command (`claude --version`, `cursor-agent --version`,
`agy --version`, ...) and compares it with the range weft's formats for that harness
were verified against. `--verbose` lists what it found.

- Not installed: everything is still written, so a fresh machine is configured
  before the agent's first launch.
- Outside the verified range: a warning. The config is still written, but the
  harness may have moved its format since weft was last checked against it.
- Older than a component needs (e.g. pi's `mcp.json` arrived in 0.99.0): that one
  placement is skipped and reported, and removed if an earlier apply placed it.
- `--strict` turns both into errors and writes nothing (useful in CI).
- `--harness pi@1.8.0,codex@0.130.0` declares versions instead of detecting them.

Cursor's version is a date (`2026.12.04-3564be9` is read as 2026.12.4), so its range
ends at a date to check it again by, not at a major version. Claude Desktop has no
version-printing CLI, so it isn't checked.

## Ownership

Shared config files (`~/.claude.json`, `config.toml`, `settings.json`) are also
written by the harness and by you, so weft edits only what it owns there: one
`mcpServers.<name>` key, one `[mcp_servers.<name>]` table, one hook group. Everything
else, including TOML comments, is left as it was.

Every placement is recorded in `.weft/applied.json` (under `~` or the project),
keyed by plugin id. On the next
apply, anything the plugin no longer declares is removed: a deleted skill's files, a
dropped MCP server's key. Weft never removes what it didn't place, and if you edited a
file or value since weft wrote it, it is left in place and reported as `keep`.

The first apply may replace files weft didn't place (say, a skill an older script
copied). Those are backed up under `.weft/backup/` first. Two plugins placing the
same file or key is an error, not a silent takeover.
