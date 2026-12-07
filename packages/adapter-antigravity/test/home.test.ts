import type { HomeCtx } from "@michaelfromyeg/weft-adapter-kit";
import type { Plugin } from "@michaelfromyeg/weft-schema";
import { describe, expect, it } from "vitest";
import { antigravityHome } from "../src/index";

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
    files: () => [],
  };
}

describe("antigravityHome", () => {
  it("names a remote server's address serverUrl, with no transport type", () => {
    const ctx = ctxWith({
      "mcp/tldraw/server.json": JSON.stringify({
        name: "tldraw",
        remotes: [{ type: "streamable-http", url: "https://t.example/mcp" }],
      }),
    });

    const [placed] = antigravityHome.place({ mcp: "mcp/tldraw" }, ctx);

    expect(placed).toEqual({
      kind: "entry",
      path: ".gemini/config/mcp_config.json",
      format: "json",
      key: ["mcpServers", "tldraw"],
      value: { serverUrl: "https://t.example/mcp" },
    });
  });

  it("installs instructions as GEMINI.md", () => {
    const [placed] = antigravityHome.place(
      { instructions: "AGENTS.md" },
      ctxWith({ "AGENTS.md": "Be concise.\n" }),
    );

    expect(placed?.path).toBe(".gemini/GEMINI.md");
  });
});
