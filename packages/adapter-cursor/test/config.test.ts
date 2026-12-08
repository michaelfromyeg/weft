import type { ConfigCtx } from "@michaelfromyeg/weft-adapter-kit";
import type { Plugin, Scope, Target } from "@michaelfromyeg/weft-schema";
import { describe, expect, it } from "vitest";
import { cursorConfig } from "../src/index";

/** A ConfigCtx over in-memory plugin files (path -> contents). */
function ctxWith(
  files: Record<string, string>,
  opts: { scope?: Scope; targets?: Target[]; link?: boolean } = {},
): ConfigCtx {
  const plugin: Plugin = {
    name: "p",
    version: "1.0.0",
    owner: { name: "A", namespace: "com.a" },
    components: [],
  };
  return {
    plugin,
    scope: opts.scope ?? "project",
    link: opts.link ?? false,
    base: "/work/repo",
    home: "/home/me",
    targets: opts.targets ?? ["cursor"],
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

const STOP_HOOK = JSON.stringify({
  hooks: { Stop: [{ hooks: [{ type: "command", command: "scripts/check.sh", timeout: 120 }] }] },
});

describe("cursorConfig", () => {
  it("writes a stdio MCP server to .cursor/mcp.json", () => {
    const ctx = ctxWith({
      "mcp/pg/server.json": JSON.stringify({ name: "com.a/pg", command: "npx", args: ["pg-mcp"] }),
    });

    expect(cursorConfig.place({ mcp: "mcp/pg" }, ctx)).toEqual([
      {
        kind: "entry",
        path: ".cursor/mcp.json",
        format: "json",
        key: ["mcpServers", "pg"],
        value: { command: "npx", args: ["pg-mcp"] },
      },
    ]);
  });

  it("writes a remote MCP server with no type key", () => {
    const ctx = ctxWith({
      "mcp/linear/server.json": JSON.stringify({
        name: "com.a/linear",
        remotes: [{ type: "streamable-http", url: "https://mcp.linear.app/mcp" }],
      }),
    });

    const [placement] = cursorConfig.place({ mcp: "mcp/linear" }, ctx);

    expect(placement && "value" in placement ? placement.value : null).toEqual({
      url: "https://mcp.linear.app/mcp",
    });
  });

  it("translates a Stop hook to Cursor's stop event, dropping the handler type", () => {
    const ctx = ctxWith({ "hooks/stop.json": STOP_HOOK });

    expect(cursorConfig.place({ hook: "hooks/stop.json" }, ctx)).toEqual([
      {
        kind: "entry",
        path: ".cursor/hooks.json",
        format: "json",
        key: ["version"],
        value: 1,
        shared: true,
      },
      {
        kind: "element",
        path: ".cursor/hooks.json",
        format: "json",
        key: ["hooks", "stop"],
        value: { command: "scripts/check.sh", timeout: 120 },
      },
    ]);
  });

  it("renames Claude tool names in a tool matcher", () => {
    const ctx = ctxWith({
      "hooks/guard.json": JSON.stringify({
        hooks: {
          PreToolUse: [{ matcher: "Bash|Edit|Write", hooks: [{ type: "command", command: "g" }] }],
        },
      }),
    });

    const placements = cursorConfig.place({ hook: "hooks/guard.json" }, ctx);

    expect(placements[1] && "value" in placements[1] ? placements[1].value : null).toEqual({
      command: "g",
      matcher: "Shell|Write",
    });
  });

  it("has no place for a hook on an event Cursor doesn't have", () => {
    const ctx = ctxWith({
      "hooks/notify.json": JSON.stringify({
        hooks: { Notification: [{ hooks: [{ type: "command", command: "say hi" }] }] },
      }),
    });

    expect(cursorConfig.place({ hook: "hooks/notify.json" }, ctx)).toEqual([]);
  });

  it("leaves hooks to Claude Code's settings when Claude is applied too, since Cursor runs those", () => {
    const ctx = ctxWith({ "hooks/stop.json": STOP_HOOK }, { targets: ["claude", "cursor"] });

    expect(cursorConfig.place({ hook: "hooks/stop.json" }, ctx)).toEqual([]);
  });

  it("still places a hook that targets only Cursor when Claude is applied", () => {
    const ctx = ctxWith({ "hooks/stop.json": STOP_HOOK }, { targets: ["claude", "cursor"] });

    expect(cursorConfig.place({ hook: "hooks/stop.json", targets: ["cursor"] }, ctx)).toHaveLength(
      2,
    );
  });

  it("places a skill on the shared .agents/skills path when no other target does", () => {
    const ctx = ctxWith({ "skills/greet/SKILL.md": "hi" }, { link: true });

    expect(cursorConfig.place({ skill: "skills/greet" }, ctx)).toEqual([
      { kind: "link", path: ".agents/skills/greet", source: "skills/greet" },
    ]);
  });

  it("skips a skill Codex already places in .agents/skills", () => {
    const ctx = ctxWith({ "skills/greet/SKILL.md": "hi" }, { targets: ["codex", "cursor"] });

    expect(cursorConfig.place({ skill: "skills/greet" }, ctx)).toEqual([]);
  });

  it("copies a command even when linking, as Cursor's support for linked commands is unknown", () => {
    const ctx = ctxWith({ "commands/deslop.md": "Remove slop.\n" }, { link: true });

    expect(cursorConfig.place({ command: "commands/deslop.md" }, ctx)).toEqual([
      { kind: "file", path: ".cursor/commands/deslop.md", contents: Buffer.from("Remove slop.\n") },
    ]);
  });

  it("places nested instructions in their directory's AGENTS.md", () => {
    const ctx = ctxWith({ "frontend/agents.md": "Frontend.\n" });

    expect(cursorConfig.place({ instructions: "frontend/agents.md", nested: true }, ctx)).toEqual([
      { kind: "file", path: "frontend/AGENTS.md", contents: Buffer.from("Frontend.\n") },
    ]);
  });

  it("has no place for instructions at the user scope, where rules live in Cursor's settings", () => {
    const ctx = ctxWith({ "AGENTS.md": "Be concise.\n" }, { scope: "user" });

    expect(cursorConfig.place({ instructions: "AGENTS.md" }, ctx)).toEqual([]);
  });
});

describe("cursorConfig settings", () => {
  it("writes the CLI's approval mode at the user scope", () => {
    const ctx = ctxWith({ "settings.yaml": "permissions: { mode: auto }\n" }, { scope: "user" });

    expect(cursorConfig.place({ settings: "settings.yaml" }, ctx)).toEqual([
      {
        kind: "entry",
        path: ".cursor/cli-config.json",
        format: "json",
        key: ["approvalMode"],
        value: "auto-review",
      },
    ]);
  });

  it("skips a mode in a project, where Cursor doesn't read one", () => {
    const ctx = ctxWith({ "settings.yaml": "permissions: { mode: auto }\n" });

    expect(cursorConfig.place({ settings: "settings.yaml" }, ctx)).toEqual([
      {
        kind: "skip",
        reason:
          "permissions.mode auto: Cursor's approval mode is user-wide (the editor's is set in its UI)",
      },
    ]);
  });

  it("allows a command in the editor's allowlist, and skips it for the CLI when it has arguments", () => {
    const ctx = ctxWith({ "settings.yaml": "permissions:\n  allow: [{ shell: git diff }]\n" });

    expect(cursorConfig.place({ settings: "settings.yaml" }, ctx)).toEqual([
      {
        kind: "element",
        path: ".cursor/permissions.json",
        format: "json",
        key: ["terminalAllowlist"],
        value: "git diff",
      },
      {
        kind: "skip",
        reason:
          'permissions.allow {"shell":"git diff"}: Cursor\'s CLI matches one-word commands only',
      },
    ]);
  });

  it("denies a path for the CLI in the project's cli.json", () => {
    const ctx = ctxWith({ "settings.yaml": "permissions:\n  deny: [{ read: .env }]\n" });

    expect(cursorConfig.place({ settings: "settings.yaml" }, ctx)).toEqual([
      {
        kind: "element",
        path: ".cursor/cli.json",
        format: "json",
        key: ["permissions", "deny"],
        value: "Read(.env)",
      },
    ]);
  });
});
