# Weft CLI reference

_Generated from the CLI definition by `weft docs` -- do not edit by hand._

## `weft`

```
Author once, compile to every coding-agent harness.

Usage: weft <COMMAND>

Commands:
  init         Scaffold a new plugin (weft.yaml + a sample skill)
  validate     Statically validate a plugin (the valid badge)
  build        Compile a plugin (or a marketplace of plugins) to harness manifests
  install      Install a plugin (or a whole marketplace) into each harness: through its own plugin CLI where it has one, otherwise by placing the files it loads
  uninstall    Uninstall what install put into each harness (read from the scope's weft.lock)
  apply        Write a plugin into every harness's own config (skills, agents, instructions, MCP servers, hooks), for the user or a project, removing what an earlier apply placed that it no longer declares
  unapply      Remove everything `weft apply` placed for a plugin (by id, e.g. com.me/dots)
  update       Re-resolve refs, recompile, and re-place only artifacts whose hash changed
  import       Reverse-compile an existing native plugin/marketplace into a Weft plugin
  marketplace  Drive each harness's native marketplace CLI (register/install everywhere)
  eval         Run a component's evals against the real harnesses (reports UNTESTED honestly)
  publish      Run the deterministic publish gate (static valid + trace/output evals)
  sign         Sign weft.lock's artifact set (ed25519) -> weft.sig + weft.pub (the signed badge)
  verify       Verify weft.sig against weft.lock and the on-disk artifacts
  index        Build a metadata index from plugin dirs (optionally federating the MCP Registry)
  docs         Print the full CLI reference (a CLI map), generated from the command tree
  help         Print this message or the help of the given subcommand(s)

Options:
  -h, --help  Print help
```

## `weft apply`

Write a plugin into every harness's own config (skills, agents, instructions, MCP servers, hooks), for the user or a project, removing what an earlier apply placed that it no longer declares

```
Write a plugin into every harness's own config (skills, agents, instructions, MCP servers, hooks), for the user or a project, removing what an earlier apply placed that it no longer declares

Usage: weft apply [OPTIONS] [DIR]

Arguments:
  [DIR]  Plugin directory [default: .]

Options:
      --scope <SCOPE>      user (under $HOME) | project (a repo's committed .claude/, .mcp.json, AGENTS.md, ...) | local (your own, uncommitted config for a repo: .claude/settings.local.json, Claude's local MCP servers, git-ignored files) [default: user]
      --into <INTO>        Directory to apply into (default: $HOME for user, the current directory for project and local)
      --only <ONLY>        Comma-separated components to apply (e.g. linear,postgres). Remembered, so a later apply keeps the selection
      --target <TARGET>    Comma-separated harnesses (default: all)
      --dry-run            Show what would change; write nothing
      --check              Write nothing; exit 1 if applying would change anything (CI: generated config is stale or hand-edited)
      --harness <HARNESS>  Declare installed harness version(s), e.g. `codex@0.130` (comma-separated), instead of detecting them
      --strict             Fail, writing nothing, if a harness is outside weft's verified range or too old for a component
  -h, --help               Print help
```

## `weft build`

Compile a plugin (or a marketplace of plugins) to harness manifests

```
Compile a plugin (or a marketplace of plugins) to harness manifests

Usage: weft build [OPTIONS] [DIR]

Arguments:
  [DIR]  Local dir, or a remote ref (github:/npm:/owner/repo, optional //subdir) [default: .]

Options:
      --out <OUT>          Output directory [default: .weft-out]
      --target <TARGET>    Comma-separated targets (default: all registered)
      --bare               Write straight to --out without the <target>/ subdir, so a repo root becomes a native marketplace. Accepts multiple --target (unioned into one tree); errors if two targets write different content to the same path
      --check              Verify --out is already up to date with a fresh compile instead of writing (exit 1 on drift); the CI guard for a committed `--out . --bare` marketplace. Does not detect orphaned files
      --harness <HARNESS>  Declare installed harness version(s) to check the emitted format against, e.g. `codex@0.130` (comma-separated). Skips auto-detection for those targets
      --harness-check      Detect the installed harness version per target and warn when the emitted format is outside the adapter's verified range (axis 4). Use --no-harness-check for hermetic builds
  -h, --help               Print help
```

## `weft docs`

Print the full CLI reference (a CLI map), generated from the command tree

```
Print the full CLI reference (a CLI map), generated from the command tree

Usage: weft docs [OPTIONS]

Options:
      --out <OUT>  Write the Markdown reference to this file instead of stdout
  -h, --help       Print help
```

## `weft eval`

Run a component's evals against the real harnesses (reports UNTESTED honestly)

```
Run a component's evals against the real harnesses (reports UNTESTED honestly)

Usage: weft eval [OPTIONS] [DIR]

Arguments:
  [DIR]  Plugin directory [default: .]

Options:
      --component <COMPONENT>  Only eval this component leaf name
      --harness <HARNESS>      Restrict to these harnesses (comma-separated)
      --compare <COMPARE>      Vibes A/B: run each case against this git ref (or dir) and the working tree, side by side
  -h, --help                   Print help
```

## `weft help`

Print this message or the help of the given subcommand(s)

```
Print this message or the help of the given subcommand(s)

Usage: weft help [COMMAND]...

Arguments:
  [COMMAND]...  Print help for the subcommand(s)
```

## `weft import`

Reverse-compile an existing native plugin/marketplace into a Weft plugin

```
Reverse-compile an existing native plugin/marketplace into a Weft plugin

Usage: weft import [OPTIONS] [DIR]

Arguments:
  [DIR]  Dir with an existing native plugin or marketplace [default: .]

Options:
      --from <FROM>            Source harness format [default: claude]
      --out <OUT>              Output directory [default: imported]
      --namespace <NAMESPACE>  Reverse-DNS namespace to assign (default com.imported)
  -h, --help                   Print help
```

## `weft index`

Build a metadata index from plugin dirs (optionally federating the MCP Registry)

```
Build a metadata index from plugin dirs (optionally federating the MCP Registry)

Usage: weft index [OPTIONS] [DIRS]...

Arguments:
  [DIRS]...  Plugin directories [default: .]

Options:
      --out <OUT>  Output index file [default: index.json]
      --federate   Ingest the MCP Registry (GET /v0.1/servers)
  -h, --help       Print help
```

## `weft init`

Scaffold a new plugin (weft.yaml + a sample skill)

```
Scaffold a new plugin (weft.yaml + a sample skill)

Usage: weft init [OPTIONS] [DIR]

Arguments:
  [DIR]  Target directory [default: .]

Options:
      --name <NAME>            Plugin name (kebab-case)
      --namespace <NAMESPACE>  Reverse-DNS namespace, e.g. com.acme
  -h, --help                   Print help
```

## `weft install`

Install a plugin (or a whole marketplace) into each harness: through its own plugin CLI where it has one, otherwise by placing the files it loads

```
Install a plugin (or a whole marketplace) into each harness: through its own plugin CLI where it has one, otherwise by placing the files it loads

Usage: weft install [OPTIONS] [DIR]

Arguments:
  [DIR]  Local dir, or a remote ref (github:/npm:/owner/repo, optional //subdir) [default: .]

Options:
      --scope <SCOPE>      user | project [default: project]
      --target <TARGET>    Comma-separated targets (default: all registered)
      --only <ONLY>        Comma-separated component names to install piecemeal (e.g. one skill)
      --all                Install to requested targets even if the harness is not detected
      --managed <MANAGED>  Managed mode: only allow these namespaces (comma-separated allowlist)
      --cwd <CWD>          Project root for project-scope placement (default: cwd)
  -h, --help               Print help
```

## `weft marketplace`

Drive each harness's native marketplace CLI (register/install everywhere)

```
Drive each harness's native marketplace CLI (register/install everywhere)

Usage: weft marketplace <COMMAND>

Commands:
  add      Register a marketplace with every installed harness
  remove   Remove a registered marketplace from every harness
  install  Install a plugin from a registered marketplace on every harness
  help     Print this message or the help of the given subcommand(s)

Options:
  -h, --help  Print help
```

## `weft marketplace add`

Register a marketplace with every installed harness

```
Register a marketplace with every installed harness

Usage: weft marketplace add [OPTIONS] <SOURCE>

Arguments:
  <SOURCE>  owner/repo, a URL, or a local path to the marketplace

Options:
      --target <TARGET>  Comma-separated targets (default: all registered)
  -h, --help             Print help
```

## `weft marketplace help`

Print this message or the help of the given subcommand(s)

```
Print this message or the help of the given subcommand(s)

Usage: weft marketplace help [COMMAND]

Commands:
  add      Register a marketplace with every installed harness
  remove   Remove a registered marketplace from every harness
  install  Install a plugin from a registered marketplace on every harness
  help     Print this message or the help of the given subcommand(s)
```

## `weft marketplace install`

Install a plugin from a registered marketplace on every harness

```
Install a plugin from a registered marketplace on every harness

Usage: weft marketplace install [OPTIONS] <PLUGIN>

Arguments:
  <PLUGIN>  Plugin name, or plugin@marketplace

Options:
  -m, --marketplace <MARKETPLACE>  Marketplace name (if not in plugin@mkt)
      --target <TARGET>            Comma-separated targets (default: all registered)
  -h, --help                       Print help
```

## `weft marketplace remove`

Remove a registered marketplace from every harness

```
Remove a registered marketplace from every harness

Usage: weft marketplace remove [OPTIONS] <NAME>

Arguments:
  <NAME>  The marketplace name to remove

Options:
      --target <TARGET>  Comma-separated targets (default: all registered)
  -h, --help             Print help
```

## `weft publish`

Run the deterministic publish gate (static valid + trace/output evals)

```
Run the deterministic publish gate (static valid + trace/output evals)

Usage: weft publish [OPTIONS] [DIR]

Arguments:
  [DIR]  Plugin directory [default: .]

Options:
      --snapshot  Snapshot eval scores into evals/.baselines/ for the next release
  -h, --help      Print help
```

## `weft sign`

Sign weft.lock's artifact set (ed25519) -> weft.sig + weft.pub (the signed badge)

```
Sign weft.lock's artifact set (ed25519) -> weft.sig + weft.pub (the signed badge)

Usage: weft sign [DIR]

Arguments:
  [DIR]  Plugin dir with weft.lock [default: .]

Options:
  -h, --help  Print help
```

## `weft unapply`

Remove everything `weft apply` placed for a plugin (by id, e.g. com.me/dots)

```
Remove everything `weft apply` placed for a plugin (by id, e.g. com.me/dots)

Usage: weft unapply [OPTIONS] [ID]

Arguments:
  [ID]  Plugin id; omit to list applied ids

Options:
      --dry-run        Show what would change; write nothing
      --scope <SCOPE>  user | project | local [default: user]
      --into <INTO>    Directory applied into (default: $HOME for user, the current directory for project and local)
  -h, --help           Print help
```

## `weft uninstall`

Uninstall what install put into each harness (read from the scope's weft.lock)

```
Uninstall what install put into each harness (read from the scope's weft.lock)

Usage: weft uninstall [OPTIONS] [DIR]

Arguments:
  [DIR]  Install target holding weft.lock (default: derived from --scope) [default: .]

Options:
      --scope <SCOPE>    user | project [default: project]
      --plugin <PLUGIN>  Remove only this plugin (id or bare name); default removes all
  -h, --help             Print help
```

## `weft update`

Re-resolve refs, recompile, and re-place only artifacts whose hash changed

```
Re-resolve refs, recompile, and re-place only artifacts whose hash changed

Usage: weft update [OPTIONS] [DIR]

Arguments:
  [DIR]  Plugin directory [default: .]

Options:
      --scope <SCOPE>    user | project [default: project]
      --target <TARGET>  Comma-separated targets (default: all registered)
      --cwd <CWD>        Project root for project-scope placement (default: cwd)
  -h, --help             Print help
```

## `weft validate`

Statically validate a plugin (the valid badge)

```
Statically validate a plugin (the valid badge)

Usage: weft validate [DIR]

Arguments:
  [DIR]  Plugin directory [default: .]

Options:
  -h, --help  Print help
```

## `weft verify`

Verify weft.sig against weft.lock and the on-disk artifacts

```
Verify weft.sig against weft.lock and the on-disk artifacts

Usage: weft verify [DIR]

Arguments:
  [DIR]  Plugin dir with weft.lock [default: .]

Options:
  -h, --help  Print help
```

