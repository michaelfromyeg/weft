# Authoring plugins

A plugin is a directory with a `weft.yaml` (or `weft.json5`) and the component files it
references. Manifests are parsed in YAML 1.2 core mode (so `no`/`yes`/`on`/`off` stay
strings) or as JSON5, then validated with path-precise errors. A JSON Schema for each file
is published in the `@michaelfromyeg/weft-schema` npm package, for editor autocomplete and
validators:

```yaml
# yaml-language-server: $schema=https://unpkg.com/@michaelfromyeg/weft-schema@2/dist/schemas/weft-yaml.schema.json
```

The others are `marketplace-yaml`, `cases-yaml`, `weft-lock` and `hooks-json`
(`.schema.json` each, same directory).

## `weft.yaml`

The single file an author writes.

```yaml
name: sample-plugin            # kebab-case
version: 0.1.0                 # semver -- QUOTE versions like "1.10" (unquoted is a float)
owner:
  name: Acme Tools
  namespace: com.acme          # reverse-DNS; the component id prefix
  email: tools@acme.example    # optional
description: A sample plugin.   # recommended -- harnesses route on it
license: MIT                    # optional
weft_min_version: 0.1.0         # optional -- minimum Weft version
components:
  - skill: skills/code-review
    evals: evals/code-review.cases.yaml   # optional
  - mcp: mcp/weather
depends: []                     # optional -- other plugins (see below)
trust:                          # optional
  sign: false
  scan: [schema]
native:                         # optional -- a harness's own manifest fields
  claude:
    userConfig: { api_key: { type: string, title: API key, sensitive: true } }
```

`native` passes a harness's own plugin-manifest fields through, for that harness only,
when weft has no portable equivalent. They are merged over the manifest weft generates
(`plugin.json`; for OpenCode, which has none, the plugin's `opencode.json`): objects
merge key by key, `null` removes a key weft would write, and anything else replaces
it. `weft import` uses it for Claude Code's `userConfig` (values asked for when the
plugin is enabled, read as `${user_config.KEY}`), which the Claude Code adapter leaves
out when the declared or detected Claude Code version predates it; other targets warn
that they can't fill `${user_config.*}`.

`version` applies to the marketplace entry too. `claude: { version: null }` leaves it out
of both, and Claude Code then treats every commit to the marketplace's repository as an
update instead of waiting for a new version.

A component's fully-qualified id is `{owner.namespace}/{plugin.name}:{leaf}`, for example
`com.acme/sample-plugin:code-review`. The `leaf` is the basename of the component
path, minus a known extension; a hook script keeps its whole path
(`hooks/guard.sh`), since hook files often share names. When a leaf is unique it is
also usable bare (e.g. `/code-review`).

### Component kinds

Each component is one object discriminated by which key is present:

| key            | points at                          | stored verbatim |
|----------------|------------------------------------|-----------------|
| `skill`        | a directory containing `SKILL.md`  | yes             |
| `mcp`          | a directory containing `server.json` | yes           |
| `agent`        | an agent markdown file or directory | yes            |
| `command`      | a command markdown file            | yes             |
| `hook`         | a `hooks.json` file (or, plugin mode only, a hook script) | yes |
| `instructions` | an `AGENTS.md`-style Markdown file | yes             |
| `settings`     | a YAML or JSON settings file       | yes             |
| `passthrough`  | a verbatim executable, single target | yes (DISABLED) |
| `file`         | a plugin file or directory other components use (a hook's config) | yes |

Shared optional fields on every kind except `passthrough`:

- `targets: [claude, codex, cursor, copilot, opencode]`, which harnesses to emit for
  (default: all). Only targets with a registered adapter are emitted. `pi`, `omp` and
  `claude-desktop` have no plugin format and are reached only by `weft apply` (user or
  project config).
- `evals: path/to/cases.yaml`.

`agent` and `mcp` components also take `native`: a harness's own keys, by harness,
for what has no portable form. An agent's are merged into the agent file weft writes
for that harness (frontmatter, or Codex's subagent TOML), so a model id can differ
by harness; with `weft apply --scope project` such an agent is a copy rather than a
link to the source. An MCP server's are merged into its entry in the harness's config
or plugin manifest (Cursor's `envFile`, Copilot's `tools`, Codex's
`startup_timeout_sec`). Objects merge key by key, `null` removes a key, anything else
replaces it.

```yaml
- agent: agents/reviewer.md
  native:
    claude: { model: opus }
    codex: { model: gpt-6, model_reasoning_effort: high }
    cursor: { tools: null }
- mcp: mcp/github
  native:
    copilot: { tools: [get_issue] }
```

`skill`, `agent` and `command` components also take `projects`: the projects they load
in, instead of everywhere. A user-scope `weft apply` places them in each checkout of
those projects (git worktrees included) and not in the user's config. See
[Project-scoped components](apply.md#project-scoped-components).

```yaml
- skill: skills/house-style
  projects: [~/code/acme]
```

A top-level `targets:` in `weft.yaml` is the default for every component that doesn't
name its own, so a project that uses three harnesses doesn't need `--target` on each
`weft apply`.

A component path may be a glob, expanded into one component per match when the plugin
loads, so adding a skill or a nested `AGENTS.md` doesn't mean editing `weft.yaml`.
`skill` and `mcp` patterns match directories; the others match files. In a git checkout,
files git ignores are never matched; elsewhere `node_modules` is skipped. A pattern that
matches nothing is an error. Quote patterns that start with `*`.

```yaml
- skill: .agents/skills/*
- instructions: "**/AGENTS.md"
  nested: true
```

`passthrough` is for an artifact you want copied verbatim to one harness, or to
several (`target: [claude, codex]`):

```yaml
- passthrough: hooks/guard.sh
  target: claude        # or a list
  kind: hook            # hook | plugin | script
  default_enabled: false
```

Passthrough and executable artifacts are always placed disabled.

### Hook components

A hook that points at a `.json` file uses the canonical hooks format: the `hooks.json`
shape Claude Code defined and Codex adopted, keyed by Claude's event names. Adapters
translate event names for harnesses that spell them differently.

```json
{
  "hooks": {
    "SessionStart": [
      { "hooks": [{ "type": "command", "command": "$HOME/bin/agent-env", "timeout": 10 }] }
    ],
    "PreToolUse": [
      { "matcher": "Bash", "hooks": [{ "type": "command", "command": "\"${CLAUDE_PLUGIN_ROOT}/hooks/guard.sh\"" }] }
    ]
  }
}
```

A build merges every hooks file into one `hooks/hooks.json` in the target's own format:
Claude Code's and Codex's as above, Cursor's (`version: 1`, camelCase events, Cursor's
tool names, `${CURSOR_PLUGIN_ROOT}`), Copilot's (`version: 1`, a flat handler list per
event). An event a harness doesn't have is left out with a warning; OpenCode has no
command hooks at all.

A hook that points at anything else (a script, or a directory of them) is a file the
hooks run. It is placed at its own path in the plugin, so a command reaches it at
`${CLAUDE_PLUGIN_ROOT}/<path>`. A JSON file the hooks read (a config, a
`tsconfig.json`) is a `file` component, since a `.json` hook is a hooks file; a `file` is
placed at its own path the same way.

`weft import` reads each harness's own hooks into this format: Cursor's (event and
tool names mapped back, `./` and `${CURSOR_PLUGIN_ROOT}` commands rewritten to
`${CLAUDE_PLUGIN_ROOT}`), Codex's (`${PLUGIN_ROOT}` likewise), and Copilot's (camelCase
or PascalCase events, `bash` or `command`). An event or field with no portable
equivalent is reported and left out.

A hooks file may also list `modules`: Claude Code mods, JavaScript modules relative to
the hooks file that run inside Claude Code. Only the Claude Code adapter writes them,
and only for Claude Code 2.1.287 or later.

### Instructions components

`instructions: AGENTS.md` is always-on guidance, placed under each harness's own name
for it (`CLAUDE.md`, `AGENTS.md`, `GEMINI.md`). Harness plugins can't carry these, so
they take effect only through `weft apply`.

With `nested: true` the file applies to the directory it lives in rather than the whole
project. `weft apply --scope project` leaves `frontend/AGENTS.md` where it is (Codex,
pi, omp and Cursor read nested `AGENTS.md` themselves) and gives Claude Code a
`frontend/CLAUDE.md` that imports it. Nested instructions have no place at the user
scope. Their leaf is the path without `.md` (`frontend/AGENTS`), so many can coexist.

### Settings components

`settings: agents/settings.yaml` points at agent settings that most harnesses share,
written by `weft apply` into each harness's own settings file (see
[apply.md](apply.md#settings)). Harness plugins can't carry settings.

```yaml
permissions:
  mode: accept-edits        # ask | accept-edits | auto | bypass
  allow: [{ shell: git diff }, { mcp: github/get_issue }]
  ask: [{ shell: git push }]
  deny: [{ read: ./.env }, { fetch: example.com }]
model: { claude: claude-opus-5-5, codex: gpt-6 }   # ids aren't portable
effort: high                # low | medium | high | xhigh | max
env: { CI: "1" }            # for the agent's commands
attribution: false          # no co-author lines or PR footers
passthrough:                # native keys, written as given
  claude: { outputStyle: Explanatory }
```

A rule is one of `shell` (literal command words; matches the command with or without
more arguments), `read` / `edit` (a path glob), `fetch` (a domain), or `mcp`
(`server/tool`, tool may be `*`). None of these rules are a security boundary in any
harness.

`passthrough` is placed leaf by leaf: `codex: { tui: { vim_mode_default: true } }` sets
only `tui.vim_mode_default`, so the other keys Codex keeps under `[tui]` stay, and
`weft unapply` removes only that key. Arrays are placed whole.

### MCP components

The `server.json` is the MCP-standard ServerJSON (the same shape the official MCP Registry
serves). The adapter derives the harness's runnable config from `packages[]` /`remotes[]`
/ a bare `command`. For example an npm package becomes `npx -y <identifier>@<version>`.

### Dependencies

```yaml
depends:
  - plugin: github:acme/platform-tools   # github:owner/repo | <git-url> | npm:<pkg> | ./path
    version: ^1.4.0                       # semver range
    components: [code-review]             # optional: pull only these leaves
```

Phase 0 resolves local `./path` dependencies; remote resolution arrives in Phase 1.

## `marketplace.yaml`

A curated catalog compiled to each harness's native catalog from one file.

```yaml
name: acme-tools
owner:
  name: Acme
  namespace: com.acme
description: Acme's internal tools.
plugins:
  - plugin: github:acme/platform-tools
    version: ^1.4.0
    category: review
    tags: [code, quality]
  - plugin: https://github.com/acme/skills.git   # a native (Claude) plugin, imported when built
    name: acme-skills
    native:
      claude: { strict: false, skills: ["./"] }  # its Claude catalog entry's component fields
  - name: xcode                                   # listed only in Claude Code's catalog
    native:
      claude:
        source: { source: command, command: "xcrun agent plugin path", mode: link }
allow_dependencies_on: [com.acme, com.partner]   # permitted external namespaces
```

An entry's `plugin` can be a weft plugin or a native one (no `weft.yaml`), which the
build imports the way its harness would load it: named after the entry, with the
components the entry's `native` fields declare. A remote plugin that can't be fetched
or compiled is left out with a warning rather than failing the build.

An entry with `native` and no `plugin` is a harness's own catalog entry, listed as is
for that harness only, for sources weft can't fetch (Claude Code's `command` and
`archive` sources). The Claude Code adapter leaves out a source the declared or
detected Claude Code version predates.

In a skills-only target (Zed, Gemini CLI, Amp, Aider), every plugin's skills share one
directory, so of two plugins' skills with the same name only the first is placed.

## `cases.yaml` (evals)

Evals run against the real harnesses headlessly and assert over what the agent did.

```yaml
component: com.acme/sample-plugin:code-review
harnesses: [claude]            # others are reported UNTESTED, never faked
cases:
  - name: reads-before-reviewing
    prompt: "Review the change in CHANGES.md and list any bugs."
    setup: "printf '...' > CHANGES.md"   # shell, runs before
    verify: "test -f report.md"          # shell, exit 0 = pass (post-state)
    cleanup: "rm -f CHANGES.md"          # shell, runs after
    samples: 1
    assert:
      - kind: trace                       # inspect the tool-call trace
        toolCalled: Read
        minPassRate: 1.0
      - kind: output                      # match the final text
        matches: "(?i)bug"
      - kind: judge                       # LLM judge (advisory unless gate:true)
        rubric: "Did the review find the real bug?"
        mode: pairwise
      - kind: differential                # no-regression vs last release
        noWorseThan: 0.0
```

Assertion kinds and their gating defaults are documented in the spec (§12). `trace`
assertions degrade to `output` assertions on harnesses that expose no structured trace
(e.g. GitHub Copilot today).

A `trace` assertion checks the tool calls: `toolCalled` and `toolNotCalled` name a tool
exactly, `sequence` lists tools that must be called in that order, `maxCalls` caps the
count, and `toolMatches` is a regular expression some call's name must match. Use
`toolMatches` for an MCP tool, which each harness names its own way
(`mcp__plugin_<plugin>_<server>__<tool>` in Claude Code, `plugin-<plugin>-<server>-<tool>`
in Cursor): `toolMatches: "(?i)vault.*codeword"`.

An `output` assertion checks the final text with any of `equals` (compared trimmed),
`matches` (a regular expression; a leading `(?i)` sets flags) and `jsonSchema`. A
`jsonSchema` is either inline schema text (`'{"type": "object", "required": ["bugs"]}'`)
or a path to a schema file relative to the plugin (`evals/report.schema.json`). The text
must parse as JSON and validate against the schema; a failure names the first constraint
it broke. A missing file or an invalid schema fails loading the evals.

Evals work for every component kind, in one of two ways:

- Prompt-driven (skill, mcp, agent, command): a prompt makes the harness activate the
  component, and `trace`/`output` assertions check what it did. The Claude driver allows the
  `Skill` and `Task` tools (so a skill and a sub-agent activate) and the plugin's own MCP
  servers under `acceptEdits`, which keeps the model answering the prompt rather than
  executing it.
- Event-driven (hook): a hook runs on its event, so its eval checks what the hook left
  behind with `verify` (exit 0 = pass) and an empty `assert: []`. Have the hook write under
  `"${CLAUDE_PROJECT_DIR:-$PWD}"`: Cursor and Copilot run plugin hooks from the plugin's
  own directory and set `CLAUDE_PROJECT_DIR` to the project; Codex sets no such variable
  but runs hooks in the project. Antigravity runs hooks in the plugin's directory with no
  project variable, so weft's Antigravity build sets `CLAUDE_PROJECT_DIR` for a hook
  that reads it.

Each run loads only the component under test, and never touches your harness config:

| Harness  | How the run gets the component                                       |
| -------- | -------------------------------------------------------------------- |
| claude   | built plugin, `--plugin-dir`                                         |
| cursor   | built plugin, `--plugin-dir` (with `--approve-mcps`)                 |
| copilot  | built plugin, `--plugin-dir`                                         |
| opencode | built plugin as its config dir, `OPENCODE_CONFIG_DIR`                |
| antigravity | built plugin in the scratch project's `.agents/plugins/`          |
| codex    | `weft apply --scope project` into `~/.weft/eval/codex`               |

A case whose prompt starts with `/` runs that command: Claude Code, Cursor and Copilot
take `/name args` as the prompt. Command evals are UNTESTED on Codex, which has no custom
commands, and on OpenCode, whose `opencode run` can't run one. OpenCode evals need
OpenCode 2; with OpenCode 1 installed they are UNTESTED.

Codex has no per-run plugin flag, so it runs in a fixed directory, `~/.weft/eval/codex`,
emptied before each run. It runs with `--trust` (which Codex saves to
`~/.codex/config.toml` once, for that directory) and `--dangerously-bypass-hook-trust`,
since Codex leaves an untrusted project's MCP servers and hooks off. OpenCode has no
command hooks; hook evals are UNTESTED there.

A harness that fails by itself (not signed in, model unavailable, stopped after 120 s) in
every sample fails the case. The report gives its exit code and error message, which
`--json` has as the case's `harnessFailure`.

`fixtures/eval-probe` is a plugin whose skill, MCP server, hook, subagent and command
each hold a value the model can only get by loading them; `weft eval fixtures/eval-probe` shows what each
installed harness really loads.

## `weft.lock`

Generated by `install` and committed. Records the resolved plugin ref/SHA, every placed
artifact with its content hash and scope, the adapter + target-schema versions, and the
alias table. It drives `update` (hash diff), `uninstall` (recorded paths), and the
signed badge.

## Trust & publishing

Badges are computed artifacts, not self-claims:

| Badge      | Earned by                                                                       |
|------------|---------------------------------------------------------------------------------|
| `valid`    | `weft validate` / `weft publish` static checks pass                             |
| `tested`   | eval cases exist and the deterministic tier passes on a real harness            |
| `scanned`  | the security scan finds nothing (`weft publish`)                                |
| `signed`   | `weft sign` produces a valid ed25519 signature over the lockfile artifacts      |
| `verified` | publisher namespace ownership proven (MCP-Registry-style challenge; future)     |

- `weft publish` is the deterministic gate: static `valid` plus a security scan plus
  trace/output evals. It exits non-zero (blocking) if validation fails or any available
  harness fails its evals; UNTESTED harnesses never block. `--snapshot` records baseline
  scores for the next release's differential evals.
- `weft sign` / `weft verify` make the compiled artifacts tamper-evident (the `signed` badge).
- `weft index [--federate]` builds a metadata-only index and can ingest the MCP Registry.
- `weft install --managed <namespaces>` is enterprise managed mode: same mechanism, restricted
  to an allowlist.
