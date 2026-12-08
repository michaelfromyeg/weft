# Getting started

This walks through the full Phase 0 loop with the Claude Code adapter.

## Installing the CLI

Install the standalone binary with Homebrew (macOS and Linux):

```sh
brew install michaelfromyeg/tap/weft
```

or download one from the [releases](https://github.com/michaelfromyeg/weft/releases).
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
weft install fixtures/sample-plugin \
  --scope project --cwd /tmp/sandbox
```

`install` prints a trust summary (components by kind, every executable artifact, every
MCP server that will run, publisher-verification state), copies the plugin tree into
`<cwd>/.claude/plugins/<plugin>/`, and writes `weft.lock` next to `weft.yaml`.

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
