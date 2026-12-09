//! `weft apply` and `weft unapply`: write a plugin straight into each harness's config.

use serde_json::{Map, Value, json};

use super::{ApplyArgs, exit, log, parse_harness_versions, parse_list, report_harness};
use crate::adapters;
use crate::core::diagnostics::{Error, Result};
use crate::core::harness::HarnessCheck;
use crate::path;

fn parse_apply_scope(arg: &str) -> Result<crate::kit::config::ApplyScope> {
    use crate::kit::config::ApplyScope;
    match arg {
        "user" => Ok(ApplyScope::User),
        "project" => Ok(ApplyScope::Project),
        "local" => Ok(ApplyScope::Local),
        other => Err(Error::msg(format!(
            "--scope must be \"user\", \"project\" or \"local\", not \"{other}\""
        ))),
    }
}

fn default_base(scope: crate::kit::config::ApplyScope) -> String {
    if scope == crate::kit::config::ApplyScope::User {
        crate::core::home()
    } else {
        path::cwd()
    }
}

/// `  op  path [key]`, with paths relative to the base (`~/x` at the user scope).
fn print_apply_actions(
    actions: &[crate::core::apply::ApplyAction],
    base: &str,
    scope: crate::kit::config::ApplyScope,
) {
    let prefix = if scope == crate::kit::config::ApplyScope::User {
        "~/"
    } else {
        ""
    };
    for a in actions {
        let short = match a.path.strip_prefix(&format!("{base}/")) {
            Some(rest) => format!("{prefix}{rest}"),
            None => a.path.clone(),
        };
        let key = a
            .key
            .as_ref()
            .map_or(String::new(), |k| format!(" {}", k.join(".")));
        let note = a.note.map_or(String::new(), |n| format!("  ({n})"));
        let line = format!("  {:<6} {short}{key}{note}", a.op);
        if a.op == "keep" {
            log::warn(&line);
        } else {
            log::info(&line);
        }
    }
}

fn harness_check_json(h: &HarnessCheck) -> Value {
    json!({
        "target": h.target,
        "name": h.name,
        "range": h.range,
        "version": h.version,
        "source": h.source.as_str(),
        "satisfied": h.satisfied,
    })
}

pub(super) fn apply(args: &ApplyArgs) -> Result<()> {
    use crate::core::apply::{ApplyOptions, apply};
    let scope = parse_apply_scope(&args.scope)?;
    let base = path::resolve1(&args.into.clone().unwrap_or_else(|| default_base(scope)));
    let check = args.check;
    let dry_run = check || args.dry_run;
    let adapters = adapters::config_adapters();
    let adapter_refs: Vec<&dyn crate::kit::config::ConfigAdapter> =
        adapters.iter().map(|a| a.as_ref()).collect();
    let home = crate::core::home();
    let res = apply(&ApplyOptions {
        plugin_dir: &path::resolve1(&args.dir),
        adapters: &adapter_refs,
        targets: if args.target.is_some() {
            Some(parse_list(args.target.as_deref()).unwrap_or_default())
        } else {
            None
        },
        scope,
        base: &base,
        home: &home,
        only: if args.only.is_some() {
            Some(parse_list(args.only.as_deref()).unwrap_or_default())
        } else {
            None
        },
        dry_run,
        platform: crate::kit::config::Platform::detect(),
        harness_versions: parse_harness_versions(args.harness.as_deref()),
        detect_versions: true,
        strict: args.strict,
    })?;
    log::data(&json!({
        "id": res.id,
        "dryRun": dry_run,
        "actions": res.actions.iter().map(|a| a.to_json()).collect::<Vec<_>>(),
        "skipped": res.skipped.iter().map(|s| {
            let mut o = Map::new();
            o.insert("component".into(), s.component.clone().into());
            o.insert("kind".into(), s.kind.into());
            o.insert("target".into(), s.target.clone().into());
            if let Some(r) = &s.reason {
                o.insert("reason".into(), r.clone().into());
            }
            Value::Object(o)
        }).collect::<Vec<_>>(),
        "harnesses": res.harnesses.iter().map(harness_check_json).collect::<Vec<_>>(),
        "versionSkips": res.version_skips.iter().map(|s| json!({
            "component": s.component,
            "target": s.target,
            "path": s.path,
            "needs": s.needs,
            "have": s.have,
        })).collect::<Vec<_>>(),
    }));
    for h in &res.harnesses {
        log::debug(&format!(
            "  found  {} {}",
            h.name,
            h.version.as_deref().unwrap_or("(not installed)")
        ));
    }
    report_harness(&res.harnesses);
    print_apply_actions(&res.actions, &base, scope);
    for s in &res.skipped {
        match &s.reason {
            Some(reason) => log::warn(&format!(
                "  skip   {} for {}: {reason}",
                s.component, s.target
            )),
            None => log::debug(&format!(
                "  skip   {} ({}): no place in {}",
                s.component, s.kind, s.target
            )),
        }
    }
    for s in &res.version_skips {
        log::warn(&format!(
            "  skip   {} for {}: needs {}+, {} is installed",
            s.component, s.target, s.needs, s.have
        ));
    }
    let verb = if dry_run { "would make" } else { "made" };
    log::info(&format!(
        "{}: {verb} {} change(s)",
        res.id,
        res.actions.len()
    ));
    if check && !res.actions.is_empty() {
        let scope_flag = if scope == crate::kit::config::ApplyScope::User {
            String::new()
        } else {
            format!(" --scope {}", scope.as_str())
        };
        let commit = if scope == crate::kit::config::ApplyScope::Project {
            " and commit the result"
        } else {
            ""
        };
        log::error(&format!(
            "Out of date: run `weft apply{scope_flag}`{commit}."
        ));
        exit(1);
    }
    Ok(())
}

pub(super) fn unapply(
    id: Option<&str>,
    dry_run: bool,
    scope: &str,
    into: Option<&str>,
) -> Result<()> {
    let scope = parse_apply_scope(scope)?;
    let base = path::resolve1(&into.map_or_else(|| default_base(scope), String::from));
    let Some(id) = id else {
        let ids = crate::core::apply::applied_sources(&base, scope)?;
        log::data(&json!({ "applied": ids }));
        for id in &ids {
            log::info(id);
        }
        return Ok(());
    };
    let actions = crate::core::apply::unapply(id, scope, &base, dry_run)?;
    log::data(
        &json!({ "id": id, "actions": actions.iter().map(|a| a.to_json()).collect::<Vec<_>>() }),
    );
    print_apply_actions(&actions, &base, scope);
    log::info(&format!("{id}: {} change(s)", actions.len()));
    Ok(())
}
