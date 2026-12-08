import {
  type ConfigAdapter,
  type ConfigCtx,
  type McpLaunch,
  type Placement,
  type PlaceResult,
  placeFile,
  placeTree,
  readHookGroups,
  readMcpServer,
} from "@michaelfromyeg/weft-adapter-kit";
import {
  type Component,
  instructionsDirOf,
  kindOf,
  leafNameOf,
  refOf,
} from "@michaelfromyeg/weft-schema";
import { CLAUDE_CODE } from "./harness";
import { claudeSettings } from "./settings";

/** Claude Code's `mcpServers` entry shape (as `claude mcp add-json` writes it). */
export function claudeMcpEntry(launch: McpLaunch): Record<string, unknown> {
  if (launch.transport === "stdio") {
    return { type: "stdio", command: launch.command, args: launch.args, env: launch.env };
  }
  const entry: Record<string, unknown> = { type: launch.transport, url: launch.url };
  if (Object.keys(launch.headers).length > 0) entry.headers = launch.headers;
  return entry;
}

/** Place a single-file component (agent, command) as `<dir>/<leaf>.md`, or a directory as-is. */
function placeMarkdown(ctx: ConfigCtx, component: Component, dir: string): Placement[] {
  const ref = refOf(component);
  const files = ctx.files(ref);
  if (files.length === 1 && files[0]?.rel.endsWith(".md")) {
    return [placeFile(ctx, ref, `${dir}/${leafNameOf(component)}.md`)];
  }
  return placeTree(ctx, ref, `${dir}/${leafNameOf(component)}`);
}

/**
 * One developer's Claude Code config for a project: MCP servers in Claude's
 * own "local" scope (~/.claude.json, under the project's path), hooks in
 * .claude/settings.local.json, and instructions in CLAUDE.local.md. Claude
 * reads none of skills, agents or commands from a local file.
 */
function placeLocal(component: Component, ctx: ConfigCtx): PlaceResult[] {
  const ref = refOf(component);
  switch (kindOf(component)) {
    case "mcp": {
      const server = readMcpServer(ctx, ref);
      if (!server) return [];
      return [
        {
          kind: "entry",
          path: `${ctx.home}/.claude.json`,
          format: "json",
          key: ["projects", ctx.base, "mcpServers", server.name],
          value: claudeMcpEntry(server.launch),
        },
      ];
    }
    case "hook":
      return hookPlacements(ctx, ref, ".claude/settings.local.json");
    case "instructions":
      if (instructionsDirOf(component)) return [];
      return [{ kind: "file", path: "CLAUDE.local.md", contents: ctx.read(ref) }];
    case "settings":
      return claudeSettings(ctx, ref);
    default:
      return [];
  }
}

function hookPlacements(ctx: ConfigCtx, ref: string, path: string): Placement[] {
  if (!ref.endsWith(".json")) return [];
  return readHookGroups(ctx, ref).map(([event, group]) => ({
    kind: "element",
    path,
    format: "json",
    key: ["hooks", event],
    value: group,
  }));
}

/**
 * Claude Code's config. User scope: ~/.claude/{skills,agents,commands},
 * ~/.claude/CLAUDE.md, MCP servers in ~/.claude.json (where `claude mcp add
 * --scope user` puts them), hooks in ~/.claude/settings.json. Project scope:
 * the same under .claude/, MCP servers in .mcp.json, and CLAUDE.md as an
 * import of AGENTS.md, which the other harnesses read, so the instructions
 * live in one file.
 */
export const claudeConfig: ConfigAdapter = {
  target: "claude",
  name: "Claude Code",
  harness: CLAUDE_CODE,
  place(component, ctx) {
    if (ctx.scope === "local") return placeLocal(component, ctx);
    const ref = refOf(component);
    switch (kindOf(component)) {
      case "skill":
        return placeTree(ctx, ref, `.claude/skills/${leafNameOf(component)}`);
      case "agent":
        return placeMarkdown(ctx, component, ".claude/agents");
      case "command":
        return placeMarkdown(ctx, component, ".claude/commands");
      case "instructions": {
        const dir = instructionsDirOf(component);
        if (ctx.scope === "user") {
          return dir ? [] : [{ kind: "file", path: ".claude/CLAUDE.md", contents: ctx.read(ref) }];
        }
        const prefix = dir ? `${dir}/` : "";
        return [
          { kind: "file", path: `${prefix}AGENTS.md`, contents: ctx.read(ref) },
          { kind: "file", path: `${prefix}CLAUDE.md`, contents: "@AGENTS.md\n" },
        ];
      }
      case "mcp": {
        const server = readMcpServer(ctx, ref);
        if (!server) return [];
        return [
          {
            kind: "entry",
            path: ctx.scope === "user" ? ".claude.json" : ".mcp.json",
            format: "json",
            key: ["mcpServers", server.name],
            value: claudeMcpEntry(server.launch),
          },
        ];
      }
      case "hook":
        return hookPlacements(ctx, ref, ".claude/settings.json");
      case "settings":
        return claudeSettings(ctx, ref);
      default:
        return [];
    }
  },
};
