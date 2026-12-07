import {
  type HomeAdapter,
  type McpLaunch,
  placeTree,
  readMcpServer,
} from "@michaelfromyeg/weft-adapter-kit";
import { kindOf, leafNameOf, refOf } from "@michaelfromyeg/weft-schema";

/**
 * Antigravity's mcp_config.json entry. A remote server's address is
 * `serverUrl` (it rejects `url`/`httpUrl`), with no transport `type`.
 */
function antigravityMcpEntry(launch: McpLaunch): Record<string, unknown> {
  if (launch.transport === "stdio") {
    const entry: Record<string, unknown> = { command: launch.command, args: launch.args };
    if (Object.keys(launch.env).length > 0) entry.env = launch.env;
    return entry;
  }
  const entry: Record<string, unknown> = { serverUrl: launch.url };
  if (Object.keys(launch.headers).length > 0) entry.headers = launch.headers;
  return entry;
}

/**
 * Google Antigravity's user config, under ~/.gemini: GEMINI.md, skills in
 * skills/, and MCP servers in config/mcp_config.json (shared by the IDE and
 * the agy CLI). Antigravity has no file-based sub-agents, commands or hooks.
 */
export const antigravityHome: HomeAdapter = {
  target: "antigravity",
  name: "Antigravity",
  place(component, ctx) {
    const ref = refOf(component);
    switch (kindOf(component)) {
      case "skill":
        return placeTree(ctx, ref, `.gemini/skills/${leafNameOf(component)}`);
      case "instructions":
        return [{ kind: "file", path: ".gemini/GEMINI.md", contents: ctx.read(ref) }];
      case "mcp": {
        const server = readMcpServer(ctx, ref);
        if (!server) return [];
        return [
          {
            kind: "entry",
            path: ".gemini/config/mcp_config.json",
            format: "json",
            key: ["mcpServers", server.name],
            value: antigravityMcpEntry(server.launch),
          },
        ];
      }
      default:
        return [];
    }
  },
};
