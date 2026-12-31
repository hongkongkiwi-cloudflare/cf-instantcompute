//! A structured FLEET_TOKEN replaces, rather than supplements, the legacy bearer.
use super::*;
use sha2::{Digest, Sha256};

pub(super) struct Grant(Option<Value>);
impl Grant {
    pub fn authenticate(secret: &str, header: &str) -> Option<Self> {
        let token = header.strip_prefix("Bearer ")?;
        if token.len() < 32 {
            return None;
        }
        if !secret.trim_start().starts_with('{') {
            return (secret == token).then_some(Self(None));
        }
        let config: Value = serde_json::from_str(secret).ok()?;
        let digest = hex::encode(Sha256::digest(token.as_bytes()));
        let rules = config.get(&digest)?.as_array()?;
        if rules.is_empty() {
            return None;
        }
        Some(Self(Some(Value::Array(rules.clone()))))
    }
    pub fn reuse(&self, msg: &Value, job: &Value, first: &Value, time: u64) -> bool {
        fn host(a: &Value) -> Option<&str> {
            let (prefix, index) = a.as_str()?.rsplit_once('-')?;
            (!prefix.is_empty() && index.parse::<usize>().ok()? < 16).then_some(prefix)
        }
        let Some(prefix) = host(&msg["agent"]) else {
            return false;
        };
        self.0
            .as_ref()
            .and_then(Value::as_array)
            .is_some_and(|rules| {
                rules.iter().any(|r| {
                    r["allow_host_reuse"] == true
                        && r["agent"] == msg["agent"]
                        && r["account"] == msg["account"]
                        && r["label"] == msg["label"]
                        && r["repo"] == job["repo"]
                })
            })
            && msg["label"].as_str().is_some_and(|l| {
                l.starts_with("instantcompute-shared-") || l == "instantcompute-linux-arm64"
            })
            && host(&first["fleet"]) == Some(prefix)
            && first["account"] == msg["account"]
            && first["route"] == msg["label"]
            && first["repo"] == job["repo"]
            && first["label"] == job["label"]
            && first["reused"] == false
            && first["registered"] == true
            && first["claimed"]
                .as_u64()
                .is_some_and(|t| time >= t && time - t < 3500)
    }
    pub fn permits(&self, msg: &Value, job: Option<&Value>) -> bool {
        let Some(rules) = &self.0 else {
            return job.is_none_or(|j| j["label"] == msg["label"]);
        };
        rules.as_array().is_some_and(|rules| {
            rules.iter().any(|r| {
                let repo_match = |rule: &str, target: &str| {
                    rule == "*"
                        || rule == target
                        || rule.strip_suffix("/*").is_some_and(|org| {
                            target.starts_with(org)
                                && target.as_bytes().get(org.len()) == Some(&b'/')
                        })
                };
                ["agent", "account", "label", "repo"]
                    .iter()
                    .all(|k| r[k].as_str().is_some_and(|v| !v.is_empty()))
                    && ["agent", "account"].iter().all(|k| r[k] == msg[k])
                    && (r["label"] == "*" || r["label"] == msg["label"])
                    && job.is_none_or(|j| {
                        r["repo"]
                            .as_str()
                            .zip(j["repo"].as_str())
                            .is_some_and(|(rule, target)| repo_match(rule, target))
                            && ((r["label"] == "*" && msg["label"] == j["label"])
                                || r["label"] == j["label"]
                                || (r["allow_arm64_fallback"] == true
                                    && j["label"] == "instantcompute-linux-arm64"
                                    && matches!(
                                        r["label"].as_str(),
                                        Some(
                                            "instantcompute-arm64"
                                                | "instantcompute-shared-linux-arm64"
                                        )
                                    )))
                    })
            })
        })
    }
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Scope {
    concurrent: Option<usize>,
    #[serde(default)]
    starts: StartLimits,
}
fn matches_scope(key: &str, j: &Value) -> bool {
    let repo = j["repo"].as_str().unwrap_or_default();
    match key.split_once('/') {
        Some(("repo", v)) => v == repo,
        Some(("org", v)) => repo.split('/').next() == Some(v),
        Some(("label", v)) => j["label"] == v,
        Some(("user", v)) => j["actor"] == v,
        _ => key == "fleet",
    }
}
fn scoped<'a>(
    rules: &std::collections::BTreeMap<String, Scope>,
    previous: &Value,
    job: &Value,
    jobs: impl Iterator<Item = &'a Value> + Clone,
    t: u64,
) -> Option<Value> {
    let mut next = json!({});
    for (key, rule) in rules {
        if !(key == "fleet"
            || matches!(key.split_once('/'),Some(("repo"|"org"|"user"|"label",v)) if !v.is_empty()))
            || !rule.starts.valid()
        {
            return None;
        }
        let mut log: Vec<u64> = match previous.get(key) {
            Some(v) => serde_json::from_value(v.clone()).ok()?,
            None => vec![],
        };
        if matches_scope(key, job) {
            if rule.concurrent.is_some_and(|n| {
                jobs.clone()
                    .filter(|j| {
                        matches_scope(key, j) && j["phase"] != "waiting" && j["phase"] != "done"
                    })
                    .count()
                    >= n
            }) || !rule.starts.allows(&log, t)
            {
                return None;
            }
            rule.starts.record(&mut log, t);
        }
        next[key] = json!(log);
    }
    Some(next)
}

fn debit(policy: &Value, ledger: &Value, label: &str, day: u64) -> Option<Value> {
    let limit = policy["daily_cents"].as_u64()?;
    let cost = if policy["free_labels"]
        .as_array()
        .is_some_and(|labels| labels.iter().any(|v| v == label))
    {
        if !policy["labels"][label].is_null() {
            return None;
        }
        0
    } else {
        policy["labels"][label].as_u64().filter(|n| *n > 0)?
    };
    let used = if ledger.is_null() || ledger["day"].as_u64()? < day {
        0
    } else if ledger["day"] == day {
        ledger["used"].as_u64()?
    } else {
        return None;
    };
    let next = used.checked_add(cost)?;
    if next > limit {
        return None;
    }
    let mut history = ledger["history"].as_array().cloned().unwrap_or_default();
    if let Some(previous) = ledger["day"].as_u64().filter(|&d| d < day) {
        history.push(json!({"day":previous,"used":ledger["used"].as_u64()?}));
    }
    history.retain(|v| {
        v["day"]
            .as_u64()
            .is_some_and(|d| d >= day.saturating_sub(30))
    });
    Some(json!({"day":day,"used":next,"history":history}))
}
impl Scheduler {
    pub(super) async fn paused(&self) -> Result<bool> {
        Ok(self
            .state
            .storage()
            .get::<bool>("paused")
            .await?
            .unwrap_or(false))
    }
    pub(super) async fn charge(&self, job: &Value, preview: bool) -> Result<bool> {
        let label = job["label"].as_str().unwrap_or_default();
        if self.paused().await? {
            return Ok(false);
        }
        // Scoped workload limits still apply to every claim on a warm host.
        let reuse = job["reused"] == true;
        let raw = self.env.var("FLEET_BUDGET").ok().filter(|_| !reuse);
        let rates = self.env.var("FLEET_START_LIMITS").ok().filter(|_| !reuse);
        let scopes = self.env.var("FLEET_SCOPES").ok();
        if scopes.is_none() && raw.is_none() && rates.is_none() {
            return Ok(true);
        }
        let store = self.state.storage();
        let ledger: Value = store.get("fleet_spend").await?.unwrap_or(Value::Null);
        let t = now();
        let mut next = if let Some(raw) = raw {
            let policy: Value = serde_json::from_str(&raw.to_string())?;
            let Some(next) = debit(&policy, &ledger, label, t / 86400) else {
                return Ok(false);
            };
            next
        } else {
            ledger.clone()
        };
        if let Some(rates) = rates {
            let limits: StartLimits = serde_json::from_str(&rates.to_string())?;
            let mut log: Vec<u64> = match ledger.get("timestamps") {
                Some(v) => serde_json::from_value(v.clone())?,
                None => vec![],
            };
            if !limits.allows(&log, t) {
                return Ok(false);
            }
            limits.record(&mut log, t);
            next["timestamps"] = json!(log);
        }
        if let Some(scopes) = scopes {
            let rules: std::collections::BTreeMap<String, Scope> =
                serde_json::from_str(&scopes.to_string())?;
            let jobs: std::collections::BTreeMap<String, Value> =
                store.get("jobs").await?.unwrap_or_default();
            let Some(log) = scoped(&rules, &ledger["scopes"], job, jobs.values(), t) else {
                return Ok(false);
            };
            next["scopes"] = log;
        }
        if !preview {
            store.put("fleet_spend", next).await?;
        }
        Ok(true)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reuse_requires_same_authorized_live_host() {
        let msg =
            json!({"agent":"a-prod-0-1","account":"a","label":"instantcompute-shared-linux-x64"});
        let mut rule = msg.clone();
        rule["repo"] = json!("org/repo");
        rule["allow_host_reuse"] = json!(true);
        let grant = Grant(Some(json!([rule])));
        let mut first = json!({"fleet":"a-prod-0-0","account":"a","repo":"org/repo","label":msg["label"],"route":msg["label"],"claimed":100,"registered":true,"reused":false});
        assert!(grant.reuse(&msg, &rule, &first, 101));
        assert!(!Grant(None).reuse(&msg, &rule, &first, 101));
        assert!(!grant.reuse(&msg, &rule, &first, 3600));
        for (field, value) in [
            ("registered", json!(false)),
            ("reused", json!(true)),
            ("account", json!("b")),
            ("fleet", json!("a-prod-1-0")),
            ("repo", json!("org/other")),
        ] {
            let old = first[field].take();
            first[field] = value;
            assert!(!grant.reuse(&msg, &rule, &first, 101));
            first[field] = old;
        }
    }
    #[test]
    fn scoped_rate_and_concurrency() {
        let rules = serde_json::from_value(
            json!({"org/a":{"concurrent":1},"repo/a/b":{"starts":{"604800":1}}}),
        )
        .unwrap();
        let j = json!({"repo":"a/b","phase":"running"});
        assert!(scoped(&rules, &Value::Null, &j, [&j].into_iter(), 10).is_none());
        let log = scoped(&rules, &Value::Null, &j, std::iter::empty(), 10).unwrap();
        assert!(scoped(&rules, &log, &j, std::iter::empty(), 11).is_none());
        assert!(scoped(&rules, &log, &j, std::iter::empty(), 604810).is_some());
    }
    #[test]
    fn fallback_requires_exact_grant() {
        let mut msg =
            json!({"agent":"a","account":"x","label":"instantcompute-arm64","repo":"o/r"});
        let job = json!({"repo":"o/r","label":"instantcompute-linux-arm64"});
        assert!(!Grant(Some(json!([msg]))).permits(&msg, Some(&job)));
        msg["allow_arm64_fallback"] = json!(true);
        let grant = Grant(Some(json!([msg])));
        assert!(grant.permits(&msg, Some(&job)));
        assert!(!grant.permits(
            &msg,
            Some(&json!({"repo":"o/other","label":"instantcompute-linux-arm64"}))
        ));
    }
    #[test]
    fn restricted_bearer_requires_one_complete_rule() {
        let key = "a".repeat(40);
        let header = format!("Bearer {key}");
        let msg = json!({"agent":"a","account":"b","label":"l","repo":"org/one"});
        let other = json!({"agent":"c","account":"b","label":"l","repo":"org/two"});
        let secret = json!({(hex::encode(Sha256::digest(key.as_bytes()))):[msg,other]}).to_string();
        let g = Grant::authenticate(&secret, &header).unwrap();
        assert!(g.permits(&msg, None) && g.permits(&msg, Some(&msg)));
        assert!(!g.permits(&msg, Some(&other)));
        for k in ["label", "account", "agent"] {
            let mut wrong = msg.clone();
            wrong[k] = json!("wrong");
            assert!(!g.permits(&wrong, None));
        }
        assert!(Grant::authenticate(&secret, &format!("Bearer {secret}")).is_none());
        assert!(Grant::authenticate(&key, &header).is_some());
        assert!(Grant::authenticate("{", &header).is_none());
    }
    #[test]
    fn explicit_free_only() {
        let mut p = json!({"daily_cents":0,"free_labels":["local"],"labels":{"vm":1}});
        let v = debit(&p, &Value::Null, "local", 1).unwrap();
        assert!(debit(&p, &v, "vm", 1).is_none());
        assert!(debit(&p, &v, "unknown", 1).is_none());
        let v = debit(&p, &v, "local", 2).unwrap();
        assert_eq!(v["history"], json!([{"day":1,"used":0}]));
        assert_eq!(debit(&p, &v, "local", 40).unwrap()["history"], json!([]));
        p["labels"]["local"] = json!(2);
        assert!(debit(&p, &v, "local", 2).is_none());
    }
    #[test]
    fn common_ledger_caps_and_rolls_over() {
        let p = json!({"daily_cents":5,"labels":{"direct":3,"agent":2,"free":0}});
        let v = debit(&p, &Value::Null, "direct", 1).unwrap();
        let full = debit(&p, &v, "agent", 1).unwrap();
        for label in ["direct", "agent", "unknown", "free"] {
            assert!(debit(&p, &full, label, 1).is_none());
        }
        assert_eq!(debit(&p, &full, "direct", 2).unwrap()["used"], 3);
        assert!(debit(&p, &full, "agent", 0).is_none());
        assert!(debit(&p, &json!({}), "agent", 1).is_none());
    }
}
