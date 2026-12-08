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

| kind           | Claude Code          | Codex           | Cursor              | pi                | oh-my-pi          |
|----------------|----------------------|-----------------|---------------------|-------------------|-------------------|
| `skill`        | `.claude/skills/`    | `.agents/skills/` | `.agents/skills/`*  | `.agents/skills/` | `.omp/skills/`  |
| `agent`        | `.claude/agents/`    | `.codex/agents/`  | `.cursor/agents/`*  | -               | `.omp/agents/`    |
| `command`      | `.claude/commands/`  | - (user only)   | `.cursor/commands/` | `.pi/prompts/`    | `.omp/commands/`  |
| `instructions` | `AGENTS.md` + `CLAUDE.md` | `AGENTS.md` | `AGENTS.md`        | `AGENTS.md`     | `AGENTS.md`       |
| `mcp`          | `.mcp.json`          | `.codex/config.toml` | `.cursor/mcp.json` | `.pi/mcp.json` | `.omp/mcp.json` |
| `hook` (.json) | `.claude/settings.json` | `.codex/hooks.json` | `.cursor/hooks.json`* | -          | -                 |

\* Cursor also reads Claude Code's skills, agents and hooks and the shared
`.agents/skills` (its third-party import setting, on by default and always on in its
CLI). When the same apply writes those for Claude, Codex or pi, Cursor gets nothing
extra, or it would list each skill twice and run each hook twice. Hooks are translated
to Cursor's event names (`Stop` -> `stop`, `PreToolUse` -> `preToolUse`, ...) and tool
names in matchers (`Bash` -> `Shell`, `Edit` -> `Write`); `Notification` has no Cursor
event. Cursor's `.cursor/rules/*.mdc` files are left to you: weft has no equivalent of
their glob and description modes.

Antigravity and Claude Desktop are user scope only. Codex, pi and omp only read a
project's config once you trust the project.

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

| kind           | Claude Code                                           | Codex, Cursor, pi, oh-my-pi |
|----------------|-------------------------------------------------------|-----------------------------|
| `mcp`          | `~/.claude.json` under `projects.<repo path>` (Claude's own local scope) | the project file, if git-ignored |
| `hook` (.json) | `.claude/settings.local.json`                         | the project file, if git-ignored (Codex, Cursor) |
| `instructions` | `CLAUDE.local.md`                                     | -                           |

Only Claude has per-developer variants of its files. For the others, the local scope
writes the project file (`.codex/config.toml`, `.cursor/mcp.json`, `.pi/mcp.json`,
`.omp/mcp.json`, `.codex/hooks.json`, `.cursor/hooks.json`) only when git ignores it, and
otherwise skips it with the reason, so a personal server never lands in a commit. Codex's
`AGENTS.override.md` replaces `AGENTS.md` rather than adding to it, so local instructions
have no Codex place. Cursor runs Claude's `settings.local.json` hooks too.

## Where things go (user scope)

| kind           | Claude Code                       | Codex                                  | Cursor                       | pi                         | oh-my-pi                    | Antigravity                     | Claude Desktop |
|----------------|-----------------------------------|----------------------------------------|------------------------------|----------------------------|-----------------------------|---------------------------------|----------------|
| `skill`        | `~/.claude/skills/<leaf>/`        | `~/.agents/skills/<leaf>/`             | `~/.agents/skills/<leaf>/`*  | `~/.agents/skills/<leaf>/` | `~/.omp/agent/skills/`      | `~/.gemini/skills/`             | -              |
| `agent`        | `~/.claude/agents/<leaf>.md`      | `~/.codex/agents/<leaf>.toml`          | `~/.cursor/agents/<leaf>.md`* | -                         | `~/.omp/agent/agents/`      | -                               | -              |
| `command`      | `~/.claude/commands/<leaf>.md`    | `~/.codex/prompts/<leaf>.md`           | `~/.cursor/commands/<leaf>.md` | `~/.pi/agent/prompts/`   | `~/.omp/agent/commands/`    | -                               | -              |
| `instructions` | `~/.claude/CLAUDE.md`             | `~/.codex/AGENTS.md`                   | - (settings UI only)         | `~/.pi/agent/AGENTS.md`    | `~/.omp/agent/AGENTS.md`    | `~/.gemini/GEMINI.md`           | -              |
| `mcp`          | `~/.claude.json`                  | `~/.codex/config.toml`                 | `~/.cursor/mcp.json`         | `~/.pi/agent/mcp.json`     | `~/.omp/agent/mcp.json`     | `~/.gemini/config/mcp_config.json` | `claude_desktop_config.json` (stdio only) |
| `hook` (.json) | `~/.claude/settings.json`         | `~/.codex/hooks.json`                  | `~/.cursor/hooks.json`*      | -                          | -                           | -                               | -              |

A component a harness has no place for is skipped and listed with `--verbose`.
Notable gaps: Codex and pi don't speak SSE MCP servers; pi and omp hooks are
TypeScript extensions, not config; Claude Desktop takes only stdio servers (remote
ones are connectors added in the app), lives in `~/Library/Application Support/Claude`
on macOS, and is configured from WSL in the Windows profile, where its commands run
on Windows.

## Harness versions

Apply runs each harness's version command (`claude --version`, `codex --version`,
`pi --version`, `omp --version`) and compares it with the range weft's formats for
that harness were verified against. `--verbose` lists what it found.

- Not installed: everything is still written, so a fresh machine is configured
  before the agent's first launch.
- Outside the verified range: a warning. The config is still written, but the
  harness may have moved its format since weft was last checked against it.
- Older than a component needs (e.g. pi's `mcp.json` arrived in 0.99.0): that one
  placement is skipped and reported, and removed if an earlier apply placed it.
- `--strict` turns both into errors and writes nothing (useful in CI).
- `--harness pi@1.8.0,codex@0.130.0` declares versions instead of detecting them.

Antigravity and Claude Desktop have no version-printing CLI, and Cursor's prints a
date-hash build (`2026.12.04-3564be9`) rather than a version, so they aren't checked.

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
