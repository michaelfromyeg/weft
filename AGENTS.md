# Weft

Weft compiles one agent plugin (`weft.yaml` plus skills, MCP `server.json`, sub-agents,
hooks, commands, instructions) to every coding-agent harness: plugins and marketplaces
with `weft build`/`install`, or straight into each harness's own config with
`weft apply`. Start with docs/concepts.md and docs/architecture.md.

## Layout

A Cargo workspace. `crates/weft` is the CLI and library, one module per concern:
`schema` (the manifests and their validation) <- `core` (compile, placement, the
lockfile, apply) <- `adapters/*` (one per harness), `eval`, `index` <- `cli`. Core
never names a concrete adapter; `adapters::registry()` and `adapters::config_adapters()`
wire them up, so adding a harness means a new module under `adapters/`, not changes to
core. `crates/xtask` holds the golden-corpus runner and the JSON Schema emitter.

## Commands

```sh
cargo xtask check                     # everything CI checks (shellcheck, shfmt if installed)
cargo xtask fix                       # format, clippy's fixes, regenerate docs/cli.md
cargo build -p weft                   # the CLI, at target/debug/weft
cargo test -p weft --lib <name>       # unit tests whose name contains <name>
cargo test -p weft --test zod         # one differential test file (crates/weft/tests)
cargo xtask golden <filter>           # golden cases whose group/name contains <filter>
cargo xtask golden --update <filter>  # re-record them; review the diff
pre-commit install                    # once: fmt and shell checks on commit
pre-commit install --hook-type pre-push   # once: cargo xtask check before pushing
```

CI runs `cargo xtask check` on Linux, macOS and Windows, and builds every release binary.
The golden corpus is Unix-only; on Windows, `packaging/windows/smoke.ps1` checks the CLI
with drive-letter paths instead.

## Conventions

- Conventional commits (`feat:`, `fix:`, `chore:`, ...).
- `docs/cli.md` is generated: change the command definitions, then regenerate it.
- The golden corpus (`golden/cases/*.yaml`, expected output in `golden/expected/`) is
  the CLI's end-to-end spec. A change to what the CLI prints or writes re-records it
  (`cargo xtask golden --update <filter>`) in the same PR; review the diff.
- Files weft writes have one fixed format, which the golden corpus pins: JSON as
  `JSON.stringify` writes it, YAML as the `yaml` package does, Node path semantics,
  JavaScript's key order. Helpers for these live in `json`, `yaml`, `path` and `js`; use
  them rather than serde's defaults.
- Tests run real code against temp directories and real files. Don't mock the thing
  under test; assert on outputs and resulting files.
- Facts about a harness (file locations, formats, version where a feature arrived) must
  come from its docs, source or changelog, not memory. Record them in
  docs/harness-research.md or next to the code that depends on them.
- Each adapter declares the harness version range its format was verified against
  (`HarnessCompat::range`). Only widen it after verifying against the newer version.

## Releasing

Bump `version` in `crates/weft/Cargo.toml` (and `npm/weft-schema/package.json` when
the schemas change), re-record the golden corpus and regenerate docs/cli.md, and
merge. Then tag the merge commit `vX.Y.Z` and push the tag;
`.github/workflows/release.yml` creates the GitHub Release, attaches static binaries
for macOS and Linux (arm64 and x64) and Windows (x64), pushes the updated formula to the
`michaelfromyeg/homebrew-tap` repo (`brew install michaelfromyeg/tap/weft`), and
publishes the JSON Schemas as `@michaelfromyeg/weft-schema`, and opens the version's
pull request on `microsoft/winget-pkgs` (`winget install michaelfromyeg.weft`). The tap
push needs the `HOMEBREW_TAP_TOKEN` secret, npm needs `NPM_TOKEN`, and winget needs
`WINGET_TOKEN` (a classic token with the `public_repo` scope).

## Agent config in this repo

This file, `CLAUDE.md` and the Claude hook in `.claude/settings.json` are applied from
`weft.yaml` with `weft apply --scope project`. Edit this file or `weft.yaml`, then run
`target/debug/weft apply --scope project` and commit the result with
`.weft/applied.json`. CI fails if they drift.
