import type { ApplyScope, ConfigCtx } from "@michaelfromyeg/weft-adapter-kit";
import type { Plugin } from "@michaelfromyeg/weft-schema";
import { describe, expect, it } from "vitest";
import { claudeConfig } from "../src/index";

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

describe("claudeConfig", () => {
  it("writes a stdio MCP server the way `claude mcp add-json` does", () => {
    const ctx = ctxWith({
      "mcp/beeminder/server.json": JSON.stringify({
        name: "com.me/beeminder",
        command: "uv",
        args: ["run", "beeminder-mcp"],
        env: { BEEMINDER_USERNAME: "me" },
      }),
    });

    const [placed] = claudeConfig.place({ mcp: "mcp/beeminder" }, ctx);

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

    const placed = claudeConfig.place({ hook: "hooks/guard.json" }, ctx);

    expect(
      placed.map((p) => (p.kind === "element" ? p.key : "path" in p ? p.path : p.reason)),
    ).toEqual([
      ["hooks", "PreToolUse"],
      ["hooks", "Stop"],
    ]);
  });

  it("names a single-file agent after its leaf", () => {
    const ctx = ctxWith({ "agents/test-quality.md": "---\nname: test-quality\n---\nGo.\n" });

    const [placed] = claudeConfig.place({ agent: "agents/test-quality.md" }, ctx);

    expect(placed && "path" in placed ? placed.path : placed).toBe(
      ".claude/agents/test-quality.md",
    );
  });
});

describe("claudeConfig at project scope", () => {
  it("makes CLAUDE.md an import of AGENTS.md so the instructions live in one file", () => {
    const ctx = ctxWith({ "agents/AGENTS.md": "Be concise.\n" }, "project");

    const placed = claudeConfig.place({ instructions: "agents/AGENTS.md" }, ctx);

    expect(placed).toEqual([
      { kind: "file", path: "AGENTS.md", contents: Buffer.from("Be concise.\n") },
      { kind: "file", path: "CLAUDE.md", contents: "@AGENTS.md\n" },
    ]);
  });

  it("puts MCP servers in the project's .mcp.json", () => {
    const ctx = ctxWith(
      {
        "mcp/tldraw/server.json": JSON.stringify({
          name: "com.tldraw/tldraw",
          remotes: [{ type: "streamable-http", url: "https://tldraw.example/mcp" }],
        }),
      },
      "project",
    );

    const placed = claudeConfig.place({ mcp: "mcp/tldraw" }, ctx);

    expect(placed).toEqual([
      {
        kind: "entry",
        path: ".mcp.json",
        format: "json",
        key: ["mcpServers", "tldraw"],
        value: { type: "http", url: "https://tldraw.example/mcp" },
      },
    ]);
  });
});

describe("claudeConfig settings", () => {
  const SETTINGS = [
    "permissions:",
    "  mode: accept-edits",
    "  allow: [{ shell: git diff }]",
    "  deny: [{ read: ./.env }, { mcp: github/delete_repo }]",
    "model: { claude: claude-opus-5-5 }",
    "env: { CI: '1' }",
    "attribution: false",
    "",
  ].join("\n");

  it("writes mode, rules, model, env and attribution to .claude/settings.json", () => {
    const ctx = ctxWith({ "settings.yaml": SETTINGS }, "project");

    const placed = claudeConfig.place({ settings: "settings.yaml" }, ctx);

    expect(placed.map((p) => ("value" in p ? [p.key.join("."), p.value] : p))).toEqual([
      ["permissions.defaultMode", "acceptEdits"],
      ["permissions.allow", "Bash(git diff)"],
      ["permissions.allow", "Bash(git diff *)"],
      ["permissions.deny", "Read(./.env)"],
      ["permissions.deny", "mcp__github__delete_repo"],
      ["model", "claude-opus-5-5"],
      ["env.CI", "1"],
      ["attribution", false],
    ]);
  });

  it("writes to settings.local.json at the local scope", () => {
    const ctx = ctxWith({ "settings.yaml": "model: { claude: claude-opus-5-5 }\n" }, "local");

    const [placed] = claudeConfig.place({ settings: "settings.yaml" }, ctx);

    expect(placed && "path" in placed ? placed.path : placed).toBe(".claude/settings.local.json");
  });

  it("skips bypass in a project, since Claude reads it only from user settings", () => {
    const ctx = ctxWith({ "settings.yaml": "permissions: { mode: bypass }\n" }, "project");

    expect(claudeConfig.place({ settings: "settings.yaml" }, ctx)).toEqual([
      {
        kind: "skip",
        reason:
          "permissions.mode bypass: Claude Code reads bypassPermissions only from user settings",
      },
    ]);
  });

  it("writes bypass at the user scope", () => {
    const ctx = ctxWith({ "settings.yaml": "permissions: { mode: bypass }\n" }, "user");

    expect(claudeConfig.place({ settings: "settings.yaml" }, ctx)).toEqual([
      {
        kind: "entry",
        path: ".claude/settings.json",
        format: "json",
        key: ["permissions", "defaultMode"],
        value: "bypassPermissions",
      },
    ]);
  });

  it("puts a user-scope effort under the model's own settings", () => {
    const ctx = ctxWith(
      { "settings.yaml": "model: { claude: claude-opus-5-5 }\neffort: high\n" },
      "user",
    );

    const placed = claudeConfig.place({ settings: "settings.yaml" }, ctx);

    expect(placed[1] && "key" in placed[1] ? placed[1].key : placed[1]).toEqual([
      "modelSettings",
      "claude-opus-5-5",
      "effortLevel",
    ]);
  });

  it("skips effort max, which Claude doesn't have", () => {
    const ctx = ctxWith({ "settings.yaml": "effort: max\n" }, "project");

    expect(claudeConfig.place({ settings: "settings.yaml" }, ctx)).toEqual([
      { kind: "skip", reason: "effort max: Claude Code's highest effort level is xhigh" },
    ]);
  });
});
