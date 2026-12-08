import type { ApplyScope, ConfigCtx } from "@michaelfromyeg/weft-adapter-kit";
import type { Plugin } from "@michaelfromyeg/weft-schema";
import { describe, expect, it } from "vitest";
import { codexConfig } from "../src/index";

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

describe("codexConfig", () => {
  it("renders a Markdown subagent as Codex TOML", () => {
    const ctx = ctxWith({
      "agents/reviewer.md":
        "---\nname: reviewer\ndescription: Reviews diffs.\n---\nReview the diff.\n",
    });

    const [placed] = codexConfig.place({ agent: "agents/reviewer.md" }, ctx);

    expect(placed).toEqual({
      kind: "file",
      path: ".codex/agents/reviewer.toml",
      contents:
        'name = "reviewer"\ndescription = "Reviews diffs."\ndeveloper_instructions = """\nReview the diff.\n"""\n',
    });
  });

  it("launches an npm-packaged MCP server through npx, with its declared env", () => {
    const ctx = ctxWith({
      "mcp/weather/server.json": JSON.stringify({
        name: "com.acme/weather",
        packages: [
          {
            registryType: "npm",
            identifier: "@acme/weather",
            version: "1.2.0",
            environmentVariables: [{ name: "UNITS", default: "metric" }],
          },
        ],
      }),
    });

    const [placed] = codexConfig.place({ mcp: "mcp/weather" }, ctx);

    expect(placed).toEqual({
      kind: "entry",
      path: ".codex/config.toml",
      format: "toml",
      key: ["mcp_servers", "weather"],
      value: { command: "npx", args: ["-y", "@acme/weather@1.2.0"], env: { UNITS: "metric" } },
    });
  });

  it("has no place for an SSE-only MCP server", () => {
    const ctx = ctxWith({
      "mcp/old/server.json": JSON.stringify({
        name: "old",
        remotes: [{ type: "sse", url: "https://old.example/sse" }],
      }),
    });

    expect(codexConfig.place({ mcp: "mcp/old" }, ctx)).toEqual([]);
  });
});

describe("codexConfig at project scope", () => {
  it("writes instructions to the project's AGENTS.md", () => {
    const ctx = ctxWith({ "agents/AGENTS.md": "Be concise.\n" }, "project");

    const placed = codexConfig.place({ instructions: "agents/AGENTS.md" }, ctx);

    expect(placed).toEqual([
      { kind: "file", path: "AGENTS.md", contents: Buffer.from("Be concise.\n") },
    ]);
  });

  it("has no place for custom prompts, which Codex reads only from ~/.codex/prompts", () => {
    const ctx = ctxWith({ "commands/ship.md": "Ship it.\n" }, "project");

    const placed = codexConfig.place({ command: "commands/ship.md" }, ctx);

    expect(placed).toEqual([]);
  });
});

describe("codexConfig settings", () => {
  it("writes bypass as never plus danger-full-access", () => {
    const ctx = ctxWith({ "settings.yaml": "permissions: { mode: bypass }\n" });

    const placed = codexConfig.place({ settings: "settings.yaml" }, ctx);

    expect(placed.map((p) => ("value" in p ? [p.key.join("."), p.value] : p))).toEqual([
      ["approval_policy", "never"],
      ["sandbox_mode", "danger-full-access"],
    ]);
  });

  it("skips accept-edits, which Codex can't express without also running commands", () => {
    const ctx = ctxWith({ "settings.yaml": "permissions: { mode: accept-edits }\n" });

    expect(codexConfig.place({ settings: "settings.yaml" }, ctx)).toEqual([
      {
        kind: "skip",
        reason:
          "permissions.mode accept-edits: Codex has no edits-only mode (workspace-write also runs commands unasked)",
      },
    ]);
  });

  it("writes ask and deny command rules to a rules file named for the plugin", () => {
    const ctx = ctxWith({
      "settings.yaml": "permissions:\n  ask: [{ shell: git push }]\n  deny: [{ shell: rm -rf }]\n",
    });

    expect(codexConfig.place({ settings: "settings.yaml" }, ctx)).toEqual([
      {
        kind: "file",
        path: ".codex/rules/p.rules",
        contents:
          '# Written by weft from com.a/p.\nprefix_rule(pattern = ["git", "push"], decision = "prompt")\nprefix_rule(pattern = ["rm", "-rf"], decision = "forbidden")\n',
      },
    ]);
  });

  it("doesn't write allow rules, which in Codex escape the sandbox", () => {
    const ctx = ctxWith({ "settings.yaml": "permissions:\n  allow: [{ shell: git diff }]\n" });

    expect(codexConfig.place({ settings: "settings.yaml" }, ctx)).toEqual([
      {
        kind: "skip",
        reason:
          'permissions.allow {"shell":"git diff"}: a Codex allow rule runs the command outside the sandbox, so it isn\'t written',
      },
    ]);
  });

  it("sets env for spawned commands under shell_environment_policy.set", () => {
    const ctx = ctxWith({ "settings.yaml": "env: { CI: '1' }\n" });

    const [placed] = codexConfig.place({ settings: "settings.yaml" }, ctx);

    expect(placed && "key" in placed ? placed.key : placed).toEqual([
      "shell_environment_policy",
      "set",
      "CI",
    ]);
  });
});
