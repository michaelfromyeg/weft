# Weft

> **weft** /wɛft/ _(n.)_ — in weaving, the thread carried across and woven through all the
> warp threads to make the cloth. Here: one capability, woven across every coding-agent harness.

A cross-harness agent-plugin framework: author once, compile to every coding-agent
harness, with built-in evals and trust.

Every coding-agent harness now supports roughly the same extension primitives (skills,
MCP servers, sub-agents, hooks, commands) bundled as a plugin and distributed through a
marketplace. This includes Claude Code, OpenAI Codex, Cursor, GitHub Copilot, Google
Antigravity, and OpenCode. But each harness has its own manifest format and marketplace mechanics.
Shipping one capability to all of them today means hand-writing several manifests,
submitting to several catalogs, and keeping versions in sync by hand, with no standard
way to test a component or signal that it is trustworthy.

Weft is a compiler plus conventions (not a hosted platform) that fixes this:

- You author a plugin once, in each component's most upstream-standard format
  (`SKILL.md`, MCP `server.json`, ...).
- `weft build` compiles the plugin to every harness's native manifests and the
  marketplace catalog, with no hand-written JSON.
- Distribution stays git-first. An optional metadata-only index can federate
  existing marketplaces (notably the official MCP Registry).
- Evals and trust badges are first-class artifacts that live in the plugin repo
  and gate publishing.

## Install

```sh
brew install michaelfromyeg/tap/weft    # macOS and Linux; one small static binary
```

On Windows, download `weft-<version>-windows-x64.zip` from the
[releases](https://github.com/michaelfromyeg/weft/releases) and put `weft.exe` on your
PATH. Every platform's binary is there too, or build from source with
`cargo install --path crates/weft`.

## Quickstart

```sh
weft init my-plugin              # scaffold weft.yaml + a sample skill
weft validate my-plugin          # static validation (the "valid" badge)
weft build my-plugin --out out   # compile to every harness's plugin format
weft install my-plugin           # install it into each harness on this machine
weft apply my-plugin             # or write it straight into each harness's config
```

To work on weft itself, see [AGENTS.md](AGENTS.md):

```sh
cargo run -p weft -- validate fixtures/sample-plugin
```

## Verified harnesses

`weft eval fixtures/eval-probe` runs a probe plugin against each harness installed
here. The probe has a skill, an MCP server, a hook, a subagent and a command, and each
holds a value the model can only get by loading it. This is the result with the
harnesses signed in (Dec 2026).

| Harness | Version | Skill | MCP server | Hook | Subagent | Command |
|---|---|---|---|---|---|---|
| Claude Code | 2.1.357 | pass | pass | pass | pass | pass |
| Codex | 0.180.0 | pass | pass | pass | pass | - (1) |
| Cursor (cursor-agent) | 2026.12.15 | pass | pass | pass | pass | pass |
| GitHub Copilot CLI | 1.0.129 | pass | pass | pass | pass | pass |
| OpenCode | 2.5.1 | pass | pass | - (2) | pass | - (3) |
| Antigravity (agy) | 1.5.27 | pass | pass | pass | pass | pass |

1. Codex removed custom commands in 0.118.
2. OpenCode has no command hooks; its plugins are JavaScript modules.
3. OpenCode 2 can't run a command headlessly, so this case reports UNTESTED. It passed
   with OpenCode 1.19.6, which `weft eval` no longer runs.

Each run loads only the component under test, without touching the harness's config:
`--plugin-dir` for Claude Code, Cursor and Copilot, `OPENCODE_CONFIG_DIR` for OpenCode,
a project's `.agents/plugins/` for Antigravity, and `weft apply --scope project` for
Codex, which has no per-run plugin flag. See [docs/authoring.md](docs/authoring.md#casesyaml-evals).

## Performance

weft is one static binary: a command takes a few milliseconds. Measured with
[hyperfine](https://github.com/sharkdp/hyperfine) on an Apple M6 (Dec 2026):

| Command | Time | Peak memory |
|---|---|---|
| `weft --version` | 1 ms | 3 MiB |
| `weft validate` (the sample plugin) | 2 ms | 6 MiB |
| `weft build` (the sample plugin, 10 targets) | 4 ms | 7 MiB |
| `weft import` (EveryInc/every-marketplace) | 41 ms | 14 MiB |

Building whole marketplaces for all 10 targets:

| Marketplace | Plugins | Files written | Time | Peak memory |
|---|---|---|---|---|
| anthropics/skills | 5 | 4,700 | 0.35 s | 144 MiB |
| EveryInc/every-marketplace | 1 | 5,200 | 0.38 s | 81 MiB |
| anthropics/claude-plugins-community (9 targets, before Antigravity) | 2,280 | 493,000 | 70 s | 1.3 GiB |

Nearly all of the community catalog's plugins live in their own repositories. weft fetches
and compiles them 8 at a time and writes each plugin's files as soon as it is compiled,
so memory stays bounded; the time above is with those repositories already cached, and
is mostly refetching the ones that aren't pinned to a commit.

## Tested on real marketplaces

Each of these was imported with `weft import`, checked with `weft validate`, built for
all 9 targets, and the result checked by the harnesses themselves: `claude plugin
validate` (Claude Code 2.1.332) on the Claude output, `codex plugin marketplace add`
(Codex 0.175) on the Codex output, and `copilot plugin marketplace add` (Copilot CLI
1.0.124) on the Copilot output (Dec 2026). The Antigravity target came later; its output
for obra/superpowers, wshobson/agents and anthropics/claude-plugins-official was checked
with `agy plugin validate --strict` (agy 1.5.27), and the plugins that fail do so on
their own content (skills over Antigravity's 24,000-byte limit, MCP tool names over 64
characters).

| Repository | Format | Plugins | Result |
|---|---|---|---|
| [anthropics/claude-plugins-official](https://github.com/anthropics/claude-plugins-official) | Claude | 316 | passes |
| [anthropics/claude-plugins-community](https://github.com/anthropics/claude-plugins-community) | Claude | 2,280 | builds; 182 plugins left out (1) |
| [anthropics/skills](https://github.com/anthropics/skills) | Claude | 5 | passes |
| [anthropics/knowledge-work-plugins](https://github.com/anthropics/knowledge-work-plugins) | Claude | 123 | passes |
| [anthropics/financial-services-plugins](https://github.com/anthropics/financial-services-plugins) | Claude | 19 | passes |
| [openai/plugins](https://github.com/openai/plugins) | Codex | 65 | builds (2) |
| [openai/codex-plugin-cc](https://github.com/openai/codex-plugin-cc) | Claude | 1 | passes |
| [cursor/plugins](https://github.com/cursor/plugins) | Cursor, Claude | 269 | passes |
| [github/awesome-copilot](https://github.com/github/awesome-copilot) | Copilot | 259 | builds (6) |
| [obra/superpowers](https://github.com/obra/superpowers) | Claude | 1 | passes |
| [obra/superpowers-marketplace](https://github.com/obra/superpowers-marketplace) | Claude | 10 | builds (3) |
| [wshobson/agents](https://github.com/wshobson/agents) | Claude | 93 | passes |
| [EveryInc/every-marketplace](https://github.com/EveryInc/every-marketplace) | Claude | 1 | passes |
| [davepoon/claude-code-subagents-collection](https://github.com/davepoon/claude-code-subagents-collection) | Claude | 295 | builds (3) |
| [jeremylongshore/claude-code-plugins-plus-skills](https://github.com/jeremylongshore/claude-code-plugins-plus-skills) | Claude | 428 | builds (3) |
| [TheBushidoCollective/han](https://github.com/TheBushidoCollective/han) | Claude | 340 | passes |
| [alirezarezvani/claude-skills](https://github.com/alirezarezvani/claude-skills) | Claude | 121 | passes |
| [ruvnet/ruflo](https://github.com/ruvnet/ruflo) | Claude | 49 | passes (4) |
| [trailofbits/skills](https://github.com/trailofbits/skills) | Claude | 47 | passes |
| [Piebald-AI/claude-code-lsps](https://github.com/Piebald-AI/claude-code-lsps) | Claude | 38 | passes (5) |
| [karanb192/claude-code-hooks](https://github.com/karanb192/claude-code-hooks) | Claude | 22 | passes |
| [data-goblin/power-bi-agentic-development](https://github.com/data-goblin/power-bi-agentic-development) | Claude | 14 | passes |
| [gmickel/flow-next](https://github.com/gmickel/flow-next) | Claude | 2 | passes |
| [zai-org/zai-coding-plugins](https://github.com/zai-org/zai-coding-plugins) | Claude | 2 | passes |
| [mksglu/context-mode](https://github.com/mksglu/context-mode) | Claude | 1 | passes |
| [OthmanAdi/planning-with-files](https://github.com/OthmanAdi/planning-with-files) | Claude | 1 | passes |

1. 95 point at repositories that are gone or private, 7 at commits no longer in their
   repository, and the rest have skills without a description or with invalid YAML
   frontmatter. Each is reported with its reason and the rest of the catalog builds.
2. Codex refuses the catalog's own name, `openai-curated`, as reserved for OpenAI.
3. Claude Code rejects some of the catalog's plugin names (`claude-*` is reserved for
   Anthropic) in the original too; everything else validates.
4. Claude Code rejects the original catalog; it accepts weft's build of it.
5. Its LSP servers have no equivalent in other harnesses; weft reports them.
6. Copilot won't add a second marketplace named `awesome-copilot`, its built-in default,
   so it refuses the original too; Claude Code and Codex accept weft's build.

## Documentation

- [Concepts](docs/concepts.md): start here, plugin vs marketplace.
- [Demo](docs/demo.md): real-world use cases, end to end (`bash examples/demo.sh`).
- [Getting started](docs/getting-started.md): a full CLI walkthrough.
- [CLI reference](docs/cli.md): a generated map of every command (`weft docs`).
- [Architecture](docs/architecture.md): the compile pipeline, modules, and the adapter seam.
- [Harness config](docs/apply.md): `weft apply`, one source for every harness's skills, agents, MCP servers and hooks, in your user config or a project.
- [Authoring plugins](docs/authoring.md): the `weft.yaml` / `marketplace.yaml` / `cases.yaml` reference.
- [Writing an adapter](docs/writing-adapters.md): adding a harness.
- [Harness research](docs/harness-research.md): verified facts per harness (mid-2026).

## Repository layout

```
crates/
  weft/            the `weft` CLI and library
    src/schema/      the manifests: validation, JSON Schema export
    src/core/        compile pipeline, resolver, deps, secrets, lockfile, signing,
                     managed mode, namespacing, apply
    src/adapters/    one module per harness (claude, codex, cursor, copilot, opencode,
                     pi, antigravity, generic skills)
    src/eval/        headless drivers, runner, judge/differential, baselines
    src/index/       metadata index, MCP-Registry federation, badges, publish gate
    src/cli/         the command line
  xtask/           golden-corpus runner, JSON Schema emitter
golden/            end-to-end cases and their expected output
npm/weft-schema/   the JSON Schemas, published to npm for $schema URLs
fixtures/
  sample-plugin/                      end-to-end test plugin (1 skill + 1 mcp + evals)
  sample-marketplace/                 a 2-plugin marketplace
examples/
  demo.sh                             runnable end-to-end demo
```

## Toolchain

Rust (one crate, `crates/weft`), with clap, serde_json and saphyr. The golden corpus in
`golden/` checks every command end to end.

## License

MIT
