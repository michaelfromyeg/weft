# User config: `weft apply`

`weft build` and `weft install` produce harness plugins. `weft apply` is the other
mode: it writes a plugin straight into each harness's own user-level files, the way
a dotfiles repo would by hand, so one `weft.yaml` keeps your skills, agents,
instructions, MCP servers and hooks the same in every harness you use.

```sh
weft apply ~/code/dotfiles --dry-run   # show every change, write nothing
weft apply ~/code/dotfiles             # apply it
weft apply ~/code/dotfiles --target claude,codex
weft unapply com.me/dots               # remove everything it placed
weft unapply                           # list the plugins applied here
```

## Where things go

| kind           | Claude Code                       | Codex                                  | pi                         | oh-my-pi                    | Antigravity                     | Claude Desktop |
|----------------|-----------------------------------|----------------------------------------|----------------------------|-----------------------------|---------------------------------|----------------|
| `skill`        | `~/.claude/skills/<leaf>/`        | `~/.agents/skills/<leaf>/`             | `~/.agents/skills/<leaf>/` | `~/.omp/agent/skills/`      | `~/.gemini/skills/`             | -              |
| `agent`        | `~/.claude/agents/<leaf>.md`      | `~/.codex/agents/<leaf>.toml`          | -                          | `~/.omp/agent/agents/`      | -                               | -              |
| `command`      | `~/.claude/commands/<leaf>.md`    | `~/.codex/prompts/<leaf>.md`           | `~/.pi/agent/prompts/`     | `~/.omp/agent/commands/`    | -                               | -              |
| `instructions` | `~/.claude/CLAUDE.md`             | `~/.codex/AGENTS.md`                   | `~/.pi/agent/AGENTS.md`    | `~/.omp/agent/AGENTS.md`    | `~/.gemini/GEMINI.md`           | -              |
| `mcp`          | `~/.claude.json`                  | `~/.codex/config.toml`                 | `~/.pi/agent/mcp.json`     | `~/.omp/agent/mcp.json`     | `~/.gemini/config/mcp_config.json` | `claude_desktop_config.json` (stdio only) |
| `hook` (.json) | `~/.claude/settings.json`         | `~/.codex/hooks.json`                  | -                          | -                           | -                               | -              |

A component a harness has no place for is skipped and listed with `--verbose`.
Notable gaps: Codex and pi don't speak SSE MCP servers; pi and omp hooks are
TypeScript extensions, not config; Claude Desktop takes only stdio servers (remote
ones are connectors added in the app), lives in `~/Library/Application Support/Claude`
on macOS, and is configured from WSL in the Windows profile, where its commands run
on Windows.

## Ownership

Shared config files (`~/.claude.json`, `config.toml`, `settings.json`) are also
written by the harness and by you, so weft edits only what it owns there: one
`mcpServers.<name>` key, one `[mcp_servers.<name>]` table, one hook group. Everything
else, including TOML comments, is left as it was.

Every placement is recorded in `~/.weft/applied.json`, keyed by plugin id. On the next
apply, anything the plugin no longer declares is removed: a deleted skill's files, a
dropped MCP server's key. Weft never removes what it didn't place, and if you edited a
file or value since weft wrote it, it is left in place and reported as `keep`.

The first apply may replace files weft didn't place (say, a skill an older script
copied). Those are backed up under `~/.weft/backup/` first. Two plugins placing the
same file or key is an error, not a silent takeover.
