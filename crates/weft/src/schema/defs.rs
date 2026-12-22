//! The canonical manifests, field for field (and in the same key order) as weft's zod
//! schemas, so validation, defaults and output order match.

use std::sync::LazyLock;

use serde_json::json;

use super::zod::*;

pub const TARGETS: &[&str] = &[
    "claude",
    "codex",
    "cursor",
    "copilot",
    "opencode",
    "zed",
    "gemini",
    "amp",
    "aider",
    "pi",
    "omp",
    "antigravity",
    "claude-desktop",
];

pub const COMPONENT_KINDS: &[&str] = &[
    "skill",
    "mcp",
    "agent",
    "hook",
    "command",
    "instructions",
    "settings",
    "passthrough",
    "file",
];

fn target() -> Schema {
    enumeration(TARGETS)
}

fn owner() -> Schema {
    object(vec![
        req("name", string()),
        req(
            "namespace",
            regex(
                r"^[a-z0-9]+(\.[a-z0-9]+)+$",
                Some("namespace must be reverse-DNS, e.g. com.acme"),
            ),
        ),
        opt("email", email()),
    ])
}

fn config_var() -> Schema {
    object(vec![
        req("env", string()),
        default("secret", Schema::Bool, json!(false)),
        opt("prompt", string()),
        opt("default", string()),
        default("required", Schema::Bool, json!(true)),
    ])
}

/// A harness's own keys, by harness, merged over what weft writes for it.
fn native() -> Schema {
    record(target(), record(string(), Schema::Any))
}

/// The projects a skill, agent or command is limited to: placed into each checkout of
/// them (git worktrees included) instead of the user's config.
fn projects() -> Field {
    opt(
        "projects",
        array_min(
            regex(
                r"^(~/|/)",
                Some("a project is an absolute path or starts with ~/"),
            ),
            1,
        ),
    )
}

fn common(kind: &'static str, extra: Vec<Field>) -> Schema {
    let mut fields = vec![
        opt("targets", array(target())),
        opt("evals", string()),
        req(kind, string()),
    ];
    fields.extend(extra);
    strict(fields)
}

/// The schema for one component kind, used to report a component's issues precisely.
pub fn component_kind(kind: &str) -> Schema {
    match kind {
        "mcp" => common(
            "mcp",
            vec![opt("config", array(config_var())), opt("native", native())],
        ),
        "instructions" => common("instructions", vec![opt("nested", Schema::Bool)]),
        "agent" => common("agent", vec![opt("native", native()), projects()]),
        "skill" => common("skill", vec![projects()]),
        "command" => common("command", vec![projects()]),
        "passthrough" => strict(vec![
            req("passthrough", string()),
            req(
                "target",
                Schema::Union(vec![target(), array_min(target(), 1)]),
            ),
            req("kind", enumeration(&["hook", "plugin", "script"])),
            default("default_enabled", Schema::Bool, json!(false)),
            opt("evals", string()),
        ]),
        other => {
            let name = COMPONENT_KINDS
                .iter()
                .find(|k| **k == other)
                .expect("a component kind");
            common(name, vec![])
        }
    }
}

fn component() -> Schema {
    Schema::Union(COMPONENT_KINDS.iter().map(|k| component_kind(k)).collect())
}

fn dependency() -> Schema {
    object(vec![
        req("plugin", string()),
        opt("version", string()),
        opt("components", array(string())),
    ])
}

fn trust() -> Schema {
    object(vec![
        default("sign", Schema::Bool, json!(false)),
        default(
            "scan",
            array(enumeration(&["schema", "security"])),
            json!(["schema"]),
        ),
    ])
}

pub static PLUGIN: LazyLock<Schema> = LazyLock::new(|| {
    object(vec![
        req(
            "name",
            regex(r"^[a-z0-9-]+$", Some("plugin name must be kebab-case")),
        ),
        req("version", string()),
        req("owner", owner()),
        opt("description", string()),
        opt("license", string()),
        opt("weft_min_version", string()),
        opt("targets", array(target())),
        req("components", array(component())),
        opt("depends", array(dependency())),
        opt("trust", trust()),
        // A harness's own plugin manifest fields, passed through for that harness only
        // (e.g. Claude Code's `userConfig`).
        opt("native", native()),
    ])
});

pub static MARKETPLACE: LazyLock<Schema> = LazyLock::new(|| {
    object(vec![
        req(
            "name",
            regex(r"^[a-z0-9-]+$", Some("marketplace name must be kebab-case")),
        ),
        req("owner", owner()),
        opt("description", string()),
        req(
            "plugins",
            array(object(vec![
                // Exactly one of `plugin` (a source weft compiles) or `native` (a
                // harness's own catalog entry, listed verbatim for that harness only).
                opt("plugin", string()),
                opt("name", string()),
                opt("native", record(string(), Schema::Any)),
                opt("version", string()),
                opt("category", string()),
                opt("tags", array(string())),
            ])),
        ),
        opt("allow_dependencies_on", array(string())),
    ])
});

pub static LOCKFILE: LazyLock<Schema> = LazyLock::new(|| {
    object(vec![
        req("weftVersion", string()),
        req("generatedAt", string()),
        req(
            "plugins",
            array(object(vec![
                req("id", string()),
                req("version", string()),
                req("ref", string()),
                req("sha", string()),
                req(
                    "dependencies",
                    array(object(vec![
                        req("id", string()),
                        req("range", string()),
                        req("resolvedSha", string()),
                    ])),
                ),
                req("aliases", record(string(), string())),
            ])),
        ),
        req(
            "artifacts",
            array(object(vec![
                req("plugin", string()),
                req("component", string()),
                req("target", target()),
                req("scope", enumeration(&["user", "project"])),
                req("path", string()),
                req("hash", string()),
                req("placement", enumeration(&["copy", "shared", "marketplace"])),
                req("enabled", Schema::Bool),
            ])),
        ),
        req(
            "adapters",
            record(
                string(),
                object(vec![
                    req("version", string()),
                    req("targetSchema", string()),
                    opt("harnessRange", string()),
                ]),
            ),
        ),
    ])
});

fn pass_rate() -> Schema {
    number(vec![NumCheck::Min(0.0), NumCheck::Max(1.0)])
}

pub static EVAL_FILE: LazyLock<Schema> = LazyLock::new(|| {
    let trace = object(vec![
        req("kind", literal(json!("trace"))),
        opt("toolCalled", string()),
        opt("toolMatches", string()),
        opt("toolNotCalled", string()),
        opt("sequence", array(string())),
        opt("maxCalls", number(vec![])),
        default("minPassRate", pass_rate(), json!(1)),
    ]);
    let output = object(vec![
        req("kind", literal(json!("output"))),
        opt("equals", string()),
        opt("matches", string()),
        opt("jsonSchema", string()),
        opt("tolerance", number(vec![])),
        default("minPassRate", pass_rate(), json!(1)),
    ]);
    let judge = object(vec![
        req("kind", literal(json!("judge"))),
        req("rubric", string()),
        default(
            "mode",
            enumeration(&["absolute", "pairwise"]),
            json!("pairwise"),
        ),
        opt("reference", string()),
        default("samples", number(vec![]), json!(3)),
        opt("threshold", number(vec![])),
        default("gate", Schema::Bool, json!(false)),
    ]);
    let differential = object(vec![
        req("kind", literal(json!("differential"))),
        default("baseline", string(), json!("last-release")),
        default("noWorseThan", number(vec![]), json!(0)),
    ]);
    object(vec![
        req("component", string()),
        req("harnesses", array(target())),
        req(
            "cases",
            array(object(vec![
                req("name", string()),
                req("prompt", string()),
                opt("setup", string()),
                opt("verify", string()),
                opt("cleanup", string()),
                default("samples", number(vec![]), json!(1)),
                req(
                    "assert",
                    array(Schema::Discriminated(
                        "kind",
                        vec![trace, output, judge, differential],
                    )),
                ),
            ])),
        ),
    ])
});

pub static HOOKS_FILE: LazyLock<Schema> = LazyLock::new(|| {
    let handler = loose(vec![
        req("type", literal(json!("command"))),
        req("command", string_min(1)),
        opt("timeout", number(vec![NumCheck::Positive])),
    ]);
    let group = strict(vec![
        opt("matcher", string()),
        req("hooks", array_min(handler, 1)),
    ]);
    strict(vec![
        opt("$schema", string()),
        opt("description", string()),
        opt("hooks", record(string(), array_min(group, 1))),
        // Claude Code mods: JavaScript modules, relative to the hooks file, that run
        // inside Claude Code (code.claude.com/docs/en/plugins/components, "Hooks").
        opt("modules", array(string_min(1))),
    ])
});

fn permission_rule() -> Schema {
    Schema::Union(vec![
        strict(vec![req(
            "shell",
            regex(
                r"^[A-Za-z0-9_./:@=+-]+( [A-Za-z0-9_./:@=+-]+)*$",
                Some(
                    "a command prefix is literal words separated by single spaces, with no shell metacharacters",
                ),
            ),
        )]),
        strict(vec![req("read", string_min(1))]),
        strict(vec![req("edit", string_min(1))]),
        strict(vec![req(
            "fetch",
            regex_ci(r"^[a-z0-9.-]+$", Some("a domain, e.g. docs.github.com")),
        )]),
        strict(vec![req(
            "mcp",
            regex(
                r"^[^/\s]+\/[^/\s]+$",
                Some("an MCP \"server/tool\", tool may be *"),
            ),
        )]),
    ])
}

pub const PERMISSION_MODES: &[&str] = &["ask", "accept-edits", "auto", "bypass"];
pub const EFFORTS: &[&str] = &["low", "medium", "high", "xhigh", "max"];

pub static SETTINGS: LazyLock<Schema> = LazyLock::new(|| {
    strict(vec![
        opt(
            "permissions",
            strict(vec![
                opt("mode", enumeration(PERMISSION_MODES)),
                opt("allow", array(permission_rule())),
                opt("ask", array(permission_rule())),
                opt("deny", array(permission_rule())),
            ]),
        ),
        opt("model", record(target(), string_min(1))),
        opt("effort", enumeration(EFFORTS)),
        opt(
            "env",
            record(regex(r"^[A-Za-z_][A-Za-z0-9_]*$", None), string()),
        ),
        opt("attribution", literal(json!(false))),
        opt(
            "passthrough",
            record(target(), record(string(), Schema::Any)),
        ),
    ])
});

pub const BADGES: &[&str] = &["valid", "tested", "verified", "scanned", "signed"];

pub static INDEX_FILE: LazyLock<Schema> = LazyLock::new(|| {
    object(vec![
        req("schema", literal(json!("weft.index/1"))),
        req(
            "plugins",
            array(object(vec![
                req("id", string()),
                req("source", string()),
                req(
                    "versions",
                    array(object(vec![
                        req("version", string()),
                        req("ref", string()),
                        req("sha", string()),
                        req("badges", array(enumeration(BADGES))),
                        req("harnessCoverage", array(target())),
                    ])),
                ),
                opt(
                    "telemetry",
                    object(vec![
                        default("installs", number(vec![]), json!(0)),
                        default("activeUsage", number(vec![]), json!(0)),
                    ]),
                ),
            ])),
        ),
        opt(
            "federated",
            array(object(vec![
                req("source", string()),
                req("ingestedAt", string()),
            ])),
        ),
    ])
});
