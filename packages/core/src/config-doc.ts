import { isDeepStrictEqual } from "node:util";
import type { ConfigFormat } from "@michaelfromyeg/weft-adapter-kit";
import { parse as parseToml, stringify as stringifyToml } from "smol-toml";
import { parseDocument } from "yaml";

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
  if (format === "json") return new JsonDoc(text, path);
  if (format === "yaml") return new YamlDoc(text ?? "", path);
  return new TomlDoc(text ?? "", path);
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
 * TOML editing by line. An owned table (Codex's `[mcp_servers.<name>]`) is
 * removed with its sub-tables and appended freshly rendered; an owned scalar
 * or array (`approval_policy = "never"`) is one `key = value` line in its
 * table's section, replaced in place or added at the section's end.
 * Everything else in the file stays byte-for-byte. A value defined some other
 * way (inline table, dotted key, multi-line) is refused rather than rewritten.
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
    if (!isObject(value)) {
      this.setLine(key, value);
      return;
    }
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
    const current = this.get(key);
    if (current !== undefined && !isObject(current)) {
      const at = this.lineOf(key);
      if (at !== -1) this.lines.splice(at, 1);
      if (this.get(key) !== undefined) throw this.notALine(key);
      return;
    }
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

  private setLine(key: string[], value: unknown): void {
    const leaf = key[key.length - 1] as string;
    const table = key.slice(0, -1);
    const line = stringifyToml({ [leaf]: value }).replace(/\n+$/, "");
    if (line.includes("\n"))
      throw new Error(`${this.path}: ${renderKey(key)} doesn't fit on one line`);
    const at = this.lineOf(key);
    if (at !== -1) this.lines[at] = line;
    else if (this.get(key) === undefined) this.addLine(table, line);
    else throw this.notALine(key);
    this.check(key, value);
  }

  private addLine(table: string[], line: string): void {
    const [start, end] = this.section(table);
    if (start === -1) {
      while (this.lines.length > 0 && this.lines[this.lines.length - 1]?.trim() === "")
        this.lines.pop();
      if (this.lines.length > 0) this.lines.push("");
      this.lines.push(`[${renderKey(table)}]`, line);
      return;
    }
    let insert = end;
    while (insert > start && this.lines[insert - 1]?.trim() === "") insert--;
    this.lines.splice(insert, 0, line);
    // Keep a blank line between the section and the next table's header.
    if (HEADER_RE.test(this.lines[insert + 1] ?? "")) this.lines.splice(insert + 1, 0, "");
  }

  /** The [start, end) line range of a table's own keys; start is -1 when it has no header. Root is the lines before the first header. */
  private section(table: string[]): [number, number] {
    let start = table.length === 0 ? 0 : -1;
    for (let i = 0; i < this.lines.length; i++) {
      const header = HEADER_RE.exec(this.lines[i] ?? "");
      if (!header?.[1]) continue;
      if (start !== -1) return [start, i];
      if (isDeepStrictEqual(splitDottedKey(header[1]), table)) start = i + 1;
    }
    return [start, this.lines.length];
  }

  /** The line holding `leaf = value` for `key`, or -1. */
  private lineOf(key: string[]): number {
    const [start, end] = this.section(key.slice(0, -1));
    if (start === -1) return -1;
    const leaf = key[key.length - 1] as string;
    for (let i = start; i < end; i++) {
      const match = /^\s*("(?:[^"\\]|\\.)*"|'[^']*'|[A-Za-z0-9_-]+)\s*=/.exec(this.lines[i] ?? "");
      if (match?.[1] && isDeepStrictEqual(splitDottedKey(match[1]), [leaf])) return i;
    }
    return -1;
  }

  private notALine(key: string[]): Error {
    return new Error(
      `${this.path}: ${renderKey(key)} isn't a plain \`key = value\` line in its table; rewrite it as one so weft can manage it`,
    );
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

/**
 * YAML editing through the `yaml` library's document model, which keeps
 * comments and the layout of everything weft doesn't touch.
 */
class YamlDoc implements ConfigDoc {
  private readonly doc: ReturnType<typeof parseDocument>;

  constructor(text: string, path: string) {
    this.doc = parseDocument(text);
    if (this.doc.errors.length > 0) throw new Error(`${path}: ${this.doc.errors[0]?.message}`);
    const root = this.doc.toJS();
    if (root !== null && root !== undefined && !isObject(root)) {
      throw new Error(`${path}: expected a mapping at the top level`);
    }
  }

  get(key: string[]): unknown {
    const root = this.doc.toJS() ?? {};
    return getIn(root, key);
  }

  set(key: string[], value: unknown): void {
    if (key.length === 0) return;
    this.doc.setIn(key, this.doc.createNode(value));
  }

  unset(key: string[]): void {
    this.doc.deleteIn(key);
  }

  serialize(): string {
    const root = this.doc.toJS();
    if (root === null || root === undefined || (isObject(root) && Object.keys(root).length === 0))
      return "";
    return this.doc.toString();
  }
}
