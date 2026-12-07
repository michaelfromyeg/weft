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

| kind           | Claude Code                       | Codex                                 |
|----------------|-----------------------------------|---------------------------------------|
| `skill`        | `~/.claude/skills/<leaf>/`        | `~/.agents/skills/<leaf>/`            |
| `agent`        | `~/.claude/agents/<leaf>.md`      | `~/.codex/agents/<leaf>.toml`         |
| `command`      | `~/.claude/commands/<leaf>.md`    | `~/.codex/prompts/<leaf>.md`          |
| `instructions` | `~/.claude/CLAUDE.md`             | `~/.codex/AGENTS.md`                  |
| `mcp`          | `~/.claude.json` `mcpServers`     | `~/.codex/config.toml` `[mcp_servers]` |
| `hook` (.json) | `~/.claude/settings.json` `hooks` | `~/.codex/hooks.json` `hooks`         |

A component a harness has no place for is skipped and listed with `--verbose`
(e.g. an SSE-only MCP server on Codex, which speaks stdio and streamable HTTP only).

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
