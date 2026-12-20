//! Opt-in scale-out for explicitly trusted private repositories.
use super::*;
use std::collections::BTreeMap;
type Jobs = BTreeMap<String, Value>;
const LABEL: &str = "cf-instantcompute";
impl Scheduler {
    pub(super) async fn github(&self, event: Value) -> Result<Response> {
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
        let (cpus, mem) = match label {
            LABEL
            | "instantcompute"
            | "instantcompute-medium"
            | "instantcompute-instabox-medium" => (4, 8192),
            "instantcompute-small" => (2, 4096),
            "instantcompute-large" => (8, 16384),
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
                if jobs.contains_key(&name) {
                    return Response::ok("duplicate");
                }
                jobs.insert(name, json!({"phase":"waiting","expires":now()+900,"repo":repo,"repo_id":repository["id"],"installation":install,"group":group,"label":label,"sha":job["head_sha"],"cpus":cpus,"mem":mem}));
            }
            Some("completed") => {
                if let Some(j) = jobs.get_mut(&name)
                    && j["phase"] == "waiting"
                {
                    j["phase"] = json!("done")
                }
                let Some(target) = job["runner_name"].as_str() else {
                    store.put("jobs", jobs).await?;
                    return Response::ok("cancelled");
                };
                if let Some(v) = jobs.get_mut(target)
                    && (v["repo"] == repo
                        || (group.is_some()
                            && v["group"].as_u64() == group
                            && v["installation"].as_u64() == install))
                {
                    v["phase"] = json!("delete")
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
        jobs.retain(|_, j| j["expires"].as_u64().unwrap_or(0) > now());
        // Persist the selected account before creation. An interrupted alarm can
        // replay exactly the same request on that account with the same key.
        let mut pending = false;
        if let Some((name, j)) = jobs.iter_mut().find(|(_, j)| j["phase"] == "waiting") {
            pending = true;
            if let Some(choice) = self.choose(pool, &Filter::default(), false).await? {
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
}
