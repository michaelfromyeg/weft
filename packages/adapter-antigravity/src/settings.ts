import {
  type ConfigCtx,
  entriesFor,
  type PlaceResult,
  readSettings,
  skip,
} from "@michaelfromyeg/weft-adapter-kit";
import type { PermissionMode, PermissionRule } from "@michaelfromyeg/weft-schema";

/**
 * Antigravity CLI's ~/.gemini/antigravity-cli/settings.json (agy 1.5.25,
 * antigravity.google docs: settings, permissions):
 * - agentMode ("" | accept-edits | auto | plan) and toolPermission
 *   (request-review | proceed-in-sandbox | always-proceed | strict) together
 *   set the mode. always-proceed covers commands, web and MCP; file edits
 *   follow agentMode.
 * - permissions.{allow,ask,deny}: command(prefix), read_file(path) and
 *   write_file(path) (a path and everything under it, not a glob),
 *   read_url(domain) (subdomains included), mcp(server/tool).
 * The model is saved by its display label, not an id, so it isn't mapped.
 */
const MODES: Record<PermissionMode, Record<string, string>> = {
  ask: { agentMode: "", toolPermission: "request-review" },
  "accept-edits": { agentMode: "accept-edits", toolPermission: "request-review" },
  auto: { agentMode: "auto" },
  bypass: { agentMode: "accept-edits", toolPermission: "always-proceed" },
};

const GLOB = /[*?[\]{}]/;

/** The rule in Antigravity's syntax, or "" when it would match more than asked. */
function antigravityRule(rule: PermissionRule, list: "allow" | "ask" | "deny"): string {
  if ("shell" in rule) return `command(${rule.shell})`;
  if ("read" in rule) return GLOB.test(rule.read) ? "" : `read_file(${rule.read})`;
  if ("edit" in rule) return GLOB.test(rule.edit) ? "" : `write_file(${rule.edit})`;
  // read_url includes subdomains: wider, so only for rules that restrict.
  if ("fetch" in rule) return list === "allow" ? "" : `read_url(${rule.fetch})`;
  return `mcp(${rule.mcp})`;
}

export function antigravitySettings(ctx: ConfigCtx, ref: string): PlaceResult[] {
  const settings = readSettings(ctx, ref);
  const path = ".gemini/antigravity-cli/settings.json";
  const out: PlaceResult[] = [];
  const mode = settings.permissions?.mode;
  if (mode) out.push(...entriesFor(path, "json", [], MODES[mode]));
  for (const list of ["allow", "ask", "deny"] as const) {
    for (const rule of settings.permissions?.[list] ?? []) {
      const value = antigravityRule(rule, list);
      if (value)
        out.push({ kind: "element", path, format: "json", key: ["permissions", list], value });
      else {
        out.push(
          skip(
            `permissions.${list} ${JSON.stringify(rule)}: Antigravity would match more than the rule says (paths are whole directories, domains include subdomains)`,
          ),
        );
      }
    }
  }
  if (settings.model?.antigravity)
    out.push(skip("model: Antigravity saves the model by its label; pick it with /model"));
  if (settings.effort) out.push(skip("effort: Antigravity has no effort setting"));
  if (settings.env)
    out.push(skip("env: Antigravity has no setting for command environment variables"));
  if (settings.attribution === false)
    out.push(skip("attribution: Antigravity has no attribution setting"));
  out.push(...entriesFor(path, "json", [], settings.passthrough?.antigravity));
  return out;
}
