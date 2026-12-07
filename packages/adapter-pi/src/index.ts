import {
  type HomeAdapter,
  type HomeCtx,
  type McpLaunch,
  type Placement,
  placeTree,
  readMcpServer,
} from "@michaelfromyeg/weft-adapter-kit";
import { type Component, kindOf, leafNameOf, refOf } from "@michaelfromyeg/weft-schema";

/** A single Markdown file placed as `<dir>/<leaf>.md`; anything else has no place. */
function placeMarkdownFile(ctx: HomeCtx, component: Component, dir: string): Placement[] {
  const files = ctx.files(refOf(component));
  const file = files.length === 1 ? files[0] : undefined;
  if (!file?.rel.endsWith(".md")) return [];
  return [{ kind: "file", path: `${dir}/${leafNameOf(component)}.md`, contents: file.contents }];
}

function mcpEntry(ctx: HomeCtx, ref: string, file: string, render: (l: McpLaunch) => unknown) {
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

/**
 * pi's user config (~/.pi/agent): AGENTS.md, prompt templates in prompts/,
 * MCP servers in mcp.json, and skills on the shared ~/.agents/skills path.
 * pi has no sub-agents, and its hooks are TypeScript extensions, so neither
 * kind has a place here.
 */
export const piHome: HomeAdapter = {
  target: "pi",
  name: "pi",
  // Formats checked against pi 1.8.0's docs.
  harness: { name: "pi", versionCommand: "pi --version", range: ">=1.0.0 <2.0.0" },
  place(component, ctx) {
    const ref = refOf(component);
    switch (kindOf(component)) {
      case "skill":
        return placeTree(ctx, ref, `.agents/skills/${leafNameOf(component)}`);
      case "command":
        return placeMarkdownFile(ctx, component, ".pi/agent/prompts");
      case "instructions":
        return [{ kind: "file", path: ".pi/agent/AGENTS.md", contents: ctx.read(ref) }];
      case "mcp":
        // Built-in MCP support (and mcp.json) arrived in pi 0.99.0.
        return mcpEntry(ctx, ref, ".pi/agent/mcp.json", piMcpEntry).map((p) => ({
          ...p,
          minVersion: "0.99.0",
        }));
      default:
        return [];
    }
  },
};

/**
 * oh-my-pi's user config (~/.omp/agent): AGENTS.md, Markdown sub-agents in
 * agents/, commands in commands/, skills in skills/ (omp doesn't read
 * ~/.agents/skills), and MCP servers in mcp.json. Hooks are TypeScript
 * modules, so a hooks.json has no place.
 */
export const ompHome: HomeAdapter = {
  target: "omp",
  name: "oh-my-pi",
  // Formats checked against the omp 19.4 sources.
  harness: { name: "oh-my-pi", versionCommand: "omp --version", range: ">=19.0.0 <20.0.0" },
  place(component, ctx) {
    const ref = refOf(component);
    switch (kindOf(component)) {
      case "skill":
        return placeTree(ctx, ref, `.omp/agent/skills/${leafNameOf(component)}`);
      case "agent":
        return placeMarkdownFile(ctx, component, ".omp/agent/agents");
      case "command":
        return placeMarkdownFile(ctx, component, ".omp/agent/commands");
      case "instructions":
        return [{ kind: "file", path: ".omp/agent/AGENTS.md", contents: ctx.read(ref) }];
      case "mcp":
        return mcpEntry(ctx, ref, ".omp/agent/mcp.json", ompMcpEntry);
      default:
        return [];
    }
  },
};
