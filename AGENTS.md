# Weft

Weft compiles one agent plugin (`weft.yaml` plus skills, MCP `server.json`, sub-agents,
hooks, commands, instructions) to every coding-agent harness: plugins and marketplaces
with `weft build`/`install`, or straight into each harness's own config with
`weft apply`. Start with docs/concepts.md and docs/architecture.md.

## Layout

pnpm workspace, TypeScript, one package per directory in `packages/`. Dependencies point
one way: `schema <- core <- (adapter-*, eval, index) <- cli`. `adapter-kit` is the public
contract adapters build against; core never imports a concrete adapter (the CLI's
`registry.ts` wires them up). Adding a harness means a new `adapter-*` package, not
changes to core.

## Commands

```sh
pnpm install
pnpm lint          # Biome (formatting + lint); `pnpm format` to fix formatting
pnpm knip          # unused files, exports and dependencies
pnpm typecheck
pnpm test          # Vitest; tests live in packages/*/test
pnpm build         # tsup; also emits the JSON Schemas in packages/schema/dist/schemas
pnpm weft <args>   # the CLI from source (needs Bun)
pnpm docs:cli      # regenerate docs/cli.md after changing CLI commands or flags
pnpm golden        # end-to-end golden corpus (needs Bun and cargo); --update re-records
pnpm golden:rust   # the corpus against the Rust port (crates/weft), for the cases it covers
cargo test --workspace
```

CI runs lint, knip, typecheck, tests with coverage, and build. The git hooks run Biome on
commit and typecheck plus tests on push.

## Conventions

- Conventional commits (`feat:`, `fix:`, `chore:`, ...).
- `docs/cli.md` is generated: change the command definitions, then run `pnpm docs:cli`.
- Tests run real code against temp directories and real files. Don't mock the thing
  under test; assert on outputs and resulting files.
- Facts about a harness (file locations, formats, version where a feature arrived) must
  come from its docs, source or changelog, not memory. Record them in
  docs/harness-research.md or next to the code that depends on them.
- Each adapter declares the harness version range its format was verified against
  (`harness.range`). Only widen it after verifying against the newer version.
- weft is being ported to Rust (docs/rust-port.md), and the TypeScript is
  feature-frozen until the cutover. A fix that changes what the CLI does re-records
  the golden corpus (`pnpm golden --update`) in the same PR.

## Releasing

Bump `version` in every `packages/*/package.json` and `WEFT_VERSION` in
`packages/core/src/version.ts`, run `pnpm docs:cli`, and merge. Then tag the merge
commit `vX.Y.Z` and push the tag; `.github/workflows/release.yml` publishes every
package to npm, creates the GitHub Release, attaches Bun-compiled binaries for
macOS and Linux (arm64 and x64), and pushes the updated formula to the
`michaelfromyeg/homebrew-tap` repo (`brew install michaelfromyeg/tap/weft`). The
binaries and formula come from `packaging/homebrew/`; the tap push needs the
`HOMEBREW_TAP_TOKEN` secret and fails the release if it is missing.

## Agent config in this repo

This file, `CLAUDE.md` and the Claude hook in `.claude/settings.json` are applied from
`weft.yaml` with `weft apply --scope project`. Edit this file or `weft.yaml`, then run
`pnpm weft apply --scope project` and commit the result with `.weft/applied.json`.
CI fails if they drift.
