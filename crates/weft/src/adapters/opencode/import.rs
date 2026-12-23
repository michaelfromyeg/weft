//! `weft import --from opencode`: an OpenCode plugin directory or weft's OpenCode
//! catalog back into weft's model.

use serde_json::{Map, Value, json};

use crate::core::diagnostics::Result;
use crate::core::fsx;
use crate::js;
use crate::kit::ArtifactKind;
use crate::kit::import::{
    Components, ImportOptions, ImportResult, description, dir_name, files_with_ext, header_list,
    marketplace, npx_package, owner, plugin_source, read_file, read_json, scalar_string,
    server_base, subdirs_with, with_name,
};
use crate::path;

/// Split a command line on whitespace, keeping a '...' or "..." run together.
fn split_command_line(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut quote = None;
    for c in line.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => word.push(c),
            None if c == '\'' || c == '"' => {
                quote = Some(c);
                in_word = true;
            }
            None if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            None => {
                word.push(c);
                in_word = true;
            }
        }
    }
    if in_word {
        words.push(word);
    }
    words
}

/// OpenCode's local `command` as an argv: the array itself, or a command line split
/// into words.
fn command_argv(command: Option<&Value>) -> Vec<Value> {
    match command {
        Some(Value::Array(items)) => items.clone(),
        Some(Value::String(line)) => split_command_line(line)
            .into_iter()
            .map(Value::String)
            .collect(),
        _ => Vec::new(),
    }
}

/// A `server.json` reconstructed from OpenCode's runnable `mcp` entry (lossy). A local
/// `command` is an argv array and the env key is `environment`.
fn synthesize_server_json(namespace: &str, name: &str, cfg: &Value) -> Value {
    let field = |key| js::prop(Some(cfg), key);
    let mut server = server_base(namespace, name);
    if field("type").and_then(Value::as_str) == Some("remote") {
        let mut remote = Map::new();
        remote.insert("type".into(), "streamable-http".into());
        if let Some(url) = field("url") {
            remote.insert("url".into(), url.clone());
        }
        let headers = header_list(field("headers"));
        if !headers.is_empty() {
            remote.insert("headers".into(), headers.into());
        }
        server.insert("remotes".into(), json!([remote]));
        return Value::Object(server);
    }
    let argv = command_argv(field("command"));
    // npm-style: ["npx", "-y", "<ident>"] -> an npm package.
    if argv.first().and_then(Value::as_str) == Some("npx")
        && let Some(package) = npx_package(&server, &argv[1..])
    {
        return package;
    }
    // Bare command: the first element is the executable, the rest its args.
    if let Some((exe, args)) = argv.split_first() {
        server.insert("command".into(), exe.clone());
        server.insert("args".into(), args.to_vec().into());
    }
    if let Some(env @ Value::Object(_)) = field("environment") {
        server.insert("env".into(), env.clone());
    }
    Value::Object(server)
}

fn import_plugin(dir: &str, namespace: &str) -> Result<ImportResult> {
    let mut parts = Components::default();
    parts.add_skills(dir)?;
    // OpenCode names an agent by its file; other harnesses read its frontmatter's name.
    for file in files_with_ext(&path::join2(dir, "agents"), ".md")? {
        let contents = read_file(&path::join(&[dir, "agents", &file]))?;
        let named = with_name(&contents, file.trim_end_matches(".md"));
        parts.add_file(
            "agent",
            path::join2("agents", &file),
            named.unwrap_or(contents),
            ArtifactKind::Agent,
        );
    }
    parts.add_files(dir, "commands", ".md", "command", ArtifactKind::Command)?;

    // Prefer the verbatim mcp/<leaf>/server.json copies the adapter wrote; only without
    // them is server.json reconstructed from opencode.json's mcp block.
    let config = read_json(&path::join2(dir, "opencode.json"));
    if !subdirs_with(&path::join2(dir, "mcp"), "server.json")?.is_empty() {
        parts.add_verbatim_mcp(dir)?;
    } else {
        let servers = match js::prop(config.as_ref(), "mcp") {
            Some(Value::Object(servers)) => servers.clone(),
            _ => Map::new(),
        };
        for (server_name, cfg) in servers.into_iter().filter(|(_, cfg)| cfg.is_object()) {
            let server = synthesize_server_json(namespace, &server_name, &cfg);
            parts.add_mcp_server(&server_name, &server);
        }
    }

    // OpenCode has no plugin manifest: the name is opencode.json's "name", else the
    // directory's basename.
    let name = scalar_string(js::prop(config.as_ref(), "name")).unwrap_or_else(|| dir_name(dir));
    let owner = json!({ "name": name, "namespace": namespace });
    Ok(parts.into_plugin(&name, "0.1.0".into(), owner, None))
}

fn import_marketplace(dir: &str, manifest: &Value, namespace: &str) -> Result<ImportResult> {
    let name = scalar_string(js::prop(Some(manifest), "name")).unwrap_or_else(|| dir_name(dir));
    let owner = owner(js::prop(Some(manifest), "owner"), &name, namespace);
    let description = description(Some(manifest));
    marketplace(name, owner, description, manifest, plugin_source)
}

/// Reverse-compile an OpenCode plugin directory or weft's OpenCode catalog.
pub fn import_opencode(dir: &str, opts: &ImportOptions) -> Result<Option<ImportResult>> {
    let namespace = opts.namespace();

    // OpenCode has no native marketplace; the adapter emits a weft-only catalog.
    let catalog = read_json(&path::join2(dir, "weft-marketplace.json"));
    if !opts.plugin_only
        && let Some(catalog) = catalog.filter(Value::is_object)
    {
        return import_marketplace(dir, &catalog, namespace).map(Some);
    }

    // Any plural component dir (or opencode.json) makes this an importable plugin.
    let markers = ["skills", "agents", "commands", "mcp", "opencode.json"];
    if markers.iter().any(|m| fsx::exists(&path::join2(dir, m))) {
        return import_plugin(dir, namespace).map(Some);
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_local_argv_splits_into_command_and_args() {
        let cfg = json!({ "type": "local", "command": ["node", "server.js"], "environment": { "K": "v" } });
        let server = synthesize_server_json("com.x", "s", &cfg);
        assert_eq!(
            (&server["command"], &server["args"], &server["env"]),
            (&json!("node"), &json!(["server.js"]), &json!({ "K": "v" }))
        );
    }

    #[test]
    fn a_remote_without_a_url_omits_it() {
        let cfg = json!({ "type": "remote" });
        let server = synthesize_server_json("com.x", "s", &cfg);
        assert_eq!(server["remotes"], json!([{ "type": "streamable-http" }]));
    }

    #[test]
    fn a_string_command_is_a_command_line() {
        let cfg = json!({ "command": "node server.js --port 3000" });
        let server = synthesize_server_json("com.x", "s", &cfg);
        assert_eq!(
            (&server["command"], &server["args"]),
            (&json!("node"), &json!(["server.js", "--port", "3000"]))
        );
    }

    #[test]
    fn a_single_word_string_command_has_no_args() {
        let cfg = json!({ "command": "node" });
        let server = synthesize_server_json("com.x", "s", &cfg);
        assert_eq!(
            (&server["command"], &server["args"]),
            (&json!("node"), &json!([]))
        );
    }

    #[test]
    fn quotes_keep_a_command_line_word_together() {
        assert_eq!(
            split_command_line(r#"run "a b" 'c  d' e"f g"h"#),
            vec!["run", "a b", "c  d", "ef gh"]
        );
    }

    #[test]
    fn an_empty_quoted_word_is_kept() {
        assert_eq!(split_command_line("cmd '' x"), vec!["cmd", "", "x"]);
    }

    #[test]
    fn a_string_npx_command_line_is_an_npm_package() {
        let cfg = json!({ "command": "npx -y @acme/weather@1.2.0" });
        let server = synthesize_server_json("com.x", "s", &cfg);
        assert_eq!(
            server["packages"],
            json!([{ "registryType": "npm", "identifier": "@acme/weather", "version": "1.2.0", "transport": { "type": "stdio" } }])
        );
    }
}
