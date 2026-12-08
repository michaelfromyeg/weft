//! The compile pipeline (spec §9.1).

use crate::core::diagnostics::{Diagnostics, Error, Result};
use crate::core::loader::{FetchedPlugin, load_plugin_dir};
use crate::core::namespace::{AliasInput, resolve_aliases};
use crate::core::validate::validate_plugin;
use crate::core::version::check_min_version;
use crate::schema::{Component, ParseIssue, fqid};

/// A component with its fully-qualified id.
#[derive(Debug, Clone)]
pub struct ResolvedComponent {
    pub id: String,
    pub leaf: String,
    pub kind: &'static str,
    pub component: Component,
}

/// What the static pass found: the plugin id, diagnostics, aliases and components.
pub struct StaticPass {
    pub id: String,
    pub diagnostics: Diagnostics,
    /// Bare leaf -> fully-qualified id.
    pub aliases: Vec<(String, String)>,
    pub resolved: Vec<ResolvedComponent>,
}

/// Steps 1-4 shared by `compile` and `lint`: min-version, static validation, ids and
/// aliases. No adapters run, so this is the "is this plugin valid?" pass.
pub fn static_pass(fb: &FetchedPlugin) -> Result<StaticPass> {
    let mut diagnostics = Diagnostics::default();
    let plugin = &fb.plugin;
    let id = plugin.id();
    if let Some(err) = check_min_version(plugin.weft_min_version.as_deref()) {
        diagnostics.error("weft_min_version", err);
    }
    validate_plugin(fb, &mut diagnostics)?;
    let resolved: Vec<ResolvedComponent> = plugin
        .components
        .iter()
        .map(|component| {
            let leaf = component.leaf_name();
            ResolvedComponent {
                id: fqid(&plugin.owner.namespace, &plugin.name, &leaf),
                leaf,
                kind: component.kind(),
                component: component.clone(),
            }
        })
        .collect();
    let inputs: Vec<AliasInput> = resolved
        .iter()
        .map(|r| AliasInput {
            id: &r.id,
            leaf: &r.leaf,
            kind: r.kind,
        })
        .collect();
    let out = resolve_aliases(&inputs);
    for (leaf, ids) in &out.collisions {
        diagnostics.error(
            &format!("components.{leaf}"),
            format!(
                "ambiguous component name \"{leaf}\": {}; qualify or choose which keeps the bare alias",
                ids.join(" vs ")
            ),
        );
    }
    Ok(StaticPass {
        id,
        diagnostics,
        aliases: out.aliases,
        resolved,
    })
}

pub fn issues_to_error(message: String, issues: Vec<ParseIssue>) -> Error {
    Error::compile(
        message,
        issues
            .into_iter()
            .map(|i| crate::core::diagnostics::Diagnostic {
                severity: crate::core::diagnostics::Severity::Error,
                location: i.path,
                message: i.message,
            })
            .collect(),
    )
}

/// Load a plugin, or fail with every issue.
pub fn load_or_fail(plugin_dir: &str) -> Result<FetchedPlugin> {
    load_plugin_dir(plugin_dir)
        .map_err(|issues| issues_to_error(format!("failed to load plugin in {plugin_dir}"), issues))
}

/// Load and statically validate a plugin without running any adapter.
pub fn lint(plugin_dir: &str) -> Result<(FetchedPlugin, StaticPass)> {
    let fb = load_or_fail(plugin_dir)?;
    let pass = static_pass(&fb)?;
    Ok((fb, pass))
}
