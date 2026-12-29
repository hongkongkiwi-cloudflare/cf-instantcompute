//! Local stdio MCP server (`ic mcp`) for coding agents.
//! Reads newline-delimited JSON-RPC 2.0 requests from stdin and writes responses to stdout.

use crate::runner::analytics;
use anyhow::Result;
use ic_core::marketplace::{MarketplaceState, builtin_catalog};
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};
use std::path::Path;

fn ok_resp(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn err_resp(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn tool_text(val: Value) -> Value {
    json!({
        "content": [{ "type": "text", "text": serde_json::to_string_pretty(&val).unwrap_or_default() }],
        "structuredContent": val
    })
}

fn tools_schema() -> Value {
    json!({
        "tools": [
            {
                "name": "ic_usage_insights",
                "description": "Analyze local cost, savings, anomalies, and optimization recommendations from runner journals.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "days": { "type": "integer", "default": 30 },
                        "recommendations": { "type": "boolean", "default": true }
                    }
                }
            },
            {
                "name": "ic_quota_forecast",
                "description": "Project quota utilization and days to exhaustion across configured local accounts.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "horizon_days": { "type": "integer", "default": 7 }
                    }
                }
            },
            {
                "name": "ic_explain_routing",
                "description": "Explain host selection, trust-tier isolation, and budget eligibility for a hypothetical job.",
                "inputSchema": {
                    "type": "object",
                    "required": ["label"],
                    "properties": {
                        "label": { "type": "string" },
                        "cpus": { "type": "integer", "default": 2 },
                        "memory_mib": { "type": "integer", "default": 4096 },
                        "external": { "type": "boolean", "default": false }
                    }
                }
            },
            {
                "name": "ic_replay_strategy",
                "description": "Replay real historical routing traces against candidate strategies (cheapest, balanced, priority, reuse_first) and propose the best routing policy.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "days": { "type": "integer", "default": 30 }
                    }
                }
            },
            {
                "name": "ic_marketplace_catalog",
                "description": "List available OpenBot-style marketplace services and local connected accounts.",
                "inputSchema": { "type": "object", "properties": {} }
            }
        ]
    })
}

fn handle_request(file: &Path, req: Value) -> Option<Value> {
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let Some(method) = req["method"].as_str() else {
        return Some(err_resp(
            id,
            -32600,
            "invalid JSON-RPC request: missing method",
        ));
    };
    match method {
        "initialize" => Some(ok_resp(
            id,
            json!({
                "protocolVersion": "2025-03-26",
                "capabilities": { "tools": { "listChanged": false }, "resources": { "listChanged": false } },
                "serverInfo": { "name": "instacompute-local", "version": env!("CARGO_PKG_VERSION") }
            }),
        )),
        "notifications/initialized" => None,
        "ping" => Some(ok_resp(id, json!({}))),
        "tools/list" => Some(ok_resp(id, tools_schema())),
        "resources/list" => Some(ok_resp(
            id,
            json!({
                "resources": [
                    { "uri": "ic://marketplace/catalog", "name": "Service Marketplace Catalog", "mimeType": "application/json" },
                    { "uri": "ic://telemetry/replay", "name": "Historical Strategy Replay", "mimeType": "application/json" }
                ]
            }),
        )),
        "resources/read" => {
            let uri = req["params"]["uri"].as_str().unwrap_or("");
            let data = match uri {
                "ic://marketplace/catalog" => Ok(json!(builtin_catalog())),
                "ic://telemetry/replay" => analytics::replay_history(file, 30),
                _ => return Some(err_resp(id, -32002, "resource not found")),
            };
            match data {
                Ok(v) => Some(ok_resp(
                    id,
                    json!({ "contents": [{ "uri": uri, "mimeType": "application/json", "text": serde_json::to_string_pretty(&v).unwrap_or_default() }] }),
                )),
                Err(e) => Some(err_resp(id, -32000, &format!("{e}"))),
            }
        }
        "tools/call" => {
            let name = req["params"]["name"].as_str().unwrap_or("");
            let args = req["params"]
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let res: Result<Value> = match name {
                "ic_usage_insights" => {
                    let days = args["days"].as_u64().unwrap_or(30);
                    let recs = args["recommendations"].as_bool().unwrap_or(true);
                    analytics::cost_report(file, days, recs)
                }
                "ic_quota_forecast" => {
                    let horizon = args["horizon_days"].as_u64().unwrap_or(7);
                    analytics::quota_forecast(file, horizon)
                }
                "ic_explain_routing" => {
                    let label = args["label"]
                        .as_str()
                        .unwrap_or("instantcompute-shared-linux-x64");
                    let cpus = args["cpus"].as_u64().unwrap_or(2) as usize;
                    let mem = args["memory_mib"].as_u64().unwrap_or(4096) as usize;
                    let external = args["external"].as_bool().unwrap_or(false);
                    analytics::explain_placement(file, label, cpus, mem, external)
                }
                "ic_replay_strategy" => {
                    let days = args["days"].as_u64().unwrap_or(30);
                    analytics::replay_history(file, days)
                }
                "ic_marketplace_catalog" => {
                    let mp_path = file.with_extension("marketplace.json");
                    let mp: MarketplaceState = std::fs::read(&mp_path)
                        .ok()
                        .and_then(|b| serde_json::from_slice(&b).ok())
                        .unwrap_or_default();
                    Ok(json!({
                        "catalog": builtin_catalog(),
                        "accounts": mp.accounts,
                        "routing_override": mp.routing_override,
                    }))
                }
                _ => return Some(err_resp(id, -32601, &format!("unknown tool: {name}"))),
            };
            match res {
                Ok(v) => Some(ok_resp(id, tool_text(v))),
                Err(e) => Some(err_resp(id, -32000, &format!("{e}"))),
            }
        }
        _ => Some(err_resp(id, -32601, &format!("method not found: {method}"))),
    }
}

pub fn serve_stdio(file: &Path) -> Result<()> {
    let stdin = io::stdin();
    let mut stdout = io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<Value>(&line) {
            Ok(req) => handle_request(file, req),
            Err(e) => Some(err_resp(Value::Null, -32700, &format!("parse error: {e}"))),
        };
        if let Some(r) = resp {
            serde_json::to_writer(&mut stdout, &r)?;
            stdout.write_all(b"\n")?;
            stdout.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_initialize_and_tools_list() {
        let path = Path::new("examples/reuse.json");
        let init =
            handle_request(path, json!({"jsonrpc":"2.0","id":1,"method":"initialize"})).unwrap();
        assert_eq!(init["result"]["serverInfo"]["name"], "instacompute-local");
        let list =
            handle_request(path, json!({"jsonrpc":"2.0","id":2,"method":"tools/list"})).unwrap();
        assert!(list["result"]["tools"].as_array().unwrap().len() >= 5);
    }
}
