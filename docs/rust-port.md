# Porting weft to Rust

Weft 1.x was TypeScript, shipped as npm packages and a 90MB Bun-compiled binary. Weft 2.0
is the same CLI in Rust: one small static binary that starts instantly. Every command
behaves the same, byte for byte, so upgrading changes nothing on disk. This is how the
port was done and what to know about it.

## The compatibility contract

Upgrading from 1.x churns nothing: `weft apply --check` reports no changes against an
existing `.weft/applied.json`, `weft update` re-places nothing, and `weft verify` accepts
existing keys and signatures. So every file weft writes, and every hash it records, is
byte-identical to 1.x, and CLI messages are the same too. The exceptions are `--help`
and argument-parsing errors, which now come from clap, and a few third-party parser
error messages (serde_json's wording instead of JavaScriptCore's for a malformed
`server.json`, for example).

The modules that make this possible, and that new code should use for anything weft
writes:

- `json`: `JSON.stringify`'s exact output (indentation, JavaScript number formatting),
  and `json::parse`, which gives objects JavaScript's key order (integer-like keys first).
- `yaml`: YAML 1.2 core parsing (Norway-safe, duplicate keys rejected with the `yaml`
  package's message), and a line-for-line port of the `yaml` package's stringify.
- `schema::zod`: a validator with zod 4's semantics: the same issue paths, order and
  union resolution, defaults applied and unknown keys handled in schema key order.
  Messages are the schema's own, else "Invalid input", which is what the shipped 1.x
  binary printed (Bun's bundle dropped zod's locale). `schema::jsonschema` emits the
  published JSON Schemas from the same definitions, byte-identical to zod's.
- `path`: Node's `path.join`, `resolve` and `relative`.
- `js`: JavaScript truthiness, `String()`, `trim`, deep equality.
- TOML is edited line by line with a port of smol-toml's stringify, so a user's comments
  and layout survive exactly as before.
- YAML config files (oh-my-pi's `config.yml`) are edited through a port of the `yaml`
  package's document model (`yaml::doc`, over a port of its lexer and CST parser), which
  keeps comments, blank lines and scalar styles where the package does. Tags,
  directives, several documents and keys that are collections or aliases are refused,
  so apply reports an error instead of rewriting such a file.

Differential tests in `crates/weft/tests` hold data recorded from the TypeScript
libraries: 1500 values through `YAML.stringify`, 1555 documents through `YAML.parse`,
2800 valid and mutated manifests through the zod schemas, 1700 YAML documents edited
with `setIn`/`deleteIn`, and the six published JSON Schemas. One known difference: the `yaml` package rejects tab-indented lines, and the
Rust parser accepts them.

## Decisions

- One crate, `crates/weft`, with modules in place of the old packages. The
  `adapter-kit` npm contract is gone: nobody outside this repo built on it, so adapters
  are a Rust trait. If a third-party adapter is ever wanted, a subprocess speaking JSON
  over stdio is the boundary to add.
- npm keeps one package, `@michaelfromyeg/weft-schema`, holding only the JSON Schemas
  (`cargo xtask schemas`), so `$schema` URLs keep working. Old 1.x URLs (`@1`) keep
  resolving to the 1.x publishes. The other npm packages are deprecated.
- Releases keep the 1.x pipeline (`.github/workflows/release.yml` and
  `packaging/homebrew/`) with Rust builds per platform in place of `bun build
  --compile`: static musl binaries on Linux, so the Homebrew formula and tap are
  unchanged and `brew upgrade` moves people over. That pipeline was already verified end
  to end, so it was kept rather than switching to cargo-dist.
- No async runtime: `ureq` with rustls for the MCP Registry, blocking subprocesses for
  harness CLIs.

## The golden corpus

`golden/` holds end-to-end cases that run the CLI in a sandbox (its own `HOME`, a
working directory, a PATH with only git and fake harness CLIs) and record the exit code,
stdout, stderr and every file added, changed or removed. It was recorded from the
TypeScript CLI, the Rust port was built until it matched every case, and it was then
re-recorded from Rust for 2.0.0 (the only differences: the version and one parse-error
message). It is now the CLI's end-to-end spec.

```sh
cargo build -p weft && cargo xtask golden    # check every case
cargo xtask golden --update apply/           # re-record cases whose id contains "apply/"
```

Cases live in `golden/cases/<group>.yaml`; fixtures in `fixtures/` and
`golden/fixtures/`. `golden/bin/fake-harness` stands in for `claude`, `codex` and the
rest: it prints a version, logs any other call, and prints the canned transcript named by
`$FAKE_<NAME>_OUTPUT`, which is how the `eval/` cases script headless runs. Cases run at
`/private/tmp/weft-golden/<group>/<case>`, a fixed path because weft hashes files that
contain absolute paths. On Linux, create it once:
`sudo mkdir -p /private/tmp && sudo chmod 1777 /private/tmp`.

Not covered by the corpus: `--help` output, `weft docs` (CI checks docs/cli.md is
current), and `weft index --federate` (network; unit-tested on a canned response).

## Known bugs carried over from 1.x

Ported as-is so the corpus stayed a faithful oracle; each is worth fixing now:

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
  (`golden/expected/eval/publish-invalid.txt`), and passes the gate when every harness
  is untested.
- opencode drops a bare-command MCP server whose `args` isn't an array, and spreads a
  string `args` into characters.
- Codex emits two artifacts at the same path when a skill already contains
  `agents/openai.yaml`, and writes an empty-string category as `""` rather than its
  default.
- An empty `env: {}` in settings is reported as unsupported for Cursor, Antigravity, pi
  and omp (an empty object is truthy in JavaScript).
