//! Read-only account snapshots. Keep provider responses separate from local reservations.
use super::*;

fn get(request: reqwest::blocking::RequestBuilder) -> Result<Value> {
    let response = request
        .send()
        .map_err(|_| anyhow::anyhow!("provider unreachable"))?;
    ensure!(
        response.status().is_success(),
        "HTTP {}",
        response.status().as_u16()
    );
    response
        .json()
        .map_err(|_| anyhow::anyhow!("invalid quota response"))
}
fn fields(v: &Value, keys: &str) -> Value {
    let mut result = json!({});
    for k in keys.split_whitespace() {
        if let Some(val) = v.get(k) {
            result[k] = val.clone();
        }
    }
    result
}
pub(crate) fn instabox(v: &Value) -> Value {
    let mut details = fields(
        v,
        "computedAt logicalBytes storedBytes allocatedDiskGiB machines snapshots limits cost",
    );
    details["tier"] = v["org"]["tier"].clone();
    details
}
fn boat(v: &Value) -> Value {
    fields(
        v,
        "accessTier blockedReason currentLimits standardLimits trialLimits canStart checkoutRequired startBlockedReason activeSandboxes activeStates maxActiveSandboxes maxCreationRequestsPerMinute maxCreationRequestsPerDay startLimits wallet planIncluded overagePrices nextStartDollars startLimitsWithWallet starts subscriptionQuotaSeconds subscriptionRemainingSeconds liveUsageSeconds sandboxPlanKey sandboxPlanDollars planName unlimited last24hUsageSeconds trialComputeCapSeconds trialComputeUsedSeconds machineTypes features giftLimit startsByHour pastDue trialBlocked",
    )
}
fn fetch(a: &Source, c: &Client) -> Result<Value> {
    if a.key_env.is_none() {
        return Ok(json!({"state":"local","engine":a.provider}));
    }
    let value = |key: &str| {
        env::var(key)
            .ok()
            .filter(|v| !v.trim().is_empty())
            .context("missing credential")
    };
    let key = || value(a.key_env.as_deref().unwrap());
    let data = match a.provider.as_str() {
        "instabox" => {
            let v = get(c
                .get(Provider::Instabox.endpoint("usage"))
                .header("X-API-Key", key()?))?;
            ensure!(
                v["limits"].is_object() || v["cost"]["starts"].is_object(),
                "missing usage"
            );
            instabox(&v)
        }
        "boat" => {
            let v = get(c
                .get("https://boat.dev/api/v1/limits")
                .query(&[("include", "features,startsByHour,pastDue,trialBlocked")])
                .bearer_auth(key()?))?;
            ensure!(
                v["canStart"].is_boolean() || v["starts"].is_object(),
                "missing limits"
            );
            boat(&v)
        }
        "daytona" => {
            let token = key()?;
            let id = if let Some(scope) = &a.quota_scope {
                scope.clone()
            } else {
                let metadata = get(c
                    .get("https://app.daytona.io/api/api-keys/current")
                    .bearer_auth(&token))?;
                metadata["organizationId"]
                    .as_str()
                    .context("set quota_scope to the Daytona organization ID")?
                    .to_owned()
            };
            ensure!(safe_id(&id), "invalid Daytona organization ID");
            let url = format!("https://app.daytona.io/api/organizations/{id}/usage");
            let v = get(c.get(url).bearer_auth(token))?;
            ensure!(v["regionUsage"].is_array(), "missing regional usage");
            fields(
                &v,
                "regionUsage totalSnapshotQuota currentSnapshotUsage totalVolumeQuota currentVolumeUsage",
            )
        }
        "e2b" => {
            let id = a
                .quota_scope
                .as_deref()
                .filter(|s| safe_id(s))
                .context("set quota_scope to the E2B team ID")?;
            let token = value(
                a.quota_token_env
                    .as_deref()
                    .context("set quota_token_env to an E2B user token variable")?,
            )?;
            let v = get(c
                .get(format!("https://api.e2b.app/unstable/teams/{id}/limits"))
                .bearer_auth(token)
                .header("X-Team-ID", id))?;
            ensure!(v["limits"].is_object(), "missing team limits");
            fields(&v, "limits")
        }
        _ => anyhow::bail!("unsupported provider"),
    };
    Ok(json!({"state":"reported","values":data}))
}
pub fn report(path: &Path, c: &Client) -> Result<()> {
    let cfg: Config = serde_json::from_slice(&fs::read(path)?)?;
    cfg.hosts()?;
    let mut ok = true;
    for a in &cfg.accounts {
        let b: Budget = read(&path.with_extension(format!("{}.runner-budget.json", a.name)))?;
        let t = now();
        let used = if b.day == t / 86400 { b.used } else { 0 };
        let remote = fetch(a, c).unwrap_or_else(|e| {
            ok = false;
            json!({"state":"unavailable","reason":e.to_string()})
        });
        println!(
            "{}",
            json!({"account":a.name,"provider":a.provider,"checked_at":t,"provider_quota":remote,"local":{"daily_limit":a.daily_limit,"used_today":used,"remaining_today":a.daily_limit.map(|n|n.saturating_sub(used)),"windows":a.start_limits.status(&b.starts,t),"reserve":a.reserve}})
        );
    }
    ensure!(ok, "some provider quotas unavailable");
    Ok(())
}
pub fn sessions() -> Result<()> {
    let mut ok = true;
    for (provider, args) in [
        ("instabox", &["usage", "--json"][..]),
        ("boat", &["limits", "--no-update", "--json"][..]),
    ] {
        let output = Command::new(provider)
            .args(args)
            .stdin(Stdio::null())
            .output();
        let result = match output {
            Err(_) => Err("CLI unavailable"),
            Ok(o) if !o.status.success() => Err("check CLI sign-in and permissions"),
            Ok(o) => serde_json::from_slice::<Value>(&o.stdout)
                .ok()
                .and_then(|v| {
                    let v = v.get("data").unwrap_or(&v);
                    match provider {
                        "instabox"
                            if v["limits"].is_object() || v["cost"]["starts"].is_object() =>
                        {
                            Some(instabox(v))
                        }
                        "boat" if v["canStart"].is_boolean() || v["starts"].is_object() => {
                            Some(boat(v))
                        }
                        _ => None,
                    }
                })
                .ok_or("unrecognized quota response"),
        };
        let quota = match result {
            Ok(v) => json!({"state":"reported","values":v}),
            Err(reason) => {
                ok = false;
                json!({"state":"unavailable","reason":reason})
            }
        };
        println!(
            "{}",
            json!({"provider":provider,"account":"current","checked_at":now(),"provider_quota":quota})
        );
    }
    ensure!(ok, "some CLI quotas unavailable");
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distinguishes_wallet_and_included_capacity() {
        let v = boat(
            &json!({"starts":{"day":{"remaining":0}},"startLimitsWithWallet":{"day":900},"nextStartDollars":1,"teamId":"secret"}),
        );
        assert_eq!(v["starts"]["day"]["remaining"], 0);
        assert_eq!(v["startLimitsWithWallet"]["day"], 900);
        assert!(v.get("teamId").is_none());
        let v = instabox(
            &json!({"org":{"name":"secret","tier":"pro"},"limits":{"maxMachines":12},"cost":{"starts":{"windows":[]}},"storage":[{"name":"private"}]}),
        );
        assert_eq!(v["tier"], "pro");
        assert_eq!(v["limits"]["maxMachines"], 12);
        assert!(!v.to_string().contains("secret") && !v.to_string().contains("private"));
    }
}
