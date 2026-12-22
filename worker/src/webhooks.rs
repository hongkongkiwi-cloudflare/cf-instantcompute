//! Optional webhook receivers for compute providers and CI services.
//!
//! Every receiver is fail-closed and optional: if no secret is configured for a
//! provider/account or CI service, the endpoint returns 404 ("webhook disabled")
//! and existing polling/alarm reconciliation continues unaffected.

use super::*;
use base64::{Engine, engine::general_purpose::STANDARD as B64_STD};
use hmac::{Hmac, Mac};
use sha2::Sha256;
use std::collections::BTreeMap;

const MAX_REPLAY_SKEW_SECS: u64 = 300;
const MAX_STORED_EVENTS: usize = 100;

pub const SUPPORTED_PROVIDERS: &[&str] = &[
    "instabox",
    "daytona",
    "e2b",
    "proxmox",
    "kubernetes",
    "generic",
];

pub const SUPPORTED_CI_SERVICES: &[&str] = &[
    "gitlab",
    "forgejo",
    "gitea",
    "buildkite",
    "bitbucket",
    "circleci",
    "azure",
    "jenkins",
    "woodpecker",
    "drone",
    "teamcity",
    "generic",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebhookRoute {
    Provider { provider: String, account: String },
    Ci { service: String, target: Option<String> },
}

pub fn parse_route(path: &str) -> Option<WebhookRoute> {
    let rest = path.strip_prefix("/webhooks/")?;
    let parts: Vec<&str> = rest.split('/').collect();
    match parts.as_slice() {
        ["instabox", account] if valid_label(account) => Some(WebhookRoute::Provider {
            provider: "instabox".into(),
            account: (*account).into(),
        }),
        ["provider", provider, account]
            if SUPPORTED_PROVIDERS.contains(provider) && valid_label(account) =>
        {
            Some(WebhookRoute::Provider {
                provider: (*provider).into(),
                account: (*account).into(),
            })
        }
        ["ci", service] if SUPPORTED_CI_SERVICES.contains(service) => Some(WebhookRoute::Ci {
            service: (*service).into(),
            target: None,
        }),
        ["ci", service, target]
            if SUPPORTED_CI_SERVICES.contains(service) && valid_label(target) =>
        {
            Some(WebhookRoute::Ci {
                service: (*service).into(),
                target: Some((*target).into()),
            })
        }
        _ => None,
    }
}

fn secret_map(env: &Env, name: &str) -> BTreeMap<String, String> {
    env.secret(name)
        .ok()
        .and_then(|s| serde_json::from_str::<BTreeMap<String, String>>(&s.to_string()).ok())
        .unwrap_or_default()
}

pub fn lookup_secret(env: &Env, route: &WebhookRoute) -> Option<String> {
    match route {
        WebhookRoute::Provider { provider, account } => {
            if provider == "instabox" {
                let ib = secret_map(env, "INSTABOX_WEBHOOK_SECRETS");
                if let Some(s) = ib.get(account).or_else(|| ib.get("*"))
                    && !s.is_empty()
                {
                    return Some(s.clone());
                }
            }
            let map = secret_map(env, "PROVIDER_WEBHOOK_SECRETS");
            let exact = format!("{provider}/{account}");
            let wildcard = format!("{provider}/*");
            map.get(&exact)
                .or_else(|| map.get(&wildcard))
                .filter(|s| !s.is_empty())
                .cloned()
        }
        WebhookRoute::Ci { service, target } => {
            let map = secret_map(env, "CI_WEBHOOK_SECRETS");
            if let Some(t) = target {
                let exact = format!("{service}/{t}");
                if let Some(s) = map.get(&exact)
                    && !s.is_empty()
                {
                    return Some(s.clone());
                }
            }
            map.get(service).filter(|s| !s.is_empty()).cloned()
        }
    }
}

/// Returns non-secret names of configured optional webhook receivers for `/admin`.
pub fn configured_summary(env: &Env) -> Value {
    let mut providers: Vec<String> = Vec::new();
    for k in secret_map(env, "INSTABOX_WEBHOOK_SECRETS").keys() {
        providers.push(format!("instabox/{k}"));
    }
    for k in secret_map(env, "PROVIDER_WEBHOOK_SECRETS").keys() {
        if !providers.contains(k) {
            providers.push(k.clone());
        }
    }
    providers.sort();

    let mut ci: Vec<String> = Vec::new();
    if env.secret("WEBHOOK_SECRET").is_ok() {
        ci.push("github".into());
    }
    for k in secret_map(env, "CI_WEBHOOK_SECRETS").keys() {
        if !ci.contains(k) {
            ci.push(k.clone());
        }
    }
    ci.sort();

    json!({
        "providers": providers,
        "ci": ci,
    })
}

pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn verify_hmac_sha256_hex(secret: &str, data: &[u8], header: &str) -> bool {
    if secret.is_empty() || header.is_empty() {
        return false;
    }
    let raw_hex = header
        .trim()
        .strip_prefix("sha256=")
        .or_else(|| header.trim().strip_prefix("v1="))
        .unwrap_or(header.trim());
    let Ok(sig) = hex::decode(raw_hex) else {
        return false;
    };
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret.as_bytes()) else {
        return false;
    };
    mac.update(data);
    mac.verify_slice(&sig).is_ok()
}

/// Standard Webhooks / Svix verification (`whsec_...` secret, `v1,<base64>` signature).
pub fn verify_standard_webhooks(
    secret: &str,
    id: &str,
    timestamp: &str,
    signature_header: &str,
    body: &[u8],
    now_secs: u64,
) -> bool {
    if secret.is_empty() || id.is_empty() || timestamp.is_empty() || signature_header.is_empty() {
        return false;
    }
    let Ok(ts) = timestamp.trim().parse::<u64>() else {
        return false;
    };
    if now_secs.abs_diff(ts) > MAX_REPLAY_SKEW_SECS {
        return false;
    }
    let key_bytes = if let Some(b64) = secret.strip_prefix("whsec_") {
        let Ok(decoded) = B64_STD.decode(b64) else {
            return false;
        };
        decoded
    } else {
        secret.as_bytes().to_vec()
    };
    if key_bytes.is_empty() {
        return false;
    }
    let mut signed_content = Vec::with_capacity(id.len() + timestamp.len() + body.len() + 2);
    signed_content.extend_from_slice(id.as_bytes());
    signed_content.push(b'.');
    signed_content.extend_from_slice(timestamp.trim().as_bytes());
    signed_content.push(b'.');
    signed_content.extend_from_slice(body);

    for token in signature_header.split_whitespace() {
        if let Some(b64_sig) = token.strip_prefix("v1,")
            && let Ok(sig) = B64_STD.decode(b64_sig)
            && let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(&key_bytes)
        {
            mac.update(&signed_content);
            if mac.verify_slice(&sig).is_ok() {
                return true;
            }
        }
    }
    false
}

/// Buildkite supports `X-Buildkite-Signature: timestamp=<ts>,signature=<hex>` or `X-Buildkite-Token`.
pub fn verify_buildkite(
    secret: &str,
    sig_header: Option<&str>,
    token_header: Option<&str>,
    body: &[u8],
    now_secs: u64,
) -> bool {
    if secret.is_empty() {
        return false;
    }
    if let Some(hdr) = sig_header
        && !hdr.is_empty()
    {
        let mut ts_val = None;
        let mut sig_val = None;
        for part in hdr.split(',') {
            let part = part.trim();
            if let Some(v) = part.strip_prefix("timestamp=") {
                ts_val = Some(v);
            } else if let Some(v) = part.strip_prefix("signature=") {
                sig_val = Some(v);
            }
        }
        if let (Some(ts_str), Some(sig_hex)) = (ts_val, sig_val)
            && let Ok(ts) = ts_str.parse::<u64>()
            && now_secs.abs_diff(ts) <= MAX_REPLAY_SKEW_SECS
        {
            let mut payload = Vec::with_capacity(ts_str.len() + 1 + body.len());
            payload.extend_from_slice(ts_str.as_bytes());
            payload.push(b'.');
            payload.extend_from_slice(body);
            return verify_hmac_sha256_hex(secret, &payload, sig_hex);
        }
        return false;
    }
    if let Some(tok) = token_header {
        return ct_eq(secret.as_bytes(), tok.as_bytes());
    }
    false
}

/// Header lookup abstraction so verification is unit-testable without Workers runtime.
pub trait HeaderMap {
    fn get_header(&self, name: &str) -> Option<String>;
}

impl HeaderMap for Headers {
    fn get_header(&self, name: &str) -> Option<String> {
        self.get(name).ok().flatten()
    }
}

fn verify_std_or_svix(
    secret: &str,
    headers: &impl HeaderMap,
    body: &[u8],
    now_secs: u64,
) -> bool {
    let id = headers
        .get_header("webhook-id")
        .or_else(|| headers.get_header("svix-id"));
    let ts = headers
        .get_header("webhook-timestamp")
        .or_else(|| headers.get_header("svix-timestamp"));
    let sig = headers
        .get_header("webhook-signature")
        .or_else(|| headers.get_header("svix-signature"));
    match (id, ts, sig) {
        (Some(id), Some(ts), Some(sig)) => {
            verify_standard_webhooks(secret, &id, &ts, &sig, body, now_secs)
        }
        _ => false,
    }
}

fn verify_bearer_or_token(secret: &str, header: Option<&str>) -> bool {
    let Some(h) = header else {
        return false;
    };
    let val = h.strip_prefix("Bearer ").unwrap_or(h);
    !secret.is_empty() && ct_eq(secret.as_bytes(), val.as_bytes())
}

pub fn verify_request(
    route: &WebhookRoute,
    headers: &impl HeaderMap,
    body: &[u8],
    secret: &str,
    now_secs: u64,
) -> bool {
    if secret.is_empty() {
        return false;
    }
    match route {
        WebhookRoute::Provider { provider, .. } => match provider.as_str() {
            "instabox" | "daytona" => verify_std_or_svix(secret, headers, body, now_secs),
            "e2b" => {
                if let Some(sig) = headers
                    .get_header("e2b-signature")
                    .or_else(|| headers.get_header("x-e2b-signature"))
                    .or_else(|| headers.get_header("x-hub-signature-256"))
                    && verify_hmac_sha256_hex(secret, body, &sig)
                {
                    return true;
                }
                verify_std_or_svix(secret, headers, body, now_secs)
            }
            "proxmox" | "kubernetes" | "generic" => {
                if verify_std_or_svix(secret, headers, body, now_secs) {
                    return true;
                }
                if let Some(sig) = headers
                    .get_header("x-ic-signature")
                    .or_else(|| headers.get_header("x-hub-signature-256"))
                {
                    return verify_hmac_sha256_hex(secret, body, &sig);
                }
                false
            }
            _ => false,
        },
        WebhookRoute::Ci { service, .. } => match service.as_str() {
            "gitlab" => verify_bearer_or_token(
                secret,
                headers.get_header("x-gitlab-token").as_deref(),
            ),
            "forgejo" | "gitea" => {
                let sig = headers
                    .get_header("x-forgejo-signature")
                    .or_else(|| headers.get_header("x-gitea-signature"))
                    .or_else(|| headers.get_header("x-hub-signature-256"));
                sig.is_some_and(|s| verify_hmac_sha256_hex(secret, body, &s))
            }
            "buildkite" => verify_buildkite(
                secret,
                headers.get_header("x-buildkite-signature").as_deref(),
                headers.get_header("x-buildkite-token").as_deref(),
                body,
                now_secs,
            ),
            "bitbucket" => headers
                .get_header("x-hub-signature")
                .or_else(|| headers.get_header("x-hub-signature-256"))
                .is_some_and(|s| verify_hmac_sha256_hex(secret, body, &s)),
            "circleci" => headers
                .get_header("circleci-signature")
                .is_some_and(|s| verify_hmac_sha256_hex(secret, body, &s)),
            "azure" => {
                if let Some(sig) = headers
                    .get_header("x-azure-signature")
                    .or_else(|| headers.get_header("x-hub-signature-256"))
                {
                    return verify_hmac_sha256_hex(secret, body, &sig);
                }
                verify_bearer_or_token(
                    secret,
                    headers
                        .get_header("x-azure-token")
                        .or_else(|| headers.get_header("authorization"))
                        .as_deref(),
                )
            }
            "jenkins" => {
                if let Some(sig) = headers
                    .get_header("x-jenkins-signature")
                    .or_else(|| headers.get_header("x-hub-signature-256"))
                {
                    return verify_hmac_sha256_hex(secret, body, &sig);
                }
                verify_bearer_or_token(
                    secret,
                    headers.get_header("x-jenkins-token").as_deref(),
                )
            }
            "woodpecker" | "drone" => {
                if let Some(sig) = headers
                    .get_header("x-woodpecker-signature")
                    .or_else(|| headers.get_header("x-drone-signature"))
                    .or_else(|| headers.get_header("x-hub-signature-256"))
                {
                    return verify_hmac_sha256_hex(secret, body, &sig);
                }
                verify_bearer_or_token(
                    secret,
                    headers
                        .get_header("x-woodpecker-token")
                        .or_else(|| headers.get_header("x-drone-token"))
                        .or_else(|| headers.get_header("authorization"))
                        .as_deref(),
                )
            }
            "teamcity" => {
                if let Some(sig) = headers
                    .get_header("x-teamcity-signature")
                    .or_else(|| headers.get_header("x-hub-signature-256"))
                {
                    return verify_hmac_sha256_hex(secret, body, &sig);
                }
                verify_bearer_or_token(
                    secret,
                    headers.get_header("x-teamcity-token").as_deref(),
                )
            }
            "generic" => {
                if verify_std_or_svix(secret, headers, body, now_secs) {
                    return true;
                }
                headers
                    .get_header("x-ic-signature")
                    .or_else(|| headers.get_header("x-hub-signature-256"))
                    .is_some_and(|s| verify_hmac_sha256_hex(secret, body, &s))
            }
            _ => false,
        },
    }
}

fn first_str<'a>(v: &'a Value, pointers: &[&str]) -> Option<&'a str> {
    pointers
        .iter()
        .find_map(|p| v.pointer(p).and_then(Value::as_str))
        .filter(|s| !s.is_empty())
}

fn first_id_string(v: &Value, pointers: &[&str]) -> Option<String> {
    pointers.iter().find_map(|p| {
        let val = v.pointer(p)?;
        if let Some(s) = val.as_str() {
            (!s.is_empty()).then(|| s.to_owned())
        } else {
            val.as_u64().map(|n| n.to_string())
        }
    })
}

fn classify_provider_state(event: &str, to_state: Option<&str>) -> &'static str {
    let e = event.to_ascii_lowercase();
    let s = to_state.unwrap_or_default().to_ascii_lowercase();
    if e.contains("error") || e.contains("fail") || s == "error" || s == "failed" {
        "error"
    } else if e.contains("delete") || e.contains("kill") || e.contains("destroy") || s == "deleted"
    {
        "deleted"
    } else if e.contains("suspend") || e.contains("pause") || s == "suspended" || s == "paused" {
        "suspended"
    } else if e.contains("stop") || e.contains("archive") || s == "stopped" || s == "archived" {
        "stopped"
    } else if e.contains("start") || e.contains("resume") || s == "started" || s == "running" {
        "started"
    } else if e.contains("create") || s == "created" || s == "creating" {
        "created"
    } else {
        "info"
    }
}

fn classify_ci_state(event: &str, status: Option<&str>, conclusion: Option<&str>) -> &'static str {
    let e = event.to_ascii_lowercase();
    let st = status.unwrap_or_default().to_ascii_lowercase();
    let c = conclusion.unwrap_or_default().to_ascii_lowercase();
    if c == "failure"
        || c == "failed"
        || c == "error"
        || st == "failed"
        || st == "error"
        || e.contains("fail")
    {
        "failed"
    } else if c == "canceled" || c == "cancelled" || st == "canceled" || st == "cancelled" {
        "cancelled"
    } else if st == "completed"
        || st == "finished"
        || st == "success"
        || st == "passed"
        || e.contains("complete")
        || e.contains("finish")
    {
        "completed"
    } else if st == "running"
        || st == "in_progress"
        || st == "started"
        || st == "inprogress"
        || e.contains("start")
    {
        "running"
    } else if st == "queued"
        || st == "pending"
        || st == "scheduled"
        || st == "created"
        || e.contains("schedule")
        || e.contains("queue")
    {
        "queued"
    } else {
        "info"
    }
}

pub fn normalize_event(
    route: &WebhookRoute,
    headers: &impl HeaderMap,
    payload: &Value,
    now_secs: u64,
) -> Value {
    let delivery_id = headers
        .get_header("webhook-id")
        .or_else(|| headers.get_header("svix-id"))
        .or_else(|| headers.get_header("x-request-uuid"))
        .or_else(|| headers.get_header("x-gitlab-event-uuid"))
        .or_else(|| headers.get_header("x-forgejo-delivery"))
        .or_else(|| headers.get_header("x-gitea-delivery"))
        .or_else(|| first_id_string(payload, &["/id", "/eventId", "/event_id"]))
        .unwrap_or_else(|| format!("evt-{now_secs}"));

    match route {
        WebhookRoute::Provider { provider, account } => {
            let event_name = first_str(
                payload,
                &["/type", "/event", "/eventType", "/event_type", "/action"],
            )
            .unwrap_or("sandbox.event");
            let to_state = first_str(
                payload,
                &[
                    "/data/to",
                    "/data/state",
                    "/data/status",
                    "/to",
                    "/state",
                    "/status",
                    "/sandbox/state",
                ],
            );
            let from_state = first_str(payload, &["/data/from", "/from"]);
            let machine_id = first_id_string(
                payload,
                &[
                    "/data/sandboxId",
                    "/data/sandbox_id",
                    "/data/machineId",
                    "/data/machine_id",
                    "/data/id",
                    "/sandboxId",
                    "/sandbox_id",
                    "/machineId",
                    "/sandbox/id",
                ],
            );
            let machine_name = first_str(
                payload,
                &[
                    "/data/name",
                    "/data/sandboxName",
                    "/data/machineName",
                    "/name",
                    "/sandbox/name",
                    "/data/metadata/name",
                ],
            );
            let reason = first_str(
                payload,
                &[
                    "/data/reason",
                    "/data/error",
                    "/data/message",
                    "/data/errorMessage",
                    "/reason",
                    "/error",
                    "/message",
                ],
            );
            let state = classify_provider_state(event_name, to_state);
            json!({
                "id": delivery_id,
                "source": "provider",
                "service": provider,
                "account": account,
                "event": event_name,
                "state": state,
                "from": from_state,
                "to": to_state,
                "machine": machine_id,
                "machine_name": machine_name,
                "reason": reason,
                "at": now_secs,
            })
        }
        WebhookRoute::Ci { service, target } => {
            let header_event = headers
                .get_header("x-gitlab-event")
                .or_else(|| headers.get_header("x-forgejo-event"))
                .or_else(|| headers.get_header("x-gitea-event"))
                .or_else(|| headers.get_header("x-buildkite-event"))
                .or_else(|| headers.get_header("x-event-key"));
            let event_name = first_str(
                payload,
                &[
                    "/event",
                    "/eventType",
                    "/type",
                    "/object_kind",
                    "/action",
                ],
            )
            .map(str::to_owned)
            .or(header_event)
            .unwrap_or_else(|| "ci.event".into());

            let status = first_str(
                payload,
                &[
                    "/build_status",
                    "/workflow_job/status",
                    "/job/state",
                    "/build/state",
                    "/status",
                    "/resource/status",
                    "/build/status",
                    "/pipeline/status",
                    "/state",
                ],
            );
            let conclusion = first_str(
                payload,
                &[
                    "/workflow_job/conclusion",
                    "/job/status",
                    "/resource/result",
                    "/build/result",
                    "/build_failure_reason",
                    "/conclusion",
                    "/result",
                ],
            );
            let repo = first_str(
                payload,
                &[
                    "/repository/full_name",
                    "/project/path_with_namespace",
                    "/repository/name",
                    "/project/name",
                    "/pipeline/slug",
                    "/repo/slug",
                    "/project/slug",
                    "/resource/definition/name",
                    "/repo",
                ],
            );
            let job_id = first_id_string(
                payload,
                &[
                    "/build_id",
                    "/workflow_job/id",
                    "/job/id",
                    "/build/id",
                    "/resource/id",
                    "/pipeline/id",
                    "/job_id",
                ],
            );
            let label = first_str(
                payload,
                &[
                    "/build_name",
                    "/workflow_job/name",
                    "/job/name",
                    "/build/name",
                    "/pipeline/name",
                    "/name",
                ],
            );
            let state = classify_ci_state(&event_name, status, conclusion);
            json!({
                "id": delivery_id,
                "source": "ci",
                "service": service,
                "account": target.clone().unwrap_or_else(|| service.clone()),
                "event": event_name,
                "state": state,
                "repo": repo,
                "job": job_id,
                "label": label,
                "reason": conclusion.or(status),
                "at": now_secs,
            })
        }
    }
}

/// Applies a normalized provider webhook event to the current jobs map.
/// Returns `(jobs_changed, needs_immediate_alarm, matched_job_id)`.
pub fn apply_provider_event_to_jobs(
    jobs: &mut BTreeMap<String, Value>,
    event: &Value,
    now_secs: u64,
) -> (bool, bool, Option<String>) {
    if event["source"] != "provider" {
        return (false, false, None);
    }
    let account = event["account"].as_str().unwrap_or_default();
    let machine_id = event["machine"].as_str().unwrap_or_default();
    let machine_name = event["machine_name"].as_str().unwrap_or_default();
    if machine_id.is_empty() && machine_name.is_empty() {
        return (false, false, None);
    }

    let matched_key = jobs
        .iter()
        .find(|(job_id, j)| {
            let same_account =
                account.is_empty() || j["account"].as_str() == Some(account);
            let same_machine = (!machine_id.is_empty()
                && j["machine"].as_str() == Some(machine_id))
                || (!machine_name.is_empty()
                    && (job_id.as_str() == machine_name
                        || j["machine"].as_str() == Some(machine_name)));
            same_account && same_machine
        })
        .map(|(k, _)| k.clone());

    let Some(key) = matched_key else {
        return (false, false, None);
    };
    let Some(j) = jobs.get_mut(&key) else {
        return (false, false, None);
    };

    let state = event["state"].as_str().unwrap_or("info");
    let phase = j["phase"].as_str().unwrap_or_default().to_owned();
    j["webhook_state"] = json!(state);
    j["webhook_at"] = json!(now_secs);
    if let Some(reason) = event["reason"].as_str() {
        j["webhook_reason"] = json!(reason);
    }

    let mut needs_alarm = false;
    match state {
        "started" => {
            if phase == "boot" {
                needs_alarm = true;
            }
        }
        "error" => {
            if matches!(phase.as_str(), "creating" | "boot" | "running") {
                j["phase"] = json!("delete");
                if j.get("conclusion").is_none() || j["conclusion"].is_null() {
                    j["conclusion"] = json!("provider_error");
                }
                needs_alarm = true;
            }
        }
        "suspended" => {
            let reason = event["reason"].as_str().unwrap_or_default().to_ascii_lowercase();
            if matches!(phase.as_str(), "boot" | "running")
                && (reason.contains("limit") || reason.contains("quota") || reason.contains("plan"))
            {
                needs_alarm = true;
            }
        }
        "deleted" => {
            if phase == "delete" {
                j["phase"] = json!("done");
            } else if matches!(phase.as_str(), "boot" | "running") {
                j["phase"] = json!("done");
                j["finished"] = json!(now_secs);
                if j.get("conclusion").is_none() || j["conclusion"].is_null() {
                    j["conclusion"] = json!("machine_deleted");
                }
            }
        }
        _ => {}
    }
    (true, needs_alarm, Some(key))
}

impl Scheduler {
    pub(super) async fn webhook(&self, mut event: Value) -> Result<Response> {
        let store = self.state.storage();
        let mut jobs: BTreeMap<String, Value> = store.get("jobs").await?.unwrap_or_default();
        let (changed, needs_alarm, matched_job) =
            apply_provider_event_to_jobs(&mut jobs, &event, now());
        if let Some(job_id) = matched_job {
            event["job"] = json!(job_id);
        }
        if changed {
            store.put("jobs", jobs).await?;
        }

        let mut events: Vec<Value> = store.get("webhook_events").await?.unwrap_or_default();
        let dedup_id = event["id"].as_str().unwrap_or_default();
        let dedup_svc = event["service"].as_str().unwrap_or_default();
        let is_dup = !dedup_id.is_empty()
            && events.iter().any(|e| {
                e["id"].as_str() == Some(dedup_id) && e["service"].as_str() == Some(dedup_svc)
            });
        if !is_dup {
            events.insert(0, event);
            events.truncate(MAX_STORED_EVENTS);
            store.put("webhook_events", events).await?;
        }

        if needs_alarm {
            store.set_alarm(Duration::from_secs(1)).await?;
        }
        Response::from_json(&json!({"ok": true, "dedup": is_dup}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestHeaders(BTreeMap<String, String>);
    impl TestHeaders {
        fn new(pairs: &[(&str, &str)]) -> Self {
            Self(
                pairs
                    .iter()
                    .map(|(k, v)| (k.to_ascii_lowercase(), (*v).to_owned()))
                    .collect(),
            )
        }
    }
    impl HeaderMap for TestHeaders {
        fn get_header(&self, name: &str) -> Option<String> {
            self.0.get(&name.to_ascii_lowercase()).cloned()
        }
    }

    fn sign_std(secret: &str, id: &str, ts: &str, body: &[u8]) -> String {
        let key = B64_STD.decode(secret.strip_prefix("whsec_").unwrap()).unwrap();
        let mut mac = Hmac::<Sha256>::new_from_slice(&key).unwrap();
        mac.update(format!("{id}.{ts}.").as_bytes());
        mac.update(body);
        format!("v1,{}", B64_STD.encode(mac.finalize().into_bytes()))
    }

    fn sign_hex(secret: &str, data: &[u8]) -> String {
        let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(data);
        hex::encode(mac.finalize().into_bytes())
    }

    #[test]
    fn route_parsing() {
        assert_eq!(
            parse_route("/webhooks/instabox/primary"),
            Some(WebhookRoute::Provider {
                provider: "instabox".into(),
                account: "primary".into(),
            })
        );
        assert_eq!(
            parse_route("/webhooks/provider/daytona/prod-1"),
            Some(WebhookRoute::Provider {
                provider: "daytona".into(),
                account: "prod-1".into(),
            })
        );
        assert_eq!(
            parse_route("/webhooks/provider/e2b/main"),
            Some(WebhookRoute::Provider {
                provider: "e2b".into(),
                account: "main".into(),
            })
        );
        assert_eq!(
            parse_route("/webhooks/ci/gitlab"),
            Some(WebhookRoute::Ci {
                service: "gitlab".into(),
                target: None,
            })
        );
        assert_eq!(
            parse_route("/webhooks/ci/buildkite/org-a"),
            Some(WebhookRoute::Ci {
                service: "buildkite".into(),
                target: Some("org-a".into()),
            })
        );
        assert_eq!(parse_route("/webhooks/provider/unknown/acct"), None);
        assert_eq!(parse_route("/webhooks/instabox/../evil"), None);
        assert_eq!(parse_route("/webhooks/ci/unknown"), None);
    }

    #[test]
    fn standard_webhooks_instabox_and_daytona() {
        let secret = format!("whsec_{}", B64_STD.encode(b"super-secret-signing-key-32bytes"));
        let body = br#"{"type":"sandbox.started","data":{"sandboxId":"sbx_123","name":"ic-42"}}"#;
        let ts = "1700000000";
        let sig = sign_std(&secret, "msg_1", ts, body);

        let ib_route = parse_route("/webhooks/instabox/primary").unwrap();
        let hdrs = TestHeaders::new(&[
            ("webhook-id", "msg_1"),
            ("webhook-timestamp", ts),
            ("webhook-signature", &format!("v1,invalid {sig}")),
        ]);
        assert!(verify_request(&ib_route, &hdrs, body, &secret, 1700000010));
        // Replay window exceeded
        assert!(!verify_request(&ib_route, &hdrs, body, &secret, 1700000500));
        // Tampered body
        assert!(!verify_request(&ib_route, &hdrs, b"{}", &secret, 1700000010));

        // Daytona with svix-* headers
        let dt_route = parse_route("/webhooks/provider/daytona/prod").unwrap();
        let svix_hdrs = TestHeaders::new(&[
            ("svix-id", "msg_1"),
            ("svix-timestamp", ts),
            ("svix-signature", &sig),
        ]);
        assert!(verify_request(&dt_route, &svix_hdrs, body, &secret, 1700000010));
    }

    #[test]
    fn e2b_and_ci_verifiers() {
        let secret = "test-secret-key";
        let body = br#"{"event":"test"}"#;
        let hex_sig = sign_hex(secret, body);

        // E2B
        let e2b = parse_route("/webhooks/provider/e2b/main").unwrap();
        assert!(verify_request(
            &e2b,
            &TestHeaders::new(&[("e2b-signature", &format!("sha256={hex_sig}"))]),
            body,
            secret,
            1700000000,
        ));

        // GitLab
        let gitlab = parse_route("/webhooks/ci/gitlab").unwrap();
        assert!(verify_request(
            &gitlab,
            &TestHeaders::new(&[("X-Gitlab-Token", secret)]),
            body,
            secret,
            1700000000,
        ));
        assert!(!verify_request(
            &gitlab,
            &TestHeaders::new(&[("X-Gitlab-Token", "wrong")]),
            body,
            secret,
            1700000000,
        ));

        // Forgejo / Gitea
        let forgejo = parse_route("/webhooks/ci/forgejo").unwrap();
        assert!(verify_request(
            &forgejo,
            &TestHeaders::new(&[("X-Forgejo-Signature", &hex_sig)]),
            body,
            secret,
            1700000000,
        ));

        // CircleCI
        let circleci = parse_route("/webhooks/ci/circleci").unwrap();
        assert!(verify_request(
            &circleci,
            &TestHeaders::new(&[("circleci-signature", &format!("v1={hex_sig}"))]),
            body,
            secret,
            1700000000,
        ));

        // Bitbucket
        let bitbucket = parse_route("/webhooks/ci/bitbucket").unwrap();
        assert!(verify_request(
            &bitbucket,
            &TestHeaders::new(&[("X-Hub-Signature", &format!("sha256={hex_sig}"))]),
            body,
            secret,
            1700000000,
        ));

        // Buildkite HMAC signature
        let bk = parse_route("/webhooks/ci/buildkite").unwrap();
        let bk_ts = "1700000000";
        let bk_payload = format!("{bk_ts}.{}", std::str::from_utf8(body).unwrap());
        let bk_sig = sign_hex(secret, bk_payload.as_bytes());
        assert!(verify_request(
            &bk,
            &TestHeaders::new(&[(
                "X-Buildkite-Signature",
                &format!("timestamp={bk_ts},signature={bk_sig}")
            )]),
            body,
            secret,
            1700000010,
        ));
        // Buildkite token fallback
        assert!(verify_request(
            &bk,
            &TestHeaders::new(&[("X-Buildkite-Token", secret)]),
            body,
            secret,
            1700000010,
        ));

        // Azure / Jenkins / Woodpecker / Drone / TeamCity / Generic
        for (path, header, value) in [
            ("/webhooks/ci/azure", "X-Azure-Token", secret.to_owned()),
            ("/webhooks/ci/jenkins", "X-Jenkins-Token", secret.to_owned()),
            (
                "/webhooks/ci/woodpecker",
                "X-Woodpecker-Signature",
                format!("sha256={hex_sig}"),
            ),
            ("/webhooks/ci/drone", "X-Drone-Token", secret.to_owned()),
            ("/webhooks/ci/teamcity", "X-TeamCity-Token", secret.to_owned()),
            (
                "/webhooks/ci/generic",
                "X-IC-Signature",
                format!("sha256={hex_sig}"),
            ),
        ] {
            let route = parse_route(path).unwrap();
            assert!(
                verify_request(
                    &route,
                    &TestHeaders::new(&[(header, &value)]),
                    body,
                    secret,
                    1700000000,
                ),
                "failed for {path}"
            );
        }
    }

    #[test]
    fn provider_reconciliation_transitions() {
        let mut jobs = BTreeMap::new();
        jobs.insert(
            "ic-101".into(),
            json!({
                "phase": "boot",
                "account": "primary",
                "machine": "sbx_abc",
            }),
        );

        // 1. sandbox.started wakes alarm immediately
        let started_ev = normalize_event(
            &parse_route("/webhooks/instabox/primary").unwrap(),
            &TestHeaders::new(&[("webhook-id", "msg_start")]),
            &json!({"type": "sandbox.started", "data": {"sandboxId": "sbx_abc", "to": "running"}}),
            1700000100,
        );
        let (changed, alarm, matched) = apply_provider_event_to_jobs(&mut jobs, &started_ev, 1700000100);
        assert!(changed && alarm);
        assert_eq!(matched.as_deref(), Some("ic-101"));
        assert_eq!(jobs["ic-101"]["webhook_state"], "started");

        // 2. sandbox.error flips phase to delete + wakes alarm
        let err_ev = normalize_event(
            &parse_route("/webhooks/instabox/primary").unwrap(),
            &TestHeaders::new(&[("webhook-id", "msg_err")]),
            &json!({"type": "sandbox.error", "data": {"sandboxId": "sbx_abc", "reason": "OOM"}}),
            1700000110,
        );
        let (changed, alarm, _) = apply_provider_event_to_jobs(&mut jobs, &err_ev, 1700000110);
        assert!(changed && alarm);
        assert_eq!(jobs["ic-101"]["phase"], "delete");
        assert_eq!(jobs["ic-101"]["webhook_reason"], "OOM");

        // 3. sandbox.deleted confirms cleanup -> done
        let del_ev = normalize_event(
            &parse_route("/webhooks/instabox/primary").unwrap(),
            &TestHeaders::new(&[("webhook-id", "msg_del")]),
            &json!({"type": "sandbox.deleted", "data": {"sandboxId": "sbx_abc"}}),
            1700000120,
        );
        let (changed, alarm, _) = apply_provider_event_to_jobs(&mut jobs, &del_ev, 1700000120);
        assert!(changed && !alarm);
        assert_eq!(jobs["ic-101"]["phase"], "done");
    }

    #[test]
    fn ci_event_normalization() {
        let ev = normalize_event(
            &parse_route("/webhooks/ci/gitlab").unwrap(),
            &TestHeaders::new(&[
                ("X-Gitlab-Event", "Job Hook"),
                ("X-Gitlab-Event-UUID", "gl-1"),
            ]),
            &json!({
                "object_kind": "build",
                "build_id": 9912,
                "build_name": "test-rust",
                "build_status": "failed",
                "project": {"path_with_namespace": "org/repo"}
            }),
            1700000200,
        );
        assert_eq!(ev["source"], "ci");
        assert_eq!(ev["service"], "gitlab");
        assert_eq!(ev["state"], "failed");
        assert_eq!(ev["repo"], "org/repo");
        assert_eq!(ev["job"], "9912");
    }
}
