import type {
  Component,
  ComponentKind,
  HookGroup,
  Plugin,
  Target,
} from "@michaelfromyeg/weft-schema";
import { HooksFile, instructionsDirOf, kindOf, refOf, Settings } from "@michaelfromyeg/weft-schema";
import { parse as parseYaml } from "yaml";
import type { HarnessCompat } from "./adapter";

/**
 * `weft apply` writes a plugin straight into each harness's own config files
 * (no plugin, no marketplace): the user-level ones under $HOME, or a
 * project's own (`.claude/`, `.mcp.json`, `AGENTS.md`, ...). A placement is
 * one thing weft owns there. Paths are absolute, or relative to the base weft
 * applies into: the home directory for the user scope, the project root for
 * the project scope.
 *
 * Ownership is what makes apply safe to re-run and able to remove: weft records
 * each placement it made, and later edits or deletes only those, never the
 * rest of a file the harness or the user also writes.
 */
export type Placement = OwnedFile | OwnedLink | OwnedEntry | OwnedElement;

/**
 * Where apply writes: the user's own config (under $HOME), a project's
 * committed config, or one developer's config for a project (`local`):
 * uncommitted files such as `.claude/settings.local.json`, so each developer
 * picks their own MCP servers, hooks and settings.
 */
export type ApplyScope = "user" | "project" | "local";

/** Shared by every placement kind. */
interface PlacementBase {
  /**
   * Place only if git ignores the file. For a local-scope placement in a
   * project file the harness has no per-developer variant of (Codex's
   * .codex/config.toml): written when the project keeps it out of git, and
   * otherwise skipped and reported rather than leaking into a commit.
   */
  gitIgnoredOnly?: boolean;
  /**
   * The oldest harness version that reads this placement (e.g. pi's mcp.json
   * arrived in 0.99.0). When the installed harness is older, apply skips it
   * and says why; a harness that isn't installed still gets it.
   */
  minVersion?: string;
}

/** A whole file weft owns (a skill's files, an agent, the instructions file). */
export interface OwnedFile extends PlacementBase {
  kind: "file";
  path: string;
  contents: string | Buffer;
  executable?: boolean;
}

/**
 * A symlink weft owns, pointing at a file or directory of the plugin, so the
 * harness reads the source itself instead of a copy of it.
 */
export interface OwnedLink extends PlacementBase {
  kind: "link";
  path: string;
  /** The linked file or directory, relative to the plugin root. */
  source: string;
}

/** One key weft owns inside a shared config file, e.g. `mcpServers.<name>` in ~/.claude.json. */
export interface OwnedEntry extends PlacementBase {
  kind: "entry";
  path: string;
  format: ConfigFormat;
  /** Key path from the document root to the owned value. */
  key: string[];
  value: unknown;
  /**
   * A structural value the file needs whoever writes it (Cursor's hooks.json
   * `version`): set only when absent, never owned, never removed.
   */
  shared?: boolean;
}

/** One element weft owns in an array inside a shared config file, e.g. a hook group. */
export interface OwnedElement extends PlacementBase {
  kind: "element";
  path: string;
  format: ConfigFormat;
  /** Key path from the document root to the array. */
  key: string[];
  value: unknown;
}

export type ConfigFormat = "json" | "toml" | "yaml";

/**
 * Part of a component a harness can't express faithfully (a permission mode
 * it lacks, a key it ignores at this scope). Apply reports it with the reason
 * instead of writing something looser or a file the harness won't read.
 */
export interface Skip {
  kind: "skip";
  reason: string;
}

/** What an adapter returns for one component: placements, and skips with reasons. */
export type PlaceResult = Placement | Skip;

export const skip = (reason: string): Skip => ({ kind: "skip", reason });

/** A file of the plugin, as `ConfigCtx.files` lists it. */
export interface SourceFile {
  /** Path relative to the component's ref (a skill dir's `SKILL.md`, `scripts/x.py`, ...). */
  rel: string;
  contents: Buffer;
  executable: boolean;
}

/**
 * The machine being applied to, for harnesses whose config lives in an
 * OS-specific place. On WSL, `windowsHome` is the Windows user profile as a
 * Linux path (e.g. /mnt/c/Users/me), for Windows apps such as Claude Desktop.
 */
export interface Platform {
  os: "darwin" | "linux" | "win32" | "other";
  windowsHome?: string;
}

export interface ConfigCtx {
  plugin: Plugin;
  scope: ApplyScope;
  /** The absolute directory relative placement paths resolve against: $HOME, or the project root. */
  base: string;
  /** The user's home directory, for project placements that live in user files (Claude's local MCP servers). */
  home: string;
  /**
   * Every target this apply writes for. A harness that also reads another's
   * config (Cursor runs Claude Code's hooks) uses it to avoid placing the same
   * thing twice.
   */
  targets: readonly Target[];
  platform: Platform;
  /**
   * Place verbatim sources (skill directories, Markdown agents and commands)
   * as symlinks instead of copies. Set for a project whose plugin lives in the
   * repo it configures, so the committed config doesn't duplicate its files.
   * `placeTree` and `placeFile` honor it.
   */
  link: boolean;
  /** Read one plugin file, relative to the plugin root. */
  read(relPath: string): Buffer;
  /** Every file under a plugin directory (or the single file `ref` names). */
  files(ref: string): SourceFile[];
}

/**
 * One harness's user-config layout. `place` returns where a component lands, or
 * `[]` when the harness has no place for that kind (core reports the skip).
 */
export interface ConfigAdapter {
  readonly target: Target;
  /** Human-facing harness name, for messages. */
  readonly name: string;
  /**
   * How to read the installed version, and the range this adapter's formats
   * were verified against. Apply warns outside the range (an error with
   * `--strict`). Omit for harnesses with no version-printing CLI.
   */
  readonly harness?: Pick<HarnessCompat, "name" | "versionCommand" | "range">;
  place(component: Component, ctx: ConfigCtx): PlaceResult[];
}

/**
 * Place a component's directory at `destDir`: a link to it when `ctx.link`,
 * otherwise a copy of every file, keeping its layout and executable bits.
 */
export function placeTree(ctx: ConfigCtx, ref: string, destDir: string): Placement[] {
  if (ctx.link) return [{ kind: "link", path: destDir, source: ref }];
  return ctx.files(ref).map((f) => ({
    kind: "file",
    path: `${destDir}/${f.rel}`,
    contents: f.contents,
    ...(f.executable ? { executable: true } : {}),
  }));
}

/** Place one plugin file verbatim at `dest`: a link to it when `ctx.link`, otherwise a copy. */
export function placeFile(ctx: ConfigCtx, ref: string, dest: string): Placement {
  if (ctx.link) return { kind: "link", path: dest, source: ref };
  const [file] = ctx.files(ref);
  return {
    kind: "file",
    path: dest,
    contents: file?.contents ?? ctx.read(ref),
    ...(file?.executable ? { executable: true } : {}),
  };
}

/**
 * Place instructions for a harness that reads AGENTS.md: `userPath` at the
 * user scope, the project's AGENTS.md, or for nested instructions the
 * AGENTS.md of the directory they apply to (no place at the user scope).
 */
export function placeAgentsMd(component: Component, ctx: ConfigCtx, userPath: string): Placement[] {
  const contents = ctx.read(refOf(component));
  const dir = instructionsDirOf(component);
  if (dir)
    return ctx.scope === "user" ? [] : [{ kind: "file", path: `${dir}/AGENTS.md`, contents }];
  return [{ kind: "file", path: ctx.scope === "user" ? userPath : "AGENTS.md", contents }];
}

/**
 * Local-scope placements for a harness with no per-developer variant of its
 * project files: `kinds` of component go where the project scope puts them,
 * written only where git ignores the file; anything else has no local place.
 */
export function placeInIgnoredProjectFiles(
  adapter: Pick<ConfigAdapter, "place">,
  component: Component,
  ctx: ConfigCtx,
  kinds: readonly ComponentKind[],
): PlaceResult[] {
  if (!kinds.includes(kindOf(component))) return [];
  return adapter
    .place(component, { ...ctx, scope: "project" })
    .map((p) => (p.kind === "skip" ? p : { ...p, gitIgnoredOnly: true }));
}

/** Read and validate a settings component's file (YAML or JSON). */
export function readSettings(ctx: ConfigCtx, ref: string): Settings {
  return Settings.parse(parseYaml(ctx.read(ref).toString("utf8")) ?? {});
}

/**
 * One owned entry per key of an object, at `prefix` in a config file: how
 * passthrough settings and env maps are written, so each key is owned (and
 * removed) on its own and the user's other keys there are left alone.
 */
export function entriesFor(
  path: string,
  format: ConfigFormat,
  prefix: string[],
  values: Record<string, unknown> | undefined,
): Placement[] {
  return Object.entries(values ?? {}).map(([k, value]) => ({
    kind: "entry",
    path,
    format,
    key: [...prefix, k],
    value,
  }));
}

/**
 * A harness-neutral view of how to launch an MCP server, derived from its
 * `server.json` (the registry's ServerJSON: packages[] / remotes[], or weft's
 * bare `command` extension). Each harness renders this into its own shape.
 */
export type McpLaunch =
  | { transport: "stdio"; command: string; args: string[]; env: Record<string, string> }
  | { transport: "http" | "sse"; url: string; headers: Record<string, string> };

export interface McpServer {
  /** The short key harnesses register it under: the part of `name` after the last `/`. */
  name: string;
  launch: McpLaunch;
}

interface ServerJson {
  name?: string;
  packages?: Array<{
    registryType?: string;
    identifier?: string;
    version?: string;
    environmentVariables?: Array<{ name: string; value?: string; default?: string }>;
  }>;
  remotes?: Array<{
    type?: string;
    url?: string;
    headers?: Array<{ name: string; value: string }>;
  }>;
  command?: string;
  args?: string[];
  env?: Record<string, string>;
}

const RUNNERS: Record<string, { command: string; args: (ident: string) => string[] }> = {
  npm: { command: "npx", args: (ident) => ["-y", ident] },
  pypi: { command: "uvx", args: (ident) => [ident] },
  oci: { command: "docker", args: (ident) => ["run", "-i", "--rm", ident] },
};

/** Read a component's `server.json` and resolve how to launch it; null if it declares no way. */
export function readMcpServer(ctx: ConfigCtx, ref: string): McpServer | null {
  const server = JSON.parse(ctx.read(`${ref}/server.json`).toString("utf8")) as ServerJson;
  const raw = server.name ?? ref;
  const name = raw.slice(raw.lastIndexOf("/") + 1);
  const launch = mcpLaunch(server);
  return launch ? { name, launch } : null;
}

function mcpLaunch(server: ServerJson): McpLaunch | null {
  if (server.command) {
    return {
      transport: "stdio",
      command: server.command,
      args: server.args ?? [],
      env: server.env ?? {},
    };
  }
  const remote = server.remotes?.[0];
  if (remote?.url) {
    const headers = Object.fromEntries((remote.headers ?? []).map((h) => [h.name, h.value]));
    // The MCP standard's "streamable-http" is what every harness calls "http".
    return { transport: remote.type === "sse" ? "sse" : "http", url: remote.url, headers };
  }
  const pkg = server.packages?.[0];
  if (pkg?.identifier) {
    const runner = RUNNERS[pkg.registryType ?? "npm"] ?? RUNNERS.npm;
    const ident =
      pkg.version && pkg.registryType !== "oci"
        ? `${pkg.identifier}@${pkg.version}`
        : pkg.identifier;
    const env: Record<string, string> = {};
    for (const v of pkg.environmentVariables ?? []) {
      const value = v.value ?? v.default;
      if (value !== undefined) env[v.name] = value;
    }
    return { transport: "stdio", command: runner.command, args: runner.args(ident), env };
  }
  return null;
}

/** Parse a canonical hooks.json component into `[event, group]` pairs, in file order. */
export function readHookGroups(ctx: ConfigCtx, ref: string): [string, HookGroup][] {
  const file = HooksFile.parse(JSON.parse(ctx.read(ref).toString("utf8")));
  return Object.entries(file.hooks).flatMap(([event, groups]) =>
    groups.map((g): [string, HookGroup] => [event, g]),
  );
}
