//! Opt-in scale-out for explicitly trusted private repositories.
use super::*;
use std::collections::BTreeMap;
type Jobs = BTreeMap<String, Value>;
const LABEL: &str = "cf-instantcompute";
fn placement(jobs: &Jobs, id: u64, reconcile: bool, time: u64) -> Option<String> {
    let base = format!("ic-{id}");
    let mut attempts = 0;
    for (key, j) in jobs {
        if key != &base && j["job_id"] != id {
            continue;
        }
        attempts += 1;
        if !reconcile
            || j["complete"] == true
            || (j["phase"] != "done"
                && !(j["phase"] == "running" && j["serving"].is_u64() && j["serving"] != id))
            || time.saturating_sub(j["queued"].as_u64().unwrap_or(time)) < 90
        {
            return None;
        }
    }
    // Never reuse a provider idempotency key or runner registration on recovery.
    if reconcile {
        (attempts < 3).then(|| format!("{base}-r{time}"))
    } else {
        Some(base)
    }
}

impl Scheduler {
    pub(super) async fn github(&self, event: Value, reconcile: bool) -> Result<Response> {
        let job = &event["workflow_job"];
        let repository = &event["repository"];
        let Some(repo) = repository["full_name"].as_str() else {
            return Response::ok("ignored");
        };
        if repository["private"] != true {
            return Response::ok("ignored");
        }
        let Some(label) = job["labels"]
            .as_array()
            .filter(|v| v.len() == 1)
            .and_then(|v| v[0].as_str())
        else {
            return Response::ok("ignored");
        };
        let managed = ic_core::managed_label(label);
        let (cpus, mem) = match label {
            _ if managed => (0, 0),
            LABEL
            | "instantcompute"
            | "instantcompute-medium"
            | "instantcompute-instabox-medium"
            | "instabox-medium" => (4, 8192),
            "instantcompute-arm64" => (4, 8192),
            "instantcompute-small" | "instabox-small" => (2, 4096),
            "instantcompute-large" | "instabox-large" => (8, 16384),
            _ => return Response::ok("ignored"),
        };
        let mut install = None;
        let mut group = None;
        if let Ok(targets) = self.env.secret("GH_TARGETS") {
            let targets: Value = serde_json::from_str(&targets.to_string())?;
            let target = &targets[repo];
            install = event["installation"]["id"].as_u64();
            if install.is_none() || !target["id"].is_u64() || target["id"] != repository["id"] {
                return Response::ok("ignored");
            }
            group = target["group"].as_u64();
        } else if !self
            .env
            .var("GITHUB_REPOSITORY")
            .is_ok_and(|s| s.to_string() == repo)
        {
            return Response::ok("ignored");
        }
        let store = self.state.storage();
        let mut jobs: Jobs = store.get("jobs").await?.unwrap_or_default();
        let Some(id) = job["id"].as_u64() else {
            return Response::error("missing job", 400);
        };
        let name = format!("ic-{id}");
        match event["action"].as_str() {
            Some("queued") => {
                if reconcile
                    && let (Some(age), Some(installation)) = (event["age"].as_u64(), install)
                    && age >= 180
                {
                    let mut warned: BTreeMap<String, u64> =
                        store.get("queue_alerts").await?.unwrap_or_default();
                    warned.retain(|_, sent| now().saturating_sub(*sent) < 86400);
                    if !warned.contains_key(&name) {
                        let scope = json!({"repo_id":repository["id"],"installation":installation});
                        let body = json!({
                            "name":"InstantCompute queue delay",
                            "head_sha":job["head_sha"],
                            "status":"completed","conclusion":"neutral",
                            "output":{
                                "title":format!("Job {id} has waited {age}s for {label}"),
                                "summary":"The scheduler is checking for a missed assignment. Inspect the runner queue and provider capacity before rerunning."
                            }
                        });
                        match github::request(
                            &self.env,
                            &scope,
                            &format!("repos/{repo}/check-runs"),
                            body,
                        )
                        .await
                        {
                            Ok(_) => {
                                warned.insert(name.clone(), now());
                                store.put("queue_alerts", warned).await?;
                            }
                            Err(e) => {
                                console_warn!("unable to report queue delay for {}: {}", id, e)
                            }
                        }
                    }
                }
                let Some(key) = placement(&jobs, id, reconcile, now()) else {
                    return Response::ok("duplicate");
                };
                let time = now();
                jobs.insert(
                    key,
                    json!({
                        "job_id":id,"recovery":reconcile.then_some(time),"phase":"waiting",
                        "fallback":managed,"queued":time,"actor":event["sender"]["login"],
                        "expires":time+900,"repo":repo,"repo_id":repository["id"],
                        "installation":install,"group":group,"label":label,"sha":job["head_sha"],
                        "cpus":cpus,"mem":mem
                    }),
                );
            }
            Some("completed" | "in_progress") => {
                let finished = event["action"] == "completed";
                if finished {
                    jobs.entry(name.clone()).or_insert_with(
                        || json!({"phase":"done","expires":now()+3600,"repo":repo}),
                    );
                }
                for (key, j) in &mut jobs {
                    if (key == &name || j["job_id"] == id) && j["repo"] == repo {
                        if finished {
                            j["complete"] = json!(true);
                        }
                        if j["phase"] == "waiting" || j["phase"] == "claimed" {
                            j["phase"] = json!("done");
                        }
                    }
                }
                if !finished {
                    if let Some(target) = job["runner_name"].as_str()
                        && let Some(runner) = jobs.get_mut(target)
                        && runner["repo"] == repo
                    {
                        runner["serving"] = json!(id);
                    }
                    store.put("jobs", jobs).await?;
                    return Response::ok("assigned");
                }
                let Some(target) = job["runner_name"].as_str() else {
                    store.put("jobs", jobs).await?;
                    return Response::ok("cancelled");
                };
                if let Some(v) = jobs.get_mut(target)
                    && v["phase"] != "done"
                    && (v["repo"] == repo
                        || (group.is_some()
                            && v["group"].as_u64() == group
                            && v["installation"].as_u64() == install))
                {
                    v["finished"] = json!(now());
                    v["conclusion"] = job["conclusion"].clone();
                    v["phase"] = if v["fleet"].is_string() {
                        json!("release")
                    } else {
                        json!("delete")
                    }
                }
            }
            _ => return Response::ok("ignored"),
        }
        store.put("jobs", jobs).await?;
        store.set_alarm(Duration::from_secs(2)).await?;
        Response::ok("accepted")
    }
    pub(super) async fn advance(&self, pool: &Pool) -> Result<bool> {
        let store = self.state.storage();
        let mut jobs: Jobs = store.get("jobs").await?.unwrap_or_default();
        if let Some(j) = jobs
            .values()
            .find(|j| j["phase"] == "waiting" && j["expires"].as_u64().unwrap_or(0) <= now())
        {
            github::failure(&self.env, j, "No eligible capacity within 15 minutes").await;
        }
        for j in jobs.values_mut() {
            if j["expires"].as_u64().unwrap_or(0) <= now()
                && j["machine"].is_string()
                && j["cleanup_until"].is_null()
                && j["phase"] != "done"
            {
                j["phase"] = json!("delete");
                j["cleanup_until"] = json!(now() + 600);
                j["expires"] = j["cleanup_until"].clone();
            }
        }
        jobs.retain(|_, j| j["expires"].as_u64().unwrap_or(0) > now());
        // Persist the selected account before creation. An interrupted alarm can
        // replay exactly the same request on that account with the same key.
        let mut pending = false;
        if let Some((name, j)) = jobs
            .iter_mut()
            .filter(|(_, j)| j["phase"] == "waiting")
            .min_by_key(|(_, j)| j["last_check"].as_u64().unwrap_or_default())
        {
            j["last_check"] = json!(now());
            pending = true;
            let mut filter = Filter {
                vcpus: j["cpus"]
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .filter(|&n| n > 0),
                mem_mib: j["mem"]
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .filter(|&n| n > 0),
                api_ci: true,
                allow_paid: false,
                ..Default::default()
            };
            let label = j["label"].as_str().unwrap_or_default().to_string();
            let can_instabox = !ic_core::managed_label(&label) && label != "instantcompute-arm64";
            let can_overflow = label != "instantcompute-instabox-medium";
            // Tier 1: Included InstaBox starts first (skipping free-tier accounts that reject templateId: "ci").
            let mut choice = if can_instabox && self.charge(j, true).await? {
                self.choose(pool, &filter, false).await?
            } else {
                None
            };
            // Tier 2: Exhausted included InstaBox starts -> mark fallback for overflow (Freestyle / Modal)
            // and trigger OVERFLOW_URL once. Wait OVERFLOW_GRACE_SECS (default 90s) before Tier 3 paid starts.
            if choice.is_none() && can_overflow {
                j["fallback"] = json!(true);
                let fallback_since = match j["fallback_since"].as_u64() {
                    Some(t) => t,
                    None => {
                        let t = now();
                        j["fallback_since"] = json!(t);
                        t
                    }
                };
                if j["overflow_sent"] != true
                    && let (Ok(url), Ok(hook)) = (
                        self.env.var("OVERFLOW_URL"),
                        self.env.secret("OVERFLOW_HOOK"),
                    )
                    && let Some(job_id) = j["job_id"]
                        .as_u64()
                        .or_else(|| name.strip_prefix("ic-").and_then(|s| s.parse::<u64>().ok()))
                {
                    let body = json!({
                        "jobId": job_id,
                        "recovery":j["recovery"],
                        "label": label,
                        "repo": j["repo"],
                    });
                    let headers = Headers::new();
                    let _ = headers.set("Authorization", &format!("Bearer {}", hook));
                    let _ = headers.set("Content-Type", "application/json");
                    let mut init = RequestInit::new();
                    init.with_method(Method::Post)
                        .with_headers(headers)
                        .with_body(Some(body.to_string().into()))
                        .with_redirect(RequestRedirect::Manual);
                    if let Ok(req) = Request::new_with_init(&url.to_string(), &init) {
                        if let Ok(response) = Fetch::Request(req).send().await
                            && (200..300).contains(&response.status_code())
                        {
                            j["overflow_sent"] = json!(true);
                        } else {
                            console_warn!("overflow dispatch failed for {}", name);
                        }
                    }
                }
                let grace = self
                    .env
                    .var("OVERFLOW_GRACE_SECS")
                    .ok()
                    .and_then(|v| v.to_string().parse::<u64>().ok())
                    .unwrap_or(90);
                // Tier 3: Only after overflow grace window expires without a fleet claim, use paid extra starts
                // within InstaBox's enforced extraDayCapUSD.
                if can_instabox
                    && j["recovery"].is_null()
                    && now().saturating_sub(fallback_since) >= grace
                    && self.charge(j, true).await?
                {
                    filter.allow_paid = true;
                    choice = self.choose(pool, &filter, false).await?;
                }
            } else if choice.is_none()
                && can_instabox
                && !can_overflow
                && self.charge(j, true).await?
            {
                // Explicitly pinned to InstaBox (no overflow) -> allow capped paid starts immediately.
                filter.allow_paid = true;
                choice = self.choose(pool, &filter, false).await?;
            }
            if let Some(choice) = choice
                && self.charge(j, false).await?
            {
                j["claimed"] = json!(now());
                j["phase"] = json!("creating");
                j["account"] = json!(choice.account);
                j["expires"] = json!(now() + 3600);
                console_log!("reserved runner for {}", name);
                store.put("jobs", &jobs).await?;
            }
        }
        for (name, j) in jobs
            .iter_mut()
            .filter(|(_, v)| {
                v["phase"] == "boot" || v["phase"] == "delete" || v["phase"] == "creating"
            })
            .take(8)
        {
            pending = true;
            let Some(a) = pool.accounts.iter().find(|a| a.name == j["account"]) else {
                continue;
            };
            if j["phase"] == "creating" {
                let body = json!({"name":name,"templateId":"ci","vcpus":j["cpus"],"memMiB":j["mem"],"deleteAfterSeconds":3600,"autoSuspendAfterSeconds":0,"vault":false,"secrets":[]});
                match api(
                    &self.env,
                    a,
                    "machines",
                    Method::Post,
                    Some(body),
                    Some(name),
                )
                .await
                {
                    Ok(op) => {
                        j["machine"] = op["machineId"].clone();
                        j["op"] = op["id"].clone();
                        j["phase"] = json!("boot")
                    }
                    Err(e) => {
                        console_error!("runner create {} failed: {}", name, e);
                        github::failure(&self.env, j, "Machine creation failed").await;
                        j["phase"] = json!("done")
                    }
                }
                continue;
            }
            let Some(machine) = j["machine"].as_str() else {
                continue;
            };
            if j["phase"] == "delete" {
                if api(
                    &self.env,
                    a,
                    &format!("machines/{machine}"),
                    Method::Delete,
                    None,
                    Some(&format!("end-{name}")),
                )
                .await
                .is_ok()
                {
                    j["phase"] = json!("done")
                }
                continue;
            }
            let Some(op) = j["op"].as_str() else { continue };
            let Ok(status) = api(
                &self.env,
                a,
                &format!("operations/{op}"),
                Method::Get,
                None,
                None,
            )
            .await
            else {
                continue;
            };
            match status["state"].as_str() {
                Some("succeeded") => {
                    if self.start(a, machine, name, j).await.is_ok() {
                        j["phase"] = json!("running")
                    } else {
                        console_error!("runner launch failed for {}", name);
                        github::failure(&self.env, j, "Runner launch failed").await;
                        j["phase"] = json!("delete")
                    }
                }
                Some("failed") => {
                    github::failure(&self.env, j, "Machine boot failed").await;
                    j["phase"] = json!("delete")
                }
                _ => {}
            }
        }
        store.put("jobs", &jobs).await?;
        if !pending && !jobs.is_empty() {
            store.set_alarm(Duration::from_secs(600)).await?
        }
        Ok(pending)
    }
    async fn start(&self, a: &Account, machine: &str, name: &str, j: &Value) -> Result<()> {
        let jit = self.registration(name, j).await?;
        // Pass the short-lived config over stdin. Never send the GitHub credential to a guest.
        let script = r#"set -eu
runner=$(find /opt /home /data /usr/local -type f -name Runner.Listener -print -quit 2>/dev/null || true)
test -n "$runner"
cd "$(dirname "$runner")/.."
config=$(cat)
export RUNNER_ALLOW_RUNASROOT=1
nohup setsid ./run.sh --jitconfig "$config" </dev/null > /tmp/ic-runner.log 2>&1 &
pid=$!
sleep 1
kill -0 "$pid""#;
        let body = json!({"cmd":script,"stdin":jit,"noHistory":true});
        let output = api(
            &self.env,
            a,
            &format!("machines/{machine}/exec"),
            Method::Post,
            Some(body),
            None,
        )
        .await?;
        if output["exitCode"] != 0 {
            return Err(Error::RustError("runner process failed".into()));
        }
        Ok(())
    }

    async fn registration(&self, name: &str, j: &Value) -> Result<String> {
        let repo = j["repo"]
            .as_str()
            .ok_or_else(|| Error::RustError("missing repository".into()))?;
        let group = j["group"].as_u64();
        let scope = if group.is_some() {
            format!("orgs/{}", repo.split('/').next().unwrap())
        } else {
            format!("repos/{repo}")
        };
        let body = json!({"name":name,"runner_group_id":group.unwrap_or(1),"labels":[j["label"]],"work_folder":"_work"});
        let res = github::request(
            &self.env,
            j,
            &format!("{scope}/actions/runners/generate-jitconfig"),
            body,
        )
        .await?;
        let jit = res["encoded_jit_config"]
            .as_str()
            .ok_or_else(|| Error::RustError("GitHub rejected registration".into()))?;
        Ok(jit.to_owned())
    }
    pub(super) async fn report(&self, base_pool: &Pool) -> Result<Response> {
        let mp = self.load_marketplace().await?;
        let pool = mp.effective_pool(base_pool);
        let features = crate::Features::from_env(&self.env);
        let mut accounts = vec![];
        for a in &pool.accounts {
            let raw = api(&self.env, a, "usage", Method::Get, None, None)
                .await
                .ok()
                .unwrap_or(Value::Null);
            let cap = a.provider.capacity(&raw);
            accounts.push(json!({"name":a.name,"capacity":cap,"reserve":a.reserve,"tier":raw["org"]["tier"],"cost":raw["cost"],"limits":raw["limits"],"machines":raw["machines"],"snapshots":raw["snapshots"]}));
        }
        let jobs: Jobs = self.state.storage().get("jobs").await?.unwrap_or_default();
        let mut spend: Value = self
            .state
            .storage()
            .get("fleet_spend")
            .await?
            .unwrap_or(Value::Null);
        if let Some(m) = spend.as_object_mut() {
            m.remove("scopes");
        }
        let log = spend
            .as_object_mut()
            .and_then(|m| m.remove("timestamps"))
            .unwrap_or(json!([]));
        let windows = if let Ok(raw) = self.env.var("FLEET_START_LIMITS") {
            let limits: StartLimits = serde_json::from_str(&raw.to_string())?;
            limits.status(&serde_json::from_value::<Vec<u64>>(log)?, now())
        } else {
            vec![]
        };
        if spend.get("day").is_none() {
            spend = Value::Null;
        }
        let limit = self
            .env
            .var("FLEET_BUDGET")
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s.to_string()).ok())
            .and_then(|v| v["daily_cents"].as_u64());
        let paused = self.paused().await?;
        let paused_accounts: Vec<String> = self
            .state
            .storage()
            .get("paused_accounts")
            .await?
            .unwrap_or_default();
        let hosts: Jobs = self.state.storage().get("hosts").await?.unwrap_or_default();
        let webhook_events: Vec<Value> = self
            .state
            .storage()
            .get("webhook_events")
            .await?
            .unwrap_or_default();
        let webhooks_configured = webhooks::configured_summary(&self.env);
        let rows:Vec<_>=jobs.iter().map(|(id,j)|json!({"id":id,"repo":j["repo"],"phase":j["phase"],"account":j["account"],"queued":j["queued"],"label":j["label"],"route":j["route"],"reused":j["reused"],"claimed":j["claimed"],"finished":j["finished"],"retried":j["retried"],"result":j["conclusion"],"machine":j["machine"],"webhook_state":j["webhook_state"],"webhook_reason":j["webhook_reason"]})).collect();
        let events = if features.telemetry {
            self.load_routing_events().await?
        } else {
            vec![]
        };
        let insights = ic_core::telemetry::analyze_events(&events);
        let profiles = self.build_replay_profiles(&pool, &mp);
        let replay = ic_core::telemetry::replay_strategies(&events, &profiles);
        let recent_events: Vec<_> = events.iter().rev().take(60).cloned().collect();
        let mut r = Response::from_json(&json!({
            "mode": "cloudflare-worker",
            "hostable": true,
            "storage": {
                "backend": if self.d1_bound() { "cloudflare-d1+do" } else { "cloudflare-do-sqlite" },
                "target": if self.d1_bound() { "D1 binding DB + Durable Object SQLite" } else { "Durable Object SQLite" },
                "persistent": true,
                "healthy": true,
                "detail": if self.d1_bound() {
                    "Cloudflare Workers Durable Object with D1 replication (ic_kv)"
                } else {
                    "Cloudflare Workers Durable Object SQLite (bind D1 as DB for SQL replication)"
                }
            },
            "presets": ic_core::presets::builtin_presets(),
            "features": features,
            "hosts": hosts,
            "paused_accounts": paused_accounts,
            "start_windows": windows,
            "paused": paused,
            "daily_cents": limit,
            "day": now()/86400,
            "spend": spend,
            "accounts": accounts,
            "jobs": rows,
            "leases": self.leases().await?.len(),
            "webhook_events": webhook_events,
            "webhooks_configured": webhooks_configured,
            "marketplace": {
                "catalog": ic_core::marketplace::builtin_catalog(),
                "accounts": mp.accounts,
                "routing_override": mp.routing_override,
                "effective_strategy": pool.strategy,
                "pooling_approved": pool.pooling_approved
            },
            "telemetry": {
                "insights": insights,
                "recent_events": recent_events
            },
            "replay": replay
        }))?;
        r.headers_mut().set("Cache-Control", "no-store")?;
        Ok(r)
    }
    pub(super) async fn fleet(&self, msg: Value, grant: &policy::Grant) -> Result<Response> {
        if !grant.permits(&msg, None) {
            return Response::error("agent outside grant", 403);
        }
        let store = self.state.storage();
        let mut jobs: Jobs = store.get("jobs").await?.unwrap_or_default();
        let Some(agent) = msg["agent"].as_str().filter(|s| valid_label(s)) else {
            return Response::error("bad agent", 400);
        };
        if matches!(msg["op"].as_str(), Some("demand" | "status"))
            && msg["metrics"].is_object()
            && let Some(account) = msg["account"].as_str().filter(|s| valid_label(s))
        {
            let host = agent
                .rsplit_once('-')
                .filter(|(p, s)| !p.is_empty() && s.parse::<u8>().is_ok_and(|n| n < 16))
                .map_or(agent, |(p, _)| p);
            let mut hosts: Jobs = store.get("hosts").await?.unwrap_or_default();
            let key = format!("{account}/{host}");
            let m = &msg["metrics"];
            let active = m["active"].as_u64().unwrap_or(17);
            let slots = m["slots"].as_u64().unwrap_or(0);
            hosts.retain(|_, v| {
                now().saturating_sub(v["seen"].as_u64().unwrap_or_default()) < 86400
            });
            let prev = hosts.get(&key);
            if (hosts.len() < 128 || prev.is_some())
                && (1..=16).contains(&slots)
                && active <= slots
                && prev.is_none_or(|v| {
                    v["active"] != active
                        || now().saturating_sub(v["seen"].as_u64().unwrap_or_default()) >= 60
                })
            {
                hosts.insert(key,json!({"seen":now(),"active":active,"slots":slots,"cpus":m["cpus"].as_u64(),"available_mib":m["available_mib"].as_u64(),"disk_mib":m["disk_mib"].as_u64()}));
                store.put("hosts", hosts).await?;
            }
        }
        if (msg["op"] == "claim" || msg["op"] == "demand")
            && store
                .get::<Vec<String>>("paused_accounts")
                .await?
                .unwrap_or_default()
                .iter()
                .any(|v| msg["account"] == v.as_str())
        {
            return Response::from_json(&if msg["op"] == "claim" {
                Value::Null
            } else {
                json!({"waiting":false})
            });
        }
        if msg["op"] == "demand" {
            let oldest = jobs
                .values()
                .filter(|j| {
                    j["phase"] == "waiting"
                        && grant.permits(&msg, Some(j))
                        && j["fallback"] == true
                        && j["expires"].as_u64().unwrap_or_default() > now()
                })
                .filter_map(|j| j["queued"].as_u64())
                .min();
            let waiting = oldest.is_some() && !self.paused().await?;
            return Response::from_json(
                &json!({"waiting":waiting,"age_seconds":oldest.map(|t|now().saturating_sub(t))}),
            );
        }
        if msg["op"] == "claim" {
            let Some(account) = msg["account"].as_str().filter(|s| valid_label(s)) else {
                return Response::error("bad account", 400);
            };
            if jobs
                .values()
                .any(|j| j["fleet"] == agent && j["phase"] != "done")
            {
                return Response::from_json(&Value::Null);
            }
            let first = msg["reuse"].as_str().and_then(|id| jobs.get(id)).cloned();
            let Some((id, j)) = jobs
                .iter_mut()
                .filter(|(_, j)| {
                    j["phase"] == "waiting"
                        && grant.permits(&msg, Some(j))
                        && j["fallback"] == true
                        && j["expires"].as_u64().unwrap_or_default() > now()
                })
                .min_by_key(|(_, j)| j["queued"].as_u64())
            else {
                return Response::from_json(&Value::Null);
            };
            j["reused"] = json!(
                first
                    .as_ref()
                    .is_some_and(|v| grant.reuse(&msg, j, v, now()))
            );
            j["registered"] = json!(false);
            // Reserve before exposing the claim. Failed handoffs stay charged.
            if !self.charge(j, false).await? {
                return Response::from_json(&Value::Null);
            }
            let reused_flag = j["reused"].as_bool().unwrap_or(false);
            let label_str = j["label"].as_str().map(String::from);
            let reply = json!({"id":id});
            j["route"] = msg["label"].clone();
            j["claimed"] = json!(now());
            j["phase"] = json!("claimed");
            j["account"] = json!(account);
            j["fleet"] = json!(agent);
            j["expires"] = json!(now() + 3600);
            store.put("jobs", jobs).await?;
            let _ = self
                .record_routing_event(ic_core::telemetry::RoutingEvent {
                    ts: now(),
                    kind: "claim".into(),
                    label: label_str,
                    requested_account: None,
                    chosen_account: Some(account.into()),
                    shadow_account: None,
                    strategy: "fleet".into(),
                    outcome: if reused_flag {
                        "reused".into()
                    } else {
                        "placed".into()
                    },
                    reused: reused_flag,
                    cost_cents: 0,
                    latency_ms: 0,
                    reason: None,
                })
                .await;
            return Response::from_json(&reply);
        }
        let id = msg["id"].as_str().unwrap_or("");
        let Some(j) = jobs.get_mut(id).filter(|j| j["fleet"] == agent) else {
            return Response::from_json(&json!({"release":true}));
        };
        if !grant.permits(&msg, Some(j))
            || j["account"] != msg["account"]
            || j.get("route").unwrap_or(&j["label"]) != &msg["label"]
        {
            return Response::error("job outside grant", 403);
        }
        let mut reply = json!({"release":j["phase"]=="release" || j["phase"]=="done" || j["expires"].as_u64().unwrap_or_default()<=now()});
        match msg["op"].as_str() {
            Some("ready") if j["phase"] == "claimed" && reply["release"] == false => {
                reply["jit"] = json!(self.registration(id, j).await?);
                j["registered"] = json!(true);
                j["phase"] = json!("running");
            }
            Some("status") => return Response::from_json(&reply),
            Some("deleted") => {
                // A caller that never requested JIT has no GitHub registration.
                // Allow one more placement only after confirmed cleanup.
                if j["phase"] == "claimed"
                    && j["retried"] != true
                    && j["queued"].as_u64().is_some_and(|q| now() < q + 900)
                    && j["fallback"] == true
                {
                    j["phase"] = json!("waiting");
                    j["retried"] = json!(true);
                    j["reused"] = Value::Null;
                    j["expires"] = json!(j["queued"].as_u64().unwrap() + 900);
                    j["fleet"] = Value::Null;
                    j["account"] = Value::Null;
                    store.set_alarm(Duration::from_secs(2)).await?;
                } else {
                    j["phase"] = json!("done");
                }
            }
            _ => return Response::error("invalid transition", 409),
        }
        store.put("jobs", jobs).await?;
        Response::from_json(&reply)
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::*;
    #[test]
    fn never_recreate_live_completed_or_recently_failed_demand() {
        let mut jobs = Jobs::new();
        assert_eq!(placement(&jobs, 1, false, 1).unwrap(), "ic-1");
        for phase in [
            "waiting", "claimed", "creating", "running", "boot", "release", "delete",
        ] {
            jobs.insert("ic-1".into(), json!({"phase":phase,"queued":1}));
            assert_eq!(placement(&jobs, 1, true, 900), None);
        }
        jobs.insert(
            "ic-1".into(),
            json!({"phase":"running","serving":2,"queued":1}),
        );
        assert_eq!(placement(&jobs, 1, true, 120).unwrap(), "ic-1-r120");
        jobs.insert("ic-1".into(), json!({"phase":"done","queued":1}));
        assert_eq!(placement(&jobs, 1, false, 120), None);
        assert_eq!(placement(&jobs, 1, true, 60), None);
        let recovered = placement(&jobs, 1, true, 120).unwrap();
        assert_eq!(recovered, "ic-1-r120");
        jobs.insert(
            recovered,
            json!({"phase":"waiting","job_id":1,"queued":120}),
        );
        assert_eq!(placement(&jobs, 1, true, 240), None);
        jobs.insert(
            "ic-2".into(),
            json!({"phase":"done","queued":1,"complete":true}),
        );
        assert_eq!(placement(&jobs, 2, true, 900), None);
    }
}
