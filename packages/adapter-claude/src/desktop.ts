import {
  type ConfigAdapter,
  type ConfigCtx,
  readMcpServer,
} from "@michaelfromyeg/weft-adapter-kit";
import { kindOf, refOf } from "@michaelfromyeg/weft-schema";

/** Where Claude Desktop keeps its config on this machine, or null where it doesn't run. */
function desktopConfigPath(ctx: ConfigCtx): string | null {
  if (ctx.platform.os === "darwin")
    return "Library/Application Support/Claude/claude_desktop_config.json";
  // On WSL the app is the Windows one, configured under the Windows profile.
  if (ctx.platform.windowsHome)
    return `${ctx.platform.windowsHome}/AppData/Roaming/Claude/claude_desktop_config.json`;
  return null;
}

/**
 * Claude Desktop's local MCP servers, in claude_desktop_config.json. The file
 * takes stdio servers only (remote servers are added as connectors in the
 * app), and on WSL their commands run on Windows, so they must be Windows
 * commands. Desktop has no file-based skills, agents, instructions or hooks.
 */
export const claudeDesktopConfig: ConfigAdapter = {
  target: "claude-desktop",
  name: "Claude Desktop",
  place(component, ctx) {
    if (ctx.scope !== "user" || kindOf(component) !== "mcp") return [];
    const path = desktopConfigPath(ctx);
    const server = readMcpServer(ctx, refOf(component));
    if (!(path && server) || server.launch.transport !== "stdio") return [];
    const { command, args, env } = server.launch;
    const value: Record<string, unknown> = { command, args };
    if (Object.keys(env).length > 0) value.env = env;
    return [{ kind: "entry", path, format: "json", key: ["mcpServers", server.name], value }];
  },
};
