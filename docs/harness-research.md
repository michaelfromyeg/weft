# Harness verification (live-docs, mid-2026)

Verified against official docs and live tools by the `harness-verify` workflow. Each
harness-specific fact must live behind that adapter's `targetSchema`, so an upstream
change is a version bump rather than a rewrite (spec §2, §8). Where a fact is `UNKNOWN`,
the driver must degrade honestly (report UNTESTED) rather than guess.

> The biggest correction to the spec: structured tool-call traces are not uniformly
> available. Each harness exposes them only on a *specific* output mode. `trace`
> assertions degrade to `output` assertions on harnesses without a trace (spec §14).

## Trace availability matrix

| Harness  | Headless command (trace mode)                                            | Structured trace? |
|----------|--------------------------------------------------------------------------|-------------------|
| claude   | `claude -p <prompt> --output-format stream-json --verbose`               | yes (NDJSON)      |
| codex    | `codex exec --json <prompt>`                                             | yes (JSONL)       |
| cursor   | `cursor-agent -p <prompt> --force --output-format stream-json`           | yes (NDJSON)      |
| copilot  | `copilot -p <prompt> --output-format json --allow-all` (since 0.0.422)   | yes (JSONL)       |
| opencode | `opencode run <prompt> --standalone --format json` *or* SDK `/event` SSE | yes (JSONL/SSE)   |

---

## Claude Code (`@anthropic-ai/claude-code`, v2.1.168) — confidence: high

- Trace: `--output-format json` is a SINGLE final result object
  (`{type:"result", result, session_id, total_cost_usd, num_turns, usage}`), not a
  trace. The tool-call trace needs `--output-format stream-json --verbose` (NDJSON).
  - Tool call = an `assistant` message content block `{type:"tool_use", id, name, input}`
    (`name` = tool name, `input` = args object).
  - Tool result = a `user` message content block `{type:"tool_result", tool_use_id, content}`.
  - `system`/`init` event lists `tools`, `mcp_servers`, `plugins[{name,path}]`, `plugin_errors[]`.
  - `--bare` = deterministic CI (skips auto-discovery; auth via `ANTHROPIC_API_KEY`).
  - Schema-constrained output: `--output-format json --json-schema '<JSONSchema>'` -> `.structured_output`.
- Plugin manifest: `.claude-plugin/plugin.json` (optional; only `name` required when present).
  Component dirs live at plugin ROOT: `skills/ commands/ agents/ hooks/ .mcp.json .lsp.json`.
  Component-path fields are relative, must start with `./`. `${CLAUDE_PLUGIN_ROOT}`,
  `${CLAUDE_PLUGIN_DATA}`, `${CLAUDE_PROJECT_DIR}`, `${user_config.KEY}` in hook/MCP commands.
- Marketplace: `.claude-plugin/marketplace.json` =
  `{ name, owner:{name,email?}, description?, metadata?:{pluginRoot}, plugins:[…] }`.
  Source forms (discriminator key `source`): relative `"./path"` (from marketplace root, must
  start `./`, no `..`); `{source:"github",repo,ref?,sha?}`; `{source:"url",url,ref?,sha?}`
  (git-url form); `{source:"git-subdir",url,path,ref?,sha?}`; `{source:"npm",package,version?,registry?}`.
  Plugin entry adds `category, tags, strict, displayName, defaultEnabled` + plugin.json fields.
  - `strict` defaults TRUE: plugin.json is authority, marketplace entry merges. With `strict:false`,
    the marketplace entry is the entire definition (a plugin.json declaring components is a conflict).
- Paths: user `~/.claude/{skills,agents,commands,plugins}`; project `.claude/...`;
  marketplaces in `~/.claude/plugins/known_marketplaces.json` + clones in `~/.claude/plugins/marketplaces/<name>/`.
- Validate: `claude plugin validate <dir> [--strict]` (verified locally: exit 0 on valid;
  `--strict` fails on the missing-description warning).
- Managed: `strictKnownMarketplaces` + `enabledPlugins`/`extraKnownMarketplaces` in settings.json.

- Plugin hooks (code.claude.com/docs/en/plugins-reference, Dec 2026): `hooks/hooks.json`
  is loaded by default; `plugin.json`'s `hooks` field (a `./` path to a hooks file, an
  inline event map, or an array of either) merges into it. A hooks file wraps the event
  map in a top-level `"hooks"` key; an inline value is the event map itself. Hook
  commands reach plugin files through `${CLAUDE_PLUGIN_ROOT}`. `weft import` reads all
  of these and writes one `hooks/hooks.json`.
- Marketplace `metadata.pluginRoot` (code.claude.com/docs/en/plugins/marketplace-reference):
  "Directory that bare plugin source names resolve under". A bare name is a single
  directory name with no `/`; sources starting with `./` are unaffected, and the root is
  a relative path inside the marketplace (`"pluginRoot": "./plugins"` with `"source":
  "formatter"` is `./plugins/formatter`).

- Real marketplaces (Dec 2026, Claude Code 2.1.332; code.claude.com/docs/en/plugins/
  marketplace-reference and plugins-reference, and its CHANGELOG):
  - Entry vs plugin.json: without a plugin.json the entry is the manifest; with one,
    plugin.json is, and a `strict` (default) entry's `commands, agents, skills, hooks,
    outputStyles, themes` are appended (its `hooks` replace plugin.json's per event). A
    `strict: false` entry declaring components beside a plugin.json fails to load. A
    marketplace-root entry (`source: "./"`) that lists `skills` loads only those.
  - Component path fields: `commands`, `agents` replace the default directory; `skills`
    adds to `skills/`; `hooks`, `mcpServers`, `lspServers` merge into the default file.
  - A marketplace knows a plugin by its entry `name`; entries pointing into one monorepo
    often share a plugin.json name.
  - Source types and the version that added them: `git-subdir` 2.1.69, `archive` (https
    zip, optional `sha256`) 2.1.224, `command` (a shell command printing the plugin
    directory; `mode: copy|link`) 2.1.229.
  - `userConfig` (values asked for at enable time, read as `${user_config.KEY}`) 2.1.83.
  - Mods: `hooks/hooks.json` may list `modules` (JavaScript run inside Claude Code,
    relative to the hooks file), plugin.json `types` declares their state; 2.1.287.
  - Frontmatter values with `": "` (e.g. `description: Use when: X`) load since 2.1.69,
    though strict YAML rejects them. A SKILL.md without `name` loads under its directory's
    name (`claude plugin validate` doesn't flag it).
  - Verified locally: a `url` source whose repository root has no plugin.json and no
    component directories (crowdsec-skill, whose root holds a marketplace) installs with
    no components; Claude Code doesn't follow the repository's own marketplace.
  - Other plugin features weft has no component for: `lspServers`/`.lsp.json`,
    `outputStyles`, `workflows`, `experimental.themes`/`monitors`, `channels`, `bin/`.

## OpenAI Codex (`codex`) — confidence: high

- Trace: `codex exec --json <prompt>` -> JSONL. Events: `thread.started`, `turn.*`,
  `item.started`/`item.completed`, `error`. Tool calls inside `item` via `item.type`:
  `command_execution` (`{id,type,command,status}`), `mcp_tool_call`, `file_change`,
  `web_search`, `agent_message`, `reasoning`. The `mcp_tool_call` name/args subfields are UNKNOWN,
  so treat them as best-effort. Auto-approve: `--yolo` / `--dangerously-bypass-approvals-and-sandbox`.
  Schema: `--output-schema <file>`. Stdin: `codex exec -`.
- Skills: user `~/.agents/skills` (SHARED cross-tool path, NOT `~/.codex/skills`).
  Project `.agents/skills` (searched $CWD->parents->$REPO_ROOT). Admin `/etc/codex/skills`.
  Disable via `config.toml` `[[skills.config]]` `path=… enabled=false` (path-scoped).
- Subagents: TOML (not YAML) at `~/.codex/agents/*.toml` / `.codex/agents/*.toml`
  (fields: `name, description, developer_instructions`, opt `model, sandbox_mode, mcp_servers, skills.config`).
- `agents/openai.yaml` (per-skill sidecar) CONFIRMED fields:
  - `interface:` `{display_name, short_description, icon_small, icon_large, brand_color, default_prompt}`
  - `policy:` `{allow_implicit_invocation}` (bool, default true)
  - `dependencies:` `{tools: [{type:"mcp", value:"<server-name>"}]}`
- MCP: `~/.codex/config.toml` (or `.codex/config.toml`, trusted projects) under
  `[mcp_servers.<name>]`. stdio: `command` (req), `args`, `[mcp_servers.<name>.env]`, `cwd`.
  http: `url` (req), `bearer_token_env_var`, `http_headers`. There is no `transport` key; it is inferred
  from `command` vs `url`. Per-server: `enabled_tools`, `disabled_tools`, `tool_timeout_sec`.
- Plugins (v0.121, Apr 2026): manifest at `<plugin>/.codex-plugin/plugin.json` (`name`, opt
  `version, description, author{name,email,url}, homepage, repository, license, keywords,
  skills:"./skills/", mcpServers:"./.mcp.json", apps, hooks, interface{displayName,
  shortDescription, longDescription, developerName, category, capabilities, defaultPrompt, ...}`).
  Plugin-scoped MCP lives in a sibling `.mcp.json`: the wrapped `{"mcpServers":{...}}` form
  (camelCase; the only form 0.121 and 0.122 parse), or since 0.123 a bare
  `{<name>:{command,args,env|url}}` map (codex-mcp/src/plugin_config.rs). Not a
  plugin-local config.toml. weft writes the wrapped form. Skills at
  `<plugin>/skills/<skill>/SKILL.md`. A plugin's servers take the same keys as
  config.toml's (`http_headers` included), stdio or streamable HTTP, no SSE. Codex
  expands neither `${CLAUDE_PLUGIN_ROOT}` nor `${PLUGIN_ROOT}` in them, but resolves a
  relative `cwd` against the installed plugin, so weft writes a server in the plugin with
  `./` paths and `"cwd": "."` (checked with `codex exec` 0.180: `python3
  ./mcp/vault/server.py` and a relative command, `./bin/srv`, both start).
- Marketplace (v0.121): catalog at `.agents/plugins/marketplace.json` (repo) or
  `~/.agents/plugins/marketplace.json` (personal). Shape: `{name, interface{displayName},
  plugins:[{name, source, policy{installation,authentication}, category}]}`. `source` is a
  discriminated object: `{source:"local", path:"./plugins/x"}`, `{source:"url", url, path?,
  ref?, sha?}`, or `{source:"git-subdir", url, path, ref?, sha?}` (path resolves from the
  repo root and is REQUIRED for git-subdir: an entry without it is silently dropped,
  confirmed with `codex plugin list` on 0.174). 0.143 added `{source:"npm", package,
  version?, registry?}` and a plain-string local path. `weft import --from codex` reads
  all of these except an npm `registry` (weft fetches from the public registry only).
  `policy.installation`:
  AVAILABLE|INSTALLED_BY_DEFAULT|NOT_AVAILABLE; `policy.authentication`: ON_INSTALL|ON_USE;
  `category` required. Register a repo: `codex plugin marketplace add owner/repo` (or in-session
  `/plugin marketplace add owner/repo`). CONFIRMED against AnswerDotAI/codex-plugins + the official
  `developers.openai.com/codex/plugins/build` docs.

- Marketplace sources in practice: openai/plugins (Dec 2026) uses `{source:"local", path}`,
  `{source:"git-subdir", url, path}` and `{source:"url", url}` (a whole repository).
- Plugin hooks (learn.chatgpt.com/docs/plugins/build, Dec 2026): `hooks/hooks.json` by
  default, or a root `plugin.json`'s `extensions["com.openai"].hooks` (a path, an array of paths,
  an inline hooks object, or an array of them; legacy: top-level `hooks`), in the
  canonical (Claude Code) format with PascalCase events. "Plugin hook
  commands receive ... `PLUGIN_ROOT` and `PLUGIN_DATA`" and "Codex also sets
  `CLAUDE_PLUGIN_ROOT` and `CLAUDE_PLUGIN_DATA` for compatibility". Hooks must be trusted
  before they run. Codex ignores an event it doesn't have, such as Notification or
  PostToolUseFailure, without saying so (its 14 are HOOK_EVENT_NAMES in
  codex-rs/hooks/src/lib.rs, the same in 0.175 and 0.180).
- Changes from 0.121 to 0.175 (Codex source at rust-v0.139.0 and rust-v0.175.0, and the
  release notes):
  - Custom prompts (`~/.codex/prompts`) were removed in 0.118 (#16115); weft apply
    skips commands for Codex.
  - A plugin's `commands/*.md` become skills on install since 0.145 (#33411), unless a
    command has no frontmatter `description`, uses `$ARGUMENTS`/`$1`/`{{...}}`/`` !` ``/
    `@file`, or renders over 4,000 bytes (core-plugins/src/command_migration.rs).
  - The plugin loader reads no subagents; standalone agent files need `name`,
    `description` and `developer_instructions` or are skipped with a startup warning
    (agent-roles/src/loader.rs, same at 0.139 and 0.175).
  - 0.146-0.147 added portable Agent Plugins: a root `plugin.json` with `$schema`, a
    `mcp.json`, and an `extensions["com.openai"]` overlay. `.codex-plugin/plugin.json`
    remains supported. weft still emits `.codex-plugin/`.
  - 0.169: `codex exec` leaves project config and MCP servers disabled in untrusted
    directories unless run with `--trust`.
- Changes from 0.175 to 0.180 (source at both tags; 0.180.0 run against a mock model):
  plugin, marketplace, config, rules and agent formats are unchanged.
  `command_migration.rs` and the manifest parser moved to the `plugin-materialization`
  crate. Since 0.178 (#66906) `codex exec --json` also reports `tool_call` (`tool`),
  `function_call_output` (`name`), `hook_prompt` and `sub_agent_activity` (`kind`) items,
  and marks warnings with `severity: "warning"` on `error` items. A plugin's `.mcp.json`
  doesn't expand `${CLAUDE_PLUGIN_ROOT}` or `${PLUGIN_ROOT}`; a relative `cwd` resolves
  against the plugin root.

## Cursor (`cursor-agent`) — confidence: high

- Trace: `cursor-agent -p <prompt> --force --output-format stream-json` (NDJSON). Events:
  `system`, `user`, `assistant`, `tool_call` (subtype `started`|`completed`, with `call_id`
  and tool objects like `readToolCall`/`writeToolCall`), terminal `result`. `--output-format json`
  = single final object only (no tool events). `text` (default) = final only. `--yolo` == `--force`.
- Plugin manifest: `.cursor-plugin/plugin.json` (req `name` kebab-case; opt `description,
  version, author{name,email?}, homepage, repository, license, keywords, logo`). Component fields
  (string|array) override auto-discovery: `rules, agents, skills, commands, hooks, mcpServers`.
  Auto-discovery: `skills/ rules/ agents/ commands/ hooks/hooks.json mcp.json`. Multi-plugin:
  `.cursor-plugin/marketplace.json` (`name`, `metadata{description?,version?,pluginRoot?}`,
  `owner{name,email?}`, `plugins[]` max 500). Marketplace description nests under `metadata`
  (NOT top-level); each entry's `source` is a BARE repo-root-relative path (e.g. `plugins/x`),
  not `./`-prefixed. CONFIRMED against cursor/plugins + the team-marketplace template.
- Skills copy-as-is: Cursor loads `.claude/skills/`, `~/.claude/skills/`, `.codex/skills/`,
  `~/.codex/skills/`, `.cursor/skills/`, `~/.cursor/skills/`, `.agents/skills/`, `~/.agents/skills/`.
- Rules `.mdc` frontmatter has exactly 3 keys -> 4 modes: `alwaysApply:true`=Always;
  `globs` set + `alwaysApply:false`=Auto-Attached; `description` only=Agent-Requested;
  both omitted=Manual (@-mention). Only `.mdc` parsed in `.cursor/rules/`.
- MCP: `~/.cursor/mcp.json` (user) / `.cursor/mcp.json` (project), key `mcpServers`.
  stdio `{command,args,env}`; remote `{url,headers,auth?}`.

- Plugin hooks (docs.grok.com/build/agents-window/hooks and reference/plugins, Dec 2026):
  `hooks/hooks.json` by default (or plugin.json `hooks`), `{"version": 1, "hooks":
  {<camelCase event>: [{command, timeout?, matcher?, failClosed?, loop_limit?}]}}`,
  command hooks only. Plugin hooks run from the plugin's install directory, with
  `CURSOR_PLUGIN_ROOT` set to it (`stop`/`subagentStop` run from the workspace root).
  Agent events: sessionStart/End, preToolUse, postToolUse, postToolUseFailure,
  subagentStart/Stop, before/afterShellExecution, before/afterMCPExecution,
  beforeReadFile, afterFileEdit, beforeSubmitPrompt, preCompact, stop,
  afterAgentResponse/Thought. No Notification or PermissionRequest. A matcher filters by
  tool on preToolUse, postToolUse and postToolUseFailure, and by subagent type
  (`generalPurpose`, `explore`, `shell`) on subagentStart and subagentStop.

## GitHub Copilot CLI (`@github/copilot`) — confidence: high

- Trace: `copilot -p <prompt> --output-format json` (since 0.0.422; checked with 1.0.129
  against a mock model) prints one event per line, `{type, data, id, timestamp}`. A tool
  call is `tool.execution_start` with `data.toolName`: `<server>-<tool>` for an MCP call
  (also `mcpServerName`, `mcpToolName`), `task` for a subagent, `skill` for a skill. The
  answer is the last `assistant.message` with a non-empty `data.content`; events from
  inside a subagent also carry a top-level `agentId`. The last line is
  `{"type":"result","exitCode":0}`. A custom provider's API key is masked as
  `******` wherever its value appears in the output. Auto-approve: `--allow-all`/`--yolo`
  or `--allow-tool='shell(git:*),write,url,mcp(<server>)'`. `-s`/`--silent` strips decoration.
- Config dir: `~/.copilot` (relocate via `COPILOT_HOME` env; there is no `--config-dir` flag).
  - skills `~/.copilot/skills/<name>/SKILL.md`; agents `~/.copilot/agents/<name>.agent.md`;
    hooks `~/.copilot/hooks/`; mcp `~/.copilot/mcp-config.json`; plugins `~/.copilot/installed-plugins/`;
    settings `~/.copilot/settings.json` (JSONC); lsp `~/.copilot/lsp-config.json`.
- Plugin manifest: `plugin.json` searched at `.plugin/plugin.json`, `plugin.json` (root),
  `.github/plugin/plugin.json`, `.claude-plugin/plugin.json` (Claude compat). Req `name` (kebab,
  ≤64). Component-path fields: `agents, skills, commands, hooks, mcpServers, lspServers`.
- Marketplace: catalog at `.github/plugin/marketplace.json` (CONFIRMED against
  github/copilot-plugins). Shape `{name, metadata{description,version?}, owner{name,email?},
  plugins:[{name, source, description?, version?, author?, keywords?, license?, repository?,
  category?, tags?}]}`. Marketplace-level description/version nest under `metadata` (NOT
  top-level). `source` is `string` (e.g. `./plugins/x`) or object `{source:"github", repo, path?}`.
- MCP: `~/.copilot/mcp-config.json`, key `mcpServers`. Per-server `type`
  (`local|stdio|http|sse`), `command`+`args`+`env` (local/stdio), `url`+`headers` (http/sse),
  `tools` (`"*"` or list). Per-session: `--additional-mcp-config <file>`.

- Plugin hooks (docs.github.com/en/copilot/reference/hooks-configuration and
  cli-plugin-reference, Dec 2026): legacy plugins read `hooks.json` or
  `hooks/hooks.json` (or plugin.json `hooks`): `{"version": 1, "hooks": {<event>:
  [{type, command|bash|powershell, timeout|timeoutSec, matcher?, cwd?, env?}]}}`. Events
  are camelCase; PascalCase names (`SessionStart`) are accepted and get VS
  Code-compatible (Claude-shaped) payloads. How a plugin hook reaches its plugin's files
  isn't documented (`PLUGIN_ROOT` is documented for MCP servers only).
  Events (camelCase / PascalCase alias): agentStop / Stop, errorOccurred / ErrorOccurred,
  notification, permissionRequest / PermissionRequest, postToolUse / PostToolUse,
  postToolUseFailure / PostToolUseFailure, preCompact / PreCompact, preToolUse /
  PreToolUse, sessionEnd / SessionEnd, sessionStart / SessionStart, subagentStart,
  subagentStop / SubagentStop, userPromptSubmitted / UserPromptSubmit,
  userPromptTransformed. `matcher` sits on each handler (a regex anchored
  `^(?:...)$`); for PascalCase events tool names are Claude's (`bash`/`powershell` ->
  Bash, view -> Read, create -> Write, edit -> Edit, web_fetch -> WebFetch, task -> Agent).

## OpenCode (`opencode`, `@opencode-ai/sdk`) — confidence: high

- Trace: `opencode run <prompt> --format json` -> JSONL (events `step_start`, `tool_use`,
  `text`, `step_finish`, `error`; tool state collapses to `completed` only). Richest path =
  `opencode serve` (default `http://127.0.0.1:4096`) `/event` SSE via `@opencode-ai/sdk`
  (`createOpencodeClient`, `client.event.subscribe()`), with full `pending->running->completed/error`
  ToolPart `{callID, tool, state:{status,input,output,…}}`. ACP via `opencode acp` (ndjson/JSON-RPC).
  Reuse server: `opencode run … --attach http://localhost:4096`.
- Paths: user `~/.config/opencode/` with PLURAL subdirs (`skills/ agents/ commands/
  plugins/ tools/ themes/ modes/`); project `./.opencode/`. Config `~/.config/opencode/opencode.json`
  (user) / `./opencode.json` | `./.opencode.json` (project; highest precedence).
  Introspect: `opencode debug paths`, `opencode debug config`.
- No central plugin manifest; it is directory-convention. Executable plugins `.opencode/plugins/*.ts`.
- MCP: top-level `mcp` key in opencode.json. local `{type:"local", command:["npx","-y",…],
  environment:{…}, enabled, timeout}`. Note that `command` is a string ARRAY and the env key is
  `environment`, not `env`. remote `{type:"remote", url, headers, enabled, oauth, timeout}`.
  `opencode mcp add` is interactive only, so write the `mcp` block directly for headless.
  (The plugins config ARRAY key in opencode.json is `plugin` singular, though the dir is `plugins/`.)

## Official MCP Registry (federation) — confidence: high

- Now `v0.1` (the unstable `/v0/*` paths still exist). Base
  `https://registry.modelcontextprotocol.io`. OpenAPI at `/openapi.yaml`.
- `GET /v0.1/servers` — params: `cursor` (opaque), `limit` (1–100, default 30),
  `updated_since` (RFC3339), `search`, `version` (`latest`|semver), `include_deleted`.
  Response: `{ servers: [{ server: ServerJSON, _meta }], metadata: { nextCursor?, count } }`.
  Cursor-based pagination (`metadata.nextCursor`, opaque; absent on last page). Older
  write-ups citing `offset` are wrong for v0.1.
- `ServerJSON` (the inline server.json): `$schema, name, description (≤100), version`, opt
  `title, repository{url,source,id,subfolder}, packages[], remotes[], websiteUrl, icons, _meta`.
  `name` = reverse-DNS with exactly one `/` (`^[a-zA-Z0-9.-]+/[a-zA-Z0-9._-]+$`).
  - `packages[]`: `registryType (npm|pypi|oci|nuget|mcpb), identifier, transport`, + version etc.
  - `remotes[]`: `{type: stdio|streamable-http|sse, url, headers[], variables{}}`.
- `_meta."io.modelcontextprotocol.registry/official"`: `status (active|deprecated|deleted),
  statusChangedAt, publishedAt, updatedAt, isLatest`. Use `isLatest` + `updated_since` +
  `include_deleted` for incremental sync (deletions surface as `status: deleted`).
- Ownership (do NOT reinvent): GitHub OAuth/OIDC -> `io.github.<user|org>/*`; DNS TXT
  `v=MCPv1; k=ed25519; p=<pubkey>` -> `com.example/*`; HTTP `/.well-known/mcp-registry-auth` ->
  same. `mcp-publisher login <method>` exchanges proof for a short-lived `registry_token`.

_Sources: official docs + live API per harness; full URLs in the workflow result
`tasks/weyjbun3r.output`._

## Project config for `weft apply` (Dec 2026)

Verified for the Cursor `apply` adapter, nested instructions and linked sources.
Local versions: Claude Code 2.1.332, Codex 0.174.0, pi 1.8.0, omp 19.4.2; Cursor from docs.

### Cursor (now branded "Grok Build")

cursor.com/docs 308-redirects to https://docs.grok.com/build and `cursor-agent` is the
"legacy CLI"; config paths are unchanged (`.cursor/`, `~/.cursor/`).

- Skills: `.agents/skills`, `.cursor/skills`, and with the third-party import setting
  (on by default; always on in cursor-agent, https://forum.cursor.com/t/166558) also
  `.claude/skills` and `.codex/skills`, each at project and user scope.
- Commands: `.cursor/commands/<name>.md`, `~/.cursor/commands/` (https://cursor.com/changelog/1-6).
  Whether `.claude/commands` or a symlinked command file is read: undocumented.
- Sub-agents: `.cursor/agents/`, `.claude/agents/`, `~/.cursor/agents/`, `~/.claude/agents/`
  (https://docs.grok.com/build/agents-window/subagents).
- MCP: `.cursor/mcp.json` / `~/.cursor/mcp.json`, `mcpServers`; stdio `{command,args,env}`,
  remote `{url,headers}`; no per-server disabled flag (toggled in the UI).
- Hooks: `.cursor/hooks.json` / `~/.cursor/hooks.json`, `{"version": 1, "hooks": {<event>:
  [{command, timeout?, matcher?, ...}]}}`, `version` required. Project hooks run from the
  project root; env has `CURSOR_PROJECT_DIR`, `CURSOR_VERSION` and `CLAUDE_PROJECT_DIR`
  as an alias (https://docs.grok.com/build/agents-window/hooks).
- Claude Code hooks: Cursor runs the hooks in `.claude/settings{,.local}.json` and
  `~/.claude/settings.json` with the third-party setting on, mapping PreToolUse,
  PostToolUse, UserPromptSubmit (beforeSubmitPrompt), Stop, SubagentStop, SessionStart,
  SessionEnd and PreCompact; Notification isn't supported; tool names Bash -> Shell,
  Edit -> Write (https://docs.grok.com/build/agents-window/reference/third-party-hooks).
  "All matching hooks from every source run", so a hook in both files runs twice.
- Instructions: AGENTS.md at the root and in subdirectories, nested ones loaded when the
  agent works in that folder (https://docs.grok.com/build/agents-window/rules). User rules
  are set in the settings UI only.
- Version: `cursor-agent --version` prints a date-hash build, e.g. `2026.12.04-3564be9`.

### Nested instructions

- Claude Code reads AGENTS.md natively since 2.1.277, but only when no CLAUDE.md,
  `.claude/CLAUDE.md` or CLAUDE.local.md exists at or above the working directory.
  Nested CLAUDE.md files load when Claude reads a file in that directory, and `@`
  imports resolve relative to the importing file (https://code.claude.com/docs/en/memory).
  So with weft's root `CLAUDE.md` (`@AGENTS.md`), each nested AGENTS.md needs its own
  `CLAUDE.md` importing it.
- Codex: one file per directory from the project root down to the working directory
  (AGENTS.override.md, then AGENTS.md), nothing below it, 32 KiB total
  (codex-rs core/src/agents_md.rs at rust-v0.174.0).
- pi: the working directory and its parents. omp: walks up eagerly; nested AGENTS.md
  below the working directory are listed by path for the agent to read.
- Copilot CLI and OpenCode load nested AGENTS.md on demand
  (https://docs.github.com/en/copilot/how-tos/copilot-cli/customize-copilot/add-custom-instructions,
  https://opencode.ai/docs/rules/).

### Symlinked sources

- Claude Code 2.1.332 (tested): symlinked skill directories, command and agent files,
  and whole `.claude/skills` directories all load (https://code.claude.com/docs/en/skills).
  Symlinked command files regressed before (anthropics/claude-code#10573, #13453).
- Codex follows directory symlinks for skills; a symlinked SKILL.md file is not
  discovered (openai/codex#22506).
- pi follows them (skills since 0.27.4, prompt dirs since 0.42.1); omp accepts
  symlinked skill directories.
- Cursor's desktop app follows symlinked skill directories (counting each path, so a
  skill reachable twice is listed twice); Cloud Agents don't
  (https://forum.cursor.com/t/153603, https://forum.cursor.com/t/176473).

## Agent settings (Dec 2026)

Verified for `settings` components. Local: Claude Code 2.1.332, Codex 0.174.0, pi
1.8.0, omp 19.4.2, agy 1.5.25; Cursor from docs.

- Claude Code (https://code.claude.com/docs/en/settings, /docs/en/permission-modes):
  `permissions.defaultMode` default | acceptEdits | plan | auto | dontAsk |
  bypassPermissions; `auto` and `bypassPermissions` are read only from user or managed
  settings (since 2.1.257). `permissions.allow/ask/deny` lists from all files are
  combined; evaluation is deny, then ask, then allow. `effortLevel` low..xhigh (no
  max), ignored at user scope for the 5.5-generation and newer models; per-model in
  `modelSettings.<model>.effortLevel` (2.1.251). `env` also reaches the Claude
  process; project/local `env` can't set CLAUDE_CONFIG_DIR, HOME, TMPDIR, XDG_*,
  OTEL exporter vars. `attribution: false` since 2.1.281.
- Codex (config reference, agent-approvals-security, rules docs; codex-rs at
  rust-v0.174.0): `approval_policy` on-request | never | granular (`untrusted` is no
  longer supported, `on-failure` deprecated), `sandbox_mode` read-only |
  workspace-write | danger-full-access, `approvals_reviewer` user | auto_review. No
  edits-only mode. Rules: Starlark `prefix_rule(pattern=[...], decision="allow" |
  "prompt" | "forbidden")` in `rules/*.rules` beside a config layer; `allow` runs the
  command outside the sandbox. Checked with `codex execpolicy check --rules`.
  `shell_environment_policy.set` reaches spawned commands only. No attribution key.
- Cursor: the editor's run mode is UI-only; `permissions.json` (user and project)
  holds `terminalAllowlist` and `mcpAllowlist`, allow only, concatenated
  (docs.grok.com/build/agents-window/reference/permissions). The CLI's
  `~/.cursor/cli-config.json` has `approvalMode` allowlist | auto-review |
  unrestricted (global only), `permissions.allow/deny` (`Shell(base)`, `Read(glob)`,
  `Write(glob)`, `WebFetch(domain)`, `Mcp(server:tool)`), `attribution.*`; a
  project's `.cursor/cli.json` takes permissions only.
- pi (docs/settings.md, security.md): no approval system. `defaultProvider`,
  `defaultModel`, `defaultThinkingLevel` off..max.
- omp (docs/settings.md, approval-mode.md; src/tools/settings.ts): config.yml
  `tools.approvalMode` always-ask | always-ask-cached | write | yolo (default);
  `bash.patterns` first match wins, a project can only tighten; `tools.approval.<tool>`
  exact names; `modelRoles.default`, `defaultThinkingLevel`.
- Antigravity CLI (antigravity.google docs: settings, permissions):
  `~/.gemini/antigravity-cli/settings.json`; `agentMode` "" | accept-edits | auto |
  plan with `toolPermission` request-review | proceed-in-sandbox | always-proceed |
  strict; rules `command()`, `read_file()`/`write_file()` (recursive paths),
  `read_url()` (includes subdomains), `mcp(server/tool)`. Model saved by label.
- Not apply targets yet, for later: Gemini CLI (`general.defaultApprovalMode`, YOLO
  CLI-only, workspace policies non-functional), Copilot CLI (`defaultPermissionMode`
  user-only, tool rules only as flags), OpenCode 2's native `permissions`
  rule array (last match wins; weft writes the V1 `permission` object, which it converts).

## Installing plugins through each harness's CLI (verified 2026-12-08)

`weft install` uses these behaviors; each was checked by hand in a sandboxed home.

- Claude Code 2.1.332: `claude plugin marketplace add <dir> --scope user|project|local`
  and `claude plugin install <p>@<m> --scope ...` both succeed when repeated. A plugin
  from a local directory marketplace "loads in place", so edits take effect at the next
  session. At project scope Claude writes the marketplace's absolute path into
  `.claude/settings.json`, so weft uses `--scope local` (`settings.local.json`).
  `claude plugin uninstall <p>@<m> --scope ...` and `marketplace remove <m>` undo it.
- Codex 0.174, rechecked with 0.180: `codex plugin marketplace add <dir>` and `codex plugin add <p>@<m>`
  succeed when repeated. Codex copies the plugin to
  `$CODEX_HOME/plugins/cache/<m>/<p>/<version>/`, and running `plugin add` again
  refreshes that copy even at the same version. There's no project scope.
  `codex plugin remove <p>@<m>` and `marketplace remove <m>` undo it; removing the
  marketplace also removes its plugins.
- Copilot CLI 1.0.123, rechecked with 1.0.129: `copilot plugin marketplace add <dir>`
  and `copilot plugin install <p>@<m>` load the plugin "live from" the marketplace directory, with nothing copied.
  Installing a local plugin directory directly works but prints a deprecation warning
  ("Only plugin@marketplace installs will be supported in a future release").
  `copilot plugin uninstall <p>` takes the bare name. Adding a marketplace that is already
  registered fails with "already registered" (1.0.129).
- Cursor (cursor-agent 2026.12.04): `agent plugin marketplace add <git URL> [--git-ref
  <ref>]` registers a marketplace at user scope (checked on a real account with a
  weft-built marketplace pushed to a branch); it rejects a bare `owner/repo` ("Expected:
  github.com/owner/repo"). `marketplace update <name>` re-indexes and `marketplace
  remove <name>` removes it. There is no `plugin install`: plugins install from
  `/plugins` in interactive mode. `weft marketplace` drives add and remove and prints
  the in-app step for install. Cursor loads a user's local plugins from
  `~/.cursor/plugins/local/<plugin>/` (`loadUserLocalPlugins` in the bundled JS), so weft
  copies them there. There's no project-level plugin directory.

## OpenCode config (verified 2026-12-09, OpenCode 1.19.6)

From opencode.ai/docs (config, skills, agents, commands, mcp-servers, rules), checked
against OpenCode 1.19.6:

- Config: `~/.config/opencode/opencode.json(c)` and a project's `opencode.json(c)` or
  `.opencode/opencode.json(c)`. `opencode.json` and `opencode.jsonc` in the same
  directory are both loaded and merged (checked with `opencode mcp list`).
- `{env:VAR}` and `{file:path}` are substituted in config strings, including inside an
  MCP server's `command` array (checked). `$VAR` and `${VAR}` are not.
- `OPENCODE_CONFIG_DIR` (not in the docs) loads another directory as config: its
  `opencode.json`, `skills/`, `agents/` and `commands/`.
- Skills: `~/.config/opencode/skills`, `.opencode/skills`, and the compatible
  `~/.claude/skills`, `~/.agents/skills`, `.claude/skills`, `.agents/skills`.
- Agents: `agents/<name>.md` under either config dir, frontmatter `description`, `mode`
  (primary | subagent | all), `model`, `permissions`, ...; the body is the prompt.
- Commands: `commands/<name>.md` (the legacy `command/` is still read), frontmatter
  `description`, `agent`, `model`, `subagent`; `$ARGUMENTS`, `$1`... and `` !`cmd` ``.
- MCP: the docs now show `mcp.servers.<name>` with `disabled`; OpenCode 1.19.6 still
  reads `mcp.<name>` with `enabled`, which weft writes. Local: `type: local`, `command`
  as the whole argv, `environment`; remote: `type: remote`, `url`, `headers`.
- Instructions: `~/.config/opencode/AGENTS.md` and each `AGENTS.md` up from the
  workspace, with `CLAUDE.md` read where there's no `AGENTS.md`.
- No command hooks: OpenCode plugins are JavaScript modules.
- Two `opencode run` processes at once can fail with "database is locked".
- Permissions (OpenCode 1.19.6, which calls itself "OpenCode V1"): a `permissions` rule
  list fails with "V2 permissions are not supported by OpenCode V1"; `permission`
  works. From packages/opencode/src/permission/index.ts at v1.19.6: rules are taken in
  config key order and the last match wins (`findLast`); `*` and `?` are wildcards in
  tool and pattern, and a pattern ending in " *" also matches without arguments.
  `read`/`edit` patterns are matched against `path.relative(worktree, file)`, so outside
  a git repository a file's "relative" path is its absolute one. An MCP tool's
  permission is `<server>_<tool>` (deny hides the tool). Checked live: a `bash` deny
  and a `read` deny both held.

## OpenCode 2 (2.6.7, verified 2026-12-23)

Run against a mock model, with source at v2.6.7
(https://github.com/anomalyco/opencode/releases/tag/v2.6.7). `weft eval` on the probe
plugin also passes with 2.5.1, signed in. With no `model` in its config, 2.5.1 picks Google
Vertex when `GOOGLE_CLOUD_PROJECT` is set, and fails if there are no Google credentials.

- Installed as the npm package `@opencode/cli` (2.0.0 was published 2026-09-11), with
  `curl -fsSL https://opencode.ai/v2/install | bash` or
  `brew install anomalyco/tap/opencode-v2`. The old `opencode-ai` package stops at 1.19.6.
  The binary is still `opencode`; `--version` prints `opencode v2.6.7`.
- What `weft apply` writes for OpenCode 1 loads as it is: OpenCode 2 converts V1's
  `permission` and `mcp.<name>` (`enabled`) in memory. Its own forms are a `permissions`
  list and `mcp.servers.<name>` (`disabled`); when both name a server, the native one wins,
  and `mcp.servers` or `mcp.timeout` is a V1 server only when it has `type: local` or
  `type: remote` (packages/core/src/config/normalize.ts).
- Agents: without a `mode` an agent is `primary` and can't be called as a subagent ("Agent
  keeper cannot run as a subagent"). A file with `tools: Read, Grep` or `model: sonnet` in
  its frontmatter is skipped.
- `opencode run` uses a background service when one is running, and that service ignores
  this run's `OPENCODE_CONFIG_DIR`; `--standalone` starts a private server instead.
  OpenCode 1.19.6 rejects the flag. `OPENCODE_CONFIG_DIR` replaces the global config
  directory rather than adding to it (source).
- Commands run in the TUI or through `POST /api/session/:id/command`; `opencode run` can't
  run one.
- Trace: the model calls MCP tools from code it passes to the `execute` tool, whose
  `tool_use` event lists them: `part.state.metadata.metadata.toolCalls[].tool`, e.g.
  `vault.codeword`. The subagent tool is `subagent` (`task` in 1.19.6).
- Effort is part of the model (`provider/model#variant`), and an unknown variant fails the
  run.

## Rechecks on 2026-12-23

Where a newer version behaved as the sections above say:

- Claude Code 2.1.357: `claude plugin validate --strict`, and marketplace add, plugin
  install, uninstall and marketplace remove. `--plugin-dir` wasn't run again.
- cursor-agent 2026.12.15: the bundled JS compared with 2026.12.04 is unchanged for the
  plugin loader, permissions, plugin-root variables, hook mapping and tool names, and
  every flag weft uses is still in `--help`. Not run signed in.
- Antigravity 1.6.3, signed out: `agy plugin validate --strict`, install, list and
  uninstall. `agy -p` and project plugins need a sign-in and weren't run.
- pi 1.11.0: prompts, `.agents/skills` and `.pi/mcp.json` load; a project's files load only
  once the project is trusted (`--approve`).
- omp 19.8.12: `omp config list` read every setting weft writes, and a `.omp/commands`
  file ran. omp also reads `.agents/skills`, at lower priority than `.omp/skills`, and drops
  identical copies.

## Loading a plugin for one run (verified 2026-12-09)

Checked with `fixtures/eval-probe` (a skill, a stdio MCP server, a SessionStart hook),
logged-in CLIs, and nothing installed: Claude Code 2.1.332, Codex 0.175.0, cursor-agent
2026.12.04, Copilot CLI 1.0.124, OpenCode 1.19.6.

- `--plugin-dir <dir>` loads a plugin for one session in Claude Code, cursor-agent and
  Copilot CLI: skills, MCP servers and hooks all ran. Codex has no equivalent.
- OpenCode reads `OPENCODE_CONFIG_DIR` as an extra config directory: weft's OpenCode
  output (`opencode.json` with an `mcp` block, `skills/`) loads from it.
- Codex loads `.agents/skills` from an untrusted project. Its project MCP servers and
  hooks stay off unless the project is trusted, and `codex exec --trust` saves that trust
  to `~/.codex/config.toml`. Hooks also need per-hook trust, which
  `--dangerously-bypass-hook-trust` skips for one run. Codex runs hook commands in the
  session's working directory and sets no project-directory variable (Codex hooks docs:
  "Commands run with the session `cwd` as their working directory"). Its trace names an
  MCP call by the tool alone.
- `${CLAUDE_PLUGIN_ROOT}` in a plugin MCP server's args is expanded by Claude Code,
  cursor-agent and Copilot CLI. OpenCode and Codex don't expand it.
- Hook environment: all three of Claude Code, cursor-agent and Copilot CLI set
  `CLAUDE_PROJECT_DIR` and `CLAUDE_PLUGIN_ROOT` (cursor-agent also `CURSOR_PROJECT_DIR`
  and `CURSOR_PLUGIN_ROOT`; Copilot also `COPILOT_PROJECT_DIR`, `COPILOT_PLUGIN_ROOT` and
  `PLUGIN_ROOT`). Claude Code runs a hook in the project directory; cursor-agent and
  Copilot run it in the plugin's directory. Portable hooks use
  `"${CLAUDE_PROJECT_DIR:-$PWD}"`.
- Copilot CLI doesn't run the hooks of a `--plugin-dir` that is inside the working
  directory (its skills and MCP servers still load).
- `codex exec` waits on stdin unless it is closed.
- Subagents from a `--plugin-dir` plugin answer in Claude Code, cursor-agent and Copilot
  CLI, from `OPENCODE_CONFIG_DIR` in OpenCode, and from an applied
  `.codex/agents/<name>.toml` in Codex (its trace shows a `collab_tool_call`).
- Commands: `-p "/name"` runs a plugin command in Claude Code, cursor-agent and Copilot
  CLI. `opencode run "/name"` is sent as plain text; `opencode run --command name` ran it
  in OpenCode 1, and OpenCode 2 has no such flag.

## Antigravity plugins (agy 1.5.27, verified 2026-12-09)

From antigravity.google/docs (build-plugins, plugins, marketplace, hooks, mcp,
subagents), `agy plugin validate`, and `agy changelog`. weft's output is checked with
`agy plugin validate --strict`.

- Manifest `.antigravity-plugin/plugin.json` (or `.gemini-plugin/`, or `plugin.json` at
  the root): `name` (kebab-case), `version`, `description`, `author`, optional `logo`,
  `displayName`, ... Components sit at the plugin root: `skills/<name>/SKILL.md` (the
  folder must match `name`; only the first 24,000 bytes of the body load),
  `agents/<name>.md` (`name` and `description` required; `model` is inherit |
  flash_lite | flash | pro, anything else makes agy skip the agent; `tools` are
  Antigravity's tool names), `rules/AGENTS.md` (always on), `hooks.json`,
  `mcp_config.json`.
- No commands: `commands/` is never loaded. `agy plugin import` turns Claude Code's
  commands into skills; weft does too, with `disable-model-invocation: true`.
- `hooks.json`: `{"<group>": {"PreToolUse": [{"matcher", "hooks": [...]}],
  "SessionStart": [handlers]}}`. Events: SessionStart, PreInvocation, PostInvocation,
  Stop, PreToolUse, PostToolUse. Commands run in the plugin's directory (`./x.sh`);
  `${CLAUDE_PLUGIN_ROOT}` isn't set. Matchers use Antigravity's tool names
  (`run_command`, `read_file`, `write_file`, `edit_file`, ...) exactly as the call was
  made. The file tools' old names (`view_file`, `write_to_file`, `replace_file_content`,
  `multi_replace_file_content`) are retired, though agy 1.6.3 still lists them. The
  changelog calls `edit_file` the built-in edit tool in 1.5.22, and has fixes to
  `write_file` in 1.5.29 and `read_file` in 1.5.31.
- `mcp_config.json`: `{"mcpServers": {name: {command, args, env, cwd} | {serverUrl,
  headers}}}`, no `type`, no SSE. `${PLUGIN_ROOT}` and `${PLUGIN_DATA}` expand in args,
  cwd and env, not in command; other `${VAR}`s expand only when the server declares
  them in `variables`, which the user fills in when enabling the plugin. Tool names are
  `mcp_<plugin>_<server>_<tool>`: letters, digits, `_` and `-`, at most 64 characters.
- Marketplaces list https zip archives with a sha256; users can't add one (the list is
  a server-side flag). `agy plugin install <dir>` copies to
  `~/.gemini/config/plugins/<name>/`, and agy lists a plugin placed there directly the
  same way (`agy plugin list`, no sign-in needed).
- Verified live (agy 1.5.27, signed in): a plugin in a project's `.agents/plugins/<name>`
  loads for `agy -p` in that project, with its skills, MCP servers, subagents, command
  skills (`/name` runs one) and hooks. An MCP command inside the plugin runs as
  `./<path>` with `cwd: ${PLUGIN_ROOT}`. Hooks run with `PWD` and `PLUGIN_ROOT` set to
  the plugin directory and no project variable; the project is `cwd` in the stdin JSON,
  so weft exports it as `CLAUDE_PROJECT_DIR` for a hook that reads it.
- `agy -p --output-format stream-json`: `step_update` events (`state` ACTIVE/DONE,
  `step_type` tool | subagent | agent_response, `tool_name`; an MCP call is
  `call_mcp_tool` with `ServerName` and `ToolName`; a subagent is `invoke_subagent`),
  then a `result` event with `response`. The validator doesn't check that a command
  exists.

## Antigravity config for `weft apply` (agy 1.6.3, Dec 2026)

From antigravity.google/docs (skills, subagents, hooks, mcp, rules, workspace-trust) and
the `agy-customizations` skill bundled with agy 1.6.3. The app, the IDE and the CLI share
these, except where noted.

| kind         | user                                         | project                                  |
|--------------|----------------------------------------------|------------------------------------------|
| skills       | `~/.gemini/config/skills/<name>/SKILL.md`    | `.agents/skills/<name>/SKILL.md`         |
| sub-agents   | `~/.gemini/config/agents/<name>.md`          | `.agents/agents/<name>.md`               |
| hooks        | `~/.gemini/config/hooks.json`                | `.agents/hooks.json`                     |
| MCP servers  | `~/.gemini/config/mcp_config.json`           | `.agents/mcp_config.json`                |
| instructions | `~/.gemini/GEMINI.md` (or `AGENTS.md`)       | `AGENTS.md`, `GEMINI.md`, up to the repo root |

- `~/.gemini/skills` is read by the CLI only. The app and the CLI also read
  `~/.agents/skills`, where a skill of the same name in `~/.gemini/config/skills` wins; the
  IDE's page doesn't list it.
- A skill's `name` defaults to its folder's. Workflows (`.agents/workflows/*.md`), the
  nearest thing to commands, are deprecated in favor of skills.
- Hooks run in the directory that holds `hooks.json`, with the project only as `cwd` in the
  JSON on stdin. A user or project `PreToolUse` hook that exits non-zero, times out or
  prints invalid JSON lets the call through; blocking takes exit 0 and
  `{"decision": "deny"}`.
- A remote MCP server takes `serverUrl` or `url`, not `httpUrl`; there is no SSE.
- A project's sub-agents, hooks and MCP servers load only once its folder is trusted
  (`trustedWorkspaces` in `~/.gemini/antigravity-cli/settings.json` for the CLI); its
  skills and rules always load.
- Checked signed out with agy 1.6.3 on weft's output: `agy agents` lists the applied user
  sub-agent, and the project one once the folder is trusted; `cli.log` reports the trusted
  project's `hooks.json` as loaded; `agy mcp list` lists the user's servers; and
  `agy plugin validate` accepts the same files as a plugin.
- Checked signed in with agy 1.6.3 (`agy -p --dangerously-skip-permissions`) on a project
  `weft apply` wrote:
  - The model reads an applied skill when asked for what it holds, and calls the applied
    MCP server, which starts in the project root.
  - An applied `SessionStart` hook runs in `.agents/`, with `CLAUDE_PROJECT_DIR` set to the
    project by weft's wrapper.
  - The hook and the MCP server loaded although the folder isn't in `trustedWorkspaces`.
  - A `PreToolUse` hook matching `run_command` that exits 2 doesn't stop the command. One
    that prints `{"decision": "deny", "reason": "..."}` and exits 0 does, and the model is
    told "tool call denied by pre-tool hook: <reason>".
  - A `PreToolUse` hook gets `{hookEventName, cwd, workspacePaths, conversationId,
    transcriptPath, lastUserInput, modelName, stepIdx, toolCall: {id, name, args}, ...}` on
    stdin. A shell command is `toolCall.args.CommandLine`, where Claude Code has
    `tool_input.command`.
