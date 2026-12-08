# Weft

> **weft** /wɛft/ _(n.)_ — in weaving, the thread carried across and woven through all the
> warp threads to make the cloth. Here: one capability, woven across every coding-agent harness.

A cross-harness agent-plugin framework: author once, compile to every coding-agent
harness, with built-in evals and trust.

Every coding-agent harness now supports roughly the same extension primitives (skills,
MCP servers, sub-agents, hooks, commands) bundled as a plugin and distributed through a
marketplace. This includes Claude Code, OpenAI Codex, Cursor, GitHub Copilot, and
OpenCode. But each harness has its own manifest format and marketplace mechanics.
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

Or download a binary from the [releases](https://github.com/michaelfromyeg/weft/releases),
or build from source with `cargo install --path crates/weft`. Weft 1.x was a TypeScript
CLI on npm (`@michaelfromyeg/weft-cli`); 2.0 is the same CLI in Rust, and everything it
writes is byte-identical, so upgrading changes nothing on disk.

## Quickstart

```sh
weft init my-plugin              # scaffold weft.yaml + a sample skill
weft validate my-plugin          # static validation (the "valid" badge)
weft build my-plugin --out out   # compile to harness manifests
weft install my-plugin --scope project   # place files + write weft.lock
```

To work on weft itself, see [AGENTS.md](AGENTS.md):

```sh
cargo run -p weft -- validate fixtures/sample-plugin
```

## Status

All four phases are implemented and tested. A plugin
compiles to every harness's native manifests with zero hand-written JSON, passes
`claude plugin validate --strict`, installs with a content-addressed `weft.lock`, and is
proven end-to-end against a real headless Claude (see the [demo](docs/demo.md)).

- Phase 0: the compile loop (Claude Code).
- Phase 1: all five adapters plus evals (real headless drivers, honest UNTESTED,
  Copilot trace->output degradation), plus remote resolver, dependencies, secrets, `weft update`.
- Phase 2: the index (build + MCP-Registry federation), `valid`/`tested` badges,
  the `weft publish` deterministic gate plus a CI action.
- Phase 3: judge + differential evals + baselines, security scan, ed25519 signing
  (`signed` badge), and managed-mode install gating.

See [docs/roadmap.md](docs/roadmap.md) for the per-criterion acceptance status.

## Performance

weft is one static binary, so a command costs a few milliseconds rather than a
JavaScript runtime's startup. Measured with [hyperfine](https://github.com/sharkdp/hyperfine)
on an Apple M6 (Dec 2026), against weft 1.6.0 (the last TypeScript release, built with Bun):

| Command | 1.6.0 | 2.x | Peak memory, 1.6.0 -> 2.x |
|---|---|---|---|
| `weft --version` | 77 ms | 2 ms | 91 -> 3 MiB |
| `weft validate` (sample plugin) | 78 ms | 2 ms | 87 -> 6 MiB |
| `weft build` (sample plugin, 9 targets) | 84 ms | 5 ms | 88 -> 7 MiB |
| `weft import` (EveryInc/every-marketplace) | 78 ms | 45 ms | 86 -> 14 MiB |

Building a large marketplace for all 9 targets: EveryInc/every-marketplace (514 files)
takes 0.36 s and 75 MiB, anthropics/skills (469 files, 5 plugins) 0.36 s and 132 MiB.
1.6.0 can't build the first: two targets write different files to one path.
anthropics/claude-plugins-community, about 1,200 plugins nearly all fetched from their
own repositories, builds in about 2 minutes with an already-filled fetch cache, peaking
at 1.5 GB; remote plugins are fetched and compiled 8 at a time, and each plugin's files
are written as soon as it is compiled.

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
- [Roadmap](docs/roadmap.md): phased build plan and acceptance status.

## Repository layout

```
crates/
  weft/            the `weft` CLI and library
    src/schema/      the manifests: zod-compatible validation, JSON Schema export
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
`golden/` checks every command end to end; see [docs/rust-port.md](docs/rust-port.md)
for how the TypeScript became Rust without changing a byte of output.

## License

MIT
