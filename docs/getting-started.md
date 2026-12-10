# Getting started

This walks through the full Phase 0 loop with the Claude Code adapter.

## Installing the CLI

Install the standalone binary with Homebrew (macOS and Linux):

```sh
brew install michaelfromyeg/tap/weft
```

or download one from the [releases](https://github.com/michaelfromyeg/weft/releases)
(on Windows, `weft-<version>-windows-x64.zip`, with `weft.exe` inside).
To run it from a checkout of this repo instead, with a Rust toolchain:

```sh
cargo build -p weft          # then use target/debug/weft wherever this guide says weft
```

Optional: the `claude` CLI, to run `claude plugin validate` on generated output.

## 1. Scaffold a plugin

```sh
weft init my-plugin --namespace com.example
```

Creates `my-plugin/weft.yaml` and a sample `skills/hello/SKILL.md`. `init` never clobbers
an existing plugin.

## 2. Validate

```sh
weft validate my-plugin
# com.example/my-plugin: valid (1 components)
```

`validate` runs the static pass: every referenced file exists, frontmatter is well-formed,
`server.json` parses, and names do not collide. Errors are path-precise and exit non-zero.

## 3. Build

```sh
weft build fixtures/sample-plugin --out out
```

Produces, per target, an inspectable marketplace + plugin layout:

```
out/claude/.claude-plugin/marketplace.json
out/claude/plugins/sample-plugin/.claude-plugin/plugin.json
out/claude/plugins/sample-plugin/skills/code-review/SKILL.md
out/claude/plugins/sample-plugin/mcp/weather/server.json
```

If the `claude` CLI is installed, the output validates:

```sh
claude plugin validate out/claude --strict   # exit 0
```

`build` is deterministic; the same plugin always produces identical content hashes.

## 4. Install

```sh
weft install fixtures/sample-plugin --scope user
```

`install` prints a trust summary (components by kind, every executable artifact, every
MCP server that will run, publisher-verification state), then installs the plugin into
each harness on this machine the way that harness supports:

- Claude Code, Codex and Copilot: weft writes the plugin as a one-plugin marketplace
  under `~/.weft/marketplaces/<harness>/<plugin>/` and runs the harness's own commands
  (`claude plugin marketplace add ...`, then `claude plugin install
  <plugin>@weft-<plugin>`), printing each one.
- Cursor: weft copies the plugin to `~/.cursor/plugins/local/<plugin>/`, where Cursor
  loads local plugins.

It records every file and the scope in `~/.weft/weft.lock`. `weft update` rewrites what
changed and reinstalls it; `weft uninstall` reverses both. At `--scope project`, only
Claude Code installs plugins per project (weft uses its `local` scope, since Claude
records the marketplace's absolute path); the other harnesses are skipped with a
pointer to `weft apply --scope project`.

Install never executes plugin code. It is strictly fetch, compile, place.
Executable and passthrough artifacts are placed disabled; enabling them is a separate
explicit opt-in (spec §11).

## The sample plugin

`fixtures/sample-plugin` is the canonical end-to-end fixture:

```
weft.yaml                         # 2 components: a skill + an MCP server
skills/code-review/SKILL.md       # standard SKILL.md, stored verbatim
mcp/weather/server.json           # MCP-standard server.json, stored verbatim
evals/code-review.cases.yaml      # eval cases (run in a later phase)
```

The weather `server.json` declares an npm package; the Claude adapter derives an inline
`mcpServers` entry (`npx -y @acme/weather-mcp@1.0.0`) in the generated `plugin.json`.
