//! Streamable HTTP MCP server (`POST /mcp`) for agent insights, marketplace management, and strategy replay.
use crate::{Features, Scheduler, now};
use ic_core::Pool;
use ic_core::marketplace::{MarketplaceState, ServiceAccount, builtin_catalog};
use ic_core::telemetry::{RoutingEvent, analyze_events, replay_strategies};
use serde_json::{Value, json};
use worker::*;

fn rpc_ok(id: Value, result: Value) -> Result<Response> {
    let mut r = Response::from_json(&json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    }))?;
    r.headers_mut().set("Cache-Control", "no-store")?;
    Ok(r)
}

fn rpc_err(id: Value, code: i64, message: &str) -> Result<Response> {
    let mut r = Response::from_json(&json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    }))?;
    r.headers_mut().set("Cache-Control", "no-store")?;
    Ok(r)
}

fn tool_text(val: Value) -> Value {
    json!({
        "content": [{
            "type": "text",
            "text": serde_json::to_string_pretty(&val).unwrap_or_else(|_| val.to_string())
        }],
        "structuredContent": val
    })
}

fn tool_list(is_admin: bool, features: Features) -> Value {
    let mut tools = vec![
        json!({
            "name": "ic_fleet_status",
            "description": "Live fleet capacity, configured accounts, active leases, hosts, and coordinator pause state.",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "ic_usage_insights",
            "description": "Routing telemetry summary: placement/reuse/fallback rates, latency p95, spend, hourly demand, and shadow divergence.",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "ic_find_bottlenecks",
            "description": "Detect capacity, reuse, latency, and burst bottlenecks from live routing telemetry.",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "ic_replay_strategy",
            "description": "Deterministically replay historical routing events across candidate strategies (cheapest, balanced, priority, reuse_first).",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "ic_propose_policy",
            "description": "Recommend an optimal routing strategy and shadow strategy based on historical telemetry replay.",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "ic_marketplace_list",
            "description": "List available marketplace services and all connected multi-account service bindings.",
            "inputSchema": { "type": "object", "properties": {} }
        }),
    ];

    if is_admin && features.config_api {
        tools.push(json!({
            "name": "ic_marketplace_upsert_account",
            "description": "Add or update a service account in the Marketplace (admin only). Multiple accounts per service are supported.",
            "inputSchema": {
                "type": "object",
                "required": ["id", "service", "label"],
                "properties": {
                    "id": { "type": "string", "description": "Unique account slug (e.g. instabox-burst)" },
                    "service": { "type": "string", "description": "Catalog service id (instabox, boat, e2b, daytona, proxmox, ssh, local, github, gitlab, buildkite, r2_cache)" },
                    "label": { "type": "string", "description": "Display name" },
                    "enabled": { "type": "boolean" },
                    "key_env": { "type": "string", "description": "Uppercase Worker secret name (never a raw secret)" },
                    "endpoint": { "type": "string" },
                    "runner": { "type": "string" },
                    "reserve": { "type": "integer" },
                    "priority": { "type": "integer" },
                    "weight": { "type": "integer" },
                    "daily_limit": { "type": "integer" },
                    "cost_cents": { "type": "integer" },
                    "tags": { "type": "array", "items": { "type": "string" } }
                }
            }
        }));
        tools.push(json!({
            "name": "ic_marketplace_remove_account",
            "description": "Remove a service account from the Marketplace by id (admin only).",
            "inputSchema": {
                "type": "object",
                "required": ["id"],
                "properties": { "id": { "type": "string" } }
            }
        }));
        tools.push(json!({
            "name": "ic_apply_routing_policy",
            "description": "Preview (dry_run=true by default) or apply a new routing strategy and shadow strategy (admin only).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "strategy": { "type": "string", "enum": ["cheapest", "balanced", "priority"] },
                    "shadow_strategy": { "type": "string", "enum": ["cheapest", "balanced", "priority", "none"] },
                    "pooling_approved": { "type": "boolean" },
                    "dry_run": { "type": "boolean", "default": true }
                }
            }
        }));
    }

    json!({ "tools": tools })
}

impl Scheduler {
    pub(crate) async fn handle_mcp(
        &self,
        pool: &Pool,
        body: Value,
        is_admin: bool,
    ) -> Result<Response> {
        let features = Features::from_env(&self.env);
        let id = body.get("id").cloned().unwrap_or(Value::Null);
        let Some(method) = body["method"].as_str() else {
            return rpc_err(id, -32600, "invalid JSON-RPC request: missing method");
        };

        match method {
            "initialize" => rpc_ok(
                id,
                json!({
                    "protocolVersion": "2025-03-26",
                    "capabilities": {
                        "tools": { "listChanged": false },
                        "resources": { "subscribe": false, "listChanged": false }
                    },
                    "serverInfo": {
                        "name": "instacompute-worker",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
            ),
            "notifications/initialized" | "ping" => rpc_ok(id, json!({})),
            "tools/list" => rpc_ok(id, tool_list(is_admin, features)),
            "resources/list" => rpc_ok(
                id,
                json!({
                    "resources": [
                        { "uri": "ic://features", "name": "Enabled Features", "mimeType": "application/json" },
                        { "uri": "ic://config/pool", "name": "Effective Routing Pool", "mimeType": "application/json" },
                        { "uri": "ic://marketplace/catalog", "name": "Service Marketplace Catalog", "mimeType": "application/json" },
                        { "uri": "ic://marketplace/accounts", "name": "Connected Service Accounts", "mimeType": "application/json" },
                        { "uri": "ic://telemetry/insights", "name": "Routing Telemetry Insights", "mimeType": "application/json" }
                    ]
                }),
            ),
            "resources/read" => {
                let uri = body["params"]["uri"].as_str().unwrap_or("");
                let mp = self.load_marketplace().await?;
                let effective = mp.effective_pool(pool);
                let data = match uri {
                    "ic://features" => json!(features),
                    "ic://config/pool" => json!(effective),
                    "ic://marketplace/catalog" => json!(builtin_catalog()),
                    "ic://marketplace/accounts" => json!(mp),
                    "ic://telemetry/insights" => {
                        let events = self.load_routing_events().await?;
                        json!(analyze_events(&events))
                    }
                    _ => return rpc_err(id, -32002, "resource not found"),
                };
                rpc_ok(
                    id,
                    json!({
                        "contents": [{
                            "uri": uri,
                            "mimeType": "application/json",
                            "text": serde_json::to_string_pretty(&data).unwrap_or_default()
                        }]
                    }),
                )
            }
            "tools/call" => {
                let name = body["params"]["name"].as_str().unwrap_or("");
                let args = body["params"]
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                self.call_mcp_tool(id, pool, name, args, is_admin, features)
                    .await
            }
            _ => rpc_err(id, -32601, &format!("method not found: {method}")),
        }
    }

    async fn call_mcp_tool(
        &self,
        id: Value,
        pool: &Pool,
        name: &str,
        args: Value,
        is_admin: bool,
        features: Features,
    ) -> Result<Response> {
        let mut mp = self.load_marketplace().await?;
        let effective = mp.effective_pool(pool);

        match name {
            "ic_fleet_status" => {
                let paused = self.paused().await?;
                let leases = self.leases().await?;
                let paused_accounts: Vec<String> = self
                    .state
                    .storage()
                    .get("paused_accounts")
                    .await?
                    .unwrap_or_default();
                let hosts: Value = self
                    .state
                    .storage()
                    .get("hosts")
                    .await?
                    .unwrap_or_else(|| json!({}));
                rpc_ok(
                    id,
                    tool_text(json!({
                        "features": features,
                        "paused": paused,
                        "paused_accounts": paused_accounts,
                        "strategy": effective.strategy,
                        "shadow_strategy": mp.routing_override.shadow_strategy,
                        "pooling_approved": effective.pooling_approved,
                        "accounts": effective.accounts.iter().map(|a| json!({
                            "name": a.name,
                            "provider": a.provider,
                            "reserve": a.reserve,
                            "runner": a.runner
                        })).collect::<Vec<_>>(),
                        "marketplace_accounts": mp.accounts.len(),
                        "active_leases": leases.len(),
                        "hosts": hosts
                    })),
                )
            }
            "ic_usage_insights" => {
                let events = self.load_routing_events().await?;
                let insights = analyze_events(&events);
                rpc_ok(id, tool_text(json!(insights)))
            }
            "ic_find_bottlenecks" => {
                let events = self.load_routing_events().await?;
                let insights = analyze_events(&events);
                rpc_ok(
                    id,
                    tool_text(json!({
                        "total_events": insights.total_events,
                        "bottlenecks": insights.bottlenecks
                    })),
                )
            }
            "ic_replay_strategy" | "ic_propose_policy" => {
                let events = self.load_routing_events().await?;
                let profiles = self.build_replay_profiles(&effective, &mp);
                let proposal = replay_strategies(&events, &profiles);
                rpc_ok(id, tool_text(json!(proposal)))
            }
            "ic_marketplace_list" => rpc_ok(
                id,
                tool_text(json!({
                    "catalog": builtin_catalog(),
                    "accounts": mp.accounts,
                    "routing_override": mp.routing_override
                })),
            ),
            "ic_marketplace_upsert_account" => {
                if !is_admin || !features.config_api {
                    return rpc_err(id, -32001, "admin token and CONFIG_API_ENABLED required");
                }
                let acct: ServiceAccount = match serde_json::from_value(args) {
                    Ok(a) => a,
                    Err(e) => return rpc_err(id, -32602, &format!("invalid account: {e}")),
                };
                if let Err(e) = mp.upsert(acct.clone(), now()) {
                    return rpc_err(id, -32602, &e);
                }
                self.save_marketplace(&mp).await?;
                rpc_ok(
                    id,
                    tool_text(
                        json!({ "status": "saved", "account": acct, "total_accounts": mp.accounts.len() }),
                    ),
                )
            }
            "ic_marketplace_remove_account" => {
                if !is_admin || !features.config_api {
                    return rpc_err(id, -32001, "admin token and CONFIG_API_ENABLED required");
                }
                let Some(acct_id) = args["id"].as_str() else {
                    return rpc_err(id, -32602, "missing id");
                };
                let removed = mp.remove(acct_id);
                if removed {
                    self.save_marketplace(&mp).await?;
                }
                rpc_ok(id, tool_text(json!({ "removed": removed, "id": acct_id })))
            }
            "ic_apply_routing_policy" => {
                if !is_admin || !features.config_api {
                    return rpc_err(id, -32001, "admin token and CONFIG_API_ENABLED required");
                }
                let dry_run = args["dry_run"].as_bool().unwrap_or(true);
                let mut next = mp.routing_override.clone();
                if let Some(s) = args["strategy"].as_str() {
                    next.strategy = serde_json::from_value(json!(s)).ok();
                }
                if let Some(s) = args["shadow_strategy"].as_str() {
                    if s == "none" {
                        next.shadow_strategy = None;
                    } else {
                        next.shadow_strategy = serde_json::from_value(json!(s)).ok();
                    }
                }
                if let Some(p) = args["pooling_approved"].as_bool() {
                    next.pooling_approved = Some(p);
                }
                let preview_mp = MarketplaceState {
                    accounts: mp.accounts.clone(),
                    routing_override: next.clone(),
                };
                let preview_pool = preview_mp.effective_pool(pool);
                if let Err(e) = preview_pool.validate() {
                    return rpc_err(id, -32602, &format!("invalid pool after override: {e}"));
                }
                if !dry_run {
                    mp.routing_override = next.clone();
                    self.save_marketplace(&mp).await?;
                }
                rpc_ok(
                    id,
                    tool_text(json!({
                        "dry_run": dry_run,
                        "applied": !dry_run,
                        "routing_override": next,
                        "effective_strategy": preview_pool.strategy,
                        "effective_accounts": preview_pool.accounts.len()
                    })),
                )
            }
            _ => rpc_err(id, -32601, &format!("unknown tool: {name}")),
        }
    }

    pub(crate) async fn load_marketplace(&self) -> Result<MarketplaceState> {
        if let Some(mp) = self
            .state
            .storage()
            .get::<MarketplaceState>("marketplace")
            .await?
        {
            return Ok(mp);
        }
        // Optional Cloudflare D1 fallback when a `DB` binding is configured in wrangler.toml.
        if let Ok(db) = self.env.d1("DB") {
            let stmt = db.prepare("SELECT v FROM ic_kv WHERE k = 'marketplace' LIMIT 1");
            if let Ok(Some(row)) = stmt.first::<serde_json::Value>(None).await
                && let Some(raw) = row.get("v").and_then(|v| v.as_str())
                && let Ok(mp) = serde_json::from_str::<MarketplaceState>(raw)
            {
                return Ok(mp);
            }
        }
        Ok(MarketplaceState::default())
    }

    pub(crate) async fn save_marketplace(&self, mp: &MarketplaceState) -> Result<()> {
        self.state.storage().put("marketplace", mp).await?;
        // Mirror to Cloudflare D1 if `DB` binding is configured.
        if let Ok(db) = self.env.d1("DB")
            && let Ok(raw) = serde_json::to_string(mp)
        {
            let ts = (worker::Date::now().as_millis() / 1000) as i64;
            if let Ok(stmt) = db
                .prepare(
                    "INSERT INTO ic_kv (k, v, updated_at) VALUES ('marketplace', ?1, ?2) \
                     ON CONFLICT(k) DO UPDATE SET v = excluded.v, updated_at = excluded.updated_at",
                )
                .bind(&[raw.into(), (ts as f64).into()])
            {
                let _ = stmt.run().await;
            }
        }
        Ok(())
    }

    pub(crate) fn d1_bound(&self) -> bool {
        self.env.d1("DB").is_ok()
    }

    pub(crate) async fn load_routing_events(&self) -> Result<Vec<RoutingEvent>> {
        Ok(self
            .state
            .storage()
            .get::<Vec<RoutingEvent>>("routing_events")
            .await?
            .unwrap_or_default())
    }

    pub(crate) async fn record_routing_event(&self, ev: RoutingEvent) -> Result<()> {
        if !Features::from_env(&self.env).telemetry {
            return Ok(());
        }
        let mut events = self.load_routing_events().await?;
        events.push(ev);
        if events.len() > 500 {
            let drain = events.len() - 500;
            events.drain(0..drain);
        }
        self.state.storage().put("routing_events", events).await
    }
}
