---
name: developing-weft
description: Work on Weft itself, covering the Rust crate layout, the HarnessAdapter and ConfigAdapter seams, adding a new harness adapter, and the golden corpus. Use when contributing to the Weft compiler rather than authoring a plugin.
---

Weft is a Cargo workspace: `crates/weft` is the CLI and library, `crates/xtask` the
golden-corpus runner and JSON Schema emitter. The dependency direction is strict: adapters
depend only on the `kit` traits and `schema`, never on `core` internals, and core never
names a concrete adapter.

## Modules

- `schema` is the source of truth: the manifests, validated with zod's semantics, and their
  JSON Schema export. YAML is parsed in 1.2 "core" mode so `country: NO` stays a string (the
  Norway problem).
- `core` is the compile pipeline: load -> static pass (validate, namespace/alias) ->
  transform/emit_manifest/emit_catalog per adapter -> place (build vs install) -> a
  content-addressed `weft.lock`. Also resolve (git/npm refs), deps, secrets, managed mode,
  ed25519 signing, and the `weft apply` engine.
- `kit` holds the `HarnessAdapter` (build) and `ConfigAdapter` (apply) traits and helpers.
  This is the seam.
- `adapters/*` are the backends, one module per harness.
- `eval` is the runner plus a headless driver per harness; `index` is metadata,
  MCP-Registry federation, badges and the publish gate.
- `cli` wires it all together with clap; it is the only module that prints.
- `json`, `yaml`, `path`, `js` reproduce JavaScript's JSON, the `yaml` package, Node paths and
  JavaScript key order: the one format weft writes, pinned by the golden corpus. Use them,
  not serde's defaults, for anything weft writes.

## The adapter contract

Everything harness-specific hides behind `target_schema`, so an upstream format change is a
change to one module, not to any plugin. `adapters/claude/mod.rs` is the reference
`HarnessAdapter`, `adapters/claude/config.rs` the reference `ConfigAdapter`.

To add a harness: add a module under `crates/weft/src/adapters/`, implement the trait(s),
register it in `adapters::registry()` or `adapters::config_adapters()`, and add a driver in
`eval/drivers.rs` only if the harness has a usable headless mode. If it has no structured
trace, mark transcripts `trace_unavailable` so the eval runner degrades honestly instead of
faking a pass.

## Working in the repo

```sh
cargo test --workspace                                  # unit + differential tests
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
cargo build -p weft && cargo xtask golden               # every command, end to end
```

The golden corpus (`golden/cases`, expected output in `golden/expected`) is the CLI's
end-to-end spec: a change to what weft prints or writes re-records it with `cargo xtask
golden --update <filter>` in the same PR. No fake tests: a test must assert on real output,
not just that a function ran.
