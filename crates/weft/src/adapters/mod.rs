//! One adapter per harness. The registry below is the full set; core only sees the
//! `HarnessAdapter` trait.

pub mod antigravity;
pub mod claude;
pub mod codex;
pub mod copilot;
pub mod cursor;
pub mod generic;
pub mod opencode;
pub mod pi;

use crate::kit::HarnessAdapter;

/// The targets `weft apply` always writes skills to `.agents/skills` for, which Cursor and
/// Antigravity read too.
pub const SHARED_SKILLS_TARGETS: &[&str] = &["codex", "opencode", "pi"];

/// Every build adapter, in the order targets are compiled and reported.
pub struct Registry {
    adapters: Vec<Box<dyn HarnessAdapter>>,
}

impl Registry {
    pub fn get(&self, target: &str) -> Option<&dyn HarnessAdapter> {
        self.adapters
            .iter()
            .find(|a| a.target() == target)
            .map(|a| a.as_ref())
    }

    pub fn targets(&self) -> Vec<&'static str> {
        self.adapters.iter().map(|a| a.target()).collect()
    }
}

/// The deep, full-plugin adapters first, then the skills-only ones.
pub fn registry() -> Registry {
    let generic = [
        ("zed", ".agents", "~/.agents"),
        ("gemini", ".agents", "~/.gemini"),
        ("amp", ".agents", "~/.config/agents"),
        ("aider", ".aider-desk", "~/.aider-desk"),
    ];
    let mut adapters: Vec<Box<dyn HarnessAdapter>> = vec![
        Box::new(claude::Claude),
        Box::new(codex::Codex),
        Box::new(cursor::Cursor),
        Box::new(copilot::Copilot),
        Box::new(opencode::Opencode),
        Box::new(antigravity::Antigravity),
    ];
    for (target, project_root, global_root) in generic {
        adapters.push(Box::new(generic::GenericSkills {
            target,
            project_root,
            global_root,
        }));
    }
    Registry { adapters }
}

/// Every harness `weft apply` can write config for, in the order they're applied.
pub fn config_adapters() -> Vec<Box<dyn crate::kit::config::ConfigAdapter>> {
    vec![
        Box::new(claude::config::ClaudeConfig),
        Box::new(claude::config::ClaudeDesktopConfig),
        Box::new(codex::config::CodexConfig),
        Box::new(cursor::config::CursorConfig),
        Box::new(opencode::config::OpencodeConfig),
        Box::new(pi::config::PiConfig),
        Box::new(pi::config::OmpConfig),
        Box::new(antigravity::config::AntigravityConfig),
    ]
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::schema::TARGETS;

    #[test]
    fn the_adapters_cover_exactly_the_schemas_targets() {
        let mut adapted = BTreeSet::from_iter(registry().targets());
        adapted.extend(config_adapters().iter().map(|a| a.target()));

        assert_eq!(adapted, BTreeSet::from_iter(TARGETS.iter().copied()));
    }
}
