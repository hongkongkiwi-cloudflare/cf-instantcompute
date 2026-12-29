//! Hostable standalone InstantCompute control plane & dashboard server (`ic serve` / `ic dashboard`).
//! Serves the same single-source-of-truth UI as Cloudflare Workers `/dashboard`, backed by:
//! - Pluggable storage: SQLite (`sqlite://`), PostgreSQL (`postgres://`), Redis (`redis://`), JSON file (`file://`), or in-memory (`memory://`)
//! - Optional Bearer token auth (`--admin-token` / `ADMIN_TOKEN`, `--viewer-token` / `VIEWER_TOKEN`) for public/container hosting
//! - Optional CORS (`--cors-origin` / `IC_CORS_ORIGIN`) so the dashboard can be hosted behind any reverse proxy or external UI
//! - Full Presets, Marketplace, Cloud Provider Readiness, Dry-Run Plan Preview, Routing Policy, and Config Import/Export APIs
use super::{
    Config,
    cloud::{self, readiness_json},
    storage::{PersistedState, StateStore, default_local_storage_url, open_store},
};
use anyhow::{Context, Result};
use ic_core::{
    marketplace::{RoutingOverride, ServiceAccount, builtin_catalog},
    presets::{apply_preset, builtin_presets},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

const DASHBOARD_HTML: &str = include_str!("../../worker/src/dashboard.html");

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[derive(Clone)]
pub struct ServeOptions {
    pub config_file: PathBuf,
    pub bind: String,
    pub storage_url: Option<String>,
    pub admin_token: Option<String>,
    pub viewer_token: Option<String>,
    pub cors_origin: Option<String>,
    pub open_browser: bool,
}

struct ServerState {
    config_path: PathBuf,
    store: Box<dyn StateStore>,
    persisted: PersistedState,
    paused: bool,
    admin_token: Option<String>,
    viewer_token: Option<String>,
    cors_origin: Option<String>,
}

impl ServerState {
    fn new(opts: &ServeOptions) -> Result<Self> {
        let url = opts
            .storage_url
            .clone()
            .or_else(|| {
                std::env::var("IC_STORAGE_URL")
                    .ok()
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| std::env::var("DATABASE_URL").ok().filter(|s| !s.is_empty()))
            .or_else(|| std::env::var("REDIS_URL").ok().filter(|s| !s.is_empty()))
            .unwrap_or_else(|| default_local_storage_url(&opts.config_file));
        let store = open_store(&url)?;
        let persisted = store.load().unwrap_or_default();
        let admin_token = opts
            .admin_token
            .clone()
            .or_else(|| std::env::var("ADMIN_TOKEN").ok().filter(|s| !s.is_empty()));
        let viewer_token = opts
            .viewer_token
            .clone()
            .or_else(|| std::env::var("VIEWER_TOKEN").ok().filter(|s| !s.is_empty()));
        let cors_origin = opts.cors_origin.clone().or_else(|| {
            std::env::var("IC_CORS_ORIGIN")
                .ok()
                .filter(|s| !s.is_empty())
        });
        Ok(Self {
            config_path: opts.config_file.clone(),
            store,
            persisted,
            paused: false,
            admin_token,
            viewer_token,
            cors_origin,
        })
    }

    fn persist(&self) -> Result<()> {
        self.store.save(&self.persisted)
    }

    fn load_config(&self) -> Option<Config> {
        std::fs::read(&self.config_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
    }

    fn is_authorized(&self, headers: &HashMap<String, String>, require_admin: bool) -> bool {
        if self.admin_token.is_none() && self.viewer_token.is_none() {
            return true;
        }
        let bearer = headers
            .get("authorization")
            .and_then(|h| h.strip_prefix("Bearer "))
            .map(str::trim);
        let Some(tok) = bearer else {
            return false;
        };
        if self.admin_token.as_deref() == Some(tok) {
            return true;
        }
        !require_admin && self.viewer_token.as_deref() == Some(tok)
    }

    fn admin_payload(&self) -> Value {
        let cfg = self.load_config();
        let mut hosts = Vec::new();
        let mut accounts = Vec::new();
        if let Some(ref c) = cfg {
            for a in &c.accounts {
                accounts.push(json!({
                    "name": a.name,
                    "provider": a.provider,
                    "daily_limit": a.daily_limit,
                    "reserve": a.reserve,
                    "pools": a.pools.len(),
                }));
                for p in &a.pools {
                    hosts.push(json!({
                        "host": format!("{}-{}", a.name, p.name),
                        "account": a.name,
                        "provider": a.provider,
                        "label": p.label,
                        "status": "ready",
                        "slots": p.shared.as_ref().map_or(1, |s| s.slots),
                        "start_cost_cents": p.start_cost_cents.unwrap_or(0),
                        "gpu": p.gpu,
                    }));
                }
            }
        }
        let catalog = builtin_catalog();
        let readiness = readiness_json();
        let storage_info = self.store.info();
        let strategy = self
            .persisted
            .marketplace
            .routing_override
            .strategy
            .map(|s| format!("{s:?}").to_lowercase())
            .unwrap_or_else(|| "cheapest".into());
        json!({
            "mode": "standalone",
            "hostable": true,
            "auth_required": self.admin_token.is_some() || self.viewer_token.is_some(),
            "paused": self.paused,
            "config_file": self.config_path.display().to_string(),
            "config_loaded": cfg.is_some(),
            "storage": storage_info,
            "agent": cfg.as_ref().map_or("local", |c| c.agent.as_str()),
            "strategy": strategy,
            "pooling_approved": self.persisted.marketplace.routing_override.pooling_approved.unwrap_or(true),
            "accounts": accounts,
            "hosts": hosts,
            "paused_accounts": [],
            "leases": [],
            "webhook_events": self.persisted.events,
            "webhooks_configured": false,
            "applied_presets": self.persisted.applied_presets,
            "features": {
                "dashboard": true,
                "config_api": true,
                "mcp": true,
                "telemetry": true,
                "local_mode": true,
                "presets": true,
                "standalone_storage": true,
            },
            "marketplace": {
                "catalog": catalog,
                "accounts": self.persisted.marketplace.accounts,
                "routing_override": self.persisted.marketplace.routing_override,
            },
            "presets": builtin_presets(),
            "telemetry": {
                "effective_strategy": strategy,
                "insights": {
                    "total_events": self.persisted.events.len(),
                    "p95_latency_ms": 0,
                    "bottlenecks": [],
                },
                "replay": {
                    "summary": "Standalone control plane — run `ic replay` or route jobs through this server to populate strategy replay metrics.",
                    "strategies": [],
                },
                "recent_events": self.persisted.events,
            },
            "cloud_providers": readiness,
        })
    }
}

fn send_response(
    mut stream: impl Write,
    status: u16,
    reason: &str,
    content_type: &str,
    cors_origin: Option<&str>,
    body: &[u8],
) -> Result<()> {
    let mut header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-IC-Mode: standalone\r\nConnection: close\r\n",
        body.len()
    );
    if let Some(origin) = cors_origin {
        header.push_str(&format!(
            "Access-Control-Allow-Origin: {origin}\r\nAccess-Control-Allow-Headers: Authorization, Content-Type, X-IC-Action\r\nAccess-Control-Allow-Methods: GET, POST, DELETE, OPTIONS\r\n"
        ));
    }
    header.push_str("\r\n");
    stream.write_all(header.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()?;
    Ok(())
}

fn json_ok(v: &Value) -> (u16, &'static str, &'static str, Vec<u8>) {
    (
        200,
        "OK",
        "application/json",
        serde_json::to_vec(v).unwrap_or_default(),
    )
}

fn json_err(
    status: u16,
    reason: &'static str,
    msg: &str,
) -> (u16, &'static str, &'static str, Vec<u8>) {
    (
        status,
        reason,
        "application/json",
        serde_json::to_vec(&json!({ "error": msg })).unwrap_or_default(),
    )
}

fn dispatch_request(
    method: &str,
    path: &str,
    headers: &HashMap<String, String>,
    body: &str,
    state: &Arc<Mutex<ServerState>>,
) -> (u16, &'static str, &'static str, Vec<u8>) {
    let clean_path = path.split('?').next().unwrap_or(path);
    if method == "OPTIONS" {
        return (204, "No Content", "text/plain", Vec::new());
    }
    match (method, clean_path) {
        ("GET", "/health") => {
            let guard = state.lock().unwrap();
            json_ok(&json!({
                "ok": true,
                "mode": "standalone",
                "storage": guard.store.info(),
            }))
        }
        ("GET", "/" | "/dashboard") => (
            200,
            "OK",
            "text/html; charset=utf-8",
            DASHBOARD_HTML.as_bytes().to_vec(),
        ),
        ("GET", "/api/providers/status") => json_ok(&readiness_json()),
        ("GET", "/api/marketplace/catalog") => json_ok(&json!({ "catalog": builtin_catalog() })),
        ("GET", "/api/presets") => json_ok(&json!({ "presets": builtin_presets() })),
        ("GET", "/api/storage") => {
            let guard = state.lock().unwrap();
            json_ok(&json!({ "storage": guard.store.info() }))
        }
        ("POST", "/admin") | ("GET", "/api/status") => {
            let mut guard = state.lock().unwrap();
            let action = headers
                .get("x-ic-action")
                .map(String::as_str)
                .unwrap_or_default();
            let require_admin = !action.is_empty();
            if !guard.is_authorized(headers, require_admin) {
                return json_err(401, "Unauthorized", "unauthorized");
            }
            match action {
                "pause" => guard.paused = true,
                "resume" => guard.paused = false,
                _ => {}
            }
            json_ok(&guard.admin_payload())
        }
        ("POST", "/api/presets/apply") => {
            let mut guard = state.lock().unwrap();
            if !guard.is_authorized(headers, true) {
                return json_err(401, "Unauthorized", "unauthorized");
            }
            let req: Value = match serde_json::from_str(body) {
                Ok(v) => v,
                Err(e) => return json_err(400, "Bad Request", &format!("invalid JSON: {e}")),
            };
            let Some(preset_id) = req["preset_id"].as_str() else {
                return json_err(400, "Bad Request", "missing preset_id");
            };
            let replace = req["replace"].as_bool().unwrap_or(false);
            match apply_preset(
                &mut guard.persisted.marketplace,
                preset_id,
                replace,
                now_secs(),
            ) {
                Ok(preset) => {
                    if !guard
                        .persisted
                        .applied_presets
                        .iter()
                        .any(|p| p == preset_id)
                    {
                        guard.persisted.applied_presets.push(preset_id.into());
                    }
                    if let Err(e) = guard.persist() {
                        return json_err(
                            500,
                            "Internal Server Error",
                            &format!("storage save failed: {e}"),
                        );
                    }
                    json_ok(&json!({
                        "ok": true,
                        "preset": preset,
                        "marketplace": guard.persisted.marketplace,
                    }))
                }
                Err(e) => json_err(400, "Bad Request", &e),
            }
        }
        ("POST", "/api/marketplace/accounts") => {
            let mut guard = state.lock().unwrap();
            if !guard.is_authorized(headers, true) {
                return json_err(401, "Unauthorized", "unauthorized");
            }
            match serde_json::from_str::<ServiceAccount>(body) {
                Ok(acct) => match guard.persisted.marketplace.upsert(acct, now_secs()) {
                    Ok(()) => {
                        if let Err(e) = guard.persist() {
                            return json_err(
                                500,
                                "Internal Server Error",
                                &format!("storage save failed: {e}"),
                            );
                        }
                        json_ok(
                            &json!({ "ok": true, "accounts": guard.persisted.marketplace.accounts }),
                        )
                    }
                    Err(e) => json_err(400, "Bad Request", &e),
                },
                Err(e) => json_err(400, "Bad Request", &format!("invalid account JSON: {e}")),
            }
        }
        ("POST", p) if p.starts_with("/api/marketplace/accounts/") && p.ends_with("/toggle") => {
            let mut guard = state.lock().unwrap();
            if !guard.is_authorized(headers, true) {
                return json_err(401, "Unauthorized", "unauthorized");
            }
            let id = p
                .trim_start_matches("/api/marketplace/accounts/")
                .trim_end_matches("/toggle");
            let req: Value = serde_json::from_str(body).unwrap_or(Value::Null);
            let next = req["enabled"].as_bool().unwrap_or_else(|| {
                guard
                    .persisted
                    .marketplace
                    .accounts
                    .iter()
                    .find(|a| a.id == id)
                    .is_none_or(|a| !a.enabled)
            });
            if !guard
                .persisted
                .marketplace
                .set_enabled(id, next, now_secs())
            {
                return json_err(404, "Not Found", "account not found");
            }
            if let Err(e) = guard.persist() {
                return json_err(
                    500,
                    "Internal Server Error",
                    &format!("storage save failed: {e}"),
                );
            }
            json_ok(&json!({ "ok": true, "marketplace": guard.persisted.marketplace }))
        }
        ("DELETE", p) if p.starts_with("/api/marketplace/accounts/") => {
            let mut guard = state.lock().unwrap();
            if !guard.is_authorized(headers, true) {
                return json_err(401, "Unauthorized", "unauthorized");
            }
            let id = p.trim_start_matches("/api/marketplace/accounts/");
            let removed = guard.persisted.marketplace.remove(id);
            if removed && let Err(e) = guard.persist() {
                return json_err(
                    500,
                    "Internal Server Error",
                    &format!("storage save failed: {e}"),
                );
            }
            json_ok(&json!({ "ok": true, "removed": removed }))
        }
        ("POST", "/api/config/routing") => {
            let mut guard = state.lock().unwrap();
            if !guard.is_authorized(headers, true) {
                return json_err(401, "Unauthorized", "unauthorized");
            }
            match serde_json::from_str::<RoutingOverride>(body) {
                Ok(ro) => {
                    guard.persisted.marketplace.routing_override = ro;
                    if let Err(e) = guard.persist() {
                        return json_err(
                            500,
                            "Internal Server Error",
                            &format!("storage save failed: {e}"),
                        );
                    }
                    json_ok(&json!({
                        "ok": true,
                        "routing_override": guard.persisted.marketplace.routing_override,
                    }))
                }
                Err(e) => json_err(400, "Bad Request", &format!("invalid routing JSON: {e}")),
            }
        }
        ("GET", "/api/config/export") => {
            let guard = state.lock().unwrap();
            if !guard.is_authorized(headers, false) {
                return json_err(401, "Unauthorized", "unauthorized");
            }
            json_ok(&json!({
                "version": 1,
                "exported_at": now_secs(),
                "marketplace": guard.persisted.marketplace,
                "applied_presets": guard.persisted.applied_presets,
            }))
        }
        ("POST", "/api/config/import") => {
            let mut guard = state.lock().unwrap();
            if !guard.is_authorized(headers, true) {
                return json_err(401, "Unauthorized", "unauthorized");
            }
            let v: Value = match serde_json::from_str(body) {
                Ok(v) => v,
                Err(e) => return json_err(400, "Bad Request", &format!("invalid JSON: {e}")),
            };
            let mp_val = v.get("marketplace").cloned().unwrap_or(v);
            match serde_json::from_value(mp_val) {
                Ok(mp) => {
                    guard.persisted.marketplace = mp;
                    if let Err(e) = guard.persist() {
                        return json_err(
                            500,
                            "Internal Server Error",
                            &format!("storage save failed: {e}"),
                        );
                    }
                    json_ok(&json!({
                        "ok": true,
                        "marketplace": guard.persisted.marketplace,
                    }))
                }
                Err(e) => json_err(
                    400,
                    "Bad Request",
                    &format!("invalid marketplace config: {e}"),
                ),
            }
        }
        ("POST", "/api/providers/plan") => {
            let req: Value = match serde_json::from_str(body) {
                Ok(v) => v,
                Err(e) => return json_err(400, "Bad Request", &format!("invalid JSON: {e}")),
            };
            let provider = req["provider"].as_str().unwrap_or("gcloud");
            let region = req["region"].as_str();
            let project = req["project"].as_str();
            let machine = req["machine_type"].as_str();
            let image = req["image"].as_str();
            let spot = req["spot"].as_bool().unwrap_or(true);
            let timeout = req["timeout_seconds"].as_u64().unwrap_or(1800);
            let cmd_vec: Vec<String> = req["command"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .filter(|v: &Vec<String>| !v.is_empty())
                .unwrap_or_else(|| vec!["echo".into(), "hello from instantcompute".into()]);
            match cloud::build_plan(
                provider, region, project, machine, image, spot, timeout, &cmd_vec,
            ) {
                Ok(plan) => json_ok(&json!({ "ok": true, "plan": plan })),
                Err(e) => json_err(400, "Bad Request", &e.to_string()),
            }
        }
        _ => json_err(404, "Not Found", "not found"),
    }
}

fn handle_client(mut stream: std::net::TcpStream, state: &Arc<Mutex<ServerState>>) -> Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(());
    }
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 {
        return Ok(());
    }
    let method = parts[0];
    let path = parts[1];
    let mut headers = HashMap::new();
    let mut content_length: usize = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_string();
            if key == "content-length" {
                content_length = val.parse().unwrap_or(0).min(2_097_152);
            }
            headers.insert(key, val);
        }
    }
    let mut body_buf = vec![0u8; content_length];
    if content_length > 0 {
        reader.read_exact(&mut body_buf)?;
    }
    let body = String::from_utf8_lossy(&body_buf);
    let (status, reason, ct, resp) = dispatch_request(method, path, &headers, &body, state);
    let cors = state.lock().unwrap().cors_origin.clone();
    send_response(&mut stream, status, reason, ct, cors.as_deref(), &resp)
}

pub fn serve_with_options(opts: ServeOptions) -> Result<()> {
    let listener = TcpListener::bind(&opts.bind)
        .with_context(|| format!("binding dashboard server on {}", opts.bind))?;
    let addr = listener.local_addr()?;
    let url = format!("http://{addr}/dashboard");
    let server_state = ServerState::new(&opts)?;
    let sinfo = server_state.store.info();
    eprintln!("InstantCompute Control Plane & Dashboard running at {url}");
    eprintln!(
        "  Storage:  {} ({}) [{}]",
        sinfo.backend, sinfo.target, sinfo.detail
    );
    eprintln!(
        "  Auth:     {}",
        if server_state.admin_token.is_some() || server_state.viewer_token.is_some() {
            "Bearer token enabled"
        } else {
            "Local open mode (set --admin-token / ADMIN_TOKEN to protect)"
        }
    );
    eprintln!("  Config:   {}", opts.config_file.display());
    if opts.open_browser {
        #[cfg(target_os = "macos")]
        let _ = std::process::Command::new("open").arg(&url).spawn();
        #[cfg(target_os = "linux")]
        let _ = std::process::Command::new("xdg-open").arg(&url).spawn();
    }
    let state = Arc::new(Mutex::new(server_state));
    for incoming in listener.incoming() {
        match incoming {
            Ok(stream) => {
                let state_ref = Arc::clone(&state);
                std::thread::spawn(move || {
                    if let Err(e) = handle_client(stream, &state_ref) {
                        eprintln!("dashboard error: {e}");
                    }
                });
            }
            Err(e) => eprintln!("accept error: {e}"),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_state() -> Arc<Mutex<ServerState>> {
        let opts = ServeOptions {
            config_file: PathBuf::from("/tmp/nonexistent-runner.json"),
            bind: "127.0.0.1:0".into(),
            storage_url: Some("memory://".into()),
            admin_token: None,
            viewer_token: None,
            cors_origin: Some("*".into()),
            open_browser: false,
        };
        Arc::new(Mutex::new(ServerState::new(&opts).unwrap()))
    }

    #[test]
    fn dispatches_health_dashboard_presets_and_import_export() {
        let state = test_state();
        let headers = HashMap::new();

        let (code, _, ct, body) = dispatch_request("GET", "/dashboard", &headers, "", &state);
        assert_eq!(code, 200);
        assert!(ct.starts_with("text/html"));
        assert!(String::from_utf8_lossy(&body).contains("InstantCompute"));

        let (code, _, _, body) = dispatch_request("GET", "/api/presets", &headers, "", &state);
        assert_eq!(code, 200);
        let parsed: Value = serde_json::from_slice(&body).unwrap();
        assert!(parsed["presets"].as_array().unwrap().len() >= 6);

        let (code, _, _, body) = dispatch_request(
            "POST",
            "/api/presets/apply",
            &headers,
            r#"{"preset_id":"gcp-ephemeral","replace":true}"#,
            &state,
        );
        assert_eq!(code, 200);
        let parsed: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(parsed["ok"], true);
        assert!(
            !parsed["marketplace"]["accounts"]
                .as_array()
                .unwrap()
                .is_empty()
        );

        let (code, _, _, export_body) =
            dispatch_request("GET", "/api/config/export", &headers, "", &state);
        assert_eq!(code, 200);
        let (code, _, _, _) = dispatch_request(
            "POST",
            "/api/config/import",
            &headers,
            &String::from_utf8_lossy(&export_body),
            &state,
        );
        assert_eq!(code, 200);

        let (code, _, _, plan_body) = dispatch_request(
            "POST",
            "/api/providers/plan",
            &headers,
            r#"{"provider":"gcloud","region":"us-central1-a","spot":true,"command":["uname","-a"]}"#,
            &state,
        );
        assert_eq!(code, 200);
        let plan: Value = serde_json::from_slice(&plan_body).unwrap();
        assert_eq!(plan["ok"], true);
        assert_eq!(plan["plan"]["provider"], "gcloud");
    }

    #[test]
    fn enforces_bearer_auth_when_tokens_configured() {
        let opts = ServeOptions {
            config_file: PathBuf::from("/tmp/nonexistent-runner.json"),
            bind: "127.0.0.1:0".into(),
            storage_url: Some("memory://".into()),
            admin_token: Some("secret-admin".into()),
            viewer_token: Some("secret-viewer".into()),
            cors_origin: None,
            open_browser: false,
        };
        let state = Arc::new(Mutex::new(ServerState::new(&opts).unwrap()));
        let empty = HashMap::new();
        let (code, _, _, _) = dispatch_request("POST", "/admin", &empty, "", &state);
        assert_eq!(code, 401);

        let mut viewer_h = HashMap::new();
        viewer_h.insert("authorization".into(), "Bearer secret-viewer".into());
        let (code, _, _, _) = dispatch_request("POST", "/admin", &viewer_h, "", &state);
        assert_eq!(code, 200);
        let (code, _, _, _) = dispatch_request(
            "POST",
            "/api/presets/apply",
            &viewer_h,
            r#"{"preset_id":"local-dev"}"#,
            &state,
        );
        assert_eq!(code, 401);

        let mut admin_h = HashMap::new();
        admin_h.insert("authorization".into(), "Bearer secret-admin".into());
        let (code, _, _, _) = dispatch_request(
            "POST",
            "/api/presets/apply",
            &admin_h,
            r#"{"preset_id":"local-dev"}"#,
            &state,
        );
        assert_eq!(code, 200);
    }
}
