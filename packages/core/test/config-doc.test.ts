import { describe, expect, it } from "vitest";
import { addElement, openConfigDoc, removeElement } from "../src/config-doc";

describe("TOML config docs", () => {
  it("replaces an owned table together with its sub-tables", () => {
    const doc = openConfigDoc(
      "toml",
      '[mcp_servers.x]\ncommand = "old"\n\n[mcp_servers.x.env]\nA = "1"\n\n[tui]\ntheme = "dark"\n',
      "c.toml",
    );

    doc.set(["mcp_servers", "x"], { command: "new" });

    expect(doc.serialize()).toBe('[tui]\ntheme = "dark"\n\n[mcp_servers.x]\ncommand = "new"\n');
  });

  it("finds a table whose header uses a quoted key", () => {
    const doc = openConfigDoc("toml", '[mcp_servers."my.server"]\ncommand = "x"\n', "c.toml");

    doc.unset(["mcp_servers", "my.server"]);

    expect(doc.serialize()).toBe("");
  });

  it("refuses to manage a table defined inline", () => {
    const doc = openConfigDoc("toml", '[mcp_servers]\nx = { command = "y" }\n', "c.toml");

    expect(() => doc.set(["mcp_servers", "x"], { command: "z" })).toThrow(/defined inline/);
  });

  it("rejects a file that isn't valid TOML before editing it", () => {
    expect(() => openConfigDoc("toml", "this is = = not toml", "c.toml")).toThrow();
  });
});

describe("JSON config docs", () => {
  it("drops an array once its last owned element is removed", () => {
    const doc = openConfigDoc(
      "json",
      JSON.stringify({ hooks: { Stop: [{ a: 1 }] }, x: 1 }),
      "s.json",
    );

    removeElement(doc, ["hooks", "Stop"], { a: 1 });

    expect(doc.serialize()).toBe('{\n  "hooks": {},\n  "x": 1\n}\n');
  });

  it("creates the array and its parents when adding to a missing file", () => {
    const doc = openConfigDoc("json", null, "s.json");

    addElement(doc, ["hooks", "Stop"], { a: 1 });

    expect(JSON.parse(doc.serialize())).toEqual({ hooks: { Stop: [{ a: 1 }] } });
  });

  it("rejects a top-level value that isn't an object", () => {
    expect(() => openConfigDoc("json", "[]", "s.json")).toThrow(
      "s.json: expected a JSON object at the top level",
    );
  });
});

describe("TOML scalar keys", () => {
  it("adds a root key before the first table, keeping comments", () => {
    const doc = openConfigDoc(
      "toml",
      '# mine\nmodel = "gpt-5"\n\n[tui]\ntheme = "dark"\n',
      "c.toml",
    );

    doc.set(["approval_policy"], "never");

    expect(doc.serialize()).toBe(
      '# mine\nmodel = "gpt-5"\napproval_policy = "never"\n\n[tui]\ntheme = "dark"\n',
    );
  });

  it("replaces an existing key's line in place", () => {
    const doc = openConfigDoc(
      "toml",
      'model = "gpt-5" # pinned\n\n[tui]\ntheme = "dark"\n',
      "c.toml",
    );

    doc.set(["model"], "gpt-6");

    expect(doc.serialize()).toBe('model = "gpt-6"\n\n[tui]\ntheme = "dark"\n');
  });

  it("adds a key to an existing table's section", () => {
    const doc = openConfigDoc(
      "toml",
      '[shell_environment_policy.set]\nA = "1"\n\n[tui]\nx = 1\n',
      "c.toml",
    );

    doc.set(["shell_environment_policy", "set", "B"], "2");

    expect(doc.serialize()).toBe(
      '[shell_environment_policy.set]\nA = "1"\nB = "2"\n\n[tui]\nx = 1\n',
    );
  });

  it("creates the table when it has no header yet", () => {
    const doc = openConfigDoc("toml", 'model = "gpt-5"\n', "c.toml");

    doc.set(["shell_environment_policy", "set", "A"], "1");

    expect(doc.serialize()).toBe('model = "gpt-5"\n\n[shell_environment_policy.set]\nA = "1"\n');
  });

  it("removes only the key's line", () => {
    const doc = openConfigDoc("toml", 'model = "gpt-5"\napproval_policy = "never"\n', "c.toml");

    doc.unset(["approval_policy"]);

    expect(doc.serialize()).toBe('model = "gpt-5"\n');
  });

  it("refuses a key set through a dotted key elsewhere", () => {
    const doc = openConfigDoc("toml", "sandbox_workspace_write.network_access = true\n", "c.toml");

    expect(() => doc.set(["sandbox_workspace_write", "network_access"], false)).toThrow(
      /plain `key = value` line/,
    );
  });
});

describe("TOML scalar keys before a table", () => {
  it("leaves a blank line before the first table when the root was empty", () => {
    const doc = openConfigDoc("toml", '[tui]\ntheme = "dark"\n', "c.toml");

    doc.set(["sandbox_mode"], "read-only");

    expect(doc.serialize()).toBe('sandbox_mode = "read-only"\n\n[tui]\ntheme = "dark"\n');
  });
});

describe("YAML config docs", () => {
  it("sets a nested key and keeps the user's comments", () => {
    const doc = openConfigDoc("yaml", "# my omp config\ntheme: dark\n", "config.yml");

    doc.set(["tools", "approvalMode"], "write");

    expect(doc.serialize()).toBe("# my omp config\ntheme: dark\ntools:\n  approvalMode: write\n");
  });

  it("removes a key", () => {
    const doc = openConfigDoc("yaml", "theme: dark\ntools:\n  approvalMode: write\n", "config.yml");

    doc.unset(["tools", "approvalMode"]);

    expect(doc.get(["tools", "approvalMode"])).toBe(undefined);
  });
});
