//! The compile pipeline (spec §9.1).

use crate::core::diagnostics::{Diagnostic, Diagnostics, Error, Result};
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
            .map(|i| Diagnostic::error(i.path, i.message))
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

/// An emitted artifact tagged with the canonical component it came from.
#[derive(Debug, Clone)]
pub struct TaggedArtifact {
    pub component_id: String,
    pub artifact: crate::kit::Artifact,
}

/// Everything one adapter produced for one plugin.
pub struct TargetOutput<'r> {
    pub target: &'static str,
    pub adapter: &'r dyn crate::kit::HarnessAdapter,
    /// Plugin-root-relative artifacts: components, then the plugin manifest.
    pub artifacts: Vec<TaggedArtifact>,
}

pub struct CompileResult<'r> {
    pub fb: FetchedPlugin,
    /// `{namespace}/{name}`.
    pub id: String,
    /// The components compiled: the piecemeal selection, or all of them.
    pub components: Vec<ResolvedComponent>,
    pub aliases: Vec<(String, String)>,
    pub diagnostics: Diagnostics,
    pub targets: Vec<TargetOutput<'r>>,
}

/// Run each adapter over the plugin (spec §9.1 steps 1-5). Plugin problems are
/// accumulated in `diagnostics`; callers fail closed when there are errors.
pub fn compile<'r>(
    fb: FetchedPlugin,
    registry: &'r crate::adapters::Registry,
    targets: Option<&[String]>,
    only: Option<&[String]>,
    versions: &std::collections::HashMap<String, String>,
) -> Result<CompileResult<'r>> {
    let pass = static_pass(&fb)?;
    let StaticPass {
        id,
        mut diagnostics,
        aliases,
        resolved,
    } = pass;

    let only = only.filter(|o| !o.is_empty());
    if let Some(only) = only {
        let mut seen = Vec::new();
        for leaf in only {
            if seen.contains(leaf) {
                continue;
            }
            seen.push(leaf.clone());
            if !resolved.iter().any(|r| &r.leaf == leaf) {
                let available: Vec<&str> = resolved.iter().map(|r| r.leaf.as_str()).collect();
                diagnostics.error(
                    "only",
                    format!(
                        "component \"{leaf}\" not found; available: {}",
                        available.join(", ")
                    ),
                );
            }
        }
    }
    let selected: Vec<ResolvedComponent> = match only {
        Some(only) => resolved
            .iter()
            .filter(|r| only.contains(&r.leaf))
            .cloned()
            .collect(),
        None => resolved.clone(),
    };
    let mut plugin = fb.plugin.clone();
    if only.is_some() {
        plugin.components = selected.iter().map(|r| r.component.clone()).collect();
    }
    let aliases: Vec<(String, String)> = match only {
        Some(_) => aliases
            .into_iter()
            .filter(|(_, cid)| selected.iter().any(|r| &r.id == cid))
            .collect(),
        None => aliases,
    };

    let all_targets: Vec<String> = registry.targets().iter().map(|t| t.to_string()).collect();
    let requested: Vec<String> = targets.map_or(all_targets, |t| t.to_vec());
    let mut outputs = Vec::new();
    for target in &requested {
        let Some(adapter) = registry.get(target) else {
            if targets.is_some() {
                diagnostics.warn(
                    target,
                    format!("no adapter registered for target \"{target}\""),
                );
            }
            continue;
        };
        let ctx = crate::kit::PluginCtx {
            plugin: &plugin,
            fb: &fb,
            target: adapter.target(),
            harness_version: versions.get(target).cloned(),
            warnings: Default::default(),
        };
        let mut artifacts = Vec::new();
        for rc in &selected {
            if !rc
                .component
                .targets_of(crate::schema::TARGETS)
                .iter()
                .any(|t| t == target)
            {
                continue;
            }
            for mut artifact in adapter.transform(&rc.component, &ctx)? {
                if artifact.kind == crate::kit::ArtifactKind::Agent
                    && let Some(native) = rc.component.native_for(target)
                {
                    artifact.contents = crate::kit::native::merge_into_file(
                        &artifact.rel_path,
                        &artifact.contents,
                        native,
                    )?;
                }
                artifacts.push(TaggedArtifact {
                    component_id: rc.id.clone(),
                    artifact,
                });
            }
        }
        for artifact in adapter.emit_manifest(&plugin, &ctx)? {
            artifacts.push(TaggedArtifact {
                component_id: id.clone(),
                artifact,
            });
        }
        for warning in ctx.warnings.take() {
            diagnostics.warn(target, warning);
        }
        outputs.push(TargetOutput {
            target: adapter.target(),
            adapter,
            artifacts,
        });
    }

    // `fb` keeps every component; only the adapters saw the piecemeal selection.
    Ok(CompileResult {
        fb,
        id,
        components: selected,
        aliases,
        diagnostics,
        targets: outputs,
    })
}

/// `compile`, failing when the plugin has any error.
pub fn compile_checked<'r>(
    fb: FetchedPlugin,
    registry: &'r crate::adapters::Registry,
    targets: Option<&[String]>,
    only: Option<&[String]>,
    versions: &std::collections::HashMap<String, String>,
) -> Result<CompileResult<'r>> {
    let result = compile(fb, registry, targets, only, versions)?;
    result.diagnostics.fail_on_errors("compile failed")?;
    Ok(result)
}

/// A one-entry marketplace wrapping a single plugin, for a plugin's own build.
pub fn synth_marketplace(plugin: &crate::schema::Plugin) -> crate::kit::ResolvedMarketplace {
    let description = plugin.description.clone().filter(|d| !d.is_empty());
    crate::kit::ResolvedMarketplace {
        native: Vec::new(),
        name: plugin.name.clone(),
        owner: plugin.owner.clone(),
        description: description.clone(),
        entries: vec![crate::kit::CatalogEntry {
            name: plugin.name.clone(),
            source: format!("./plugins/{}", plugin.name),
            description,
            version: Some(plugin.version.clone()),
            category: None,
            tags: None,
        }],
    }
}
