import {
  type ConfigAdapter,
  type McpLaunch,
  parseFrontmatter,
  placeAgentsMd,
  placeFile,
  placeInIgnoredProjectFiles,
  placeTree,
  readHookGroups,
  readMcpServer,
} from "@michaelfromyeg/weft-adapter-kit";
import { kindOf, leafNameOf, refOf } from "@michaelfromyeg/weft-schema";
import { renderAgentToml } from "./agent";
import { CODEX_CLI } from "./harness";
import { codexSettings } from "./settings";

/**
 * Codex's `[mcp_servers.<name>]` table. Codex speaks stdio and streamable
 * HTTP only, so an SSE server has no Codex form.
 */
function codexMcpTable(launch: McpLaunch): Record<string, unknown> | null {
  if (launch.transport === "stdio") {
    const table: Record<string, unknown> = { command: launch.command };
    if (launch.args.length > 0) table.args = launch.args;
    if (Object.keys(launch.env).length > 0) table.env = launch.env;
    return table;
  }
  if (launch.transport === "sse") return null;
  const table: Record<string, unknown> = { url: launch.url };
  if (Object.keys(launch.headers).length > 0) table.http_headers = launch.headers;
  return table;
}

/**
 * Codex's config: skills on the shared .agents/skills path, subagents as TOML
 * in .codex/agents, MCP servers as tables in .codex/config.toml, and hooks in
 * .codex/hooks.json (the same shape as Claude's), under $HOME or a project
 * alike. Instructions are ~/.codex/AGENTS.md or the project's AGENTS.md.
 * Custom prompts (~/.codex/prompts) exist only at user scope.
 */
export const codexConfig: ConfigAdapter = {
  target: "codex",
  name: "Codex",
  harness: CODEX_CLI,
  place(component, ctx) {
    // Codex has no per-developer config file (no config.local.toml), and
    // AGENTS.override.md replaces AGENTS.md rather than adding to it.
    if (ctx.scope === "local") {
      return placeInIgnoredProjectFiles(codexConfig, component, ctx, ["mcp", "hook", "settings"]);
    }
    const ref = refOf(component);
    const leaf = leafNameOf(component);
    switch (kindOf(component)) {
      case "skill":
        return placeTree(ctx, ref, `.agents/skills/${leaf}`);
      case "agent": {
        const files = ctx.files(ref);
        if (files.length !== 1) return [];
        const { data, body } = parseFrontmatter(files[0]?.contents.toString("utf8") ?? "");
        const name = typeof data.name === "string" ? data.name : leaf;
        const description = typeof data.description === "string" ? data.description : "";
        return [
          {
            kind: "file",
            path: `.codex/agents/${leaf}.toml`,
            contents: renderAgentToml(name, description, body),
          },
        ];
      }
      case "command": {
        const files = ctx.files(ref);
        if (ctx.scope !== "user" || files.length !== 1) return [];
        return [placeFile(ctx, ref, `.codex/prompts/${leaf}.md`)];
      }
      case "instructions":
        return placeAgentsMd(component, ctx, ".codex/AGENTS.md");
      case "mcp": {
        const server = readMcpServer(ctx, ref);
        const table = server && codexMcpTable(server.launch);
        if (!(server && table)) return [];
        return [
          {
            kind: "entry",
            path: ".codex/config.toml",
            format: "toml",
            key: ["mcp_servers", server.name],
            value: table,
          },
        ];
      }
      case "hook":
        if (!ref.endsWith(".json")) return [];
        return readHookGroups(ctx, ref).map(([event, group]) => ({
          kind: "element",
          path: ".codex/hooks.json",
          format: "json",
          key: ["hooks", event],
          value: group,
        }));
      case "settings":
        return codexSettings(ctx, ref);
      default:
        return [];
    }
  },
};
