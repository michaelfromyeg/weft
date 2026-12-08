import type { ConfigCtx, Platform } from "@michaelfromyeg/weft-adapter-kit";
import type { Plugin } from "@michaelfromyeg/weft-schema";
import { describe, expect, it } from "vitest";
import { claudeDesktopConfig } from "../src/index";

function ctxOn(platform: Platform, serverJson: unknown): ConfigCtx {
  const plugin: Plugin = {
    name: "p",
    version: "1.0.0",
    owner: { name: "A", namespace: "com.a" },
    components: [],
  };
  return {
    plugin,
    scope: "user",
    link: false,
    base: "/work/repo",
    home: "/home/me",
    targets: [],
    platform,
    read: () => Buffer.from(JSON.stringify(serverJson)),
    files: () => [],
  };
}

const STDIO = { name: "com.me/beeminder", command: "uv", args: ["run", "beeminder"] };

describe("claudeDesktopConfig", () => {
  it("writes to the macOS config under ~/Library", () => {
    const [placed] = claudeDesktopConfig.place({ mcp: "mcp/b" }, ctxOn({ os: "darwin" }, STDIO));

    expect(placed).toEqual({
      kind: "entry",
      path: "Library/Application Support/Claude/claude_desktop_config.json",
      format: "json",
      key: ["mcpServers", "beeminder"],
      value: { command: "uv", args: ["run", "beeminder"] },
    });
  });

  it("writes to the Windows app's config from WSL", () => {
    const [placed] = claudeDesktopConfig.place(
      { mcp: "mcp/b" },
      ctxOn({ os: "linux", windowsHome: "/mnt/c/Users/me" }, STDIO),
    );

    expect(placed && "path" in placed ? placed.path : placed).toBe(
      "/mnt/c/Users/me/AppData/Roaming/Claude/claude_desktop_config.json",
    );
  });

  it("has no place on plain Linux, where the app doesn't run", () => {
    expect(claudeDesktopConfig.place({ mcp: "mcp/b" }, ctxOn({ os: "linux" }, STDIO))).toEqual([]);
  });

  it("has no place for a remote server, which Desktop adds as a connector instead", () => {
    const remote = {
      name: "t",
      remotes: [{ type: "streamable-http", url: "https://t.example/mcp" }],
    };

    expect(claudeDesktopConfig.place({ mcp: "mcp/t" }, ctxOn({ os: "darwin" }, remote))).toEqual(
      [],
    );
  });
});
