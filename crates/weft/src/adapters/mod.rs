//! One adapter per harness. The registry below is the full set; core only sees the
//! `HarnessAdapter` trait.

pub mod claude;
pub mod codex;
pub mod copilot;
pub mod cursor;
pub mod generic;
pub mod opencode;

use crate::kit::HarnessAdapter;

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
        Box::new(claude::Claude::default()),
        Box::new(codex::Codex::default()),
        Box::new(cursor::Cursor::default()),
        Box::new(copilot::Copilot::default()),
        Box::new(opencode::Opencode::default()),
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
        Box::new(claude::config::ClaudeConfig::default()),
        Box::new(claude::config::ClaudeDesktopConfig),
    ]
}
