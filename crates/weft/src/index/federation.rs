//! Federating the official MCP Registry into an index (spec §10). We ingest the
//! registry's own scheme (`GET /v0.1/servers`, each item `{server, _meta}`) rather
//! than reinventing it.

use serde_json::{Map, Value, json};

use crate::core::diagnostics::{Error, Result};

pub const DEFAULT_REGISTRY: &str = "https://registry.modelcontextprotocol.io";

/// Fetch `GET {base}/v0.1/servers?limit={limit}`. Like `fetch`, a non-2xx response is
/// not an error: its body is parsed all the same.
pub fn fetch_mcp_registry(base: &str, limit: u32) -> Result<Vec<Value>> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .into();
    let body = agent
        .get(&format!("{base}/v0.1/servers?limit={limit}"))
        .call()
        .and_then(|mut res| res.body_mut().read_to_string())
        .map_err(|e| Error::msg(e.to_string()))?;
    parse_servers(&body)
}

/// The `servers` of a registry response body; none when it has no `servers`.
pub fn parse_servers(body: &str) -> Result<Vec<Value>> {
    let data: Value = serde_json::from_str(body).map_err(|e| Error::msg(e.to_string()))?;
    Ok(match data.get("servers") {
        Some(Value::Array(servers)) => servers.clone(),
        _ => Vec::new(),
    })
}

/// A property that is neither missing nor null (JavaScript's `??` test).
fn present<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    v.get(key).filter(|v| !v.is_null())
}

/// Map registry servers into MCP-only index entries. A missing `name` or `version`
/// is left out of the entry, as `JSON.stringify` drops undefined values.
pub fn mcp_servers_to_entries(servers: &[Value]) -> Vec<Value> {
    servers
        .iter()
        .map(|item| {
            let server = &item["server"];
            let source = present(server, "repository")
                .and_then(|r| present(r, "url"))
                .cloned()
                .unwrap_or_else(|| "mcp-registry".into());
            let mut version = Map::new();
            if let Some(v) = server.get("version") {
                version.insert("version".into(), v.clone());
                version.insert("ref".into(), v.clone());
            }
            version.insert("sha".into(), "".into());
            version.insert("badges".into(), json!(["valid"]));
            version.insert("harnessCoverage".into(), json!([]));
            let mut entry = Map::new();
            if let Some(name) = server.get("name") {
                entry.insert("id".into(), name.clone());
            }
            entry.insert("source".into(), source);
            entry.insert(
                "versions".into(),
                Value::Array(vec![Value::Object(version)]),
            );
            Value::Object(entry)
        })
        .collect()
}

/// Append federated MCP entries to an index and stamp the ingestion.
pub fn federate(index: &Value, servers: &[Value], ingested_at: &str) -> Value {
    let mut index = index.clone();
    let map = index.as_object_mut().expect("an index is an object");
    let mut federated = map
        .get("federated")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    federated.push(json!({ "source": "mcp-registry", "ingestedAt": ingested_at }));
    if let Some(Value::Array(plugins)) = map.get_mut("plugins") {
        plugins.extend(mcp_servers_to_entries(servers));
    }
    map.insert("federated".into(), Value::Array(federated));
    index
}

#[cfg(test)]
mod tests {
    use super::*;

    const BODY: &str = r#"{
      "servers": [
        {
          "server": {
            "name": "io.github.acme/weather",
            "description": "Forecasts",
            "version": "1.2.0",
            "repository": { "url": "https://github.com/acme/weather", "source": "github" }
          },
          "_meta": { "io.modelcontextprotocol.registry/official": { "status": "active" } }
        },
        { "server": { "name": "com.example/bare", "version": "0.1.0" } }
      ],
      "metadata": { "nextCursor": "abc", "count": 2 }
    }"#;

    #[test]
    fn parse_servers_reads_the_servers_array() {
        assert_eq!(parse_servers(BODY).unwrap().len(), 2);
    }

    #[test]
    fn parse_servers_without_servers_is_empty() {
        assert_eq!(parse_servers(r#"{"error":"nope"}"#).unwrap().len(), 0);
    }

    #[test]
    fn parse_servers_rejects_a_non_json_body() {
        assert!(parse_servers("<html>").is_err());
    }

    #[test]
    fn a_server_becomes_a_valid_mcp_only_entry() {
        let entries = mcp_servers_to_entries(&parse_servers(BODY).unwrap());
        assert_eq!(
            serde_json::to_string(&entries[0]).unwrap(),
            r#"{"id":"io.github.acme/weather","source":"https://github.com/acme/weather","versions":[{"version":"1.2.0","ref":"1.2.0","sha":"","badges":["valid"],"harnessCoverage":[]}]}"#
        );
    }

    #[test]
    fn a_server_without_a_repository_is_sourced_from_the_registry() {
        let entries = mcp_servers_to_entries(&parse_servers(BODY).unwrap());
        assert_eq!(entries[1]["source"], "mcp-registry");
    }

    #[test]
    fn federate_appends_entries_and_stamps_the_source() {
        let index = json!({ "schema": "weft.index/1", "plugins": [] });
        let servers = parse_servers(BODY).unwrap();
        let federated = federate(&index, &servers, "2026-01-01T00:00:00.000Z");
        assert_eq!(
            federated["federated"],
            json!([{ "source": "mcp-registry", "ingestedAt": "2026-01-01T00:00:00.000Z" }])
        );
    }
}
