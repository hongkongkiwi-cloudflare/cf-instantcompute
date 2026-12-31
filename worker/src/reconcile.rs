//! Poll only configured private repositories. GitHub remains authoritative for demand.
use super::*;

fn shard(repo: &str, minute: u64, priority: &str) -> bool {
    repo == priority || repo.bytes().fold(0u64, |a, b| a + u64::from(b)) % 6 == minute % 6
}

fn eligible(job: &Value, age: u64) -> bool {
    job["status"] == "queued"
        && job["id"].is_u64()
        && job["runner_id"].as_u64().unwrap_or(0) == 0
        && job["labels"].as_array().is_some_and(|labels| {
            labels.len() == 1
                && matches!(
                    labels[0].as_str(),
                    Some(
                        "instantcompute-medium"
                            | "instantcompute-small"
                            | "instantcompute-large"
                            | "instantcompute-pool-mobile-x64"
                            | "instabox-medium"
                            | "instabox-small"
                            | "instabox-large"
                    )
                )
        })
        && (60..86400).contains(&age)
}

pub(super) async fn scan(env: &Env) -> Result<()> {
    let targets: Value = serde_json::from_str(&env.secret("GH_TARGETS")?.to_string())?;
    let priority = env.var("RECONCILE_PRIORITY")?.to_string();
    let minute = now() / 60;
    let Some(targets) = targets.as_object() else {
        return Err(Error::RustError("invalid targets".into()));
    };
    for (repo, target) in targets {
        if shard(repo, minute, &priority)
            && let Err(e) = repository(env, repo, target, minute, repo == priority.as_str()).await
        {
            console_error!("queue scan failed for {}: {}", repo, e);
        }
    }
    Ok(())
}

async fn repository(
    env: &Env,
    repo: &str,
    target: &Value,
    minute: u64,
    priority: bool,
) -> Result<()> {
    let (installation, token) = github::reader(env, repo, target).await?;
    let mut runs = vec![];
    for status in ["queued", "in_progress"] {
        let page = github::get(
            &format!("repos/{repo}/actions/runs?status={status}&per_page=100"),
            &token,
        )
        .await?;
        for run in page["workflow_runs"].as_array().into_iter().flatten() {
            let repository = &run["repository"];
            if repository["private"] == true
                && repository["full_name"] == repo
                && repository["id"] == target["id"]
                && let Some(id) = run["id"].as_u64()
            {
                runs.push((id, repository.clone(), run["actor"]["login"].clone()));
            }
        }
    }
    // Rotate through bursts while bounding API usage per tick.
    let (tick, limit) = if priority {
        (minute, 12)
    } else {
        (minute / 6, 6)
    };
    if !runs.is_empty() {
        let offset = (tick as usize * limit) % runs.len();
        runs.rotate_left(offset);
    }
    let stub = env
        .durable_object("SCHEDULER")?
        .id_from_name("pool")?
        .get_stub()?;
    for (run, repository, actor) in runs.into_iter().take(limit) {
        let page = github::get(
            &format!("repos/{repo}/actions/runs/{run}/jobs?per_page=100"),
            &token,
        )
        .await?;
        for job in page["jobs"].as_array().into_iter().flatten() {
            let Some(created) = job["created_at"].as_str() else {
                continue;
            };
            let age = now()
                .saturating_sub(Date::new(DateInit::String(created.into())).as_millis() / 1000);
            if !eligible(job, age) {
                continue;
            }
            console_warn!(
                "slow CI pickup repo={} job={} age_seconds={}",
                repo,
                job["id"],
                age
            );
            let event = json!({"action":"queued","workflow_job":job,"repository":repository,
                "installation":{"id":installation},"sender":{"login":actor},"age":age});
            let mut init = RequestInit::new();
            init.with_method(Method::Post)
                .with_body(Some(event.to_string().into()));
            let response = stub
                .fetch_with_request(Request::new_with_init("https://internal/reconcile", &init)?)
                .await?;
            if response.status_code() != 200 {
                return Err(Error::RustError("queue reconciliation rejected".into()));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_stale_unassigned_linux_jobs_are_recovered() {
        let mut job = json!({"status":"queued","id":1,"labels":["instabox-small"]});
        assert!(!eligible(&job, 59));
        assert!(eligible(&job, 60));
        assert!(eligible(&job, 3601));
        assert!(!eligible(&job, 86400));
        job["runner_id"] = json!(33);
        assert!(!eligible(&job, 200));
        job["runner_id"] = Value::Null;
        job["status"] = json!("completed");
        assert!(!eligible(&job, 200));
        job["status"] = json!("queued");
        for labels in [json!(["macos-26"]), json!(["instabox-small", "other"])] {
            job["labels"] = labels;
            assert!(!eligible(&job, 200));
        }
    }
    #[test]
    fn spread_scans_and_prioritize_mobile() {
        assert_eq!(
            (0..6).filter(|m| shard("org/other", *m, "org/app")).count(),
            1
        );
        assert!((0..6).all(|m| shard("org/app", m, "org/app")));
    }
}
