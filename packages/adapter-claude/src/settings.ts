import {
  type ApplyScope,
  type ConfigCtx,
  entriesFor,
  type PlaceResult,
  readSettings,
  skip,
} from "@michaelfromyeg/weft-adapter-kit";
import type { PermissionMode, PermissionRule } from "@michaelfromyeg/weft-schema";

/**
 * Claude Code's settings, from https://code.claude.com/docs/en/settings and
 * /docs/en/permission-modes (Claude Code 2.1.332):
 * - permissions.defaultMode: default | acceptEdits | plan | auto | dontAsk |
 *   bypassPermissions. `auto` and `bypassPermissions` are read only from user
 *   (or managed) settings, since 2.1.257.
 * - permissions.{allow,ask,deny}: `Tool(specifier)` rules; lists from every
 *   settings file are combined.
 * - effortLevel: low | medium | high | xhigh (no max). At the user scope it is
 *   ignored for the 5.5-generation models and newer; per-model levels go in
 *   modelSettings.<model>.effortLevel (2.1.251).
 * - env: also applies to the Claude process; project and local `env` can't
 *   set the config dir, home, temp dir, XDG or OTEL exporter variables.
 * - attribution: false (2.1.281).
 */
const MODES: Record<PermissionMode, string> = {
  ask: "default",
  "accept-edits": "acceptEdits",
  auto: "auto",
  bypass: "bypassPermissions",
};

const USER_ONLY_MODES = new Set<PermissionMode>(["auto", "bypass"]);

/** Variables Claude drops from project and local `env`. */
const PROJECT_ENV_DROPPED = /^(CLAUDE_CONFIG_DIR|HOME|TMPDIR|XDG_.*|OTEL_EXPORTER_.*)$/;

/**
 * A rule in Claude's syntax. A command prefix is written both bare and with
 * ` *` so it matches the command alone and with arguments.
 */
function claudeRules(rule: PermissionRule): string[] {
  if ("shell" in rule) return [`Bash(${rule.shell})`, `Bash(${rule.shell} *)`];
  if ("read" in rule) return [`Read(${rule.read})`];
  if ("edit" in rule) return [`Edit(${rule.edit})`];
  if ("fetch" in rule) return [`WebFetch(domain:${rule.fetch})`];
  const [server, tool] = rule.mcp.split("/");
  return [`mcp__${server}__${tool}`];
}

const settingsFile = (scope: ApplyScope): string =>
  scope === "local" ? ".claude/settings.local.json" : ".claude/settings.json";

export function claudeSettings(ctx: ConfigCtx, ref: string): PlaceResult[] {
  const settings = readSettings(ctx, ref);
  const path = settingsFile(ctx.scope);
  const entry = (key: string[], value: unknown): PlaceResult => ({
    kind: "entry",
    path,
    format: "json",
    key,
    value,
  });
  const out: PlaceResult[] = [];

  const mode = settings.permissions?.mode;
  if (mode && USER_ONLY_MODES.has(mode) && ctx.scope !== "user") {
    out.push(
      skip(`permissions.mode ${mode}: Claude Code reads ${MODES[mode]} only from user settings`),
    );
  } else if (mode) {
    out.push(entry(["permissions", "defaultMode"], MODES[mode]));
  }
  for (const list of ["allow", "ask", "deny"] as const) {
    for (const rule of settings.permissions?.[list] ?? []) {
      for (const value of claudeRules(rule)) {
        out.push({ kind: "element", path, format: "json", key: ["permissions", list], value });
      }
    }
  }

  const model = settings.model?.claude;
  if (model) out.push(entry(["model"], model));
  const effort = settings.effort;
  if (effort === "max") {
    out.push(skip("effort max: Claude Code's highest effort level is xhigh"));
  } else if (effort && ctx.scope !== "user") {
    out.push(entry(["effortLevel"], effort));
  } else if (effort && model) {
    out.push(entry(["modelSettings", model, "effortLevel"], effort));
  } else if (effort) {
    out.push(
      skip(
        "effort: Claude Code ignores a user-scope effortLevel for current models; set model.claude so it can go under modelSettings",
      ),
    );
  }

  for (const [name, value] of Object.entries(settings.env ?? {})) {
    if (ctx.scope !== "user" && PROJECT_ENV_DROPPED.test(name)) {
      out.push(skip(`env ${name}: Claude Code ignores it in project and local settings`));
    } else out.push(entry(["env", name], value));
  }
  if (settings.attribution === false) out.push(entry(["attribution"], false));
  out.push(...entriesFor(path, "json", [], settings.passthrough?.claude));
  return out;
}
