/**
 * Codex CLI and the version line weft's Codex formats are verified against:
 * from v0.121 (the marketplace release) through v0.139 (manual install test:
 * marketplace add + plugin install). Bump the ceiling when re-verified.
 */
export const CODEX_CLI = {
  name: "Codex CLI",
  versionCommand: "codex --version",
  range: ">=0.121.0 <0.140.0",
} as const;
