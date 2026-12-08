import {
  type ConfigCtx,
  entriesFor,
  type PlaceResult,
  readSettings,
  skip,
} from "@michaelfromyeg/weft-adapter-kit";
import type { PermissionMode, PermissionRule } from "@michaelfromyeg/weft-schema";

/**
 * Cursor's settings (docs.grok.com/build, and the legacy CLI's docs, Dec 2026):
 * - The editor's run mode is set in its UI only. Its permissions.json
 *   (~/.cursor/permissions.json, .cursor/permissions.json) holds allowlists,
 *   no deny: terminalAllowlist (command prefixes) and mcpAllowlist
 *   ("server:tool"). Lists from both files are concatenated.
 * - The CLI's ~/.cursor/cli-config.json has approvalMode (allowlist |
 *   auto-review | unrestricted, global only), permissions.{allow,deny} with
 *   Shell(base), Read(glob), Write(glob), WebFetch(domain), Mcp(server:tool),
 *   and attribution.attributeCommitsToAgent / attributePRsToAgent. A
 *   project's .cursor/cli.json takes permissions only. Shell(git) matches any
 *   git command; how it matches arguments isn't documented, so only one-word
 *   command rules are written.
 */
const CLI_MODES: Partial<Record<PermissionMode, string>> = {
  ask: "allowlist",
  auto: "auto-review",
  bypass: "unrestricted",
};

function cliRule(rule: PermissionRule): string | null {
  if ("shell" in rule) return rule.shell.includes(" ") ? null : `Shell(${rule.shell})`;
  if ("read" in rule) return `Read(${rule.read})`;
  if ("edit" in rule) return `Write(${rule.edit})`;
  if ("fetch" in rule) return `WebFetch(${rule.fetch})`;
  return `Mcp(${rule.mcp.replace("/", ":")})`;
}

export function cursorSettings(ctx: ConfigCtx, ref: string): PlaceResult[] {
  const settings = readSettings(ctx, ref);
  const user = ctx.scope === "user";
  const cliFile = user ? ".cursor/cli-config.json" : ".cursor/cli.json";
  const permissionsFile = ".cursor/permissions.json";
  const out: PlaceResult[] = [];
  const element = (path: string, key: string[], value: unknown): PlaceResult => ({
    kind: "element",
    path,
    format: "json",
    key,
    value,
  });

  const mode = settings.permissions?.mode;
  if (mode && !user) {
    out.push(
      skip(
        `permissions.mode ${mode}: Cursor's approval mode is user-wide (the editor's is set in its UI)`,
      ),
    );
  } else if (mode && CLI_MODES[mode]) {
    out.push(...entriesFor(cliFile, "json", [], { approvalMode: CLI_MODES[mode] }));
  } else if (mode) {
    out.push(skip(`permissions.mode ${mode}: Cursor has no edits-only mode`));
  }

  for (const rule of settings.permissions?.allow ?? []) {
    if ("shell" in rule) out.push(element(permissionsFile, ["terminalAllowlist"], rule.shell));
    if ("mcp" in rule)
      out.push(element(permissionsFile, ["mcpAllowlist"], rule.mcp.replace("/", ":")));
  }
  for (const list of ["allow", "deny"] as const) {
    for (const rule of settings.permissions?.[list] ?? []) {
      const value = cliRule(rule);
      if (value) out.push(element(cliFile, ["permissions", list], value));
      else
        out.push(
          skip(
            `permissions.${list} ${JSON.stringify(rule)}: Cursor's CLI matches one-word commands only`,
          ),
        );
    }
  }
  for (const rule of settings.permissions?.ask ?? []) {
    out.push(skip(`permissions.ask ${JSON.stringify(rule)}: Cursor has no ask list`));
  }

  if (settings.model?.cursor) out.push(skip("model: Cursor's model is chosen in the app"));
  if (settings.effort) out.push(skip("effort: Cursor has no effort setting"));
  if (settings.env) out.push(skip("env: Cursor has no setting for command environment variables"));
  if (settings.attribution === false && user) {
    out.push(
      ...entriesFor(cliFile, "json", ["attribution"], {
        attributeCommitsToAgent: false,
        attributePRsToAgent: false,
      }),
    );
  } else if (settings.attribution === false) {
    out.push(skip("attribution: Cursor reads it from user settings only"));
  }
  if (settings.passthrough?.cursor && !user) {
    out.push(skip("passthrough: a project's .cursor/cli.json takes permissions only"));
  } else out.push(...entriesFor(cliFile, "json", [], settings.passthrough?.cursor));
  return out;
}
