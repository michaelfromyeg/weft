# Porting weft to Rust

Weft is moving from TypeScript (a 90MB Bun-compiled binary) to Rust, for a small native
binary and fast startup. This is the plan and its status. The port keeps every command
and behaves the same, byte for byte, so an upgrade changes nothing on disk.

## Decisions

- One crate, `crates/weft` (library + binary), with modules in place of today's
  packages: `schema`, `core`, `adapters/*`, `eval`, `index`, `cli`. Module privacy keeps
  the dependency direction (adapters see the adapter trait and the model, not core).
- `adapter-kit` goes away. Nobody outside this repo builds on it, so adapters become a
  Rust trait. If a third-party adapter is ever wanted, a subprocess speaking JSON over
  stdio is the boundary to add.
- Manifests are validated by `schema::zod`, a small validator with zod 4's semantics:
  the same issue paths, order and union resolution, defaults applied and unknown keys
  handled in schema key order. Messages are the schema's own, else "Invalid input",
  which is what the shipped binary printed (Bun's bundle drops zod's locale). The
  schema definitions in `schema::defs` mirror the zod ones field for field, and the
  JSON Schemas will be emitted from them. A differential test (`tests/zod.rs`) checks
  2800 valid and mutated manifests against the TypeScript schemas.
- npm keeps one package, `@michaelfromyeg/weft-schema`, holding only the JSON Schemas,
  so the unpkg `$schema` URLs in existing `weft.yaml` files keep working. The other npm
  packages are deprecated in favour of the binary.
- Releases come from `dist` (cargo-dist): tarballs, the Homebrew formula in
  `michaelfromyeg/homebrew-tap` (same name, so `brew upgrade` moves people over) and a
  shell installer. The Rust release is weft 2.0.0, since the library API is gone.
- `eval` and `index` are ported along with everything else.
- TypeScript is feature-frozen until the cutover. A fix that changes behavior re-records
  the golden corpus in the same PR.

| need | crate |
|------|-------|
| CLI | `clap` (`docs/cli.md` generated from its command tree) |
| YAML 1.2 core, duplicate keys rejected | `saphyr-parser`, with a port of the `yaml` package's emitter |
| TOML edited in place | `toml_edit` |
| JSON, JSON5 | `serde_json` (`preserve_order`), `json5` |
| globs | `globset` (still `git ls-files` in a checkout) |
| versions | `semver` |
| hashes, signatures | `sha2`, `ed25519-dalek` (PKCS#8/SPKI PEM, as Node writes them) |
| HTTP (MCP Registry, telemetry) | `ureq` with rustls; no async runtime |

## Compatibility contract

Upgrading from the TypeScript weft must not churn anything: `weft apply --check` reports
no changes against an existing `.weft/applied.json`, `weft update` re-places nothing,
and `weft verify` accepts existing signatures. So every file weft writes, and every hash
it records, is byte-identical. Generated YAML from `weft import` is the one place the
formatting may differ, and the release notes will say so. CLI messages stay the same too,
except `--help` and argument-parsing errors, which come from clap.

## The golden corpus

`golden/` holds end-to-end cases that run the CLI in a sandbox (its own `HOME`, a
working directory, a PATH with only git and fake harness CLIs) and record the exit code,
stdout, stderr and every file added, changed or removed. They were recorded from the
TypeScript CLI; the Rust binary is checked against the same files.

```sh
pnpm golden                                  # check the TypeScript CLI against the corpus
pnpm golden --update                         # re-record after an intended change
cargo xtask golden --cli target/debug/weft   # check the Rust CLI
cargo xtask golden apply/                    # only cases whose id contains "apply/"
```

Cases live in `golden/cases/<group>.yaml`; fixtures in `fixtures/` and
`golden/fixtures/`; `golden/bin/fake-harness` stands in for `claude`, `codex` and the
rest (it prints a version, logs any other call, and prints the canned transcript named by
`$FAKE_<NAME>_OUTPUT`, which is how the `eval/` cases script headless runs). Cases run at
`/private/tmp/weft-golden/<group>/<case>`, a fixed path because weft hashes files that
contain absolute paths. On Linux, create it once:
`sudo mkdir -p /private/tmp && sudo chmod 1777 /private/tmp`.

Where the Rust CLI deliberately differs, the case has a reviewed `<case>.rust.txt` next
to its `<case>.txt`, written with `cargo xtask golden --cli target/debug/weft --variant
rust --update`, and `pnpm golden:rust` checks against it. So far the differences are
parse-error wording: JavaScriptCore's `JSON.parse` messages vs serde_json's.

YAML is written by a port of the `yaml` package's stringify, since frontmatter and
imported manifests are re-emitted and hashed; `tests/yaml_stringify.rs` and
`tests/yaml_parse.rs` hold 1500 generated values and documents checked against the
package. One known difference: the `yaml` package rejects tab-indented lines, and the
Rust parser accepts them.

Not covered by the corpus, and checked by unit tests instead: `--help` output, `weft
docs` and `weft index --federate` (network).

## PR stack

Each PR ends with its slice of the corpus passing against the Rust binary.

1. Golden corpus and runner (`cargo xtask golden`), recorded from TypeScript. CI checks
   the TypeScript CLI against it.
2. `crates/weft` skeleton: clap command tree, `--version`, output funnel, CI job that
   runs the corpus cases the port covers so far.
3. Schema: serde types, YAML/JSON5 parsing, validation with path-precise issues, JSON
   Schema emission. `weft validate`.
4. Build pipeline: loader, globs, static validation, namespaces and aliases, hashing,
   placement, `--bare`, `--check`, harness version checks; the adapter trait and the
   Claude adapter. `weft build` for claude.
5. Remaining build adapters: codex, cursor, copilot, opencode, the generic skills
   adapter.
6. Install, update, uninstall, the lockfile, dependencies, remote sources (git, npm),
   secrets, managed mode.
7. Apply: in-place config editing (JSON, TOML, YAML), the ledger, user/project/local
   scopes, symlinks, nested instructions, settings, every config adapter. `weft apply`,
   `weft unapply`.
8. `weft import` for every harness; `weft sign`, `weft verify`; `weft marketplace`.
9. Eval (drivers, runner, judge, baselines, `--compare`), index, publish, badges, scan.
10. Cutover: `dist` releases, CI and the publish action on the binary, `docs/cli.md`
    from clap, delete `packages/`, schemas-only npm package, weft 2.0.0.

## Known TypeScript bugs the corpus records

Ported as-is so the corpus stays a faithful oracle, and fixed after the cutover:

- `weft import` of a marketplace writes a `marketplace.yaml` whose entries point at
  `./plugins/<name>` under the output directory, but never imports those plugins, so
  the result doesn't build (`golden/expected/import/round-trip-claude.txt`).
- `depends` is resolved one level deep: a dependency's own `depends` are ignored, so a
  cycle through two plugins isn't reported (`golden/expected/build/dependency-cycle.txt`).
- The `output` assertion's `jsonSchema` only checks that the final text parses as JSON;
  the schema itself is ignored (`golden/expected/eval/drivers.txt`).
- Any error while running a harness's cases (not just installing) is reported as
  `UNTESTED (install failed: ...)`, e.g. a transcript line that is JSON `null`.
- `weft eval --compare <ref>` leaves its temp worktree directory behind when
  `git worktree add` fails (`golden/expected/eval/compare-git.txt`).
- `weft publish` on an invalid plugin skips the scan but prints `scan: 0 finding(s)`
  (`golden/expected/eval/publish-invalid.txt`).
