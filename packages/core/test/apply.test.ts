import { execFileSync } from "node:child_process";
import {
  chmodSync,
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readlinkSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { claudeConfig } from "@michaelfromyeg/weft-adapter-claude";
import { codexConfig } from "@michaelfromyeg/weft-adapter-codex";
import { cursorConfig } from "@michaelfromyeg/weft-adapter-cursor";
import { piConfig } from "@michaelfromyeg/weft-adapter-pi";
import { afterAll, describe, expect, it } from "vitest";
import { appliedSources, apply, unapply } from "../src/index";

const dirs: string[] = [];
afterAll(() => {
  for (const d of dirs) rmSync(d, { recursive: true, force: true });
});

function tempDir(prefix: string): string {
  const dir = mkdtempSync(join(tmpdir(), prefix));
  dirs.push(dir);
  return dir;
}

function writeFiles(root: string, files: Record<string, string>): void {
  for (const [rel, contents] of Object.entries(files)) {
    mkdirSync(dirname(join(root, rel)), { recursive: true });
    writeFileSync(join(root, rel), contents);
  }
}

/** A plugin named `dots` (source id `com.me/dots`) with the given components and files. */
function plugin(components: string[], files: Record<string, string>, name = "dots"): string {
  const dir = tempDir("weft-apply-src-");
  writeFiles(dir, {
    "weft.yaml": `name: ${name}\nversion: "1.0.0"\nowner: { name: Me, namespace: com.me }\ncomponents:\n${components.map((c) => `  - ${c}\n`).join("")}`,
    ...files,
  });
  return dir;
}

const read = (path: string) => readFileSync(path, "utf8");
const readJson = (path: string) => JSON.parse(read(path));

const SKILL = "---\nname: greet\ndescription: Greets the user warmly by name.\n---\nSay hi.\n";
const TLDRAW = JSON.stringify({
  name: "com.tldraw/tldraw",
  description: "Draw on a tldraw canvas from the agent.",
  remotes: [{ type: "streamable-http", url: "https://tldraw.example/mcp" }],
});
const AGENT_ENV_HOOK = JSON.stringify({
  hooks: {
    SessionStart: [{ hooks: [{ type: "command", command: "$HOME/bin/agent-env", timeout: 10 }] }],
  },
});

describe("apply: placing each kind", () => {
  it("copies a skill into ~/.claude/skills and the shared ~/.agents/skills", () => {
    const src = plugin(["skill: skills/greet"], { "skills/greet/SKILL.md": SKILL });
    const home = tempDir("weft-home-");

    apply({ pluginDir: src, adapters: [claudeConfig, codexConfig], base: home });

    expect([
      read(join(home, ".claude/skills/greet/SKILL.md")),
      read(join(home, ".agents/skills/greet/SKILL.md")),
    ]).toEqual([SKILL, SKILL]);
  });

  it("installs instructions under each harness's own file name", () => {
    const src = plugin(["instructions: AGENTS.md"], { "AGENTS.md": "Be concise.\n" });
    const home = tempDir("weft-home-");

    apply({ pluginDir: src, adapters: [claudeConfig, codexConfig], base: home });

    expect([read(join(home, ".claude/CLAUDE.md")), read(join(home, ".codex/AGENTS.md"))]).toEqual([
      "Be concise.\n",
      "Be concise.\n",
    ]);
  });

  it("adds an MCP server to ~/.claude.json and keeps the rest of the file", () => {
    const src = plugin(["mcp: mcp/tldraw"], { "mcp/tldraw/server.json": TLDRAW });
    const home = tempDir("weft-home-");
    writeFiles(home, {
      ".claude.json": JSON.stringify({ numStartups: 7, mcpServers: { mine: { command: "x" } } }),
    });

    apply({ pluginDir: src, adapters: [claudeConfig], base: home });

    expect(readJson(join(home, ".claude.json"))).toEqual({
      numStartups: 7,
      mcpServers: {
        mine: { command: "x" },
        tldraw: { type: "http", url: "https://tldraw.example/mcp" },
      },
    });
  });

  it("adds an MCP server table to ~/.codex/config.toml, leaving comments and other tables alone", () => {
    const src = plugin(["mcp: mcp/tldraw"], { "mcp/tldraw/server.json": TLDRAW });
    const home = tempDir("weft-home-");
    writeFiles(home, {
      ".codex/config.toml": '# my settings\nmodel = "gpt-5"\n\n[tui]\ntheme = "dark"\n',
    });

    apply({ pluginDir: src, adapters: [codexConfig], base: home });

    expect(read(join(home, ".codex/config.toml"))).toBe(
      '# my settings\nmodel = "gpt-5"\n\n[tui]\ntheme = "dark"\n\n[mcp_servers.tldraw]\nurl = "https://tldraw.example/mcp"\n',
    );
  });

  it("appends a hook group to ~/.claude/settings.json next to the user's own hooks", () => {
    const src = plugin(["hook: hooks/agent-env.json"], { "hooks/agent-env.json": AGENT_ENV_HOOK });
    const home = tempDir("weft-home-");
    const userGroup = { hooks: [{ type: "command", command: "rex hook" }] };
    writeFiles(home, {
      ".claude/settings.json": JSON.stringify({ hooks: { SessionStart: [userGroup] } }),
    });

    apply({ pluginDir: src, adapters: [claudeConfig], base: home });

    expect(readJson(join(home, ".claude/settings.json")).hooks.SessionStart).toEqual([
      userGroup,
      { hooks: [{ type: "command", command: "$HOME/bin/agent-env", timeout: 10 }] },
    ]);
  });

  it("keeps a skill script executable", () => {
    const src = plugin(["skill: skills/greet"], {
      "skills/greet/SKILL.md": SKILL,
      "skills/greet/run.sh": "#!/bin/sh\necho hi\n",
    });
    chmodSync(join(src, "skills/greet/run.sh"), 0o755);
    const home = tempDir("weft-home-");

    apply({ pluginDir: src, adapters: [claudeConfig], base: home });

    expect(statSync(join(home, ".claude/skills/greet/run.sh")).mode & 0o777).toBe(0o755);
  });

  it("reports a component a harness has no place for", () => {
    const src = plugin(["passthrough: run.sh\n    target: claude\n    kind: script"], {
      "run.sh": "#!/bin/sh\n",
    });
    const home = tempDir("weft-home-");

    const result = apply({ pluginDir: src, adapters: [claudeConfig], base: home });

    expect(result.skipped).toEqual([
      { component: "com.me/dots:run", kind: "passthrough", target: "claude" },
    ]);
  });
});

describe("apply: reconciling with an earlier apply", () => {
  it("does nothing the second time", () => {
    const src = plugin(["skill: skills/greet", "mcp: mcp/tldraw", "hook: hooks/agent-env.json"], {
      "skills/greet/SKILL.md": SKILL,
      "mcp/tldraw/server.json": TLDRAW,
      "hooks/agent-env.json": AGENT_ENV_HOOK,
    });
    const home = tempDir("weft-home-");
    apply({ pluginDir: src, adapters: [claudeConfig, codexConfig], base: home });

    const second = apply({ pluginDir: src, adapters: [claudeConfig, codexConfig], base: home });

    expect(second.actions).toEqual([]);
  });

  it("deletes a skill's files, and its emptied directory, once it is no longer declared", () => {
    const home = tempDir("weft-home-");
    const files = { "skills/greet/SKILL.md": SKILL, "AGENTS.md": "x\n" };
    apply({
      pluginDir: plugin(["skill: skills/greet", "instructions: AGENTS.md"], files),
      adapters: [claudeConfig],
      base: home,
    });

    apply({
      pluginDir: plugin(["instructions: AGENTS.md"], files),
      adapters: [claudeConfig],
      base: home,
    });

    expect(existsSync(join(home, ".claude/skills/greet"))).toBe(false);
  });

  it("removes an MCP server it added once it is no longer declared, keeping the user's", () => {
    const home = tempDir("weft-home-");
    writeFiles(home, {
      ".claude.json": JSON.stringify({ mcpServers: { mine: { command: "x" } } }),
    });
    const files = { "mcp/tldraw/server.json": TLDRAW, "AGENTS.md": "x\n" };
    apply({
      pluginDir: plugin(["mcp: mcp/tldraw", "instructions: AGENTS.md"], files),
      adapters: [claudeConfig],
      base: home,
    });

    apply({
      pluginDir: plugin(["instructions: AGENTS.md"], files),
      adapters: [claudeConfig],
      base: home,
    });

    expect(readJson(join(home, ".claude.json")).mcpServers).toEqual({ mine: { command: "x" } });
  });

  it("removes an undeclared Codex MCP table without touching the rest of config.toml", () => {
    const home = tempDir("weft-home-");
    writeFiles(home, { ".codex/config.toml": 'model = "gpt-5"\n' });
    const files = { "mcp/tldraw/server.json": TLDRAW, "AGENTS.md": "x\n" };
    apply({
      pluginDir: plugin(["mcp: mcp/tldraw", "instructions: AGENTS.md"], files),
      adapters: [codexConfig],
      base: home,
    });

    apply({
      pluginDir: plugin(["instructions: AGENTS.md"], files),
      adapters: [codexConfig],
      base: home,
    });

    expect(read(join(home, ".codex/config.toml"))).toBe('model = "gpt-5"\n');
  });

  it("leaves an undeclared file in place when the user changed it since", () => {
    const home = tempDir("weft-home-");
    const files = { "skills/greet/SKILL.md": SKILL, "AGENTS.md": "x\n" };
    apply({
      pluginDir: plugin(["skill: skills/greet", "instructions: AGENTS.md"], files),
      adapters: [claudeConfig],
      base: home,
    });
    writeFileSync(join(home, ".claude/skills/greet/SKILL.md"), "my edits\n");

    const result = apply({
      pluginDir: plugin(["instructions: AGENTS.md"], files),
      adapters: [claudeConfig],
      base: home,
    });

    expect(result.actions).toEqual([
      {
        op: "keep",
        path: join(home, ".claude/skills/greet/SKILL.md"),
        note: "no longer declared, but changed since weft wrote it",
      },
    ]);
  });

  it("backs up a file it didn't place before replacing it", () => {
    const home = tempDir("weft-home-");
    writeFiles(home, { ".claude/CLAUDE.md": "hand-written\n" });

    apply({
      pluginDir: plugin(["instructions: AGENTS.md"], { "AGENTS.md": "x\n" }),
      adapters: [claudeConfig],
      base: home,
    });

    expect(read(join(home, ".weft/backup/.claude/CLAUDE.md"))).toBe("hand-written\n");
  });

  it("refuses to place what another source already applied", () => {
    const home = tempDir("weft-home-");
    apply({
      pluginDir: plugin(["instructions: AGENTS.md"], { "AGENTS.md": "a\n" }, "one"),
      adapters: [claudeConfig],
      base: home,
    });

    expect(() =>
      apply({
        pluginDir: plugin(["instructions: AGENTS.md"], { "AGENTS.md": "b\n" }, "two"),
        adapters: [claudeConfig],
        base: home,
      }),
    ).toThrow("placement owned by another source");
  });
});

describe("apply: dry run and unapply", () => {
  it("writes nothing in a dry run, but reports what it would do", () => {
    const src = plugin(["instructions: AGENTS.md"], { "AGENTS.md": "x\n" });
    const home = tempDir("weft-home-");

    const result = apply({ pluginDir: src, adapters: [claudeConfig], base: home, dryRun: true });

    expect([
      result.actions,
      existsSync(join(home, ".claude")),
      existsSync(join(home, ".weft")),
    ]).toEqual([[{ op: "write", path: join(home, ".claude/CLAUDE.md") }], false, false]);
  });

  it("unapply removes every placement and forgets the source", () => {
    const src = plugin(["skill: skills/greet", "mcp: mcp/tldraw"], {
      "skills/greet/SKILL.md": SKILL,
      "mcp/tldraw/server.json": TLDRAW,
    });
    const home = tempDir("weft-home-");
    apply({ pluginDir: src, adapters: [claudeConfig], base: home });

    unapply({ id: "com.me/dots", base: home });

    expect([
      existsSync(join(home, ".claude/skills")),
      existsSync(join(home, ".claude.json")),
      appliedSources(home),
    ]).toEqual([false, false, []]);
  });
});

describe("apply: harness versions", () => {
  const tldrawPlugin = () => plugin(["mcp: mcp/tldraw"], { "mcp/tldraw/server.json": TLDRAW });

  it("holds back a placement the installed harness is too old to read", () => {
    const home = tempDir("weft-home-");

    const result = apply({
      pluginDir: tldrawPlugin(),
      adapters: [piConfig],
      base: home,
      harnessVersions: { pi: "0.98.0" },
    });

    expect(result.versionSkips).toEqual([
      {
        component: "com.me/dots:tldraw",
        target: "pi",
        path: join(home, ".pi/agent/mcp.json"),
        needs: "0.99.0",
        have: "0.98.0",
      },
    ]);
  });

  it("still places it when the harness isn't installed, so it works on first launch", () => {
    const home = tempDir("weft-home-");

    apply({ pluginDir: tldrawPlugin(), adapters: [piConfig], base: home });

    expect(readJson(join(home, ".pi/agent/mcp.json")).mcpServers).toEqual({
      tldraw: { url: "https://tldraw.example/mcp" },
    });
  });

  it("reports a harness outside its verified range without failing", () => {
    const home = tempDir("weft-home-");

    const result = apply({
      pluginDir: tldrawPlugin(),
      adapters: [codexConfig],
      base: home,
      harnessVersions: { codex: "0.150.0" },
    });

    expect(result.harnesses).toEqual([
      {
        target: "codex",
        name: "Codex CLI",
        range: ">=0.121.0 <0.140.0",
        version: "0.150.0",
        source: "declared",
        satisfied: false,
      },
    ]);
  });

  it("fails without writing anything under --strict", () => {
    const home = tempDir("weft-home-");

    expect(() =>
      apply({
        pluginDir: tldrawPlugin(),
        adapters: [codexConfig],
        base: home,
        harnessVersions: { codex: "0.150.0" },
        strict: true,
      }),
    ).toThrow("harness versions (--strict)");
    expect(existsSync(join(home, ".codex"))).toBe(false);
  });
});

describe("apply: project scope", () => {
  it("writes the project's own config files", () => {
    const repo = plugin(["instructions: agents/AGENTS.md", "mcp: mcp/tldraw"], {
      "agents/AGENTS.md": "Be concise.\n",
      "mcp/tldraw/server.json": TLDRAW,
    });

    apply({ pluginDir: repo, adapters: [claudeConfig], scope: "project", base: repo });

    expect([
      read(join(repo, "AGENTS.md")),
      read(join(repo, "CLAUDE.md")),
      readJson(join(repo, ".mcp.json")).mcpServers.tldraw,
    ]).toEqual([
      "Be concise.\n",
      "@AGENTS.md\n",
      { type: "http", url: "https://tldraw.example/mcp" },
    ]);
  });

  it("records paths relative to the project, so the ledger can be committed", () => {
    const repo = plugin(["mcp: mcp/tldraw"], { "mcp/tldraw/server.json": TLDRAW });

    apply({ pluginDir: repo, adapters: [claudeConfig], scope: "project", base: repo });

    expect(readJson(join(repo, ".weft/applied.json")).sources["com.me/dots"].placements).toEqual([
      {
        kind: "entry",
        path: ".mcp.json",
        format: "json",
        key: ["mcpServers", "tldraw"],
        value: { type: "http", url: "https://tldraw.example/mcp" },
        targets: ["claude"],
      },
    ]);
  });

  it("leaves the plugin's own AGENTS.md alone when it is also where instructions go", () => {
    const repo = plugin(["instructions: AGENTS.md"], { "AGENTS.md": "Be concise.\n" });
    apply({ pluginDir: repo, adapters: [claudeConfig, codexConfig], scope: "project", base: repo });

    unapply({ id: "com.me/dots", scope: "project", base: repo });

    expect(read(join(repo, "AGENTS.md"))).toBe("Be concise.\n");
  });

  it("refuses to replace a CLAUDE.md that is the instructions' source with an import", () => {
    const repo = plugin(["instructions: CLAUDE.md"], { "CLAUDE.md": "Be concise.\n" });

    expect(() =>
      apply({ pluginDir: repo, adapters: [claudeConfig], scope: "project", base: repo }),
    ).toThrow("placement overwrites a source file");
  });

  it("keeps backups out of the project's commits", () => {
    const repo = plugin(["mcp: mcp/tldraw"], { "mcp/tldraw/server.json": TLDRAW });
    const placed = plugin(["skill: skills/greet"], { "skills/greet/SKILL.md": SKILL });
    writeFiles(repo, { ".claude/skills/greet/SKILL.md": "mine\n" });

    apply({ pluginDir: placed, adapters: [claudeConfig], scope: "project", base: repo });

    expect(read(join(repo, ".weft/.gitignore"))).toBe("backup/\napplied.local.json\n");
  });
});

describe("apply: linking a project's own sources", () => {
  it("links a skill from .claude/skills when the plugin lives in the project", () => {
    const repo = plugin(["skill: skills/greet"], { "skills/greet/SKILL.md": SKILL });

    apply({ pluginDir: repo, adapters: [claudeConfig], scope: "project", base: repo });

    expect(readlinkSync(join(repo, ".claude/skills/greet"))).toBe("../../skills/greet");
  });

  it("links a Markdown agent as a file", () => {
    const repo = plugin(["agent: agents/reviewer.md"], {
      "agents/reviewer.md": "---\nname: reviewer\ndescription: Reviews a diff.\n---\nReview.\n",
    });

    apply({ pluginDir: repo, adapters: [claudeConfig], scope: "project", base: repo });

    expect(readlinkSync(join(repo, ".claude/agents/reviewer.md"))).toBe("../../agents/reviewer.md");
  });

  it("leaves a skill in .agents/skills as the source Codex reads, linking only Claude's copy", () => {
    const repo = plugin(["skill: .agents/skills/greet"], {
      ".agents/skills/greet/SKILL.md": SKILL,
    });

    apply({ pluginDir: repo, adapters: [claudeConfig, codexConfig], scope: "project", base: repo });

    expect([
      lstatSync(join(repo, ".agents/skills/greet")).isDirectory(),
      readlinkSync(join(repo, ".claude/skills/greet")),
    ]).toEqual([true, "../../.agents/skills/greet"]);
  });

  it("changes nothing when .claude/skills is already a symlink to the skills directory", () => {
    const repo = plugin(["skill: .agents/skills/greet"], {
      ".agents/skills/greet/SKILL.md": SKILL,
    });
    mkdirSync(join(repo, ".claude"));
    symlinkSync("../.agents/skills", join(repo, ".claude/skills"));

    const res = apply({ pluginDir: repo, adapters: [claudeConfig], scope: "project", base: repo });

    expect([res.actions, read(join(repo, ".agents/skills/greet/SKILL.md"))]).toEqual([[], SKILL]);
  });

  it("does nothing the second time", () => {
    const repo = plugin(["skill: skills/greet"], { "skills/greet/SKILL.md": SKILL });
    apply({ pluginDir: repo, adapters: [claudeConfig], scope: "project", base: repo });

    const again = apply({
      pluginDir: repo,
      adapters: [claudeConfig],
      scope: "project",
      base: repo,
    });

    expect(again.actions).toEqual([]);
  });

  it("records the link's relative text in the ledger", () => {
    const repo = plugin(["skill: skills/greet"], { "skills/greet/SKILL.md": SKILL });

    apply({ pluginDir: repo, adapters: [claudeConfig], scope: "project", base: repo });

    expect(readJson(join(repo, ".weft/applied.json")).sources["com.me/dots"].placements).toEqual([
      {
        kind: "link",
        path: ".claude/skills/greet",
        target: "../../skills/greet",
        targets: ["claude"],
      },
    ]);
  });

  it("removes the link once the skill is no longer declared", () => {
    const repo = plugin(["skill: skills/greet"], { "skills/greet/SKILL.md": SKILL });
    apply({ pluginDir: repo, adapters: [claudeConfig], scope: "project", base: repo });
    writeFiles(repo, {
      "weft.yaml":
        'name: dots\nversion: "1.0.0"\nowner: { name: Me, namespace: com.me }\ncomponents: []\n',
    });

    apply({ pluginDir: repo, adapters: [claudeConfig], scope: "project", base: repo });

    expect([
      existsSync(join(repo, ".claude")),
      existsSync(join(repo, "skills/greet/SKILL.md")),
    ]).toEqual([false, true]);
  });

  it("backs up a copied skill directory before replacing it with a link", () => {
    const repo = plugin(["skill: skills/greet"], { "skills/greet/SKILL.md": SKILL });
    writeFiles(repo, { ".claude/skills/greet/SKILL.md": "an old copy\n" });

    apply({ pluginDir: repo, adapters: [claudeConfig], scope: "project", base: repo });

    expect([
      readlinkSync(join(repo, ".claude/skills/greet")),
      read(join(repo, ".weft/backup/.claude/skills/greet/SKILL.md")),
    ]).toEqual(["../../skills/greet", "an old copy\n"]);
  });

  it("still copies when the plugin lives outside the project", () => {
    const repo = tempDir("weft-repo-");
    const src = plugin(["skill: skills/greet"], { "skills/greet/SKILL.md": SKILL });

    apply({ pluginDir: src, adapters: [claudeConfig], scope: "project", base: repo });

    expect(lstatSync(join(repo, ".claude/skills/greet")).isDirectory()).toBe(true);
  });
});

describe("apply: nested instructions", () => {
  const NESTED = ['instructions: "**/AGENTS.md"\n    nested: true'];

  it("gives each directory's AGENTS.md a CLAUDE.md that imports it", () => {
    const repo = plugin(NESTED, { "AGENTS.md": "Root.\n", "frontend/AGENTS.md": "Frontend.\n" });

    apply({ pluginDir: repo, adapters: [claudeConfig], scope: "project", base: repo });

    expect([read(join(repo, "CLAUDE.md")), read(join(repo, "frontend/CLAUDE.md"))]).toEqual([
      "@AGENTS.md\n",
      "@AGENTS.md\n",
    ]);
  });

  it("leaves each AGENTS.md where it is for harnesses that read them natively", () => {
    const repo = plugin(NESTED, { "AGENTS.md": "Root.\n", "frontend/AGENTS.md": "Frontend.\n" });

    const res = apply({ pluginDir: repo, adapters: [codexConfig], scope: "project", base: repo });

    expect([res.actions, read(join(repo, "frontend/AGENTS.md"))]).toEqual([[], "Frontend.\n"]);
  });

  it("copies a nested file under another name to its directory's AGENTS.md", () => {
    const repo = plugin(["instructions: infra/agents.md\n    nested: true"], {
      "infra/agents.md": "Infra.\n",
    });

    apply({ pluginDir: repo, adapters: [codexConfig], scope: "project", base: repo });

    expect(read(join(repo, "infra/AGENTS.md"))).toBe("Infra.\n");
  });

  it("has no place for nested instructions at the user scope", () => {
    const src = plugin(["instructions: frontend/AGENTS.md\n    nested: true"], {
      "frontend/AGENTS.md": "Frontend.\n",
    });
    const home = tempDir("weft-home-");

    const res = apply({ pluginDir: src, adapters: [claudeConfig], base: home });

    expect(res.skipped).toEqual([
      { component: "com.me/dots:frontend/AGENTS", kind: "instructions", target: "claude" },
    ]);
  });

  it("removes a directory's CLAUDE.md once its AGENTS.md is deleted", () => {
    const repo = plugin(NESTED, { "AGENTS.md": "Root.\n", "frontend/AGENTS.md": "Frontend.\n" });
    apply({ pluginDir: repo, adapters: [claudeConfig], scope: "project", base: repo });
    rmSync(join(repo, "frontend/AGENTS.md"));

    apply({ pluginDir: repo, adapters: [claudeConfig], scope: "project", base: repo });

    expect(existsSync(join(repo, "frontend/CLAUDE.md"))).toBe(false);
  });
});

describe("apply: Cursor", () => {
  const STOP = JSON.stringify({
    hooks: { Stop: [{ hooks: [{ type: "command", command: "scripts/check.sh" }] }] },
  });

  it("writes a hook into .cursor/hooks.json with the version Cursor requires", () => {
    const repo = plugin(["hook: hooks/stop.json"], { "hooks/stop.json": STOP });

    apply({ pluginDir: repo, adapters: [cursorConfig], scope: "project", base: repo });

    expect(readJson(join(repo, ".cursor/hooks.json"))).toEqual({
      version: 1,
      hooks: { stop: [{ command: "scripts/check.sh" }] },
    });
  });

  it("keeps the version of a hooks.json the user also writes to after unapply", () => {
    const repo = plugin(["hook: hooks/stop.json"], { "hooks/stop.json": STOP });
    const mine = { command: "mesa hook run" };
    writeFiles(repo, {
      ".cursor/hooks.json": JSON.stringify({ version: 1, hooks: { stop: [mine] } }),
    });
    apply({ pluginDir: repo, adapters: [cursorConfig], scope: "project", base: repo });

    unapply({ id: "com.me/dots", scope: "project", base: repo });

    expect(readJson(join(repo, ".cursor/hooks.json"))).toEqual({
      version: 1,
      hooks: { stop: [mine] },
    });
  });

  it("writes a hook only for Claude Code when both are applied, since Cursor runs Claude's hooks", () => {
    const repo = plugin(["hook: hooks/stop.json"], { "hooks/stop.json": STOP });

    apply({
      pluginDir: repo,
      adapters: [claudeConfig, cursorConfig],
      scope: "project",
      base: repo,
    });

    expect([
      existsSync(join(repo, ".cursor/hooks.json")),
      readJson(join(repo, ".claude/settings.json")).hooks.Stop,
    ]).toEqual([false, [{ hooks: [{ type: "command", command: "scripts/check.sh" }] }]]);
  });
});

describe("apply: local scope (one developer's config for a project)", () => {
  const LINEAR = JSON.stringify({
    name: "app.linear/linear",
    description: "Linear issues.",
    remotes: [{ type: "streamable-http", url: "https://mcp.linear.app/mcp" }],
  });
  const PG = JSON.stringify({
    name: "com.me/postgres",
    description: "Query the local database.",
    command: "npx",
    args: ["pg-mcp"],
  });
  const servers = () =>
    plugin(["mcp: mcp/linear", "mcp: mcp/postgres"], {
      "mcp/linear/server.json": LINEAR,
      "mcp/postgres/server.json": PG,
    });

  it("puts a Claude MCP server in Claude's local scope, under the project's path", () => {
    const repo = servers();
    const home = tempDir("weft-home-");

    apply({
      pluginDir: repo,
      adapters: [claudeConfig],
      scope: "local",
      base: repo,
      home,
      only: ["linear"],
    });

    expect(readJson(join(home, ".claude.json")).projects[repo].mcpServers).toEqual({
      linear: { type: "http", url: "https://mcp.linear.app/mcp" },
    });
  });

  it("remembers the selection, so a later apply refreshes the same servers", () => {
    const repo = servers();
    const home = tempDir("weft-home-");
    apply({
      pluginDir: repo,
      adapters: [claudeConfig],
      scope: "local",
      base: repo,
      home,
      only: ["postgres"],
    });

    apply({ pluginDir: repo, adapters: [claudeConfig], scope: "local", base: repo, home });

    expect(Object.keys(readJson(join(home, ".claude.json")).projects[repo].mcpServers)).toEqual([
      "postgres",
    ]);
  });

  it("keeps its ledger out of git", () => {
    const repo = servers();
    const home = tempDir("weft-home-");

    apply({ pluginDir: repo, adapters: [claudeConfig], scope: "local", base: repo, home });

    expect([
      existsSync(join(repo, ".weft/applied.json")),
      read(join(repo, ".weft/.gitignore")),
    ]).toEqual([false, "backup/\napplied.local.json\n"]);
  });

  it("writes Codex's .codex/config.toml when the project git-ignores it", () => {
    const repo = servers();
    writeFiles(repo, { ".gitignore": ".codex/config.toml\n" });
    execFileSync("git", ["init", "-q"], { cwd: repo });

    apply({
      pluginDir: repo,
      adapters: [codexConfig],
      scope: "local",
      base: repo,
      only: ["postgres"],
    });

    expect(read(join(repo, ".codex/config.toml"))).toBe(
      '[mcp_servers.postgres]\ncommand = "npx"\nargs = [ "pg-mcp" ]\n',
    );
  });

  it("skips and explains a Codex server when .codex/config.toml would be committed", () => {
    const repo = servers();
    execFileSync("git", ["init", "-q"], { cwd: repo });

    const res = apply({
      pluginDir: repo,
      adapters: [codexConfig],
      scope: "local",
      base: repo,
      only: ["postgres"],
    });

    expect(res.skipped).toEqual([
      {
        component: "com.me/dots:postgres",
        kind: "mcp",
        target: "codex",
        reason:
          ".codex/config.toml isn't git-ignored, so a per-developer change would be committed",
      },
    ]);
  });

  it("puts a Claude hook in settings.local.json", () => {
    const repo = plugin(["hook: hooks/agent-env.json"], { "hooks/agent-env.json": AGENT_ENV_HOOK });

    apply({ pluginDir: repo, adapters: [claudeConfig], scope: "local", base: repo });

    expect(readJson(join(repo, ".claude/settings.local.json")).hooks.SessionStart).toEqual([
      { hooks: [{ type: "command", command: "$HOME/bin/agent-env", timeout: 10 }] },
    ]);
  });

  it("rejects a component name the plugin doesn't have", () => {
    const repo = servers();

    expect(() =>
      apply({
        pluginDir: repo,
        adapters: [claudeConfig],
        scope: "local",
        base: repo,
        only: ["sentry"],
      }),
    ).toThrow("unknown component");
  });
});

describe("apply: cleaning up after removals", () => {
  it("deletes a hooks file once weft removes the last hook it holds", () => {
    const src = plugin(["hook: hooks/agent-env.json"], { "hooks/agent-env.json": AGENT_ENV_HOOK });
    const home = tempDir("weft-home-");
    apply({ pluginDir: src, adapters: [codexConfig], base: home });

    unapply({ id: "com.me/dots", base: home });

    expect(existsSync(join(home, ".codex/hooks.json"))).toBe(false);
  });

  it("drops an emptied hooks key but keeps the rest of settings.json", () => {
    const src = plugin(["hook: hooks/agent-env.json"], { "hooks/agent-env.json": AGENT_ENV_HOOK });
    const home = tempDir("weft-home-");
    writeFiles(home, { ".claude/settings.json": JSON.stringify({ model: "opus" }) });
    apply({ pluginDir: src, adapters: [claudeConfig], base: home });

    unapply({ id: "com.me/dots", base: home });

    expect(readJson(join(home, ".claude/settings.json"))).toEqual({ model: "opus" });
  });
});

describe("apply: settings", () => {
  const SETTINGS =
    "permissions:\n  mode: bypass\n  deny: [{ shell: rm -rf }]\nmodel: { codex: gpt-6 }\n";

  it("writes Codex's mode keys into config.toml, keeping the user's keys and comments", () => {
    const home = tempDir("weft-home-");
    writeFiles(home, {
      ".codex/config.toml": '# mine\nmodel_verbosity = "low"\n\n[tui]\ntheme = "dark"\n',
    });
    const src = plugin(["settings: settings.yaml"], { "settings.yaml": SETTINGS });

    apply({ pluginDir: src, adapters: [codexConfig], base: home });

    expect(read(join(home, ".codex/config.toml"))).toBe(
      '# mine\nmodel_verbosity = "low"\napproval_policy = "never"\nsandbox_mode = "danger-full-access"\nmodel = "gpt-6"\n\n[tui]\ntheme = "dark"\n',
    );
  });

  it("removes what it set once the settings are unapplied", () => {
    const home = tempDir("weft-home-");
    writeFiles(home, { ".codex/config.toml": 'model_verbosity = "low"\n' });
    const src = plugin(["settings: settings.yaml"], { "settings.yaml": SETTINGS });
    apply({ pluginDir: src, adapters: [codexConfig], base: home });

    unapply({ id: "com.me/dots", base: home });

    expect([
      read(join(home, ".codex/config.toml")),
      existsSync(join(home, ".codex/rules/dots.rules")),
    ]).toEqual(['model_verbosity = "low"\n', false]);
  });

  it("reports what a harness can't express, with the reason", () => {
    const home = tempDir("weft-home-");
    const src = plugin(["settings: settings.yaml"], {
      "settings.yaml": "permissions: { mode: accept-edits }\n",
    });

    const res = apply({ pluginDir: src, adapters: [codexConfig], base: home });

    expect(res.skipped.map((s) => s.reason)).toEqual([
      "permissions.mode accept-edits: Codex has no edits-only mode (workspace-write also runs commands unasked)",
    ]);
  });

  it("rejects a settings file with an unknown permission mode", () => {
    const src = plugin(["settings: settings.yaml"], {
      "settings.yaml": "permissions: { mode: yolo }\n",
    });

    expect(() =>
      apply({ pluginDir: src, adapters: [claudeConfig], base: tempDir("weft-home-") }),
    ).toThrow("validation failed");
  });
});

describe("apply: limited to some targets", () => {
  it("leaves another harness's placements alone", () => {
    const src = plugin(["skill: skills/greet"], { "skills/greet/SKILL.md": SKILL });
    const home = tempDir("weft-home-");
    apply({ pluginDir: src, adapters: [claudeConfig, codexConfig], base: home });

    apply({
      pluginDir: src,
      adapters: [claudeConfig, codexConfig],
      base: home,
      targets: ["codex"],
    });

    expect(read(join(home, ".claude/skills/greet/SKILL.md"))).toBe(SKILL);
  });

  it("still removes what the limited target no longer places", () => {
    const src = plugin(["skill: skills/greet"], { "skills/greet/SKILL.md": SKILL });
    const home = tempDir("weft-home-");
    apply({ pluginDir: src, adapters: [claudeConfig, codexConfig], base: home });
    writeFiles(src, {
      "weft.yaml":
        'name: dots\nversion: "1.0.0"\nowner: { name: Me, namespace: com.me }\ncomponents: []\n',
    });

    apply({
      pluginDir: src,
      adapters: [claudeConfig, codexConfig],
      base: home,
      targets: ["codex"],
    });

    expect([
      existsSync(join(home, ".agents/skills/greet")),
      existsSync(join(home, ".claude/skills/greet/SKILL.md")),
    ]).toEqual([false, true]);
  });

  it("keeps a placement two targets share while one of them still wants it", () => {
    const src = plugin(["skill: skills/greet"], { "skills/greet/SKILL.md": SKILL });
    const home = tempDir("weft-home-");
    apply({ pluginDir: src, adapters: [codexConfig, piConfig], base: home });
    writeFiles(src, {
      "weft.yaml":
        'name: dots\nversion: "1.0.0"\nowner: { name: Me, namespace: com.me }\ncomponents:\n  - skill: skills/greet\n    targets: [pi]\n',
    });

    apply({ pluginDir: src, adapters: [codexConfig, piConfig], base: home, targets: ["codex"] });

    expect(read(join(home, ".agents/skills/greet/SKILL.md"))).toBe(SKILL);
  });
});
