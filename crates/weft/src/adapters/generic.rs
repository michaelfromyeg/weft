//! A skills-only adapter for directory-convention harnesses that load SKILL.md from a
//! `<root>/skills/<leaf>/` layout (the `.agents` family). Skills are placed flatly,
//! without `plugins/<name>/`, and the richer kinds are left out.

use crate::core::diagnostics::Result;
use crate::kit::{
    Artifact, ArtifactKind, HarnessAdapter, InstallPaths, PluginCtx, ResolvedMarketplace, Scope,
};
use crate::path;
use crate::schema::{Component, Plugin};

pub struct GenericSkills {
    pub target: &'static str,
    /// Project-scope root holding `skills/`, relative to the project.
    pub project_root: &'static str,
    /// User-scope root holding `skills/`, `~`-prefixed.
    pub global_root: &'static str,
}

impl HarnessAdapter for GenericSkills {
    fn target(&self) -> &'static str {
        self.target
    }

    fn version(&self) -> &'static str {
        "1.0.0"
    }

    fn target_schema(&self) -> &'static str {
        "agents-skills/1"
    }

    fn flat(&self) -> bool {
        true
    }

    fn detect(&self, scope: Scope, cwd: &str) -> InstallPaths {
        let root = match scope {
            Scope::User => crate::core::expand_tilde(self.global_root),
            Scope::Project => path::join2(cwd, self.project_root),
        };
        InstallPaths {
            plugins: root.clone(),
            root,
        }
    }

    fn transform(&self, component: &Component, ctx: &PluginCtx) -> Result<Vec<Artifact>> {
        if component.kind() != "skill" {
            return Ok(Vec::new());
        }
        let reference = component.reference();
        let leaf = component.leaf_name();
        ctx.list(reference)
            .into_iter()
            .map(|file| {
                let within = file
                    .strip_prefix(&format!("{reference}/"))
                    .map_or_else(|| file.clone(), String::from);
                Ok(Artifact {
                    executable: ctx.is_executable(&file),
                    ..Artifact::new(
                        format!("skills/{leaf}/{within}"),
                        ctx.read(&file)?,
                        ArtifactKind::Skill,
                    )
                })
            })
            .collect()
    }

    fn emit_manifest(&self, _plugin: &Plugin, _ctx: &PluginCtx) -> Result<Vec<Artifact>> {
        Ok(Vec::new())
    }

    fn emit_catalog(&self, _marketplace: &ResolvedMarketplace) -> Vec<Artifact> {
        Vec::new()
    }
}
