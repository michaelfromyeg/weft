import type { ApplyScope, ConfigCtx } from "@michaelfromyeg/weft-adapter-kit";
import type { Plugin } from "@michaelfromyeg/weft-schema";
import { describe, expect, it } from "vitest";
import { antigravityConfig } from "../src/index";

/** A ConfigCtx over in-memory plugin files (path -> contents). */
function ctxWith(files: Record<string, string>, scope: ApplyScope = "user"): ConfigCtx {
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
    files: () => [],
  };
}

describe("antigravityConfig", () => {
  it("names a remote server's address serverUrl, with no transport type", () => {
    const ctx = ctxWith({
      "mcp/tldraw/server.json": JSON.stringify({
        name: "tldraw",
        remotes: [{ type: "streamable-http", url: "https://t.example/mcp" }],
      }),
    });

    const [placed] = antigravityConfig.place({ mcp: "mcp/tldraw" }, ctx);

    expect(placed).toEqual({
      kind: "entry",
      path: ".gemini/config/mcp_config.json",
      format: "json",
      key: ["mcpServers", "tldraw"],
      value: { serverUrl: "https://t.example/mcp" },
    });
  });

  it("installs instructions as GEMINI.md", () => {
    const [placed] = antigravityConfig.place(
      { instructions: "AGENTS.md" },
      ctxWith({ "AGENTS.md": "Be concise.\n" }),
    );

    expect(placed && "path" in placed ? placed.path : placed).toBe(".gemini/GEMINI.md");
  });
});

describe("antigravityConfig at project scope", () => {
  it("places nothing, since only the user's ~/.gemini config is managed", () => {
    const ctx = ctxWith({ "AGENTS.md": "Be concise.\n" }, "project");

    const placed = antigravityConfig.place({ instructions: "AGENTS.md" }, ctx);

    expect(placed).toEqual([]);
  });
});

describe("antigravityConfig settings", () => {
  it("writes bypass as accept-edits plus always-proceed", () => {
    const ctx = ctxWith({ "settings.yaml": "permissions: { mode: bypass }\n" });

    const placed = antigravityConfig.place({ settings: "settings.yaml" }, ctx);

    expect(placed.map((p) => ("value" in p ? [p.key.join("."), p.value] : p))).toEqual([
      ["agentMode", "accept-edits"],
      ["toolPermission", "always-proceed"],
    ]);
  });

  it("skips an allowed domain, which Antigravity would widen to its subdomains", () => {
    const ctx = ctxWith({ "settings.yaml": "permissions:\n  allow: [{ fetch: github.com }]\n" });

    expect(antigravityConfig.place({ settings: "settings.yaml" }, ctx)).toEqual([
      {
        kind: "skip",
        reason:
          'permissions.allow {"fetch":"github.com"}: Antigravity would match more than the rule says (paths are whole directories, domains include subdomains)',
      },
    ]);
  });
});
