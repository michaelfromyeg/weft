import type { HomeCtx } from "@michaelfromyeg/weft-adapter-kit";
import type { Plugin } from "@michaelfromyeg/weft-schema";
import { describe, expect, it } from "vitest";
import { ompHome, piHome } from "../src/index";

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

const SSE = JSON.stringify({
  name: "old",
  remotes: [{ type: "sse", url: "https://old.example/sse" }],
});
const HTTP = JSON.stringify({
  name: "com.linear/linear",
  remotes: [{ type: "streamable-http", url: "https://mcp.linear.app/mcp" }],
});

describe("piHome", () => {
  it("writes a remote MCP server to ~/.pi/agent/mcp.json as a bare url", () => {
    const [placed] = piHome.place(
      { mcp: "mcp/linear" },
      ctxWith({ "mcp/linear/server.json": HTTP }),
    );

    expect(placed).toEqual({
      kind: "entry",
      path: ".pi/agent/mcp.json",
      format: "json",
      key: ["mcpServers", "linear"],
      value: { url: "https://mcp.linear.app/mcp" },
      minVersion: "0.99.0",
    });
  });

  it("has no place for an SSE server, which pi doesn't speak", () => {
    expect(piHome.place({ mcp: "mcp/old" }, ctxWith({ "mcp/old/server.json": SSE }))).toEqual([]);
  });

  it("shares ~/.agents/skills with Codex", () => {
    const ctx = ctxWith({ "skills/greet/SKILL.md": "---\nname: greet\n---\n" });

    expect(piHome.place({ skill: "skills/greet" }, ctx).map((p) => p.path)).toEqual([
      ".agents/skills/greet/SKILL.md",
    ]);
  });

  it("has no place for a sub-agent", () => {
    expect(
      piHome.place({ agent: "agents/a.md" }, ctxWith({ "agents/a.md": "---\nname: a\n---\n" })),
    ).toEqual([]);
  });
});

describe("ompHome", () => {
  it("keeps SSE servers, typed the way Claude writes them", () => {
    const [placed] = ompHome.place({ mcp: "mcp/old" }, ctxWith({ "mcp/old/server.json": SSE }));

    expect(placed).toMatchObject({
      path: ".omp/agent/mcp.json",
      value: { type: "sse", url: "https://old.example/sse" },
    });
  });

  it("places a Markdown sub-agent in ~/.omp/agent/agents", () => {
    const [placed] = ompHome.place(
      { agent: "agents/a.md" },
      ctxWith({ "agents/a.md": "---\nname: a\n---\n" }),
    );

    expect(placed?.path).toBe(".omp/agent/agents/a.md");
  });
});
