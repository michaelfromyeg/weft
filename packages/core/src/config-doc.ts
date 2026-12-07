import { isDeepStrictEqual } from "node:util";
import type { ConfigFormat } from "@michaelfromyeg/weft-adapter-kit";
import { parse as parseToml, stringify as stringifyToml } from "smol-toml";

/**
 * A config file weft edits in place: one the harness (or the user) also
 * writes, so weft changes only the keys it owns and keeps everything else,
 * including TOML comments and layout outside the tables it touches.
 */
export interface ConfigDoc {
  get(key: string[]): unknown;
  set(key: string[], value: unknown): void;
  unset(key: string[]): void;
  serialize(): string;
}

export function openConfigDoc(format: ConfigFormat, text: string | null, path: string): ConfigDoc {
  return format === "json" ? new JsonDoc(text, path) : new TomlDoc(text ?? "", path);
}

/** Whether `array` (the value at some key) holds an element deep-equal to `value`. */
export function hasElement(doc: ConfigDoc, key: string[], value: unknown): boolean {
  const current = doc.get(key);
  return Array.isArray(current) && current.some((e) => isDeepStrictEqual(e, value));
}

/** Append `value` to the array at `key`, creating the array if absent. */
export function addElement(doc: ConfigDoc, key: string[], value: unknown): void {
  const current = doc.get(key);
  doc.set(key, [...(Array.isArray(current) ? current : []), value]);
}

/** Remove every element deep-equal to `value`; drop the array when it empties. */
export function removeElement(doc: ConfigDoc, key: string[], value: unknown): void {
  const current = doc.get(key);
  if (!Array.isArray(current)) return;
  const kept = current.filter((e) => !isDeepStrictEqual(e, value));
  if (kept.length === 0) doc.unset(key);
  else doc.set(key, kept);
}

type JsonObject = Record<string, unknown>;

const isObject = (v: unknown): v is JsonObject =>
  typeof v === "object" && v !== null && !Array.isArray(v);

function getIn(root: unknown, key: string[]): unknown {
  let node = root;
  for (const k of key) {
    if (!isObject(node)) return undefined;
    node = node[k];
  }
  return node;
}

class JsonDoc implements ConfigDoc {
  private root: JsonObject;

  constructor(text: string | null, path: string) {
    if (text === null || text.trim() === "") {
      this.root = {};
      return;
    }
    const parsed: unknown = JSON.parse(text);
    if (!isObject(parsed)) throw new Error(`${path}: expected a JSON object at the top level`);
    this.root = parsed;
  }

  get(key: string[]): unknown {
    return getIn(this.root, key);
  }

  set(key: string[], value: unknown): void {
    let node = this.root;
    for (const k of key.slice(0, -1)) {
      if (!isObject(node[k])) node[k] = {};
      node = node[k] as JsonObject;
    }
    node[key[key.length - 1] as string] = value;
  }

  unset(key: string[]): void {
    const parent = getIn(this.root, key.slice(0, -1));
    if (isObject(parent)) delete parent[key[key.length - 1] as string];
  }

  serialize(): string {
    return `${JSON.stringify(this.root, null, 2)}\n`;
  }
}

const HEADER_RE = /^\s*\[(?!\[)(.+?)\]\s*(#.*)?$/;
const BARE_KEY_RE = /^[A-Za-z0-9_-]+$/;

/** Split a TOML dotted key (`a."b.c".d`) into its parts. */
function splitDottedKey(text: string): string[] {
  const parts: string[] = [];
  const PART_RE = /\s*(?:"((?:[^"\\]|\\.)*)"|'([^']*)'|([A-Za-z0-9_-]+))\s*(?:\.|$)/y;
  let match: RegExpExecArray | null = PART_RE.exec(text);
  while (match && match[0].length > 0) {
    const [, basic, literal, bare] = match;
    parts.push(basic === undefined ? (literal ?? bare ?? "") : JSON.parse(`"${basic}"`));
    match = PART_RE.exec(text);
  }
  return parts;
}

const startsWith = (key: string[], prefix: string[]) =>
  prefix.length <= key.length && prefix.every((p, i) => key[i] === p);

/**
 * TOML editing by table: weft owns whole `[a.b]` tables (e.g. Codex's
 * `[mcp_servers.<name>]`), so it removes the table's lines (and its
 * sub-tables) and appends a freshly rendered one. Everything else in the file
 * stays byte-for-byte. Owned values must be tables declared with headers;
 * anything else is refused rather than silently rewritten.
 */
class TomlDoc implements ConfigDoc {
  private lines: string[];

  constructor(
    text: string,
    private readonly path: string,
  ) {
    parseToml(text); // fail early on a file we can't safely edit
    this.lines = text === "" ? [] : text.replace(/\n$/, "").split("\n");
  }

  get(key: string[]): unknown {
    const value = getIn(parseToml(this.lines.join("\n")), key);
    // smol-toml builds null-prototype objects; compare as plain JSON values.
    return value === undefined ? undefined : JSON.parse(JSON.stringify(value));
  }

  set(key: string[], value: unknown): void {
    if (!isObject(value))
      throw new Error(`${this.path}: can only own TOML tables (${key.join(".")})`);
    this.unset(key);
    let nested: JsonObject = value;
    for (const k of [...key].reverse()) nested = { [k]: nested };
    const block = stringifyToml(nested).replace(/\n+$/, "").split("\n");
    while (this.lines.length > 0 && this.lines[this.lines.length - 1]?.trim() === "")
      this.lines.pop();
    if (this.lines.length > 0) this.lines.push("");
    this.lines.push(...block);
    this.check(key, value);
  }

  unset(key: string[]): void {
    const kept: string[] = [];
    let dropping = false;
    for (const line of this.lines) {
      const header = HEADER_RE.exec(line);
      if (header?.[1]) dropping = startsWith(splitDottedKey(header[1]), key);
      if (!dropping) kept.push(line);
    }
    while (kept.length > 0 && kept[kept.length - 1]?.trim() === "") kept.pop();
    this.lines = kept;
    if (this.get(key) !== undefined) {
      throw new Error(
        `${this.path}: ${renderKey(key)} is defined inline, not as a [table]; move it to its own table so weft can manage it`,
      );
    }
  }

  serialize(): string {
    return this.lines.length === 0 ? "" : `${this.lines.join("\n")}\n`;
  }

  private check(key: string[], value: unknown): void {
    if (!isDeepStrictEqual(this.get(key), value)) {
      throw new Error(`${this.path}: writing ${renderKey(key)} did not round-trip`);
    }
  }
}

function renderKey(key: string[]): string {
  return key.map((k) => (BARE_KEY_RE.test(k) ? k : JSON.stringify(k))).join(".");
}
