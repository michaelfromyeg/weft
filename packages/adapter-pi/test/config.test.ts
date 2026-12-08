import type { ConfigCtx } from "@michaelfromyeg/weft-adapter-kit";
import type { Plugin, Scope } from "@michaelfromyeg/weft-schema";
import { describe, expect, it } from "vitest";
import { ompConfig, piConfig } from "../src/index";

/** A ConfigCtx over in-memory plugin files (path -> contents). */
function ctxWith(files: Record<string, string>, scope: Scope = "user"): ConfigCtx {
  const plugin: Plugin = {
    name: "p",
    version: "1.0.0",
    owner: { name: "A", namespace: "com.a" },
    components: [],
  };
  return {
    plugin,
    scope,
    link: false,
    base: "/work/repo",
    home: "/home/me",
    targets: [],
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

describe("piConfig", () => {
  it("writes a remote MCP server to ~/.pi/agent/mcp.json as a bare url", () => {
    const [placed] = piConfig.place(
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
    expect(piConfig.place({ mcp: "mcp/old" }, ctxWith({ "mcp/old/server.json": SSE }))).toEqual([]);
  });

  it("shares ~/.agents/skills with Codex", () => {
    const ctx = ctxWith({ "skills/greet/SKILL.md": "---\nname: greet\n---\n" });

    expect(piConfig.place({ skill: "skills/greet" }, ctx).map((p) => p.path)).toEqual([
      ".agents/skills/greet/SKILL.md",
    ]);
  });

  it("has no place for a sub-agent", () => {
    expect(
      piConfig.place({ agent: "agents/a.md" }, ctxWith({ "agents/a.md": "---\nname: a\n---\n" })),
    ).toEqual([]);
  });
});

describe("ompConfig", () => {
  it("keeps SSE servers, typed the way Claude writes them", () => {
    const [placed] = ompConfig.place({ mcp: "mcp/old" }, ctxWith({ "mcp/old/server.json": SSE }));

    expect(placed).toMatchObject({
      path: ".omp/agent/mcp.json",
      value: { type: "sse", url: "https://old.example/sse" },
    });
  });

  it("places a Markdown sub-agent in ~/.omp/agent/agents", () => {
    const [placed] = ompConfig.place(
      { agent: "agents/a.md" },
      ctxWith({ "agents/a.md": "---\nname: a\n---\n" }),
    );

    expect(placed?.path).toBe(".omp/agent/agents/a.md");
  });
});

describe("piConfig and ompConfig at project scope", () => {
  const TLDRAW = JSON.stringify({
    name: "com.tldraw/tldraw",
    remotes: [{ type: "streamable-http", url: "https://tldraw.example/mcp" }],
  });

  it("puts pi's MCP servers in .pi/mcp.json", () => {
    const ctx = ctxWith({ "mcp/tldraw/server.json": TLDRAW }, "project");

    const placed = piConfig.place({ mcp: "mcp/tldraw" }, ctx);

    expect(placed.map((p) => p.path)).toEqual([".pi/mcp.json"]);
  });

  it("puts omp's skills in .omp/skills", () => {
    const ctx = ctxWith({ "skills/greet/SKILL.md": "---\nname: greet\n---\nHi.\n" }, "project");

    const placed = ompConfig.place({ skill: "skills/greet" }, ctx);

    expect(placed.map((p) => p.path)).toEqual([".omp/skills/greet/SKILL.md"]);
  });

  it("writes both harnesses' instructions to the project's AGENTS.md", () => {
    const ctx = ctxWith({ "AGENTS.md": "Be concise.\n" }, "project");

    const paths = [piConfig, ompConfig].flatMap((a) =>
      a.place({ instructions: "AGENTS.md" }, ctx).map((p) => p.path),
    );

    expect(paths).toEqual(["AGENTS.md", "AGENTS.md"]);
  });
});
