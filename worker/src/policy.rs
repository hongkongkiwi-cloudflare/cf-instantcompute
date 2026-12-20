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
    let cost = policy["labels"][label].as_u64().filter(|n| *n > 0)?;
    let used = if ledger.is_null() || ledger["day"].as_u64()? < day {
        0
    } else if ledger["day"] == day {
        ledger["used"].as_u64()?
    } else {
        return None;
    };
    let next = used.checked_add(cost)?;
    (next <= limit).then(|| json!({"day":day,"used":next}))
}
impl Scheduler {
    pub(super) async fn charge(&self, label: &str, preview: bool) -> Result<bool> {
        let Ok(raw) = self.env.var("FLEET_BUDGET") else {
            return Ok(true);
        };
        let policy: Value = serde_json::from_str(&raw.to_string())?;
        let store = self.state.storage();
        let ledger: Value = store.get("fleet_spend").await?.unwrap_or(Value::Null);
        let Some(next) = debit(&policy, &ledger, label, now() / 86400) else {
            return Ok(false);
        };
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
