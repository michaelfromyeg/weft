//! Bare aliases for components (spec §9.4): a leaf used by exactly one component may be
//! used without its namespace; a shared leaf is a collision, never last-wins.

/// One component identified for aliasing.
pub struct AliasInput<'a> {
    pub id: &'a str,
    pub leaf: &'a str,
    /// Harnesses keep each kind apart (a skill and a sub-agent may share a name), so a
    /// leaf collides only within a kind.
    pub kind: &'a str,
}

#[derive(Debug, Default, PartialEq)]
pub struct Aliases {
    /// Bare leaf -> fully-qualified id, in first-use order.
    pub aliases: Vec<(String, String)>,
    /// Leaves claimed by several components, with their (sorted) ids.
    pub collisions: Vec<(String, Vec<String>)>,
}

pub fn resolve_aliases(components: &[AliasInput]) -> Aliases {
    let mut groups: Vec<(&str, Vec<&AliasInput>)> = Vec::new();
    for c in components {
        match groups.iter_mut().find(|(leaf, _)| *leaf == c.leaf) {
            Some((_, group)) => group.push(c),
            None => groups.push((c.leaf, vec![c])),
        }
    }
    let mut out = Aliases::default();
    for (leaf, group) in groups {
        let mut kinds: Vec<&str> = group.iter().map(|c| c.kind).collect();
        kinds.sort();
        kinds.dedup();
        let one_id = group.iter().all(|c| c.id == group[0].id);
        if one_id && kinds.len() == group.len() {
            out.aliases
                .push((leaf.to_string(), group[0].id.to_string()));
        } else {
            let mut ids: Vec<String> = group.iter().map(|c| c.id.to_string()).collect();
            ids.sort();
            out.collisions.push((leaf.to_string(), ids));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_unique_leaf_gets_a_bare_alias() {
        let out = resolve_aliases(&[AliasInput {
            id: "a/p:x",
            leaf: "x",
            kind: "skill",
        }]);
        assert_eq!(out.aliases, [("x".to_string(), "a/p:x".to_string())]);
    }

    #[test]
    fn a_skill_and_an_agent_may_share_a_leaf() {
        let out = resolve_aliases(&[
            AliasInput {
                id: "a/p:x",
                leaf: "x",
                kind: "skill",
            },
            AliasInput {
                id: "a/p:x",
                leaf: "x",
                kind: "agent",
            },
        ]);
        assert_eq!(out.collisions, []);
    }

    #[test]
    fn two_of_one_kind_collide() {
        let out = resolve_aliases(&[
            AliasInput {
                id: "a/p:x",
                leaf: "x",
                kind: "skill",
            },
            AliasInput {
                id: "a/p:x",
                leaf: "x",
                kind: "skill",
            },
        ]);
        assert_eq!(
            out.collisions,
            [(
                "x".to_string(),
                vec!["a/p:x".to_string(), "a/p:x".to_string()]
            )]
        );
    }
}
