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
    pub fn permits(&self, msg: &Value, job: Option<&Value>) -> bool {
        let Some(rules) = &self.0 else { return true };
        rules.as_array().is_some_and(|rules| {
            rules.iter().any(|r| {
                ["agent", "account", "label", "repo"]
                    .iter()
                    .all(|k| r[k].as_str().is_some_and(|v| !v.is_empty()))
                    && ["agent", "account", "label"].iter().all(|k| r[k] == msg[k])
                    && job.is_none_or(|j| r["repo"] == j["repo"] && r["label"] == j["label"])
            })
        })
    }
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
    pub(super) async fn charge(&self, label: &str, preview: bool) -> Result<bool> {
        if self.paused().await? {
            return Ok(false);
        }
        let raw = self.env.var("FLEET_BUDGET").ok();
        let rates = self.env.var("FLEET_START_LIMITS").ok();
        if raw.is_none() && rates.is_none() {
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
