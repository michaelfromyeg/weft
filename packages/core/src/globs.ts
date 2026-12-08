import { execFileSync } from "node:child_process";
import { existsSync, lstatSync, readdirSync } from "node:fs";
import { join, posix, relative } from "node:path";
import {
  type Component,
  kindOf,
  type ParseIssue,
  type Plugin,
  refOf,
  withRef,
} from "@michaelfromyeg/weft-schema";
import picomatch from "picomatch";

/** Directories never worth searching, for a plugin outside a git checkout. */
const SKIPPED_DIRS = new Set([".git", "node_modules"]);

/**
 * Expand components whose path is a glob (`skill: .agents/skills/*`,
 * `instructions: "**\/AGENTS.md"`) into one component per match, so adding a
 * skill or a nested AGENTS.md doesn't mean editing weft.yaml. Skill and MCP
 * patterns match directories; the rest match files. In a git checkout, files
 * git ignores are never matched.
 */
export function expandGlobs(
  plugin: Plugin,
  root: string,
): { plugin: Plugin; issues: ParseIssue[] } {
  const issues: ParseIssue[] = [];
  let files: string[] | null = null;
  const components = plugin.components.flatMap((component, i): Component[] => {
    const pattern = refOf(component);
    if (!picomatch.scan(pattern).isGlob) return [component];
    files ??= listFiles(root);
    const matches = matchPaths(files, pattern, matchesDirs(component));
    if (matches.length === 0) {
      issues.push({ path: `components.${i}`, message: `"${pattern}" matches no files` });
    }
    return matches.map((ref) => withRef(component, ref));
  });
  return { plugin: { ...plugin, components }, issues };
}

function matchesDirs(component: Component): boolean {
  const kind = kindOf(component);
  return kind === "skill" || kind === "mcp";
}

function matchPaths(files: string[], pattern: string, dirs: boolean): string[] {
  const isMatch = picomatch(pattern, { dot: true });
  const candidates = new Set<string>();
  for (const file of files) {
    if (dirs) {
      for (let d = posix.dirname(file); d !== "."; d = posix.dirname(d)) candidates.add(d);
    } else candidates.add(file);
  }
  return [...candidates].filter((p) => isMatch(p)).sort();
}

/** Every file under `root`, relative and `/`-separated. */
function listFiles(root: string): string[] {
  try {
    const out = execFileSync(
      "git",
      ["ls-files", "--cached", "--others", "--exclude-standard", "-z"],
      { cwd: root, encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] },
    );
    // A deleted-but-unstaged file is still listed as cached.
    return out.split("\0").filter((f) => f && existsSync(join(root, f)));
  } catch {
    return walk(root, root);
  }
}

function walk(root: string, dir: string): string[] {
  const out: string[] = [];
  for (const entry of readdirSync(dir)) {
    if (SKIPPED_DIRS.has(entry)) continue;
    const abs = join(dir, entry);
    // Symlinks aren't followed: a link weft placed would match its own source.
    const stat = lstatSync(abs);
    if (stat.isDirectory()) out.push(...walk(root, abs));
    else if (stat.isFile()) out.push(relative(root, abs).split("\\").join("/"));
  }
  return out;
}
