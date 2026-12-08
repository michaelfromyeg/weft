import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { refOf } from "@michaelfromyeg/weft-schema";
import { afterAll, describe, expect, it } from "vitest";
import { loadPluginDir } from "../src/index";

const dirs: string[] = [];
afterAll(() => {
  for (const d of dirs) rmSync(d, { recursive: true, force: true });
});

const SKILL = (name: string) =>
  `---\nname: ${name}\ndescription: The ${name} skill.\n---\nDo it.\n`;

function pluginDir(components: string[], files: Record<string, string>): string {
  const dir = mkdtempSync(join(tmpdir(), "weft-globs-"));
  dirs.push(dir);
  const all = {
    "weft.yaml": `name: dots\nversion: "1.0.0"\nowner: { name: Me, namespace: com.me }\ncomponents:\n${components.map((c) => `  - ${c}\n`).join("")}`,
    ...files,
  };
  for (const [rel, contents] of Object.entries(all)) {
    mkdirSync(dirname(join(dir, rel)), { recursive: true });
    writeFileSync(join(dir, rel), contents);
  }
  return dir;
}

function refs(dir: string): string[] {
  const loaded = loadPluginDir(dir);
  if (!loaded.ok) throw new Error(loaded.issues.map((i) => i.message).join("\n"));
  return loaded.value.plugin.components.map(refOf);
}

describe("loading a plugin with glob paths", () => {
  it("expands a skill pattern into one component per matching directory", () => {
    const dir = pluginDir(['skill: ".agents/skills/*"'], {
      ".agents/skills/review/SKILL.md": SKILL("review"),
      ".agents/skills/verify/SKILL.md": SKILL("verify"),
      ".agents/skills/verify/scripts/run.sh": "echo\n",
    });

    expect(refs(dir)).toEqual([".agents/skills/review", ".agents/skills/verify"]);
  });

  it("expands an instructions pattern into every matching file, at any depth", () => {
    const dir = pluginDir(['instructions: "**/AGENTS.md"\n    nested: true'], {
      "AGENTS.md": "Root.\n",
      "frontend/AGENTS.md": "Frontend.\n",
      "frontend/e2e/AGENTS.md": "E2E.\n",
      "frontend/README.md": "Not instructions.\n",
    });

    expect(refs(dir)).toEqual(["AGENTS.md", "frontend/AGENTS.md", "frontend/e2e/AGENTS.md"]);
  });

  it("skips files git ignores in a git checkout", () => {
    const dir = pluginDir(['instructions: "**/AGENTS.md"\n    nested: true'], {
      ".gitignore": ".venv/\n",
      "AGENTS.md": "Root.\n",
      ".venv/lib/pkg/AGENTS.md": "A vendored package's own.\n",
    });
    execFileSync("git", ["init", "-q"], { cwd: dir });

    expect(refs(dir)).toEqual(["AGENTS.md"]);
  });

  it("skips node_modules outside a git checkout", () => {
    const dir = pluginDir(['instructions: "**/AGENTS.md"\n    nested: true'], {
      "AGENTS.md": "Root.\n",
      "node_modules/pkg/AGENTS.md": "A dependency's own.\n",
    });

    expect(refs(dir)).toEqual(["AGENTS.md"]);
  });

  it("fails to load when a pattern matches nothing", () => {
    const dir = pluginDir(['skill: "skills/*"'], {});

    const loaded = loadPluginDir(dir);

    expect(loaded.ok ? [] : loaded.issues.map((i) => i.message)).toEqual([
      '"skills/*" matches no files',
    ]);
  });
});

describe("loading a plugin with default targets", () => {
  it("gives components without their own targets the plugin's", () => {
    const dir = pluginDir([], {
      ".agents/skills/review/SKILL.md": SKILL("review"),
      "deslop.md": "Remove slop.\n",
    });
    writeFileSync(
      join(dir, "weft.yaml"),
      `name: dots\nversion: "1.0.0"\nowner: { name: Me, namespace: com.me }\ntargets: [claude, codex]\ncomponents:\n  - skill: ".agents/skills/*"\n  - command: deslop.md\n    targets: [claude]\n`,
    );

    const loaded = loadPluginDir(dir);

    expect(
      loaded.ok
        ? loaded.value.plugin.components.map((c) => ("targets" in c ? c.targets : null))
        : loaded,
    ).toEqual([["claude", "codex"], ["claude"]]);
  });
});
