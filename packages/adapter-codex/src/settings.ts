import {
  type ConfigCtx,
  entriesFor,
  type PlaceResult,
  readSettings,
  skip,
} from "@michaelfromyeg/weft-adapter-kit";
import type { PermissionMode } from "@michaelfromyeg/weft-schema";

/**
 * Codex's settings in config.toml, from its config reference and
 * agent-approvals-security docs (Codex 0.174.0):
 * - approval_policy (on-request | never | granular) and sandbox_mode
 *   (read-only | workspace-write | danger-full-access) are separate, plus
 *   approvals_reviewer = "auto_review" for a reviewer subagent. Codex has no
 *   edits-only mode: workspace-write also runs sandboxed commands unasked.
 * - Shell rules are Starlark files in .codex/rules (or ~/.codex/rules):
 *   prefix_rule(pattern = [...], decision = "allow" | "prompt" | "forbidden").
 *   An "allow" runs the command outside the sandbox without asking, which is
 *   broader than other harnesses' allow, so allow rules aren't written.
 * - model, model_reasoning_effort, shell_environment_policy.set (env for
 *   spawned commands only).
 */
const MODES: Partial<Record<PermissionMode, Record<string, string>>> = {
  // The reviewer is set explicitly: a user-level auto_review would otherwise
  // answer the prompts `ask` means to show.
  ask: { approval_policy: "on-request", sandbox_mode: "read-only", approvals_reviewer: "user" },
  auto: {
    approval_policy: "on-request",
    sandbox_mode: "workspace-write",
    approvals_reviewer: "auto_review",
  },
  bypass: { approval_policy: "never", sandbox_mode: "danger-full-access" },
};

const DECISIONS = { ask: "prompt", deny: "forbidden" } as const;

export function codexSettings(ctx: ConfigCtx, ref: string): PlaceResult[] {
  const settings = readSettings(ctx, ref);
  const path = ".codex/config.toml";
  const out: PlaceResult[] = [];

  const mode = settings.permissions?.mode;
  if (mode) {
    const keys = MODES[mode];
    if (keys) out.push(...entriesFor(path, "toml", [], keys));
    else {
      out.push(
        skip(
          "permissions.mode accept-edits: Codex has no edits-only mode (workspace-write also runs commands unasked)",
        ),
      );
    }
  }

  const rules: string[] = [];
  for (const rule of settings.permissions?.allow ?? []) {
    out.push(
      skip(
        `permissions.allow ${JSON.stringify(rule)}: a Codex allow rule runs the command outside the sandbox, so it isn't written`,
      ),
    );
  }
  for (const list of ["ask", "deny"] as const) {
    for (const rule of settings.permissions?.[list] ?? []) {
      if (!("shell" in rule)) {
        out.push(
          skip(`permissions.${list} ${JSON.stringify(rule)}: Codex rules match commands only`),
        );
        continue;
      }
      const pattern = rule.shell.split(" ").map((w) => JSON.stringify(w));
      rules.push(`prefix_rule(pattern = [${pattern.join(", ")}], decision = "${DECISIONS[list]}")`);
    }
  }
  if (rules.length > 0) {
    out.push({
      kind: "file",
      path: `.codex/rules/${ctx.plugin.name}.rules`,
      contents: `# Written by weft from ${ctx.plugin.owner.namespace}/${ctx.plugin.name}.\n${rules.join("\n")}\n`,
    });
  }

  const model = settings.model?.codex;
  if (model) out.push(...entriesFor(path, "toml", [], { model }));
  if (settings.effort) {
    out.push(...entriesFor(path, "toml", [], { model_reasoning_effort: settings.effort }));
  }
  out.push(...entriesFor(path, "toml", ["shell_environment_policy", "set"], settings.env));
  if (settings.attribution === false) {
    out.push(skip("attribution: Codex has no setting for commit or PR attribution"));
  }
  out.push(...entriesFor(path, "toml", [], settings.passthrough?.codex));
  return out;
}
