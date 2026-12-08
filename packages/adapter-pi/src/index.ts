import {
  type ConfigAdapter,
  type ConfigCtx,
  type McpLaunch,
  type Placement,
  placeAgentsMd,
  placeFile,
  placeInIgnoredProjectFiles,
  placeTree,
  readMcpServer,
} from "@michaelfromyeg/weft-adapter-kit";
import { type Component, kindOf, leafNameOf, refOf } from "@michaelfromyeg/weft-schema";
import { ompSettings, piSettings } from "./settings";

/** A single Markdown file placed as `<dir>/<leaf>.md`; anything else has no place. */
function placeMarkdownFile(ctx: ConfigCtx, component: Component, dir: string): Placement[] {
  const files = ctx.files(refOf(component));
  const file = files.length === 1 ? files[0] : undefined;
  if (!file?.rel.endsWith(".md")) return [];
  return [placeFile(ctx, refOf(component), `${dir}/${leafNameOf(component)}.md`)];
}

function mcpEntry(ctx: ConfigCtx, ref: string, file: string, render: (l: McpLaunch) => unknown) {
  const server = readMcpServer(ctx, ref);
  const value = server && render(server.launch);
  if (!(server && value)) return [];
  return [
    { kind: "entry", path: file, format: "json", key: ["mcpServers", server.name], value },
  ] satisfies Placement[];
}

/** pi's mcp.json entry: stdio or streamable HTTP; pi does not speak legacy SSE. */
function piMcpEntry(launch: McpLaunch): Record<string, unknown> | null {
  if (launch.transport === "stdio") {
    const entry: Record<string, unknown> = { command: launch.command, args: launch.args };
    if (Object.keys(launch.env).length > 0) entry.env = launch.env;
    return entry;
  }
  if (launch.transport === "sse") return null;
  const entry: Record<string, unknown> = { url: launch.url };
  if (Object.keys(launch.headers).length > 0) entry.headers = launch.headers;
  return entry;
}

/** omp's mcp.json entry: Claude's shape, `type` included, SSE supported. */
function ompMcpEntry(launch: McpLaunch): Record<string, unknown> {
  if (launch.transport === "stdio") {
    const entry: Record<string, unknown> = { command: launch.command, args: launch.args };
    if (Object.keys(launch.env).length > 0) entry.env = launch.env;
    return entry;
  }
  const entry: Record<string, unknown> = { type: launch.transport, url: launch.url };
  if (Object.keys(launch.headers).length > 0) entry.headers = launch.headers;
  return entry;
}

/** Both read the AGENTS.md in their agent dir, and a project's at its root. */
/**
 * pi's config, in ~/.pi/agent or a project's .pi: prompt templates in
 * prompts/, MCP servers in mcp.json, and skills on the shared .agents/skills
 * path. Instructions are ~/.pi/agent/AGENTS.md or the project's AGENTS.md.
 * pi has no sub-agents, and its hooks are TypeScript extensions, so neither
 * kind has a place here.
 */
export const piConfig: ConfigAdapter = {
  target: "pi",
  name: "pi",
  // Formats checked against pi 1.8.0's docs.
  harness: { name: "pi", versionCommand: "pi --version", range: ">=1.0.0 <2.0.0" },
  place(component, ctx) {
    if (ctx.scope === "local") {
      return placeInIgnoredProjectFiles(piConfig, component, ctx, ["mcp", "settings"]);
    }
    const ref = refOf(component);
    const root = ctx.scope === "user" ? ".pi/agent" : ".pi";
    switch (kindOf(component)) {
      case "skill":
        return placeTree(ctx, ref, `.agents/skills/${leafNameOf(component)}`);
      case "command":
        return placeMarkdownFile(ctx, component, `${root}/prompts`);
      case "instructions":
        return placeAgentsMd(component, ctx, `${root}/AGENTS.md`);
      case "mcp":
        // Built-in MCP support (and mcp.json) arrived in pi 0.99.0.
        return mcpEntry(ctx, ref, `${root}/mcp.json`, piMcpEntry).map((p) => ({
          ...p,
          minVersion: "0.99.0",
        }));
      case "settings":
        return piSettings(ctx, ref, root);
      default:
        return [];
    }
  },
};

/**
 * oh-my-pi's config, in ~/.omp/agent or a project's .omp: Markdown
 * sub-agents in agents/, commands in commands/, skills in skills/ (omp
 * doesn't read .agents/skills), and MCP servers in mcp.json. Instructions are
 * ~/.omp/agent/AGENTS.md or the project's AGENTS.md. Hooks are TypeScript
 * modules, so a hooks.json has no place.
 */
export const ompConfig: ConfigAdapter = {
  target: "omp",
  name: "oh-my-pi",
  // Formats checked against the omp 19.4 sources.
  harness: { name: "oh-my-pi", versionCommand: "omp --version", range: ">=19.0.0 <20.0.0" },
  place(component, ctx) {
    if (ctx.scope === "local") {
      return placeInIgnoredProjectFiles(ompConfig, component, ctx, ["mcp", "settings"]);
    }
    const ref = refOf(component);
    const root = ctx.scope === "user" ? ".omp/agent" : ".omp";
    switch (kindOf(component)) {
      case "skill":
        return placeTree(ctx, ref, `${root}/skills/${leafNameOf(component)}`);
      case "agent":
        return placeMarkdownFile(ctx, component, `${root}/agents`);
      case "command":
        return placeMarkdownFile(ctx, component, `${root}/commands`);
      case "instructions":
        return placeAgentsMd(component, ctx, `${root}/AGENTS.md`);
      case "mcp":
        return mcpEntry(ctx, ref, `${root}/mcp.json`, ompMcpEntry);
      case "settings":
        return ompSettings(ctx, ref, root);
      default:
        return [];
    }
  },
};
