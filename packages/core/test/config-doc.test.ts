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
