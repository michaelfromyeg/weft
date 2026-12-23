# Writing an adapter

A harness adapter is the "compiler backend" that turns canonical components into one
harness's native format. Adapters are Rust modules under `crates/weft/src/adapters/`,
one per harness; core only sees the traits in `crates/weft/src/kit/`, so adding a
harness never means changing core.

There are two traits, for weft's two modes:

- `HarnessAdapter` (`kit/mod.rs`) compiles a plugin to the harness's plugin and
  marketplace format, for `weft build` and `weft install`.
- `ConfigAdapter` (`kit/config.rs`) places components straight into the harness's own
  config files, for `weft apply`.

A harness can have either or both.

## `HarnessAdapter`

```rust
pub trait HarnessAdapter: Sync {
    fn target(&self) -> &'static str;          // a known target (schema::TARGETS)
    fn version(&self) -> &'static str;         // this adapter's version (lockfile axis 3)
    fn target_schema(&self) -> &'static str;   // the harness manifest schema you emit
    fn harness(&self) -> Option<&HarnessCompat>; // CLI, verified version range, marketplace CLI
    fn flat(&self) -> bool;                    // skills straight under the scope, no plugins/<name>/
    fn install_method(&self, scope: Scope, cwd: &str) -> InstallMethod; // CLI, place, or unsupported
    fn transform(&self, component: &Component, ctx: &PluginCtx) -> Result<Vec<Artifact>>;
    fn emit_manifest(&self, plugin: &Plugin, ctx: &PluginCtx) -> Result<Vec<Artifact>>;
    fn emit_catalog(&self, marketplace: &ResolvedMarketplace) -> Vec<Artifact>;
    fn native_entry(&self, entry: &Value, version: Option<&str>, warn: &mut dyn FnMut(String))
        -> Option<Value>;                      // a `native` marketplace entry, as listed
    fn importer(&self) -> Option<Importer>;    // `weft import` from this harness
}
```

`harness`, `flat`, `native_entry` and `importer` have defaults for a harness without them.

`adapters/claude/mod.rs` is the reference implementation.

### `target_schema` is the churn firewall

Put every harness-specific fact behind this adapter, including manifest field names, file
locations, and headless flags, and bump `target_schema` when the harness changes its
format. That way an upstream change is a change to one module, not to any plugin. The
verified facts to encode are in [docs/harness-research.md](harness-research.md).

A harness has one `static COMPAT: HarnessCompat`, returned by both of its adapters. Its
`range` is the harness version range your emitted format was verified against. `weft build`
and `weft apply` warn outside it; only widen it after verifying.

### `Artifact`

`rel_path` is relative to the native plugin or output root (`skills/code-review/SKILL.md`,
`.claude-plugin/plugin.json`). Core decides the absolute base per build mode and scope, so
an adapter never hard-codes absolute paths. `kit::place_passthrough` places a passthrough
component, which core records disabled. Write JSON with `kit::json_file`, which matches what weft has
always written byte for byte.

### `PluginCtx`

`ctx.read(rel)` and `ctx.list(dir)` read the plugin's files (store standards like
`SKILL.md` and `server.json` verbatim). `kit::copy_dir` and `kit::copy_file_or_dir` cover
the common case of copying a component as-is, and `kit::mcp` derives runnable MCP configs
from `server.json`.

## Two emission modes

- `transform` is called once per component. Return its native files.
- `emit_manifest` is called once per plugin. Return the plugin-level manifest (e.g.
  Claude's `plugin.json`), aggregating across components where needed, such as collecting
  every MCP server into one inline `mcpServers` block. Return nothing for
  directory-convention harnesses that need no manifest.
- `emit_catalog` turns a `ResolvedMarketplace` (every entry already resolved to concrete
  name, description and version by core) into the harness's native catalog.

## `ConfigAdapter`

```rust
pub trait ConfigAdapter: Sync {
    fn target(&self) -> &'static str;
    fn name(&self) -> &'static str;
    fn harness(&self) -> Option<&HarnessCompat>;
    fn place(&self, component: &Component, ctx: &ConfigCtx) -> Result<Vec<PlaceResult>>;
}
```

`place` returns placements (a whole file, a link to a plugin file, one owned key in a
shared config file, or one owned element of an array there) and skips with a reason for
what the harness can't express faithfully. Core owns everything else: the ledger,
removal of what a plugin no longer declares, edits the user made since, backups, and
editing JSON, TOML and YAML in place without touching the rest of the file. Return
nothing for a kind the harness has no place for. `kit/config.rs` has the placements most
harnesses share (`place_tree`, `place_agents_md`, `place_mcp`, `place_hook_groups`);
`adapters/claude/config.rs` is the reference implementation.

## Headless eval (optional)

A harness with a headless mode that exposes a usable result gets a `Driver` in
`crates/weft/src/eval/drivers.rs`: the CLI binary, its headless arguments, and a parser
that normalizes its output into a `Transcript` (final text, tool calls). If the harness
exposes no structured tool-call trace, mark the transcript `trace_unavailable`; the eval
runner degrades `trace` assertions to `output` assertions and reports the harness
honestly rather than faking a pass.

## Registering it

Add the adapter to `adapters::registry()` (build) or `adapters::config_adapters()`
(apply) in `crates/weft/src/adapters/mod.rs`. The order there is the order targets are
compiled and reported. Add a new target to `TARGETS` in `crates/weft/src/schema/defs.rs`
too; a test checks that the two agree.

## Testing it

Add golden cases (`golden/cases/*.yaml`) that build, install or apply a fixture for the
new target, record them with `cargo xtask golden --update <filter>`, and review the
recorded files against the harness's docs. Unit-test the conversions that are easy to get
wrong (MCP configs, settings mappings, key order) next to the adapter.
