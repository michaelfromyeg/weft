import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { afterAll, describe, expect, it } from "vitest";
import { lint } from "../src/index";

const dirs: string[] = [];
afterAll(() => {
  for (const d of dirs) rmSync(d, { recursive: true, force: true });
});

/** Write a plugin with the given weft.yaml components block and files; return its dir. */
function pluginWith(components: string, files: Record<string, string>): string {
  const dir = mkdtempSync(join(tmpdir(), "weft-validate-"));
  dirs.push(dir);
  writeFileSync(
    join(dir, "weft.yaml"),
    `name: p\nversion: "1.0.0"\nowner: { name: A, namespace: com.a }\ncomponents:\n${components}`,
  );
  for (const [rel, contents] of Object.entries(files)) {
    mkdirSync(dirname(join(dir, rel)), { recursive: true });
    writeFileSync(join(dir, rel), contents);
  }
  return dir;
}

const SESSION_START_HOOK = JSON.stringify({
  hooks: {
    SessionStart: [{ hooks: [{ type: "command", command: "echo hi", timeout: 10 }] }],
  },
});

describe("instructions components", () => {
  it("accepts a Markdown file", () => {
    const dir = pluginWith("  - instructions: AGENTS.md\n", { "AGENTS.md": "# Be concise\n" });

    expect(lint(dir).diagnostics.errors).toEqual([]);
  });

  it("rejects a directory", () => {
    const dir = pluginWith("  - instructions: rules\n", { "rules/a.md": "# A\n" });

    expect(lint(dir).diagnostics.errors.map((d) => d.message)).toEqual([
      'instructions "rules" must be a Markdown file, not a directory',
    ]);
  });
});

describe("hooks files", () => {
  it("accepts the canonical hooks.json shape", () => {
    const dir = pluginWith("  - hook: hooks/env.json\n", { "hooks/env.json": SESSION_START_HOOK });

    expect(lint(dir).diagnostics.errors).toEqual([]);
  });

  it("rejects a handler with no command", () => {
    const bad = JSON.stringify({ hooks: { SessionStart: [{ hooks: [{ type: "command" }] }] } });
    const dir = pluginWith("  - hook: hooks/env.json\n", { "hooks/env.json": bad });

    expect(lint(dir).diagnostics.errors.map((d) => d.where)).toEqual([
      "components[0].hook.hooks.SessionStart.0.hooks.0.command",
    ]);
  });

  it("rejects unparseable JSON", () => {
    const dir = pluginWith("  - hook: hooks/env.json\n", { "hooks/env.json": "{ nope" });

    expect(lint(dir).diagnostics.errors[0]?.message).toMatch(/^hooks file is not valid JSON/);
  });

  it("leaves a non-JSON hook script unvalidated (copied verbatim in plugin mode)", () => {
    const dir = pluginWith("  - hook: hooks/run.sh\n", { "hooks/run.sh": "#!/bin/sh\n" });

    expect(lint(dir).diagnostics.errors).toEqual([]);
  });
});
