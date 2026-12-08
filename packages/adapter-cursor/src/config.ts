import {
  type ConfigAdapter,
  type ConfigCtx,
  type McpLaunch,
  type Placement,
  placeAgentsMd,
  placeFile,
  placeInIgnoredProjectFiles,
  placeTree,
  readHookGroups,
  readMcpServer,
} from "@michaelfromyeg/weft-adapter-kit";
import {
  ALL_TARGETS,
  type Component,
  type HookGroup,
  kindOf,
  leafNameOf,
  refOf,
  type Target,
  targetsOf,
} from "@michaelfromyeg/weft-schema";
import { cursorSettings } from "./settings";

/**
 * Cursor's hooks.json event for each canonical (Claude Code) event: the same
 * mapping Cursor applies when it runs Claude Code's own hooks. Notification
 * and PermissionRequest have no Cursor event.
 * Source: docs.grok.com/build/agents-window/reference/third-party-hooks (Dec 2026).
 */
const CURSOR_EVENTS: Record<string, string> = {
  PreToolUse: "preToolUse",
  PostToolUse: "postToolUse",
  UserPromptSubmit: "beforeSubmitPrompt",
  Stop: "stop",
  SubagentStop: "subagentStop",
  SessionStart: "sessionStart",
  SessionEnd: "sessionEnd",
  PreCompact: "preCompact",
};

/** Cursor's names for Claude Code's tools, where they differ (same source). */
const CURSOR_TOOLS: Record<string, string> = { Bash: "Shell", Edit: "Write" };

/**
 * A Claude tool matcher in Cursor's tool names. Only plain alternations
 * (`Bash`, `Edit|Write`) are translated; anything else passes through as is.
 */
function cursorMatcher(matcher: string): string {
  if (!/^[A-Za-z_]+(\|[A-Za-z_]+)*$/.test(matcher)) return matcher;
  const tools = matcher.split("|").map((t) => CURSOR_TOOLS[t] ?? t);
  return [...new Set(tools)].join("|");
}

/** One Cursor hooks.json entry per handler in a canonical hook group. */
function cursorHookEntries(event: string, group: HookGroup): Record<string, unknown>[] {
  return group.hooks.map(({ type: _type, ...handler }) => {
    const entry: Record<string, unknown> = { ...handler };
    if (group.matcher && (event === "PreToolUse" || event === "PostToolUse")) {
      entry.matcher = cursorMatcher(group.matcher);
    }
    return entry;
  });
}

/** Cursor's `mcpServers` entry: `command` or `url` decides the transport, so there's no `type`. */
function cursorMcpEntry(launch: McpLaunch): Record<string, unknown> {
  if (launch.transport === "stdio") {
    const entry: Record<string, unknown> = { command: launch.command, args: launch.args };
    if (Object.keys(launch.env).length > 0) entry.env = launch.env;
    return entry;
  }
  const entry: Record<string, unknown> = { url: launch.url };
  if (Object.keys(launch.headers).length > 0) entry.headers = launch.headers;
  return entry;
}

/** True when another target in this apply places `component` somewhere Cursor also reads. */
function placedByAnotherTarget(component: Component, ctx: ConfigCtx, others: Target[]): boolean {
  const forComponent = targetsOf(component, ALL_TARGETS);
  return others.some((t) => ctx.targets.includes(t) && forComponent.includes(t));
}

/**
 * Cursor's config (the editor and its CLI), in ~/.cursor or a project's
 * .cursor: commands in commands/, sub-agents in agents/, MCP servers in
 * mcp.json, hooks in hooks.json, skills on the shared .agents/skills path,
 * and the project's AGENTS.md files (nested ones included). User rules live
 * only in Cursor's settings UI, so user-scope instructions have no place.
 *
 * Cursor also reads Claude Code's skills, agents and hooks (.claude/skills,
 * .claude/agents, .claude/settings.json) and the shared .agents/skills, with
 * its third-party import setting on (the default; always on in the CLI). When
 * this apply already writes those for another target, Cursor gets nothing
 * extra, or it would load each one twice and run each hook twice.
 *
 * Commands are always copied: whether Cursor follows a symlinked command file
 * is undocumented. No `harness` range: the CLI prints a date-hash version
 * (e.g. 2026.12.04-3564be9), not semver.
 * Source: docs.grok.com/build (Cursor's docs, Dec 2026), see harness-research.md.
 */
export const cursorConfig: ConfigAdapter = {
  target: "cursor",
  name: "Cursor",
  place(component, ctx) {
    // Cursor has no per-developer variant of mcp.json or hooks.json. A local
    // Claude hook (settings.local.json) already reaches Cursor.
    if (ctx.scope === "local") {
      return placeInIgnoredProjectFiles(cursorConfig, component, ctx, ["mcp", "hook", "settings"]);
    }
    const ref = refOf(component);
    const leaf = leafNameOf(component);
    switch (kindOf(component)) {
      case "skill":
        if (placedByAnotherTarget(component, ctx, ["claude", "codex", "pi"])) return [];
        return placeTree(ctx, ref, `.agents/skills/${leaf}`);
      case "agent": {
        if (placedByAnotherTarget(component, ctx, ["claude"])) return [];
        const files = ctx.files(ref);
        if (!(files.length === 1 && files[0]?.rel.endsWith(".md"))) return [];
        return [placeFile(ctx, ref, `.cursor/agents/${leaf}.md`)];
      }
      case "command": {
        const files = ctx.files(ref);
        if (!(files.length === 1 && files[0])) return [];
        return [{ kind: "file", path: `.cursor/commands/${leaf}.md`, contents: files[0].contents }];
      }
      case "instructions":
        return ctx.scope === "user" ? [] : placeAgentsMd(component, ctx, "");
      case "mcp": {
        const server = readMcpServer(ctx, ref);
        if (!server) return [];
        return [
          {
            kind: "entry",
            path: ".cursor/mcp.json",
            format: "json",
            key: ["mcpServers", server.name],
            value: cursorMcpEntry(server.launch),
          },
        ];
      }
      case "hook": {
        if (!ref.endsWith(".json")) return [];
        if (placedByAnotherTarget(component, ctx, ["claude"])) return [];
        const placements: Placement[] = [
          {
            kind: "entry",
            path: ".cursor/hooks.json",
            format: "json",
            key: ["version"],
            value: 1,
            shared: true,
          },
        ];
        for (const [event, group] of readHookGroups(ctx, ref)) {
          const cursorEvent = CURSOR_EVENTS[event];
          if (!cursorEvent) continue;
          for (const entry of cursorHookEntries(event, group)) {
            placements.push({
              kind: "element",
              path: ".cursor/hooks.json",
              format: "json",
              key: ["hooks", cursorEvent],
              value: entry,
            });
          }
        }
        return placements.length > 1 ? placements : [];
      }
      case "settings":
        return cursorSettings(ctx, ref);
      default:
        return [];
    }
  },
};
