import type { HomeCtx } from "@michaelfromyeg/weft-adapter-kit";
import type { Plugin } from "@michaelfromyeg/weft-schema";
import { describe, expect, it } from "vitest";
import { claudeHome } from "../src/index";

/** A HomeCtx over in-memory plugin files (path -> contents). */
function ctxWith(files: Record<string, string>): HomeCtx {
  const plugin: Plugin = {
    name: "p",
    version: "1.0.0",
    owner: { name: "A", namespace: "com.a" },
    components: [],
  };
  return {
    plugin,
    home: "/home/me",
    platform: { os: "linux" },
    read: (rel) => Buffer.from(files[rel] ?? ""),
    files: (ref) =>
      Object.entries(files)
        .filter(([rel]) => rel === ref || rel.startsWith(`${ref}/`))
        .map(([rel, contents]) => ({
          rel: rel === ref ? (rel.split("/").pop() ?? rel) : rel.slice(ref.length + 1),
          contents: Buffer.from(contents),
          executable: false,
        })),
  };
}

describe("claudeHome", () => {
  it("writes a stdio MCP server the way `claude mcp add-json` does", () => {
    const ctx = ctxWith({
      "mcp/beeminder/server.json": JSON.stringify({
        name: "com.me/beeminder",
        command: "uv",
        args: ["run", "beeminder-mcp"],
        env: { BEEMINDER_USERNAME: "me" },
      }),
    });

    const [placed] = claudeHome.place({ mcp: "mcp/beeminder" }, ctx);

    expect(placed).toEqual({
      kind: "entry",
      path: ".claude.json",
      format: "json",
      key: ["mcpServers", "beeminder"],
      value: {
        type: "stdio",
        command: "uv",
        args: ["run", "beeminder-mcp"],
        env: { BEEMINDER_USERNAME: "me" },
      },
    });
  });

  it("places one hooks-file group per event in settings.json", () => {
    const ctx = ctxWith({
      "hooks/guard.json": JSON.stringify({
        hooks: {
          PreToolUse: [{ matcher: "Bash", hooks: [{ type: "command", command: "guard" }] }],
          Stop: [{ hooks: [{ type: "command", command: "notify" }] }],
        },
      }),
    });

    const placed = claudeHome.place({ hook: "hooks/guard.json" }, ctx);

    expect(placed.map((p) => (p.kind === "element" ? p.key : p.path))).toEqual([
      ["hooks", "PreToolUse"],
      ["hooks", "Stop"],
    ]);
  });

  it("names a single-file agent after its leaf", () => {
    const ctx = ctxWith({ "agents/test-quality.md": "---\nname: test-quality\n---\nGo.\n" });

    const [placed] = claudeHome.place({ agent: "agents/test-quality.md" }, ctx);

    expect(placed?.path).toBe(".claude/agents/test-quality.md");
  });
});
