/** One component identified for aliasing: its bare leaf name and full id. */
export interface AliasInput {
  id: string;
  leaf: string;
  /**
   * The component kind. Harnesses keep each kind in its own namespace (a skill
   * and a sub-agent may share a name), so a leaf collides only within a kind.
   */
  kind?: string;
}

export interface AliasResult {
  /** Bare leaf name -> fully-qualified id. */
  aliases: Record<string, string>;
  /** True same-scope collisions: one leaf claimed by multiple ids. */
  collisions: Array<{ leaf: string; ids: string[] }>;
}

/**
 * Bare name when unambiguous (spec §9.4). A leaf used by exactly one component
 * gets the bare alias; a leaf shared by several is surfaced as a collision for
 * the caller to resolve (prompt interactively, or error non-interactively).
 * Never silently last-wins.
 */
export function resolveAliases(components: AliasInput[]): AliasResult {
  const byLeaf = new Map<string, AliasInput[]>();
  for (const c of components) {
    const group = byLeaf.get(c.leaf) ?? [];
    group.push(c);
    byLeaf.set(c.leaf, group);
  }

  const aliases: Record<string, string> = {};
  const collisions: AliasResult["collisions"] = [];
  for (const [leaf, group] of byLeaf) {
    const ids = new Set(group.map((c) => c.id));
    const sameKindTwice = new Set(group.map((c) => c.kind)).size < group.length;
    if (ids.size === 1 && !sameKindTwice) aliases[leaf] = group[0]?.id as string;
    else collisions.push({ leaf, ids: group.map((c) => c.id).sort() });
  }
  return { aliases, collisions };
}
