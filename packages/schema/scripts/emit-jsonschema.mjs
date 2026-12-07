// Writes a JSON Schema per canonical file into dist/schemas/, so the published
// package serves them (e.g. via unpkg) as `$schema` targets for editors and
// validators. Runs after tsup, from the built bundle, with plain node.
import { mkdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { allJsonSchemas } from "../dist/index.js";

const outDir = join(dirname(fileURLToPath(import.meta.url)), "..", "dist", "schemas");
mkdirSync(outDir, { recursive: true });

for (const [name, schema] of Object.entries(allJsonSchemas())) {
  const file = join(outDir, `${name.replace(/\./g, "-")}.schema.json`);
  writeFileSync(file, `${JSON.stringify(schema, null, 2)}\n`);
}
