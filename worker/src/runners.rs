//! Opt-in scale-out for a single private, trusted repository per deployment.
use super::*;
use std::collections::BTreeMap;
type Jobs = BTreeMap<String, Value>;
const LABEL: &str = "cf-instantcompute";
impl Scheduler {
    pub(super) async fn github(&self, event: Value) -> Result<Response> {
        let repo = self.env.var("GITHUB_REPOSITORY")?.to_string();
        let job = &event["workflow_job"];
        if event["repository"]["full_name"] != repo
            || event["repository"]["private"] != true
            || !job["labels"]
                .as_array()
                .is_some_and(|l| l.iter().any(|v| v == LABEL))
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
                jobs.insert(name, json!({"phase":"waiting","expires":now()+900}));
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
                if let Some(v) = jobs.get_mut(target) {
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
        jobs.retain(|_, j| j["expires"].as_u64().unwrap_or(0) > now());
        // Persist the selected account before creation. An interrupted alarm can
        // replay exactly the same request on that account with the same key.
        let mut pending = false;
        if let Some((name, j)) = jobs.iter_mut().find(|(_, j)| j["phase"] == "waiting") {
            pending = true;
            if let Some(choice) = self.choose(pool, &Filter::default(), false).await? {
                *j = json!({"phase":"creating","account":choice.account,"expires":now()+3600});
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
                let body = json!({"name":name,"templateId":"ci","deleteAfterSeconds":3600,"autoSuspendAfterSeconds":0,"vault":false,"secrets":[]});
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
                    if self.start(a, machine, name).await.is_ok() {
                        j["phase"] = json!("running")
                    } else {
                        console_error!("runner launch failed for {}", name);
                        j["phase"] = json!("delete")
                    }
                }
                Some("failed") => j["phase"] = json!("delete"),
                _ => {}
            }
        }
        store.put("jobs", &jobs).await?;
        if !pending && !jobs.is_empty() {
            store.set_alarm(Duration::from_secs(600)).await?
        }
        Ok(pending)
    }
    async fn start(&self, a: &Account, machine: &str, name: &str) -> Result<()> {
        let repo = self.env.var("GITHUB_REPOSITORY")?.to_string();
        let headers = Headers::new();
        headers.set(
            "Authorization",
            &format!("Bearer {}", self.env.secret("RUNNER_TOKEN")?),
        )?;
        headers.set("Content-Type", "application/json")?;
        headers.set("User-Agent", "cf-instantcompute")?;
        let body = json!({"name":name,"runner_group_id":1,"labels":["self-hosted","linux","x64",LABEL],"work_folder":"_work"});
        let mut init = RequestInit::new();
        init.with_method(Method::Post)
            .with_headers(headers)
            .with_redirect(RequestRedirect::Manual)
            .with_body(Some(body.to_string().into()));
        let url = format!("https://api.github.com/repos/{repo}/actions/runners/generate-jitconfig");
        let res: Value = Fetch::Request(Request::new_with_init(&url, &init)?)
            .send()
            .await?
            .json()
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
