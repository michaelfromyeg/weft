import { execFileSync } from "node:child_process";
import {
  chmodSync,
  cpSync,
  existsSync,
  lstatSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  readlinkSync,
  realpathSync,
  rmdirSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { homedir } from "node:os";
import { basename, dirname, isAbsolute, join, relative, sep } from "node:path";
import { isDeepStrictEqual } from "node:util";
import type {
  ApplyScope,
  ConfigAdapter,
  ConfigCtx,
  ConfigFormat,
  Placement,
  Platform,
  SourceFile,
} from "@michaelfromyeg/weft-adapter-kit";
import {
  ALL_TARGETS,
  type Component,
  type ComponentKind,
  refOf,
  type Target,
  targetsOf,
} from "@michaelfromyeg/weft-schema";
import semver from "semver";
import { staticPass } from "./compile";
import { addElement, type ConfigDoc, hasElement, openConfigDoc, removeElement } from "./config-doc";
import { CompileError, type Diagnostic } from "./diagnostics";
import { checkHarness, type HarnessCheck } from "./harness";
import { sha256 } from "./hash";
import { type FetchedPlugin, loadPluginDir } from "./loader";

/** What apply did (or, in a dry run, would do) to one file. */
export interface ApplyAction {
  op: "write" | "link" | "delete" | "set" | "unset" | "add" | "remove" | "keep";
  path: string;
  /** Key path inside a config file, for set/unset/add/remove. */
  key?: string[];
  /** Why, when it isn't obvious: an adopted file, a value left because the user changed it. */
  note?: string;
}

/** A component a target has no place for (e.g. a hook on a harness without hooks). */
export interface ApplySkip {
  component: string;
  kind: ComponentKind;
  target: Target;
  /** Why, when the harness has a place but apply held back (a local file git doesn't ignore). */
  reason?: string;
}

/** A placement held back because the installed harness is older than it needs. */
export interface VersionSkip {
  component: string;
  target: Target;
  path: string;
  /** The oldest version that reads it. */
  needs: string;
  /** The installed version. */
  have: string;
}

export interface ApplyResult {
  /** The source id the ledger tracks this plugin under: `{namespace}/{name}`. */
  id: string;
  actions: ApplyAction[];
  skipped: ApplySkip[];
  /** One per harness that declares a verified range: the version found and whether it fits. */
  harnesses: HarnessCheck[];
  versionSkips: VersionSkip[];
}

export interface ApplyOptions {
  pluginDir: string;
  adapters: readonly ConfigAdapter[];
  /** Restrict to these targets; default = every adapter given. */
  targets?: Target[];
  /** User config (default), a project's committed config, or one developer's config for a project. */
  scope?: ApplyScope;
  /** The directory to apply into: default $HOME for the user scope, the cwd for a project. */
  base?: string;
  /** The user's home directory; default os.homedir(). */
  home?: string;
  /**
   * Apply only these components (leaf names). Remembered in the ledger, so a
   * later apply without it keeps the same selection; default = all.
   */
  only?: string[];
  /** Compute and return the actions without touching disk. */
  dryRun?: boolean;
  /** The machine being applied to; default = this process's OS, with no Windows home. */
  platform?: Platform;
  /** Installed harness versions by target (e.g. {codex: "0.130.0"}); these skip detection. */
  harnessVersions?: Partial<Record<Target, string>>;
  /** Detect installed versions by running each harness's version command. Off by default
   * so the library stays hermetic; the CLI turns it on. */
  detectVersions?: boolean;
  /** Fail, writing nothing, when a harness is outside its verified range or too old for a placement. */
  strict?: boolean;
}

export interface UnapplyOptions {
  /** The source id (`{namespace}/{name}`) to remove everything for. */
  id: string;
  scope?: ApplyScope;
  base?: string;
  dryRun?: boolean;
}

/**
 * One placement as the ledger remembers it: enough to find and safely undo it,
 * and the targets it was placed for, so an apply limited with `--target`
 * leaves the other harnesses' placements alone. (Older ledgers lack them.)
 */
type LedgerRecord = { targets?: Target[] } & (
  | { kind: "file"; path: string; hash: string }
  /** `target` is the link's text: the source, relative to the link's directory. */
  | { kind: "link"; path: string; target: string }
  | {
      kind: "entry" | "element";
      path: string;
      format: ConfigFormat;
      key: string[];
      value: unknown;
    }
);

/**
 * Paths under the base are stored relative to it, so a project's ledger can be
 * committed and read on any checkout.
 */
interface Ledger {
  version: 1;
  sources: Record<string, { placements: LedgerRecord[]; only?: string[] }>;
}

/** The ledger, relative to the base. In a project, commit it with the files it lists. */
export const LEDGER_FILE = join(".weft", "applied.json");

/** The local scope's ledger: one developer's placements, kept out of git. */
const LOCAL_LEDGER_FILE = join(".weft", "applied.local.json");

const ledgerFile = (scope: ApplyScope): string =>
  scope === "local" ? LOCAL_LEDGER_FILE : LEDGER_FILE;

/** Where one apply records what it placed. */
interface LedgerLocation {
  base: string;
  scope: ApplyScope;
}

/** The directory a scope applies into when the caller doesn't name one. */
export function defaultBase(scope: ApplyScope = "user"): string {
  return scope === "user" ? homedir() : process.cwd();
}

/**
 * Write a plugin into each harness's own config files (user-level, or a
 * project's), and remove what an earlier apply of the same plugin placed that
 * it no longer declares. Only what weft placed is ever changed or removed: a
 * file or value the user edited since is left in place and reported.
 */
export function apply(opts: ApplyOptions): ApplyResult {
  const scope = opts.scope ?? "user";
  const base = opts.base ?? defaultBase(scope);
  const where = { base, scope };
  const fb = loadPlugin(opts.pluginDir);
  const pass = staticPass(fb);
  if (pass.diagnostics.hasErrors)
    throw new CompileError("validation failed", pass.diagnostics.errors);

  const link = scope === "project" && isWithin(realLocation(fb.root), realLocation(base));
  const wanted = opts.targets ? new Set(opts.targets) : null;
  const targets = opts.adapters.map((a) => a.target).filter((t) => !wanted || wanted.has(t));
  const home = opts.home ?? homedir();
  const run = { scope, base, home, link, targets };
  const ctx = configCtx(fb, run, opts.platform ?? { os: currentOs() });
  const only = opts.only ?? readLedger(where).sources[pass.id]?.only;
  const selected = selectComponents(pass.resolved, only, opts.only !== undefined);
  const sources = sourceFiles(fb, pass.resolved);
  const placements: Placement[] = [];
  const placedFor = new Map<string, Set<Target>>();
  const skipped: ApplySkip[] = [];
  const harnesses: HarnessCheck[] = [];
  const versionSkips: VersionSkip[] = [];
  for (const adapter of opts.adapters) {
    if (wanted && !wanted.has(adapter.target)) continue;
    const check = checkHarness(
      adapter,
      opts.harnessVersions?.[adapter.target],
      opts.detectVersions === true,
    );
    if (check) harnesses.push(check);
    const installed = check?.version ?? null;
    for (const rc of selected) {
      if (!targetsOf(rc.component, ALL_TARGETS).includes(adapter.target)) continue;
      const results = adapter.place(rc.component, ctx);
      if (results.length === 0)
        skipped.push({ component: rc.id, kind: rc.kind, target: adapter.target });
      const placed: Placement[] = [];
      for (const r of results) {
        if (r.kind === "skip") {
          skipped.push({
            component: rc.id,
            kind: rc.kind,
            target: adapter.target,
            reason: r.reason,
          });
        } else placed.push(r);
      }
      for (const placement of placed) {
        const path = resolvePath(base, placement.path);
        const p: Placement =
          placement.kind === "link"
            ? { ...placement, path, source: join(fb.root, placement.source) }
            : { ...placement, path };
        // In a project the plugin may live in the repo it configures, so a
        // placement can land on its own source: AGENTS.md onto AGENTS.md, or
        // a skill link onto the skill itself (Codex reads .agents/skills, or
        // .claude/skills is already a symlink into the source). The source is
        // the user's, never weft's to manage or remove.
        // Resolve the directory, not the path itself, which may be a link this
        // source placed on an earlier apply.
        const real = join(realLocation(dirname(path)), basename(path));
        if (p.kind === "link" && real === realLocation(p.source)) continue;
        if (p.kind === "file" && sources.has(real)) {
          if (!readFileSync(path).equals(toBuffer(p.contents))) {
            throw new CompileError("placement overwrites a source file", [
              {
                severity: "error",
                where: path,
                message: `${rc.id} for ${adapter.target} would overwrite this plugin's own source file; move the source elsewhere (instructions belong in AGENTS.md)`,
              },
            ]);
          }
          continue;
        }
        if (p.gitIgnoredOnly && !isGitIgnored(path, base)) {
          skipped.push({
            component: rc.id,
            kind: rc.kind,
            target: adapter.target,
            reason: `${relative(base, path)} isn't git-ignored, so a per-developer change would be committed`,
          });
          continue;
        }
        if (installed && p.minVersion && semver.lt(installed, p.minVersion)) {
          versionSkips.push({
            component: rc.id,
            target: adapter.target,
            path,
            needs: p.minVersion,
            have: installed,
          });
          continue;
        }
        placements.push(p);
        const id = placementId(p);
        placedFor.set(id, (placedFor.get(id) ?? new Set()).add(adapter.target));
      }
    }
  }

  if (opts.strict) failOnVersionProblems(harnesses, versionSkips);
  const actions = reconcile(pass.id, uniquePlacements(placements), where, {
    dryRun: opts.dryRun === true,
    only,
    placedFor,
    targets: wanted,
  });
  return { id: pass.id, actions, skipped, harnesses, versionSkips };
}

function failOnVersionProblems(harnesses: HarnessCheck[], skips: VersionSkip[]): void {
  const problems: Diagnostic[] = [
    ...harnesses
      .filter((h) => h.satisfied === false)
      .map((h) => ({
        severity: "error" as const,
        where: h.target,
        message: `${h.name} ${h.version} is outside the range weft has verified (${h.range})`,
      })),
    ...skips.map((s) => ({
      severity: "error" as const,
      where: s.path,
      message: `${s.component} needs ${s.target} ${s.needs} or newer; ${s.have} is installed`,
    })),
  ];
  if (problems.length > 0) throw new CompileError("harness versions (--strict)", problems);
}

/** Remove everything a source's earlier applies placed. */
export function unapply(opts: UnapplyOptions): ApplyAction[] {
  const scope = opts.scope ?? "user";
  const where = { base: opts.base ?? defaultBase(scope), scope };
  return reconcile(opts.id, [], where, { dryRun: opts.dryRun === true });
}

/** The source ids the ledger in `base` tracks for a scope. */
export function appliedSources(base: string = defaultBase(), scope: ApplyScope = "user"): string[] {
  return Object.keys(readLedger({ base, scope }).sources).sort();
}

/**
 * The components `only` names. A name passed now must exist; a remembered one
 * the plugin has since dropped is ignored.
 */
function selectComponents<T extends { leaf: string }>(
  resolved: T[],
  only: string[] | undefined,
  explicit: boolean,
): T[] {
  if (!only) return resolved;
  const unknown = only.filter((leaf) => !resolved.some((rc) => rc.leaf === leaf));
  if (explicit && unknown.length > 0) {
    throw new CompileError("unknown component", [
      {
        severity: "error",
        where: "only",
        message: `no component named ${unknown.join(", ")}; available: ${resolved.map((r) => r.leaf).join(", ")}`,
      },
    ]);
  }
  return resolved.filter((rc) => only.includes(rc.leaf));
}

/**
 * True when git ignores `path` in the checkout `base` is in. A tracked file
 * isn't ignored, even if a pattern matches it; outside a checkout, nothing is.
 */
function isGitIgnored(path: string, base: string): boolean {
  try {
    execFileSync("git", ["check-ignore", "-q", path], { cwd: base, stdio: "ignore" });
    return true;
  } catch {
    return false;
  }
}

function loadPlugin(dir: string): FetchedPlugin {
  const loaded = loadPluginDir(dir);
  if (!loaded.ok) {
    throw new CompileError(
      `failed to load plugin in ${dir}`,
      loaded.issues.map((i) => ({ severity: "error", where: i.path, message: i.message })),
    );
  }
  return loaded.value;
}

function currentOs(): Platform["os"] {
  const os = process.platform;
  return os === "darwin" || os === "linux" || os === "win32" ? os : "other";
}

/** Real paths of every file the plugin's components are built from. */
function sourceFiles(fb: FetchedPlugin, resolved: { component: Component }[]): Set<string> {
  const paths = new Set<string>();
  for (const { component } of resolved) {
    const ref = refOf(component);
    const abs = join(fb.root, ref);
    if (!existsSync(abs)) continue;
    if (statSync(abs).isDirectory()) {
      for (const rel of fb.list(ref)) paths.add(realLocation(join(fb.root, rel)));
    } else paths.add(realLocation(abs));
  }
  return paths;
}

/**
 * Where a path really is once symlinks are followed: the real path of its
 * nearest existing ancestor joined with the rest, so it also works for a
 * path that doesn't exist yet.
 */
function realLocation(path: string): string {
  const rest: string[] = [];
  let current = path;
  while (!existsSync(current)) {
    const parent = dirname(current);
    if (parent === current) return path;
    rest.unshift(basename(current));
    current = parent;
  }
  return join(realpathSync(current), ...rest);
}

function isWithin(path: string, dir: string): boolean {
  return path === dir || path.startsWith(`${dir}${sep}`);
}

function configCtx(
  fb: FetchedPlugin,
  run: Pick<ConfigCtx, "scope" | "base" | "home" | "link" | "targets">,
  platform: Platform,
): ConfigCtx {
  return {
    plugin: fb.plugin,
    ...run,
    platform,
    read: fb.read,
    files(ref: string): SourceFile[] {
      const abs = join(fb.root, ref);
      const listed = statSync(abs).isDirectory() ? fb.list(ref) : [ref];
      return listed.map((rel) => ({
        rel: listed.length === 1 && rel === ref ? basename(ref) : relative(ref, rel),
        contents: fb.read(rel),
        executable: (statSync(join(fb.root, rel)).mode & 0o111) !== 0,
      }));
    },
  };
}

function resolvePath(base: string, p: string): string {
  return isAbsolute(p) ? p : join(base, p);
}

/** A path as the ledger stores it: relative when under `base`, absolute otherwise. */
function ledgerPath(base: string, p: string): string {
  return p.startsWith(`${base}/`) ? relative(base, p) : p;
}

const placementId = (p: Placement | LedgerRecord): string =>
  p.kind === "file" || p.kind === "link"
    ? `${p.kind}:${p.path}`
    : p.kind === "entry"
      ? `entry:${p.path}:${JSON.stringify(p.key)}`
      : `element:${p.path}:${JSON.stringify(p.key)}:${JSON.stringify(p.value)}`;

/**
 * Two targets may place the same thing (Codex and pi both read
 * ~/.agents/skills); identical placements collapse to one, and conflicting
 * ones (same file or key, different content) fail before anything is written.
 */
function uniquePlacements(placements: Placement[]): Placement[] {
  const byId = new Map<string, Placement>();
  const conflicts: Diagnostic[] = [];
  for (const p of placements) {
    const id = placementId(p);
    const prev = byId.get(id);
    if (!prev) byId.set(id, p);
    else if (!samePlacement(prev, p)) {
      conflicts.push({
        severity: "error",
        where: p.path,
        message: `two targets place different content at ${describe(p)}`,
      });
    }
  }
  if (conflicts.length > 0) throw new CompileError("conflicting placements", conflicts);
  return [...byId.values()];
}

function samePlacement(a: Placement, b: Placement): boolean {
  if (a.kind === "file" && b.kind === "file") {
    return sha256(toBuffer(a.contents)) === sha256(toBuffer(b.contents));
  }
  if (a.kind === "link" && b.kind === "link") return a.source === b.source;
  return "value" in a && "value" in b && isDeepStrictEqual(a.value, b.value);
}

function describe(p: Placement | LedgerRecord): string {
  return p.kind === "file" || p.kind === "link" ? p.path : `${p.path} ${p.key.join(".")}`;
}

function toBuffer(contents: string | Buffer): Buffer {
  return typeof contents === "string" ? Buffer.from(contents, "utf8") : contents;
}

/** A link's text: its source relative to the link's directory, so a committed link works in any checkout. */
const linkTarget = (p: Extract<Placement, { kind: "link" }>): string =>
  relative(dirname(p.path), p.source);

function toRecord(p: Placement, targets?: Target[]): LedgerRecord {
  const tagged = targets ? { targets } : {};
  if (p.kind === "file") {
    return { kind: "file", path: p.path, hash: sha256(toBuffer(p.contents)), ...tagged };
  }
  if (p.kind === "link") return { kind: "link", path: p.path, target: linkTarget(p), ...tagged };
  return { kind: p.kind, path: p.path, format: p.format, key: p.key, value: p.value, ...tagged };
}

interface ReconcileOptions {
  dryRun: boolean;
  only?: string[] | undefined;
  /** The targets each desired placement is for, by placement id. */
  placedFor?: Map<string, Set<Target>>;
  /** The targets this apply was limited to; null or absent = all of them. */
  targets?: Set<Target> | null;
}

/** Bring one source's placements in `base` to `desired`, then update the ledger. */
function reconcile(
  id: string,
  desired: Placement[],
  where: LedgerLocation,
  { dryRun, only, placedFor, targets }: ReconcileOptions,
): ApplyAction[] {
  const { base } = where;
  const ledger = readLedger(where);
  const previous = ledger.sources[id]?.placements ?? [];
  const previousIds = new Set(previous.map(placementId));
  const desiredIds = new Set(desired.map(placementId));
  const owned = desired.filter((p) => !(p.kind === "entry" && p.shared));
  checkOwnership(ledger, id, owned);

  // Under --target, a placement is this apply's to remove only when every
  // target it was placed for is one being applied.
  const inScope = (r: LedgerRecord): boolean =>
    !targets || (r.targets !== undefined && r.targets.every((t) => targets.has(t)));
  const previousById = new Map(previous.map((r) => [placementId(r), r]));
  const stale = previous.filter((r) => inScope(r) && !desiredIds.has(placementId(r)));
  const kept = previous.filter((r) => !(inScope(r) || desiredIds.has(placementId(r))));
  const targetsOf = (p: Placement): Target[] | undefined => {
    const pid = placementId(p);
    const now = placedFor?.get(pid);
    if (!now) return undefined;
    const before = previousById.get(pid);
    const merged = new Set([...now, ...(before && !inScope(before) ? (before.targets ?? []) : [])]);
    return [...merged].sort();
  };
  const actions: ApplyAction[] = [];
  const io = dryRun ? DRY_IO : REAL_IO;

  for (const record of stale) {
    if (record.kind === "file") actions.push(...removeFile(record, base, io));
    if (record.kind === "link") actions.push(...removeLink(record, base, io));
  }
  for (const p of desired) {
    if (p.kind === "file") actions.push(...writeFile(p, previousIds.has(placementId(p)), base, io));
    if (p.kind === "link") actions.push(...writeLink(p, base, io));
  }
  actions.push(...editConfigFiles(desired, stale, previousIds, io));

  if (!dryRun) {
    const records = [...owned.map((p) => toRecord(p, targetsOf(p))), ...kept];
    if (records.length === 0 && !only) delete ledger.sources[id];
    else ledger.sources[id] = { placements: records, ...(only ? { only } : {}) };
    writeLedger(where, ledger);
  }
  return actions;
}

/** A placement another source already owns is a conflict, never a silent takeover. */
function checkOwnership(ledger: Ledger, id: string, desired: Placement[]): void {
  const owner = new Map<string, string>();
  for (const [source, { placements }] of Object.entries(ledger.sources)) {
    if (source === id) continue;
    for (const r of placements) owner.set(placementId(r), source);
  }
  const conflicts: Diagnostic[] = [];
  for (const p of desired) {
    const other = owner.get(placementId(p));
    if (other) {
      conflicts.push({
        severity: "error",
        where: p.path,
        message: `${describe(p)} is already applied by ${other}`,
      });
    }
  }
  if (conflicts.length > 0) throw new CompileError("placement owned by another source", conflicts);
}

/** Disk effects, swapped for no-ops in a dry run so both paths share the planning logic. */
interface Io {
  /** `executable` undefined keeps the file's existing mode (shared config files). */
  write(path: string, contents: Buffer, executable?: boolean): void;
  /** Replace whatever is at `path` (already backed up, if it needed to be) with a symlink. */
  link(path: string, target: string): void;
  remove(path: string, base: string): void;
  /** Copy a file or directory under .weft/backup before it is replaced. */
  backup(path: string, base: string): void;
}

const REAL_IO: Io = {
  write(path, contents, executable) {
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, contents);
    if (executable !== undefined) chmodSync(path, executable ? 0o755 : 0o644);
  },
  link(path, target) {
    rmSync(path, { recursive: true, force: true });
    mkdirSync(dirname(path), { recursive: true });
    symlinkSync(target, path);
  },
  remove(path, base) {
    rmSync(path, { force: true });
    pruneEmptyDirs(dirname(path), base);
  },
  backup(path, base) {
    ignoreLocalState(base);
    const dest = join(base, ".weft", "backup", relative(base, path));
    mkdirSync(dirname(dest), { recursive: true });
    cpSync(path, dest, { recursive: true, verbatimSymlinks: true });
  },
};

const noop = (): void => undefined;
const DRY_IO: Io = { write: noop, link: noop, remove: noop, backup: noop };

/** Remove directories left empty by a removal, up to (not including) `base`. */
function pruneEmptyDirs(dir: string, base: string): void {
  let current = dir;
  while (current !== base && current.startsWith(`${base}/`) && readdirSync(current).length === 0) {
    rmdirSync(current);
    current = dirname(current);
  }
}

function writeFile(
  p: Extract<Placement, { kind: "file" }>,
  owned: boolean,
  base: string,
  io: Io,
): ApplyAction[] {
  const contents = toBuffer(p.contents);
  const executable = p.executable === true;
  if (existsSync(p.path)) {
    const sameBytes = readFileSync(p.path).equals(contents);
    const sameMode = ((statSync(p.path).mode & 0o111) !== 0) === executable;
    if (sameBytes && sameMode) return [];
    if (!(owned || sameBytes)) {
      io.backup(p.path, base);
      io.write(p.path, contents, executable);
      return [
        {
          op: "write",
          path: p.path,
          note: "replaced a file weft didn't place (backed up under .weft/backup)",
        },
      ];
    }
  }
  io.write(p.path, contents, executable);
  return [{ op: "write", path: p.path }];
}

/** The text of the symlink at `path`, or null when nothing or something else is there. */
function readLink(path: string): string | null {
  try {
    return lstatSync(path).isSymbolicLink() ? readlinkSync(path) : null;
  } catch {
    return null;
  }
}

function existsOrDangling(path: string): boolean {
  try {
    lstatSync(path);
    return true;
  } catch {
    return false;
  }
}

function writeLink(p: Extract<Placement, { kind: "link" }>, base: string, io: Io): ApplyAction[] {
  const target = linkTarget(p);
  if (readLink(p.path) === target) return [];
  // Anything else there (a copy an earlier apply or script made, a link
  // elsewhere) is saved before the link replaces it.
  const replacing = existsOrDangling(p.path) && readLink(p.path) === null;
  if (replacing) io.backup(p.path, base);
  io.link(p.path, target);
  return [
    {
      op: "link",
      path: p.path,
      ...(replacing ? { note: "replaced what was there (backed up under .weft/backup)" } : {}),
    },
  ];
}

function removeLink(
  record: Extract<LedgerRecord, { kind: "link" }>,
  base: string,
  io: Io,
): ApplyAction[] {
  const current = readLink(record.path);
  if (current === record.target) {
    io.remove(record.path, base);
    return [{ op: "delete", path: record.path }];
  }
  if (!existsOrDangling(record.path)) return [];
  return [
    { op: "keep", path: record.path, note: "no longer declared, but changed since weft linked it" },
  ];
}

function removeFile(
  record: Extract<LedgerRecord, { kind: "file" }>,
  base: string,
  io: Io,
): ApplyAction[] {
  if (!existsSync(record.path)) return [];
  if (sha256(readFileSync(record.path)) !== record.hash) {
    return [
      {
        op: "keep",
        path: record.path,
        note: "no longer declared, but changed since weft wrote it",
      },
    ];
  }
  io.remove(record.path, base);
  return [{ op: "delete", path: record.path }];
}

type ConfigPlacement = Extract<Placement, { kind: "entry" | "element" }>;
type ConfigRecord = Extract<LedgerRecord, { kind: "entry" | "element" }>;

/** Apply every owned-key and owned-element change, one read and one write per config file. */
function editConfigFiles(
  desired: Placement[],
  stale: LedgerRecord[],
  previousIds: Set<string>,
  io: Io,
): ApplyAction[] {
  const byPath = new Map<
    string,
    { format: ConfigFormat; add: ConfigPlacement[]; drop: ConfigRecord[] }
  >();
  const slot = (path: string, format: ConfigFormat) => {
    let s = byPath.get(path);
    if (!s) {
      s = { format, add: [], drop: [] };
      byPath.set(path, s);
    }
    return s;
  };
  for (const r of stale) {
    if (r.kind === "entry" || r.kind === "element") slot(r.path, r.format).drop.push(r);
  }
  for (const p of desired) {
    if (p.kind === "entry" || p.kind === "element") slot(p.path, p.format).add.push(p);
  }

  const actions: ApplyAction[] = [];
  for (const [path, { format, add, drop }] of byPath) {
    const before = existsSync(path) ? readFileSync(path, "utf8") : null;
    const doc = openConfigDoc(format, before, path);
    for (const r of drop) {
      if (r.kind === "element") {
        if (hasElement(doc, r.key, r.value)) {
          removeElement(doc, r.key, r.value);
          actions.push({ op: "remove", path, key: r.key });
        }
      } else if (isDeepStrictEqual(doc.get(r.key), r.value)) {
        doc.unset(r.key);
        actions.push({ op: "unset", path, key: r.key });
      } else if (doc.get(r.key) !== undefined) {
        actions.push({
          op: "keep",
          path,
          key: r.key,
          note: "no longer declared, but changed since weft set it",
        });
      }
    }
    for (const p of add) {
      if (p.kind === "element") {
        if (!hasElement(doc, p.key, p.value)) {
          addElement(doc, p.key, p.value);
          actions.push({ op: "add", path, key: p.key });
        }
      } else if (p.shared) {
        if (doc.get(p.key) === undefined) {
          doc.set(p.key, p.value);
          actions.push({ op: "set", path, key: p.key });
        }
      } else if (!isDeepStrictEqual(doc.get(p.key), p.value)) {
        const replacing = doc.get(p.key) !== undefined && !previousIds.has(placementId(p));
        doc.set(p.key, p.value);
        actions.push({
          op: "set",
          path,
          key: p.key,
          ...(replacing ? { note: "replaced a value weft didn't set" } : {}),
        });
      }
    }
    if (format === "json") for (const r of drop) pruneEmptyParents(doc, r.key);
    if (format === "json" && before !== null && drop.length > 0 && isEmptyObject(doc.get([]))) {
      // Everything left was emptied by weft's own removals: the file goes too.
      io.remove(path, dirname(path));
      continue;
    }
    const after = doc.serialize();
    if (after !== (before ?? "")) io.write(path, Buffer.from(after, "utf8"));
  }
  return actions;
}

/**
 * Backups and the local scope's ledger are one developer's state, never part
 * of a project's commit.
 */
function ignoreLocalState(base: string): void {
  const ignore = join(base, ".weft", ".gitignore");
  const wanted = ["backup/", "applied.local.json"];
  const lines = existsSync(ignore) ? readFileSync(ignore, "utf8").split("\n").filter(Boolean) : [];
  const missing = wanted.filter((l) => !lines.includes(l));
  if (missing.length === 0) return;
  mkdirSync(dirname(ignore), { recursive: true });
  writeFileSync(ignore, `${[...lines, ...missing].join("\n")}\n`);
}

const isEmptyObject = (v: unknown): boolean =>
  typeof v === "object" && v !== null && !Array.isArray(v) && Object.keys(v).length === 0;

/** Remove the objects a removal left empty, from `key`'s parent up (`hooks` once its last event goes). */
function pruneEmptyParents(doc: ConfigDoc, key: string[]): void {
  for (let depth = key.length - 1; depth > 0; depth--) {
    const parent = key.slice(0, depth);
    if (!isEmptyObject(doc.get(parent))) return;
    doc.unset(parent);
  }
}

/** Read the ledger for a scope in `base`, with every path made absolute. */
function readLedger({ base, scope }: LedgerLocation): Ledger {
  const path = join(base, ledgerFile(scope));
  if (!existsSync(path)) return { version: 1, sources: {} };
  const stored = JSON.parse(readFileSync(path, "utf8")) as Ledger;
  for (const source of Object.values(stored.sources)) {
    source.placements = source.placements.map((r) => ({ ...r, path: resolvePath(base, r.path) }));
  }
  return stored;
}

function writeLedger({ base, scope }: LedgerLocation, ledger: Ledger): void {
  const portable: Ledger = { version: 1, sources: {} };
  for (const [id, { placements, only }] of Object.entries(ledger.sources).sort(([a], [b]) =>
    a.localeCompare(b),
  )) {
    portable.sources[id] = {
      placements: placements.map((r) => ({ ...r, path: ledgerPath(base, r.path) })),
      ...(only ? { only } : {}),
    };
  }
  if (scope === "local") ignoreLocalState(base);
  const path = join(base, ledgerFile(scope));
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, `${JSON.stringify(portable, null, 2)}\n`);
}
