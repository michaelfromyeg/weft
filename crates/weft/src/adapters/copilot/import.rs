//! `weft import --from copilot`: a GitHub Copilot plugin or marketplace back into
//! weft's model.

use serde_json::{Value, json};

use crate::core::diagnostics::Result;
use crate::core::fsx;
use crate::js;
use crate::kit::import::{
    Components, ImportOptions, ImportResult, description, dir_name, marketplace, mcp_servers,
    owner, plugin_source, read_file, read_json, run_config_server, scalar_string, subdirs_with,
};
use crate::kit::{Artifact, ArtifactKind};
use crate::path;

/// Copilot's four plugin.json locations, in search order (harness-research.md, Copilot).
const MANIFEST_PATHS: [&[&str]; 4] = [
    &["plugin.json"],
    &[".plugin", "plugin.json"],
    &[".github", "plugin", "plugin.json"],
    &[".claude-plugin", "plugin.json"],
];

/// A manifest `author`/`owner`, which Copilot also allows as a bare name.
fn person(raw: Option<&Value>) -> Option<Value> {
    match raw {
        Some(Value::String(name)) => Some(json!({ "name": name })),
        other => other.cloned(),
    }
}

fn import_plugin(dir: &str, manifest: &Value, namespace: &str) -> Result<ImportResult> {
    let mut parts = Components::default();
    parts.add_skills(dir)?;
    // Copilot agents are agents/<name>.agent.md.
    parts.add_files(dir, "agents", ".agent.md", "agent", ArtifactKind::Agent)?;
    parts.add_files(dir, "commands", ".md", "command", ArtifactKind::Command)?;

    // Prefer a verbatim mcp/<leaf>/server.json (a weft-built plugin carries one); only
    // without an mcp/ dir is it reconstructed from the native run config.
    let mcp_dir = path::join2(dir, "mcp");
    if fsx::exists(&mcp_dir) {
        for leaf in subdirs_with(&mcp_dir, "server.json")? {
            let contents = read_file(&path::join(&[&mcp_dir, &leaf, "server.json"]))?;
            let file = Artifact::new(
                format!("mcp/{leaf}/server.json"),
                contents,
                ArtifactKind::Mcp,
            );
            parts.add_mcp(&leaf, vec![file]);
        }
    } else {
        for (server_name, cfg) in mcp_servers(dir, Some(manifest), "mcp-config.json") {
            let server = run_config_server(namespace, &server_name, &cfg);
            parts.add_mcp_server(&server_name, &server);
        }
    }

    let name = scalar_string(js::prop(Some(manifest), "name")).unwrap_or_else(|| dir_name(dir));
    let version =
        scalar_string(js::prop(Some(manifest), "version")).unwrap_or_else(|| "0.1.0".into());
    let author = person(js::prop(Some(manifest), "author"));
    let owner = owner(author.as_ref(), &name, namespace);
    Ok(parts.into_plugin(&name, version, owner, description(Some(manifest))))
}

fn import_marketplace(dir: &str, manifest: &Value, namespace: &str) -> Result<ImportResult> {
    let name = scalar_string(js::prop(Some(manifest), "name")).unwrap_or_else(|| dir_name(dir));
    let raw_owner = person(js::prop(Some(manifest), "owner"));
    let owner = owner(raw_owner.as_ref(), &name, namespace);
    // The marketplace description nests under `metadata` (top-level is the legacy form).
    let nested = js::prop(js::prop(Some(manifest), "metadata"), "description");
    let description = scalar_string(nested).or_else(|| description(Some(manifest)));
    marketplace(name, owner, description, manifest, plugin_source)
}

/// Reverse-compile a GitHub Copilot plugin or marketplace directory.
pub fn import_copilot(dir: &str, opts: &ImportOptions) -> Result<Option<ImportResult>> {
    let namespace = opts.namespace();
    // `.github/plugin/` is Copilot's marketplace location; `.claude-plugin/` the fallback.
    let catalog = read_json(&path::join(&[dir, ".github", "plugin", "marketplace.json"]))
        .or_else(|| read_json(&path::join(&[dir, ".claude-plugin", "marketplace.json"])));
    if !opts.plugin_only
        && let Some(catalog) = catalog.filter(Value::is_object)
    {
        return import_marketplace(dir, &catalog, namespace).map(Some);
    }

    for segs in MANIFEST_PATHS {
        let mut parts = vec![dir];
        parts.extend_from_slice(segs);
        if let Some(manifest) = read_json(&path::join(&parts)).filter(Value::is_object) {
            return import_plugin(dir, &manifest, namespace).map(Some);
        }
    }

    // No manifest, but a bare plugin layout (skills/ etc.) is still importable.
    if fsx::exists(&path::join2(dir, "skills")) {
        let bare = json!({ "name": "imported-plugin" });
        return import_plugin(dir, &bare, namespace).map(Some);
    }
    Ok(None)
}
