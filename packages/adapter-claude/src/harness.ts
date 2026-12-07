/**
 * Claude Code's CLI and the version line weft's Claude formats (plugin,
 * marketplace, and user config) are verified against. Bump `range` when
 * re-verified against a newer line.
 */
export const CLAUDE_CODE = {
  name: "Claude Code",
  versionCommand: "claude --version",
  range: ">=2.0.0 <3.0.0",
} as const;
