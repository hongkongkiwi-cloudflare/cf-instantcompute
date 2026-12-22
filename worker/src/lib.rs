// Enable getrandom's browser backend for RSA on wasm32.
use futures::lock::Mutex;
use getrandom as _;
use ic_core::*;
use serde_json::{Value, json};
use std::time::Duration;
use worker::*;
mod auth;
mod github;
mod policy;
mod runners;
mod webhooks;

fn now() -> u64 {
    Date::now().as_millis() / 1000
}
fn config(env: &Env) -> Result<Pool> {
    let pool: Pool = serde_json::from_str(&env.var("POOL")?.to_string())?;
    pool.validate().map_err(|s| Error::RustError(s.into()))?;
    Ok(pool)
}
#[event(fetch)]
pub async fn main(mut req: Request, env: Env, _: Context) -> Result<Response> {
    if req.path() == "/health" {
        return Response::ok("ok");
    }
    if req.path() == "/dashboard" && req.method() == Method::Get {
        let r = Response::from_html(include_str!("dashboard.html"))?;
        r.headers().set("Content-Security-Policy","default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'")?;
        return Ok(r);
    }
    if req.method() != Method::Post {
        return Response::error("POST required", 405);
    }
    match req.path().as_str() {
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
    async fn choose(&self, pool: &Pool, f: &Filter, dry: bool) -> Result<Option<Choice>> {
        if self.paused().await? {
            return Ok(None);
        }
        let usage = futures::future::join_all(pool.accounts.iter().map(|a| async move {
            let v = api(&self.env, a, "usage", Method::Get, None, None)
                .await
                .ok()?;
            a.provider.capacity(&v)
        }))
        .await;
        let mut leases = self.leases().await?;
        let result = pool.select(f, &usage, &leases);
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
        if req.path() == "/github" {
            return self.github(req.json().await?).await;
        }
        if req.path() == "/webhook" {
            return self.webhook(req.json().await?).await;
        }
        if req.path() == "/admin" {
            let action = req.headers().get("X-IC-Action")?.unwrap_or_default();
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
