// Enable getrandom's browser backend for RSA on wasm32.
use futures::lock::Mutex;
use getrandom as _;
use ic_core::*;
use serde_json::{Value, json};
use std::time::Duration;
use worker::*;
mod auth;
mod features;
mod github;
mod mcp;
mod policy;
mod reconcile;
mod runners;
mod webhooks;
use features::Features;
use ic_core::marketplace::{MarketplaceState, RoutingOverride, ServiceAccount};
use ic_core::presets::{apply_preset, builtin_presets};
use ic_core::telemetry::{ReplayAccountProfile, RoutingEvent, replay_strategies};

fn now() -> u64 {
    Date::now().as_millis() / 1000
}
fn config(env: &Env) -> Result<Pool> {
    let pool: Pool = serde_json::from_str(&env.var("POOL")?.to_string())?;
    pool.validate().map_err(|s| Error::RustError(s.into()))?;
    Ok(pool)
}
fn check_bearer(env: &Env, secret_name: &str, header: &str) -> bool {
    env.secret(secret_name)
        .is_ok_and(|s| s.to_string().len() >= 32 && header == format!("Bearer {s}"))
}

#[event(scheduled)]
pub async fn tick(_: ScheduledEvent, env: Env, _: ScheduleContext) {
    if let Err(e) = reconcile::scan(&env).await {
        console_error!("CI queue scan failed: {}", e);
    }
}

#[event(fetch)]
pub async fn main(mut req: Request, env: Env, _: Context) -> Result<Response> {
    let features = Features::from_env(&env);
    if req.path() == "/health" {
        return Response::ok("ok");
    }
    if req.path() == "/dashboard" && req.method() == Method::Get {
        if !features.dashboard {
            return Response::error("dashboard disabled", 404);
        }
        let r = Response::from_html(include_str!("dashboard.html"))?;
        r.headers().set("Content-Security-Policy","default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'")?;
        return Ok(r);
    }
    let path = req.path();
    if path == "/api/presets" && req.method() == Method::Get {
        return Response::from_json(&json!({ "presets": builtin_presets() }));
    }
    if path.starts_with("/api/marketplace/")
        || path == "/api/config/routing"
        || path == "/api/presets/apply"
        || path == "/api/config/export"
        || path == "/api/config/import"
    {
        if !features.config_api {
            return Response::error("config api disabled", 404);
        }
        let header = req.headers().get("Authorization")?.unwrap_or_default();
        if !check_bearer(&env, "ADMIN_TOKEN", &header) {
            return Response::error("unauthorized", 401);
        }
        return env
            .durable_object("SCHEDULER")?
            .id_from_name("pool")?
            .get_stub()?
            .fetch_with_request(req)
            .await;
    }
    if req.method() != Method::Post {
        return Response::error("POST required", 405);
    }
    match path.as_str() {
        "/mcp" => {
            if !features.mcp {
                return Response::error("mcp disabled", 404);
            }
            let header = req.headers().get("Authorization")?.unwrap_or_default();
            let is_admin = check_bearer(&env, "ADMIN_TOKEN", &header);
            let is_viewer = !is_admin && check_bearer(&env, "VIEWER_TOKEN", &header);
            if !is_admin && !is_viewer {
                return Response::error("unauthorized", 401);
            }
            let body = req.text().await?;
            let mut init = RequestInit::new();
            let headers = Headers::new();
            headers.set("Content-Type", "application/json")?;
            headers.set("X-IC-Role", if is_admin { "admin" } else { "viewer" })?;
            init.with_method(Method::Post)
                .with_headers(headers)
                .with_body(Some(body.into()));
            req = Request::new_with_init("https://internal/mcp", &init)?;
        }
        "/api/telemetry/replay" => {
            if !features.telemetry {
                return Response::error("telemetry disabled", 404);
            }
            let header = req.headers().get("Authorization")?.unwrap_or_default();
            if !check_bearer(&env, "ADMIN_TOKEN", &header)
                && !check_bearer(&env, "VIEWER_TOKEN", &header)
            {
                return Response::error("unauthorized", 401);
            }
        }
        "/github" => {
            let sig = req
                .headers()
                .get("X-Hub-Signature-256")?
                .unwrap_or_default();
            let Ok(secret) = env.secret("WEBHOOK_SECRET") else {
                return Response::error("webhook disabled", 404);
            };
            let bytes = req.bytes().await?;
            if !auth::signed(&secret.to_string(), &bytes, &sig) {
                return Response::error("invalid signature", 401);
            }
            if req.headers().get("X-GitHub-Event")?.as_deref() != Some("workflow_job") {
                return Response::ok("ignored");
            }
            let mut init = RequestInit::new();
            init.with_method(Method::Post).with_body(Some(
                String::from_utf8(bytes)
                    .map_err(|_| Error::RustError("invalid body".into()))?
                    .into(),
            ));
            req = Request::new_with_init("https://internal/github", &init)?;
        }
        "/admin" | "/fleet" => {
            let key = if req.path() == "/fleet" {
                "FLEET_TOKEN"
            } else {
                "ADMIN_TOKEN"
            };
            let header = req.headers().get("Authorization")?.unwrap_or_default();
            let viewer = key == "ADMIN_TOKEN"
                && req
                    .headers()
                    .get("X-IC-Action")?
                    .unwrap_or_default()
                    .is_empty()
                && env
                    .secret("VIEWER_TOKEN")
                    .is_ok_and(|s| s.to_string().len() >= 32 && header == format!("Bearer {s}"));
            if !viewer
                && !env.secret(key).is_ok_and(|s| {
                    if key == "FLEET_TOKEN" {
                        policy::Grant::authenticate(&s.to_string(), &header).is_some()
                    } else {
                        s.to_string().len() >= 32 && header == format!("Bearer {s}")
                    }
                })
            {
                return Response::error("unauthorized", 401);
            }
        }
        "/reserve" | "/preview" => {
            let header = req.headers().get("Authorization")?.unwrap_or_default();
            let token = header.strip_prefix("Bearer ").unwrap_or("");
            if token.is_empty()
                || !(env.secret("IC_TOKEN").is_ok_and(|s| s.to_string() == token)
                    || auth::oidc(&env, token).await.is_some())
            {
                return Response::error("unauthorized", 401);
            }
        }
        path if path.starts_with("/webhooks/") => {
            let Some(route) = webhooks::parse_route(path) else {
                return Response::error("unknown webhook route", 404);
            };
            let Some(secret) = webhooks::lookup_secret(&env, &route) else {
                return Response::error("webhook disabled", 404);
            };
            let bytes = req.bytes().await?;
            if !webhooks::verify_request(&route, req.headers(), &bytes, &secret, now()) {
                return Response::error("invalid signature", 401);
            }
            let payload: Value = serde_json::from_slice(&bytes)
                .map_err(|_| Error::RustError("invalid json body".into()))?;
            let normalized = webhooks::normalize_event(&route, req.headers(), &payload, now());
            let mut init = RequestInit::new();
            init.with_method(Method::Post)
                .with_body(Some(normalized.to_string().into()));
            req = Request::new_with_init("https://internal/webhook", &init)?;
        }
        _ => return Response::error("unknown route", 404),
    }
    env.durable_object("SCHEDULER")?
        .id_from_name("pool")?
        .get_stub()?
        .fetch_with_request(req)
        .await
}

async fn api(
    env: &Env,
    a: &Account,
    path: &str,
    method: Method,
    body: Option<Value>,
    id: Option<&str>,
) -> Result<Value> {
    let mut init = RequestInit::new();
    let headers = Headers::new();
    headers.set("X-API-Key", &env.secret(&a.key_env)?.to_string())?;
    if let Some(id) = id {
        headers.set("Idempotency-Key", id)?
    }
    if method == Method::Delete {
        headers.set("X-Confirm-Delete", path.rsplit('/').next().unwrap())?
    }
    if let Some(body) = body {
        headers.set("Content-Type", "application/json")?;
        init.with_body(Some(body.to_string().into()));
    }
    init.with_headers(headers)
        .with_method(method)
        .with_redirect(RequestRedirect::Manual);
    let mut res = Fetch::Request(Request::new_with_init(&a.provider.endpoint(path), &init)?)
        .send()
        .await?;
    if !(200..300).contains(&res.status_code()) {
        return Err(Error::RustError(format!(
            "InstaBox HTTP {}",
            res.status_code()
        )));
    }
    res.json().await
}

#[durable_object]
pub struct Scheduler {
    state: State,
    env: Env,
    gate: Mutex<()>,
}
impl Scheduler {
    async fn leases(&self) -> Result<Vec<Lease>> {
        let mut leases = self
            .state
            .storage()
            .get::<Vec<Lease>>("leases")
            .await?
            .unwrap_or_default();
        leases.retain(|l| l.expires > now());
        Ok(leases)
    }
    pub(crate) fn build_replay_profiles(
        &self,
        pool: &Pool,
        mp: &MarketplaceState,
    ) -> Vec<ReplayAccountProfile> {
        let mut profiles = Vec::new();
        for (idx, a) in pool.accounts.iter().enumerate() {
            let meta = mp.accounts.iter().find(|m| m.id == a.name);
            profiles.push(ReplayAccountProfile {
                name: a.name.clone(),
                daily_limit: meta.and_then(|m| m.daily_limit).unwrap_or(100),
                reserve: a.reserve,
                cost_cents: meta.and_then(|m| m.cost_cents).unwrap_or(5),
                priority: meta.map(|m| m.priority).unwrap_or((idx as u32 + 1) * 10),
                supports_reuse: meta
                    .is_some_and(|m| m.tags.iter().any(|t| t == "reuse" || t == "shared")),
            });
        }
        for m in &mp.accounts {
            if !m.enabled || profiles.iter().any(|p| p.name == m.id) {
                continue;
            }
            if matches!(
                m.service.as_str(),
                "instabox" | "boat" | "e2b" | "daytona" | "proxmox" | "ssh" | "local"
            ) {
                profiles.push(ReplayAccountProfile {
                    name: m.id.clone(),
                    daily_limit: m.daily_limit.unwrap_or(100),
                    reserve: m.reserve,
                    cost_cents: m.cost_cents.unwrap_or(
                        if matches!(m.service.as_str(), "proxmox" | "ssh" | "local") {
                            0
                        } else {
                            5
                        },
                    ),
                    priority: m.priority,
                    supports_reuse: matches!(
                        m.service.as_str(),
                        "local" | "ssh" | "proxmox" | "boat"
                    ) || m.tags.iter().any(|t| t == "reuse" || t == "shared"),
                });
            }
        }
        profiles
    }

    async fn choose(&self, base_pool: &Pool, f: &Filter, dry: bool) -> Result<Option<Choice>> {
        let start_ms = Date::now().as_millis();
        let mp = self.load_marketplace().await?;
        let pool = mp.effective_pool(base_pool);
        let strategy_name = serde_json::to_value(pool.strategy)
            .ok()
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_else(|| "balanced".into());

        if self.paused().await? {
            let _ = self
                .record_routing_event(RoutingEvent {
                    ts: now(),
                    kind: if dry {
                        "preview".into()
                    } else {
                        "reserve".into()
                    },
                    label: None,
                    requested_account: f.account.clone(),
                    chosen_account: None,
                    shadow_account: None,
                    strategy: strategy_name,
                    outcome: "paused".into(),
                    reused: false,
                    cost_cents: 0,
                    latency_ms: Date::now().as_millis().saturating_sub(start_ms),
                    reason: Some("coordinator paused".into()),
                })
                .await;
            return Ok(None);
        }
        let paused_accounts: std::collections::BTreeSet<String> = self
            .state
            .storage()
            .get("paused_accounts")
            .await?
            .unwrap_or_default();
        let mut effective_filter = f.clone();
        for p in &paused_accounts {
            if !effective_filter.exclude.contains(p) {
                effective_filter.exclude.push(p.clone());
            }
        }
        let usage = futures::future::join_all(pool.accounts.iter().map(|a| async move {
            let v = api(&self.env, a, "usage", Method::Get, None, None)
                .await
                .ok()?;
            a.provider.capacity(&v)
        }))
        .await;
        let mut leases = self.leases().await?;
        let result = pool.select(&effective_filter, &usage, &leases);
        let shadow_account = if let Some(shadow_strat) = mp.routing_override.shadow_strategy {
            let mut shadow_pool = pool.clone();
            shadow_pool.strategy = shadow_strat;
            shadow_pool
                .select(&effective_filter, &usage, &leases)
                .map(|c| c.account)
        } else {
            None
        };
        if let Some(choice) = &result
            && !dry
        {
            leases.push(Lease {
                account: choice.account.clone(),
                expires: now() + 60,
            });
            let store = self.state.storage();
            store.put("leases", leases).await?;
            if store.get_alarm().await?.is_none() {
                store.set_alarm(Duration::from_secs(61)).await?;
            }
        }
        let cost_cents = result
            .as_ref()
            .and_then(|c| mp.accounts.iter().find(|m| m.id == c.account))
            .and_then(|m| m.cost_cents)
            .unwrap_or(0);
        let _ = self
            .record_routing_event(RoutingEvent {
                ts: now(),
                kind: if dry {
                    "preview".into()
                } else {
                    "reserve".into()
                },
                label: None,
                requested_account: f.account.clone(),
                chosen_account: result.as_ref().map(|c| c.account.clone()),
                shadow_account,
                strategy: strategy_name,
                outcome: if result.is_some() {
                    "placed".into()
                } else {
                    "exhausted".into()
                },
                reused: false,
                cost_cents: if dry { 0 } else { cost_cents },
                latency_ms: Date::now().as_millis().saturating_sub(start_ms),
                reason: if result.is_none() {
                    Some("no eligible account capacity".into())
                } else {
                    None
                },
            })
            .await;
        Ok(result)
    }
}
impl DurableObject for Scheduler {
    fn new(state: State, env: Env) -> Self {
        Self {
            state,
            env,
            gate: Mutex::new(()),
        }
    }
    async fn fetch(&self, mut req: Request) -> Result<Response> {
        let _guard = self.gate.lock().await;
        let pool = config(&self.env)?;
        if req.path() == "/github" || req.path() == "/reconcile" {
            return self
                .github(req.json().await?, req.path() == "/reconcile")
                .await;
        }
        if req.path() == "/webhook" {
            return self.webhook(req.json().await?).await;
        }
        if req.path() == "/mcp" {
            let is_admin = req.headers().get("X-IC-Role")?.as_deref() == Some("admin");
            let body: Value = match req.json().await {
                Ok(v) => v,
                Err(_) => return Response::error("invalid json", 400),
            };
            return self.handle_mcp(&pool, body, is_admin).await;
        }
        if req.path() == "/api/marketplace/accounts" && req.method() == Method::Post {
            let acct: ServiceAccount = match req.json().await {
                Ok(a) => a,
                Err(e) => return Response::error(format!("invalid account payload: {e}"), 400),
            };
            let mut mp = self.load_marketplace().await?;
            if let Err(e) = mp.upsert(acct, now()) {
                return Response::error(e, 400);
            }
            self.save_marketplace(&mp).await?;
            return Response::from_json(&json!({ "ok": true, "marketplace": mp }));
        }
        if let Some(rest) = req.path().strip_prefix("/api/marketplace/accounts/") {
            if let Some(id) = rest.strip_suffix("/toggle")
                && req.method() == Method::Post
            {
                let body: Value = req.json().await.unwrap_or_else(|_| json!({}));
                let mut mp = self.load_marketplace().await?;
                let next = body["enabled"].as_bool().unwrap_or_else(|| {
                    mp.accounts
                        .iter()
                        .find(|a| a.id == id)
                        .is_none_or(|a| !a.enabled)
                });
                if !mp.set_enabled(id, next, now()) {
                    return Response::error("account not found", 404);
                }
                self.save_marketplace(&mp).await?;
                return Response::from_json(&json!({ "ok": true, "marketplace": mp }));
            }
            if req.method() == Method::Delete {
                let mut mp = self.load_marketplace().await?;
                if !mp.remove(rest) {
                    return Response::error("account not found", 404);
                }
                self.save_marketplace(&mp).await?;
                return Response::from_json(&json!({ "ok": true, "marketplace": mp }));
            }
        }
        if req.path() == "/api/presets/apply" && req.method() == Method::Post {
            let body: Value = match req.json().await {
                Ok(v) => v,
                Err(e) => return Response::error(format!("invalid JSON: {e}"), 400),
            };
            let Some(preset_id) = body["preset_id"].as_str() else {
                return Response::error("missing preset_id", 400);
            };
            let replace = body["replace"].as_bool().unwrap_or(false);
            let mut mp = self.load_marketplace().await?;
            match apply_preset(&mut mp, preset_id, replace, now()) {
                Ok(preset) => {
                    self.save_marketplace(&mp).await?;
                    return Response::from_json(
                        &json!({ "ok": true, "preset": preset, "marketplace": mp }),
                    );
                }
                Err(e) => return Response::error(e, 400),
            }
        }
        if req.path() == "/api/config/export" && req.method() == Method::Get {
            let mp = self.load_marketplace().await?;
            return Response::from_json(&json!({
                "version": 1,
                "exported_at": now(),
                "marketplace": mp,
            }));
        }
        if req.path() == "/api/config/import" && req.method() == Method::Post {
            let body: Value = match req.json().await {
                Ok(v) => v,
                Err(e) => return Response::error(format!("invalid JSON: {e}"), 400),
            };
            let mp_val = body.get("marketplace").cloned().unwrap_or(body);
            let mp: MarketplaceState = match serde_json::from_value(mp_val) {
                Ok(v) => v,
                Err(e) => return Response::error(format!("invalid marketplace config: {e}"), 400),
            };
            self.save_marketplace(&mp).await?;
            return Response::from_json(&json!({ "ok": true, "marketplace": mp }));
        }
        if req.path() == "/api/config/routing" && req.method() == Method::Post {
            let ov: RoutingOverride = match req.json().await {
                Ok(v) => v,
                Err(e) => return Response::error(format!("invalid routing config: {e}"), 400),
            };
            let mut mp = self.load_marketplace().await?;
            let mut preview_mp = mp.clone();
            preview_mp.routing_override = ov.clone();
            if let Err(e) = preview_mp.effective_pool(&pool).validate() {
                return Response::error(format!("invalid resulting pool: {e}"), 400);
            }
            mp.routing_override = ov;
            self.save_marketplace(&mp).await?;
            return Response::from_json(
                &json!({ "ok": true, "routing_override": mp.routing_override }),
            );
        }
        if req.path() == "/api/telemetry/replay" {
            let mp = self.load_marketplace().await?;
            let effective = mp.effective_pool(&pool);
            let events = self.load_routing_events().await?;
            let profiles = self.build_replay_profiles(&effective, &mp);
            let proposal = replay_strategies(&events, &profiles);
            return Response::from_json(&proposal);
        }
        if req.path() == "/admin" {
            let action = req.headers().get("X-IC-Action")?.unwrap_or_default();
            if !action.is_empty() && !Features::from_env(&self.env).config_api {
                return Response::error("config api disabled", 404);
            }
            match action.as_str() {
                "pause" | "resume" => {
                    self.state
                        .storage()
                        .put("paused", action == "pause")
                        .await?
                }
                "" => {}
                a if a.starts_with("pause/") || a.starts_with("resume/") => {
                    let (op, name) = a.split_once('/').unwrap();
                    if !valid_label(name) {
                        return Response::error("invalid fleet account", 400);
                    }
                    let store = self.state.storage();
                    let mut paused: std::collections::BTreeSet<String> =
                        store.get("paused_accounts").await?.unwrap_or_default();
                    if op == "pause" {
                        paused.insert(name.into());
                    } else {
                        paused.remove(name);
                    }
                    store.put("paused_accounts", paused).await?;
                }
                _ => return Response::error("invalid action", 400),
            }
            return self.report(&pool).await;
        }
        if req.path() == "/fleet" {
            let header = req.headers().get("Authorization")?.unwrap_or_default();
            let Some(grant) =
                policy::Grant::authenticate(&self.env.secret("FLEET_TOKEN")?.to_string(), &header)
            else {
                return Response::error("unauthorized", 401);
            };
            return self.fleet(req.json().await?, &grant).await;
        }
        let f = match req.json::<Filter>().await {
            Ok(f) => f,
            Err(_) => return Response::error("invalid filter", 400),
        };
        Response::from_json(&self.choose(&pool, &f, req.path() == "/preview").await?)
    }
    async fn alarm(&self) -> Result<Response> {
        let _guard = self.gate.lock().await;
        let store = self.state.storage();
        let leases = self.leases().await?;
        store.put("leases", &leases).await?;
        let pending = self.advance(&config(&self.env)?).await?;
        if pending || !leases.is_empty() {
            store
                .set_alarm(Duration::from_secs(if pending { 5 } else { 60 }))
                .await?;
        }
        Response::ok("ok")
    }
}
