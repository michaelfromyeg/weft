//! Codex CLI: plugins (`.codex-plugin/`) and marketplaces (`.agents/plugins/`).

pub mod agent;
pub mod config;
pub mod import;
pub mod mcp;

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use crate::core::diagnostics::Result;
use crate::kit::frontmatter::{self, Frontmatter};
use crate::kit::{
    Artifact, ArtifactKind, HarnessAdapter, HarnessCompat, InstallMethod, InstallPaths,
    MarketplaceSupport, PluginCli, PluginCtx, ResolvedMarketplace, Scope, author, canonical_events,
    copy_dir, copy_file_or_dir, hooks_file, json_file, place_hook, strings,
};
use crate::path;
use crate::schema::{Component, Plugin};

/// Bump on any change to Codex's plugin, marketplace or sidecar shape (spec §5).
const TARGET_SCHEMA: &str = "codex-plugin/0.175";

/// Codex CLI and the version line weft's Codex formats were verified against: from
/// v0.121 (the marketplace release) through v0.175 (Codex's source and release notes
/// from 0.121 to 0.175; manual install test on 0.174: marketplace add, plugin add, and
/// `codex plugin list`). Bump the ceiling when re-verified.
pub const CODEX_CLI_NAME: &str = "Codex CLI";
pub const CODEX_CLI_VERSION_COMMAND: &str = "codex --version";
pub const CODEX_CLI_RANGE: &str = ">=0.121.0 <0.176.0";

pub const CLI: PluginCli = PluginCli {
    bin: "codex",
    add_marketplace: |source| strings(&["plugin", "marketplace", "add", source]),
    remove_marketplace: |name| strings(&["plugin", "marketplace", "remove", name]),
    // Codex installs with `plugin add` and uninstalls with `plugin remove`.
    install: |plugin, mkt| strings(&["plugin", "add", &format!("{plugin}@{mkt}")]),
    uninstall: |plugin, mkt| strings(&["plugin", "remove", &format!("{plugin}@{mkt}")]),
    scope_args: |_| Vec::new(),
};
pub struct Codex {
    compat: HarnessCompat,
}

impl Default for Codex {
    fn default() -> Self {
        Codex {
            compat: HarnessCompat {
                name: CODEX_CLI_NAME,
                version_command: Some(CODEX_CLI_VERSION_COMMAND),
                range: CODEX_CLI_RANGE,
                marketplace: Some(MarketplaceSupport::Cli(CLI)),
            },
        }
    }
}

/// JavaScript's `.` excludes every line terminator, not just `\n`.
static GITHUB_SOURCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^github:([^/#]+)/([^#]+?)(?:#([^\n\r\x{2028}\x{2029}]+))?$").unwrap()
});
static HTTP_URL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^https?://").unwrap());

/// Map a resolved entry source to Codex's discriminated source object: a GitHub
/// subdirectory becomes `{source: "git-subdir"}` (`path` from the repo root, which Codex
/// requires there), a repository root or git URL `{source: "url"}`, anything else a
/// `./`-relative `{source: "local"}` (Codex 0.175 core-plugins/src/marketplace.rs).
fn codex_source(source: &str) -> Value {
    if let Some(caps) = GITHUB_SOURCE.captures(source) {
        let owner = &caps[1];
        let repo_and_sub = &caps[2];
        let (repo, sub) = repo_and_sub.split_once('/').unwrap_or((repo_and_sub, ""));
        let mut s = Map::new();
        let kind = if sub.is_empty() { "url" } else { "git-subdir" };
        s.insert("source".into(), kind.into());
        s.insert(
            "url".into(),
            format!("https://github.com/{owner}/{repo}.git").into(),
        );
        if !sub.is_empty() {
            s.insert("path".into(), format!("./{sub}").into());
        }
        if let Some(reference) = caps.get(3) {
            s.insert("ref".into(), reference.as_str().into());
        }
        return Value::Object(s);
    }
    if HTTP_URL.is_match(source) || source.ends_with(".git") {
        return json!({ "source": "url", "url": source });
    }
    json!({ "source": "local", "path": crate::kit::dot_relative(source) })
}

/// A skill's SKILL.md frontmatter, so the sidecar can mirror its identity. Empty when
/// there is no SKILL.md or it doesn't parse.
fn skill_frontmatter(ctx: &PluginCtx, reference: &str) -> Option<Frontmatter> {
    let md = ctx.read_string(&format!("{reference}/SKILL.md")).ok()?;
    frontmatter::parse(&md).ok()
}

/// A frontmatter field when it is a string (TypeScript's `typeof x === "string"`).
fn string_field<'a>(fm: Option<&'a Frontmatter>, key: &str) -> Option<&'a str> {
    fm?.get(key).and_then(Value::as_str)
}

/// The per-skill `agents/openai.yaml` sidecar. Shape confirmed in harness-research.md:
/// `interface.{display_name,short_description}`, `policy.allow_implicit_invocation`,
/// `dependencies.tools`. Strings are written as JSON, which YAML reads.
fn skill_sidecar(name: &str, description: &str) -> String {
    let yaml_string = |v: &str| crate::json::to_js_string(&Value::String(v.to_string()));
    [
        "interface:".to_string(),
        format!("  display_name: {}", yaml_string(name)),
        format!("  short_description: {}", yaml_string(description)),
        "policy:".to_string(),
        "  allow_implicit_invocation: true".to_string(),
        "dependencies:".to_string(),
        "  tools: []".to_string(),
        String::new(),
    ]
    .join("\n")
}

impl HarnessAdapter for Codex {
    fn target(&self) -> &'static str {
        "codex"
    }

    fn version(&self) -> &'static str {
        "0.1.0"
    }

    fn target_schema(&self) -> &'static str {
        TARGET_SCHEMA
    }

    fn harness(&self) -> Option<&HarnessCompat> {
        Some(&self.compat)
    }

    fn detect(&self, scope: Scope, cwd: &str) -> InstallPaths {
        let root = match scope {
            Scope::User => path::join2(&crate::core::home(), ".codex"),
            Scope::Project => path::join2(cwd, ".codex"),
        };
        InstallPaths {
            plugins: path::join2(&root, "plugins"),
            root,
        }
    }

    /// Codex installs from a local marketplace through its CLI, for the user only, and
    /// keeps its own copy of the plugin, so an update reinstalls it (verified with
    /// Codex 0.174).
    fn install_method(&self, scope: Scope, _cwd: &str) -> InstallMethod {
        if scope == Scope::Project {
            return InstallMethod::Unsupported(
                "Codex installs plugins for the user only; use --scope user, or `weft apply --scope project` for a project's config",
            );
        }
        InstallMethod::Cli(CLI)
    }

    fn transform(&self, component: &Component, ctx: &PluginCtx) -> Result<Vec<Artifact>> {
        let reference = component.reference();
        let leaf = component.leaf_name();
        match component.kind() {
            "skill" => {
                let mut files = copy_dir(
                    ctx,
                    reference,
                    &format!("skills/{leaf}"),
                    ArtifactKind::Skill,
                )?;
                // A skill that ships its own sidecar keeps it rather than getting a
                // second artifact at the same path.
                let sidecar = format!("skills/{leaf}/agents/openai.yaml");
                if !files.iter().any(|f| f.rel_path == sidecar) {
                    let fm = skill_frontmatter(ctx, reference);
                    let display_name = string_field(fm.as_ref(), "name").unwrap_or(&leaf);
                    let short_description = string_field(fm.as_ref(), "description").unwrap_or("");
                    files.push(Artifact::new(
                        sidecar,
                        skill_sidecar(display_name, short_description),
                        ArtifactKind::Skill,
                    ));
                }
                Ok(files)
            }
            // Codex's plugin loader reads no subagents (through 0.175); `weft apply`
            // places them in `.codex/agents` instead.
            "agent" => {
                ctx.warn(format!(
                    "Codex plugins can't carry subagents; left out {leaf} (use `weft apply` to add it to Codex's config)"
                ));
                Ok(Vec::new())
            }
            // Codex 0.145+ turns a plugin's commands into skills on install, skipping
            // any without a frontmatter description (core-plugins/src/command_migration.rs).
            "command" => {
                let files = copy_file_or_dir(
                    ctx,
                    reference,
                    &format!("commands/{leaf}"),
                    ArtifactKind::Command,
                )?;
                for f in files.iter().filter(|f| f.rel_path.ends_with(".md")) {
                    let md = String::from_utf8_lossy(&f.contents);
                    let described = frontmatter::parse(&md).ok().is_some_and(|fm| {
                        string_field(Some(&fm), "description").is_some_and(|d| !d.trim().is_empty())
                    });
                    if !described {
                        ctx.warn(format!(
                            "Codex skips the command {} because it has no frontmatter description",
                            f.rel_path
                        ));
                    }
                }
                Ok(files)
            }
            // Codex declares hooks in a `hooks/hooks.json` manifest; this per-hook
            // placement is best-effort and not wired into it.
            "hook" => place_hook(ctx, reference),
            "file" => crate::kit::place_file(ctx, reference, ArtifactKind::Hook),
            // A verbatim provenance copy; the runnable config goes into .mcp.json.
            "mcp" => copy_dir(ctx, reference, &format!("mcp/{leaf}"), ArtifactKind::Mcp),
            "passthrough" => Ok(vec![Artifact {
                passthrough: true,
                executable: ctx.is_executable(reference),
                ..Artifact::new(
                    format!("hooks/{}", path::basename(reference)),
                    ctx.read(reference)?,
                    ArtifactKind::Hook,
                )
            }]),
            _ => Ok(Vec::new()),
        }
    }

    fn emit_manifest(&self, plugin: &Plugin, ctx: &PluginCtx) -> Result<Vec<Artifact>> {
        let servers = crate::kit::mcp::servers(ctx, |s| Some(mcp::run_config(s)));
        crate::kit::mcp::warn_user_config(ctx, &servers, "Codex");
        let has_skills = plugin.components.iter().any(|c| c.kind() == "skill");
        let description = plugin.description.as_deref().filter(|d| !d.is_empty());

        let mut manifest = Map::new();
        manifest.insert("name".into(), plugin.name.clone().into());
        manifest.insert("version".into(), plugin.version.clone().into());
        manifest.insert(
            "author".into(),
            author(&plugin.owner.name, plugin.owner.email.as_deref()),
        );
        if let Some(d) = description {
            manifest.insert("description".into(), d.into());
        }
        // Auto-discovery covers the default layout; the explicit paths let Codex find
        // skills and MCP servers without scanning and make the bundle self-describing.
        if has_skills {
            manifest.insert("skills".into(), "./skills/".into());
        }
        if !servers.is_empty() {
            manifest.insert("mcpServers".into(), "./.mcp.json".into());
        }
        let interface = match description {
            Some(d) => json!({ "displayName": plugin.name, "shortDescription": d }),
            None => json!({ "displayName": plugin.name }),
        };
        manifest.insert("interface".into(), interface);
        ctx.merge_native_manifest(&mut manifest);

        // The manifest must live under `.codex-plugin/` (Codex plugin spec, v0.121).
        let mut artifacts = vec![Artifact::new(
            ".codex-plugin/plugin.json",
            json_file(&Value::Object(manifest)),
            ArtifactKind::Manifest,
        )];
        // MCP servers go in a sibling `.mcp.json` that the manifest references. Codex
        // 0.123+ also reads a bare name -> config map, but 0.121 and 0.122 read only
        // the `{"mcpServers": ...}` wrapper (codex-mcp/src/plugin_config.rs).
        if !servers.is_empty() {
            artifacts.push(Artifact::new(
                ".mcp.json",
                json_file(&json!({ "mcpServers": servers })),
                ArtifactKind::Manifest,
            ));
        }
        // Codex loads a plugin's `hooks/hooks.json` in the canonical (Claude Code)
        // format, and sets CLAUDE_PLUGIN_ROOT for its commands (learn.chatgpt.com/docs/
        // plugins/build, Dec 2026).
        crate::kit::warn_mods_unsupported(ctx, "Codex")?;
        artifacts.extend(hooks_file(ctx, canonical_events, &[])?);
        Ok(artifacts)
    }

    fn emit_catalog(&self, marketplace: &ResolvedMarketplace) -> Vec<Artifact> {
        let plugins: Vec<Value> = marketplace
            .entries
            .iter()
            .map(|entry| {
                json!({
                    "name": entry.name,
                    "source": codex_source(&entry.source),
                    // Codex requires a policy; these defaults match its own example
                    // marketplaces.
                    "policy": { "installation": "AVAILABLE", "authentication": "ON_INSTALL" },
                    // Codex requires a category; fall back to a valid default.
                    "category": entry.category.as_deref().filter(|c| !c.is_empty()).unwrap_or("Productivity"),
                })
            })
            .collect();
        let catalog = json!({
            "name": marketplace.name,
            "interface": { "displayName": marketplace.name },
            "plugins": plugins,
        });
        vec![Artifact::new(
            ".agents/plugins/marketplace.json",
            json_file(&catalog),
            ArtifactKind::Catalog,
        )]
    }

    fn importer(&self) -> Option<crate::kit::import::Importer> {
        Some(import::import_codex)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_github_source_with_a_subdir_and_ref_is_a_git_subdir() {
        assert_eq!(
            codex_source("github:acme/tools/plugins/x#v1"),
            json!({
                "source": "git-subdir",
                "url": "https://github.com/acme/tools.git",
                "path": "./plugins/x",
                "ref": "v1"
            })
        );
    }

    #[test]
    fn a_bare_github_repo_is_a_url_source() {
        assert_eq!(
            codex_source("github:acme/tools"),
            json!({ "source": "url", "url": "https://github.com/acme/tools.git" })
        );
    }

    #[test]
    fn a_git_url_is_used_as_is() {
        assert_eq!(
            codex_source("https://example.com/x.git"),
            json!({ "source": "url", "url": "https://example.com/x.git" })
        );
    }

    #[test]
    fn a_relative_source_is_local_and_dot_prefixed() {
        assert_eq!(
            codex_source("plugins/x"),
            json!({ "source": "local", "path": "./plugins/x" })
        );
    }

    #[test]
    fn the_sidecar_quotes_strings_as_json() {
        assert_eq!(
            skill_sidecar("greet", "Says \"hi\"."),
            "interface:\n  display_name: \"greet\"\n  short_description: \"Says \\\"hi\\\".\"\npolicy:\n  allow_implicit_invocation: true\ndependencies:\n  tools: []\n"
        );
    }
}
