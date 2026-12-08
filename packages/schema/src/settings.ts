import { z } from "zod";
import { Target } from "./plugin";

/**
 * A command prefix: literal words, no shell metacharacters. Each harness
 * matches "this command plus any arguments" in its own syntax.
 */
const CommandPrefix = z
  .string()
  .regex(
    /^[A-Za-z0-9_./:@=+-]+( [A-Za-z0-9_./:@=+-]+)*$/,
    "a command prefix is literal words separated by single spaces, with no shell metacharacters",
  );

/** One permission rule, by what it matches; each harness renders it in its own syntax. */
export const PermissionRule = z.union([
  z.strictObject({ shell: CommandPrefix }),
  z.strictObject({ read: z.string().min(1) }),
  z.strictObject({ edit: z.string().min(1) }),
  z.strictObject({ fetch: z.string().regex(/^[a-z0-9.-]+$/i, "a domain, e.g. docs.github.com") }),
  z.strictObject({
    mcp: z.string().regex(/^[^/\s]+\/[^/\s]+$/, 'an MCP "server/tool", tool may be *'),
  }),
]);
export type PermissionRule = z.infer<typeof PermissionRule>;

/**
 * How much the agent may do without asking:
 * - ask: reads run; edits and commands with side effects need approval.
 * - accept-edits: workspace file edits run too; commands, network and MCP still ask.
 * - auto: the harness's own reviewer decides, and risky actions ask.
 * - bypass: nothing asks (deny rules still apply where the harness has them).
 */
export const PermissionMode = z.enum(["ask", "accept-edits", "auto", "bypass"]);
export type PermissionMode = z.infer<typeof PermissionMode>;

export const Effort = z.enum(["low", "medium", "high", "xhigh", "max"]);
export type Effort = z.infer<typeof Effort>;

/**
 * Agent settings common across harnesses, the file a `settings` component
 * points at. Each adapter writes what its harness can express with the same
 * (or stricter) meaning, and reports the rest as skipped.
 */
export const Settings = z.strictObject({
  permissions: z
    .strictObject({
      mode: PermissionMode.optional(),
      allow: z.array(PermissionRule).optional(),
      ask: z.array(PermissionRule).optional(),
      deny: z.array(PermissionRule).optional(),
    })
    .optional(),
  /** Model ids aren't portable, so each harness names its own. */
  model: z.partialRecord(Target, z.string().min(1)).optional(),
  effort: Effort.optional(),
  /** Environment variables for the agent's commands. */
  env: z.record(z.string().regex(/^[A-Za-z_][A-Za-z0-9_]*$/), z.string()).optional(),
  /** `false` stops harnesses crediting themselves in commits and PRs. */
  attribution: z.literal(false).optional(),
  /** Native keys per harness, written as given into its settings file. */
  passthrough: z.partialRecord(Target, z.record(z.string(), z.unknown())).optional(),
});
export type Settings = z.infer<typeof Settings>;
