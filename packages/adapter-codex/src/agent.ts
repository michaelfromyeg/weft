function tomlString(value: string): string {
  return `"${value.replace(/\\/g, "\\\\").replace(/"/g, '\\"')}"`;
}

/** Render a Codex subagent TOML. Multi-line instructions use a basic string. */
export function renderAgentToml(name: string, description: string, instructions: string): string {
  const lines = [`name = ${tomlString(name)}`];
  if (description) lines.push(`description = ${tomlString(description)}`);
  const body = instructions.trim();
  if (body) {
    const escaped = body.replace(/\\/g, "\\\\").replace(/"""/g, '\\"\\"\\"');
    lines.push(`developer_instructions = """\n${escaped}\n"""`);
  }
  return `${lines.join("\n")}\n`;
}
