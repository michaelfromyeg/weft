//! The `Components` builder: a plugin's components and files as an importer gathers them.

use std::fs;

use serde_json::{Map, Value, json};

use super::{ImportResult, copy_tree, dir_name, files_with_ext, read_file, subdirs_with};
use crate::core::diagnostics::Result;
use crate::kit::{Artifact, ArtifactKind};
use crate::path;

/// A plugin's components and files, gathered in the order they are found.
#[derive(Debug, Default)]
pub struct Components {
    components: Vec<Value>,
    files: Vec<Artifact>,
    warnings: Vec<String>,
    /// A harness's own manifest fields to pass through, by target.
    native: Map<String, Value>,
}

impl Components {
    /// Note something the import couldn't carry over.
    pub fn warn(&mut self, message: impl Into<String>) {
        self.warnings.push(message.into());
    }

    /// Each `skills/<name>` directory holding a `SKILL.md`, with every file in it.
    pub fn add_skills(&mut self, dir: &str) -> Result<()> {
        self.add_skills_at(dir, "skills")
    }

    /// The skills at `rel` under `dir`: `rel` itself when it holds a `SKILL.md`,
    /// otherwise each subdirectory of it that does. A skill already added is skipped.
    pub fn add_skills_at(&mut self, dir: &str, rel: &str) -> Result<()> {
        let abs = path::join2(dir, rel);
        let rels: Vec<String> = if fs::metadata(path::join2(&abs, "SKILL.md")).is_ok() {
            vec![rel.to_string()]
        } else {
            subdirs_with(&abs, "SKILL.md")?
                .into_iter()
                .map(|sk| path::join2(rel, &sk))
                .collect()
        };
        for src in rels {
            let name = match path::basename(&src).as_str() {
                "." | "" => dir_name(dir),
                base => base.to_string(),
            };
            // A plugin whose root is itself a skill (`skills: ["./"]`) gets it under
            // skills/, beside the plugin's own files rather than holding them.
            let rel = if src == "." {
                format!("skills/{name}")
            } else {
                src.clone()
            };
            if self.has("skill", &rel) {
                continue;
            }
            self.components.push(json!({ "skill": rel }));
            let mut files = copy_tree(&path::join2(dir, &src), &rel, ArtifactKind::Skill)?;
            if src == "." {
                files.retain(|f| {
                    let within = &f.rel_path[rel.len() + 1..];
                    ![
                        ".claude-plugin/",
                        ".codex-plugin/",
                        ".cursor-plugin/",
                        "skills/",
                    ]
                    .iter()
                    .any(|d| within.starts_with(d))
                });
            }
            let skill_md = path::join2(&rel, "SKILL.md");
            for f in files.iter_mut().filter(|f| f.rel_path == skill_md) {
                if let Some(named) = with_name(&f.contents, &name) {
                    f.contents = named;
                    self.warnings.push(format!(
                        "{skill_md} has no name; named it \"{name}\" after its directory, as Claude Code does"
                    ));
                }
            }
            self.files.extend(files);
        }
        Ok(())
    }

    /// Pass a manifest field through for `target` (weft.yaml's `native`).
    pub fn add_native(&mut self, target: &str, key: &str, value: Value) {
        let fields = self.native.entry(target).or_insert_with(|| json!({}));
        if let Some(fields) = fields.as_object_mut() {
            fields.insert(key.into(), value);
        }
    }

    /// Whether nothing has been gathered.
    pub fn is_empty(&self) -> bool {
        self.components.is_empty()
    }

    /// Whether a `key` component already points at `rel`.
    pub fn has(&self, key: &str, rel: &str) -> bool {
        self.components
            .iter()
            .any(|c| c.get(key).and_then(Value::as_str) == Some(rel))
    }

    /// Whether a file has been gathered at `rel`, or under it when it is a directory.
    pub fn has_file_at(&self, rel: &str) -> bool {
        let prefix = format!("{rel}/");
        self.files
            .iter()
            .any(|f| f.rel_path == rel || f.rel_path.starts_with(&prefix))
    }

    /// A directory's every file as one `key` component at `rel`.
    pub fn add_source_dir(
        &mut self,
        key: &str,
        dir: &str,
        rel: &str,
        kind: ArtifactKind,
    ) -> Result<()> {
        self.components.push(json!({ key: rel }));
        let files = copy_tree(&path::join2(dir, rel), rel, kind)?;
        self.files.extend(files);
        Ok(())
    }

    /// Each `<sub>/<file><ext>` as a single-file component under `key` (`agent`,
    /// `command`).
    pub fn add_files(
        &mut self,
        dir: &str,
        sub: &str,
        ext: &str,
        key: &str,
        kind: ArtifactKind,
    ) -> Result<()> {
        let sub_dir = path::join2(dir, sub);
        for f in files_with_ext(&sub_dir, ext)? {
            let rel = path::join2(sub, &f);
            if !self.has(key, &rel) {
                self.add_source_file(key, rel, &path::join2(&sub_dir, &f), kind)?;
            }
        }
        Ok(())
    }

    /// One single-file component under `key`, copied from `src` with its executable bit.
    pub fn add_source_file(
        &mut self,
        key: &str,
        rel: String,
        src: &str,
        kind: ArtifactKind,
    ) -> Result<()> {
        self.components.push(json!({ key: rel }));
        self.files.push(Artifact {
            executable: crate::core::fsx::is_executable(src),
            ..Artifact::new(rel, read_file(src)?, kind)
        });
        Ok(())
    }

    /// One single-file component under `key`, written at `rel`.
    pub fn add_file(&mut self, key: &str, rel: String, contents: Vec<u8>, kind: ArtifactKind) {
        self.components.push(json!({ key: rel }));
        self.files.push(Artifact::new(rel, contents, kind));
    }

    /// An `mcp/<leaf>` component and its files.
    pub fn add_mcp(&mut self, leaf: &str, files: Vec<Artifact>) {
        self.components
            .push(json!({ "mcp": format!("mcp/{leaf}") }));
        self.files.extend(files);
    }

    /// Each `mcp/<leaf>` of a plugin weft built, whose `server.json` is the original.
    pub fn add_verbatim_mcp(&mut self, dir: &str) -> Result<()> {
        let mcp_dir = path::join2(dir, "mcp");
        for leaf in subdirs_with(&mcp_dir, "server.json")? {
            let file = Artifact::new(
                format!("mcp/{leaf}/server.json"),
                read_file(&path::join(&[&mcp_dir, &leaf, "server.json"]))?,
                ArtifactKind::Mcp,
            );
            self.add_mcp(&leaf, vec![file]);
        }
        Ok(())
    }

    /// An `mcp/<leaf>` component made of one reconstructed `server.json`.
    pub fn add_mcp_server(&mut self, leaf: &str, server: &Value) {
        let file = Artifact::new(
            format!("mcp/{leaf}/server.json"),
            crate::kit::json_file(server),
            ArtifactKind::Mcp,
        );
        self.add_mcp(leaf, vec![file]);
    }

    /// The imported plugin: `name, version, owner, description?, components`.
    pub fn into_plugin(
        self,
        name: &str,
        version: String,
        owner: Value,
        description: Option<String>,
    ) -> ImportResult {
        let mut plugin = Map::new();
        plugin.insert("name".into(), name.into());
        plugin.insert("version".into(), version.into());
        plugin.insert("owner".into(), owner);
        if let Some(d) = description {
            plugin.insert("description".into(), d.into());
        }
        plugin.insert("components".into(), self.components.into());
        if !self.native.is_empty() {
            plugin.insert("native".into(), Value::Object(self.native));
        }
        ImportResult::Plugin {
            plugin: Value::Object(plugin),
            files: self.files,
            warnings: self.warnings,
        }
    }
}

/// A SKILL.md or agent whose frontmatter has no `name`, with `name` added as its first
/// field; `None` when it has one (or has no frontmatter to add it to). The Agent Skills
/// format other harnesses read requires the name; Claude Code falls back to the
/// directory's, and OpenCode always uses the file's.
pub fn with_name(contents: &[u8], name: &str) -> Option<Vec<u8>> {
    let text = String::from_utf8_lossy(contents);
    let rest = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))?;
    let fm = crate::kit::frontmatter::parse(&text).ok()?;
    if fm.get("name").is_some() {
        return None;
    }
    Some(
        format!(
            "---\nname: {}\n{rest}",
            crate::yaml::stringify(&Value::String(name.into())).trim_end()
        )
        .into_bytes(),
    )
}
