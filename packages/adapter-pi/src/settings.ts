import {
  type ConfigCtx,
  entriesFor,
  type PlaceResult,
  readSettings,
  skip,
} from "@michaelfromyeg/weft-adapter-kit";
import type { PermissionMode, PermissionRule, Settings } from "@michaelfromyeg/weft-schema";

/** What neither pi nor omp can express, reported the same way by both. */
function unsupported(settings: Settings, harness: string): PlaceResult[] {
  const out: PlaceResult[] = [];
  if (settings.env)
    out.push(skip(`env: ${harness} has no setting for command environment variables`));
  if (settings.attribution === false)
    out.push(skip(`attribution: ${harness} has no attribution setting`));
  return out;
}

/**
 * pi's settings.json (~/.pi/agent/settings.json, a project's .pi/settings.json;
 * pi 1.8.0 docs/settings.md): defaultProvider + defaultModel, and
 * defaultThinkingLevel (off | minimal | low | medium | high | xhigh | max).
 * pi has no approval system: it runs every tool, relying on OS isolation.
 */
export function piSettings(ctx: ConfigCtx, ref: string, root: string): PlaceResult[] {
  const settings = readSettings(ctx, ref);
  const path = `${root}/settings.json`;
  const out: PlaceResult[] = [];
  const { mode, allow, ask, deny } = settings.permissions ?? {};
  if (mode && mode !== "bypass") {
    out.push(skip(`permissions.mode ${mode}: pi has no approval system and runs every tool`));
  }
  if (allow?.length || ask?.length || deny?.length) {
    out.push(skip("permissions rules: pi has no approval system"));
  }
  const model = settings.model?.pi;
  if (model?.includes("/")) {
    const slash = model.indexOf("/");
    out.push(
      ...entriesFor(path, "json", [], {
        defaultProvider: model.slice(0, slash),
        defaultModel: model.slice(slash + 1),
      }),
    );
  } else if (model) {
    out.push(skip(`model.pi ${model}: write it as provider/model`));
  }
  if (settings.effort)
    out.push(...entriesFor(path, "json", [], { defaultThinkingLevel: settings.effort }));
  out.push(...unsupported(settings, "pi"));
  out.push(...entriesFor(path, "json", [], settings.passthrough?.pi));
  return out;
}

/**
 * oh-my-pi's config.yml (~/.omp/agent/config.yml, a project's
 * .omp/config.yml; omp 19.4 docs/settings.md, approval-mode.md):
 * - tools.approvalMode: always-ask (prompts write and exec) | write (prompts
 *   exec) | yolo (default) | always-ask-cached. No reviewer mode.
 * - bash.patterns: [{match, approval: allow | prompt | deny}], first match
 *   wins, `*` the only wildcard; a project can tighten, never loosen.
 * - tools.approval.<tool>: exact MCP tool names (mcp__<server>_<tool>).
 * - modelRoles.default "provider/model", defaultThinkingLevel
 *   (minimal | low | medium | high | xhigh | max | auto).
 */
const OMP_MODES: Partial<Record<PermissionMode, string>> = {
  ask: "always-ask",
  "accept-edits": "write",
  bypass: "yolo",
};
const OMP_APPROVAL = { deny: "deny", ask: "prompt", allow: "allow" } as const;

export function ompSettings(ctx: ConfigCtx, ref: string, root: string): PlaceResult[] {
  const settings = readSettings(ctx, ref);
  const path = `${root}/config.yml`;
  const out: PlaceResult[] = [];
  const mode = settings.permissions?.mode;
  if (mode && OMP_MODES[mode]) {
    out.push({
      kind: "entry",
      path,
      format: "yaml",
      key: ["tools", "approvalMode"],
      value: OMP_MODES[mode],
    });
  } else if (mode) {
    out.push(skip(`permissions.mode ${mode}: oh-my-pi has no reviewer mode`));
  }
  // First match wins, so deny goes first, then ask, then allow.
  for (const list of ["deny", "ask", "allow"] as const) {
    for (const rule of settings.permissions?.[list] ?? []) out.push(...ompRule(path, list, rule));
  }
  if (settings.model?.omp) {
    out.push({
      kind: "entry",
      path,
      format: "yaml",
      key: ["modelRoles", "default"],
      value: settings.model.omp,
    });
  }
  if (settings.effort)
    out.push(...entriesFor(path, "yaml", [], { defaultThinkingLevel: settings.effort }));
  out.push(...unsupported(settings, "oh-my-pi"));
  out.push(...entriesFor(path, "yaml", [], settings.passthrough?.omp));
  return out;
}

function ompRule(
  path: string,
  list: "allow" | "ask" | "deny",
  rule: PermissionRule,
): PlaceResult[] {
  const approval = OMP_APPROVAL[list];
  if ("shell" in rule) {
    // The command alone, and with arguments: "git diff*" would also match "git diffx".
    return [rule.shell, `${rule.shell} *`].map((match) => ({
      kind: "element" as const,
      path,
      format: "yaml" as const,
      key: ["bash", "patterns"],
      value: { match, approval },
    }));
  }
  if ("mcp" in rule && !rule.mcp.endsWith("/*")) {
    const [server, tool] = rule.mcp.split("/");
    return [
      {
        kind: "entry",
        path,
        format: "yaml",
        key: ["tools", "approval", `mcp__${server}_${tool}`],
        value: approval,
      },
    ];
  }
  return [
    skip(
      `permissions.${list} ${JSON.stringify(rule)}: oh-my-pi rules match commands and exact MCP tools only`,
    ),
  ];
}
