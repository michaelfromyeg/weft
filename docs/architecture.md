# Architecture

Weft is a compiler, not a platform: one binary (`crates/weft`, a Rust library with a
thin CLI on top). Everything tool-specific lives behind a versioned adapter, so an
upstream manifest change touches one adapter, not your plugins.

## Modules and dependency direction

```
schema  <-  core  <-  (adapters/*, eval, index)  <-  cli
                ^
              kit  (the traits adapters implement, and their helpers)
```

- `schema` is the canonical data model: the manifests (`weft.yaml`, `marketplace.yaml`,
  `weft.lock`, `cases.yaml`, `hooks.json`, settings), validated with zod's semantics
  for path-precise errors, the YAML 1.2 / JSON5 parse path, and the JSON Schema export
  for editor autocomplete.
- `kit` is the `HarnessAdapter` and `ConfigAdapter` traits plus shared helpers
  (frontmatter, artifacts, MCP configs, placements).
- `core` is the compile pipeline, namespacing and aliases, placement (build vs
  install), the lockfile, and the `weft apply` engine.
- `adapters/*` is one module per harness, implementing the `kit` traits.
- `cli` sits at the top and gets the adapter set from `adapters::registry()`. Core
  never names a concrete adapter, which keeps the dependency direction one-way.
- `json`, `yaml`, `path` and `js` reproduce JavaScript's JSON, the `yaml` package's
  YAML, Node's path semantics and JavaScript's key order: the one format every file weft
  writes uses, pinned by the golden corpus.

## The compile pipeline (`core`)

`core::compile::compile(fetched_plugin, registry, targets, only)` runs the canonical-to-native transform
(spec §9.1). Placement and the lockfile are deliberately separate so `build` can produce
inspectable output without touching any harness install directory.

1. Load and validate. `weft.yaml` is parsed (YAML 1.2-strict | JSON5) and validated
   with path-precise errors. `weft_min_version` is enforced.
2. Static validation (`static_pass`) confirms that referenced files exist, skill/agent
   frontmatter is well-formed, `server.json` parses, and descriptions clear a quality bar.
   This is the deterministic "is this plugin valid?" pass behind the valid badge.
3. Namespace and alias resolution. Each component gets a fully-qualified id
   `{namespace}/{plugin}:{leaf}`; a leaf used by exactly one component earns the bare
   alias, and a shared leaf surfaces as a collision (never silent last-wins).
4. Transform. For each `(component x target)`, the adapter's `transform` produces
   native artifacts; `emit_manifest` produces the plugin-level manifest (e.g. Claude
   `plugin.json`); `emit_catalog` produces the marketplace catalog.
5. Place. `build` writes `outDir/<target>/` in marketplace+plugin layout. `install`
   asks each adapter's `install_method`: a harness with a plugin CLI (Claude Code,
   Codex, Copilot) gets a one-plugin local marketplace under `.weft/marketplaces/`,
   which weft registers and installs with that CLI; any other harness gets the plugin
   tree copied where it loads plugins (Cursor: `~/.cursor/plugins/local/`).
6. Lockfile. `install` writes `weft.lock` with content hashes, scope/paths, adapter
   and target-schema versions, and the alias table.

Diagnostics are accumulated, not thrown, so the caller can render every problem at once;
`build`/`install` fail closed when any error is present.

## The adapter seam

```rust
pub trait HarnessAdapter: Sync {
    fn target(&self) -> &'static str;
    fn version(&self) -> &'static str;         // adapter version (versioning axis 3)
    fn target_schema(&self) -> &'static str;   // the harness manifest schema it emits
    fn harness(&self) -> Option<&HarnessCompat>; // harness CLI + supported range (axis 4)
    fn flat(&self) -> bool;                    // no plugins/<name>/ directory
    fn install_method(&self, scope: Scope, cwd: &str) -> InstallMethod; // CLI, place, or unsupported
    fn transform(&self, component: &Component, ctx: &PluginCtx) -> Result<Vec<Artifact>>;
    fn emit_manifest(&self, plugin: &Plugin, ctx: &PluginCtx) -> Result<Vec<Artifact>>;
    fn emit_catalog(&self, marketplace: &ResolvedMarketplace) -> Vec<Artifact>;
    fn native_entry(&self, entry: &Value, version: Option<&str>, warn: &mut dyn FnMut(String))
        -> Option<Value>;                      // a `native` marketplace entry, as listed
    fn importer(&self) -> Option<Importer>;    // `weft import` from this harness
}
```

Every harness-specific fact (manifest field names, install paths, headless flags) lives
behind `target_schema`. When an upstream tool changes its format, that is an adapter
change with a bumped `target_schema`, and plugins are untouched. See
[docs/harness-research.md](harness-research.md) for the verified per-harness facts.

## Versioning (four independent axes)

All four are recorded in `weft.lock` (spec §5):

1. Plugin version: semver, git-tag to resolved SHA.
2. Weft/CLI version: plugins declare `weft_min_version`.
3. Adapter <-> target-schema version: each adapter declares the harness schema it emits.
4. Harness CLI version: each adapter declares a `harness` range its emitted format is
   verified against. `weft build` detects the installed harness version (or takes
   `--harness <target>@<version>`) and warns when it falls outside that range -- the early
   signal that an upstream release may have moved the format past what the adapter emits.

Content-addressed artifact hashes make "is there really a new version?" exact: `weft
update` re-resolves, recompiles, diffs hashes, and re-places only what changed.

## Why these boundaries

- Single source of truth. The author writes the plugin once; all tool-specific output
  is generated, never hand-maintained. No command ever asks you to edit a generated file.
- Standards as inputs. `SKILL.md` and `server.json` are stored verbatim in the plugin;
  the adapter is the only place that knows a harness's shape.
- Deep modules. `compile` does a lot behind a small interface; adapters hide a harness's
  full manifest complexity behind one trait.
