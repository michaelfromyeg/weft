import { z } from "zod";

/**
 * One hook handler. Only `command` handlers are portable across harnesses;
 * extra keys (e.g. Codex's `statusMessage`) are kept and passed through to
 * harnesses that accept them.
 */
const HookHandler = z.looseObject({
  type: z.literal("command"),
  command: z.string().min(1),
  /** Seconds. */
  timeout: z.number().positive().optional(),
});

const HookGroup = z.strictObject({
  /** Tool-name pattern for tool events (e.g. "Bash", "Edit|Write"); omit to match all. */
  matcher: z.string().optional(),
  hooks: z.array(HookHandler).min(1),
});

/**
 * The canonical hook format: the `hooks.json` shape Claude Code defined and
 * Codex adopted verbatim, keyed by Claude's event names (SessionStart,
 * PreToolUse, PostToolUse, UserPromptSubmit, Stop, ...). A `hook` component
 * that points at a `.json` file is parsed as this; adapters translate event
 * names for harnesses that spell them differently.
 */
export const HooksFile = z.strictObject({
  $schema: z.string().optional(),
  description: z.string().optional(),
  hooks: z.record(z.string(), z.array(HookGroup).min(1)),
});
export type HooksFile = z.infer<typeof HooksFile>;
export type HookGroup = z.infer<typeof HookGroup>;
