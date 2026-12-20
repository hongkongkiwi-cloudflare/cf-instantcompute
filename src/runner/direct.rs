//! One private GitHub repository per standalone agent.
use super::*;
use std::sync::Mutex;
#[derive(Default, Serialize, Deserialize)]
struct Claim {
    until: u64,
    runner: Option<u64>,
}
#[derive(Default)]
struct Queue {
    refreshed: u64,
    observed: BTreeMap<String, u64>,
    jobs: Vec<Value>,
}
pub(super) struct Direct {
    pub repo: String,
    path: PathBuf,
    cache: Mutex<Queue>,
    _guard: fs::File,
}
impl Direct {
    pub fn new(repo: &str, path: &Path, client: &Client, token: &str) -> Result<Self> {
        let path = path.with_extension("runner-claims.json");
        let guard = fs::File::options()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(path.with_extension("lock"))?;
        fs2::FileExt::try_lock_exclusive(&guard)?;
        let info: Value = client
            .get(format!("https://api.github.com/repos/{repo}"))
            .bearer_auth(token)
            .send()?
            .error_for_status()?
            .json()?;
        ensure!(
            info["private"] == true
                && info["full_name"]
                    .as_str()
                    .is_some_and(|n| n.eq_ignore_ascii_case(repo)),
            "standalone requires an accessible private repository"
        );
        Ok(Self {
            repo: repo.into(),
            path,
            cache: Mutex::default(),
            _guard: guard,
        })
    }
    fn eligible(job: &Value, label: &str) -> Option<String> {
        (job["status"] == "queued" && job["labels"] == json!([label])).then_some(())?;
        Some(format!("ic-{}", job["id"].as_u64()?))
    }
    pub fn call(&self, c: &Controller<'_>, op: &str, id: &str) -> Result<Value> {
        let mut q = self
            .cache
            .lock()
            .map_err(|_| anyhow::anyhow!("queue unavailable"))?;
        let base = format!("https://api.github.com/repos/{}/actions", self.repo);
        let api = |method, path: &str| {
            c.client
                .request(method, format!("{base}/{path}"))
                .bearer_auth(&c.token)
        };
        let get = |p: &str| -> Result<Value> {
            Ok(api(reqwest::Method::GET, p)
                .send()?
                .error_for_status()?
                .json()?)
        };
        let mut claims: BTreeMap<String, Claim> = read(&self.path)?;
        let label = &c.host.label;
        match op {
            "demand" | "claim" => {
                if now() >= q.refreshed + 30 {
                    let mut jobs = vec![];
                    for status in ["queued", "in_progress"] {
                        let runs = get(&format!("runs?status={status}&per_page=100"))?;
                        for run in runs["workflow_runs"].as_array().context("invalid runs")? {
                            let n = run["id"].as_u64().context("invalid run")?;
                            let list = get(&format!("runs/{n}/jobs?per_page=100"))?;
                            jobs.extend(
                                list["jobs"]
                                    .as_array()
                                    .context("invalid jobs")?
                                    .iter()
                                    .cloned(),
                            );
                        }
                    }
                    q.jobs = jobs;
                    q.refreshed = now();
                }
                claims.retain(|_, v| v.until > now() || v.runner.is_some());
                let next = q
                    .jobs
                    .iter()
                    .filter_map(|j| Self::eligible(j, label))
                    .find(|n| !claims.contains_key(n));
                if op == "demand" {
                    q.observed.retain(|k, _| Some(k) == next.as_ref());
                    let age = next
                        .clone()
                        .map(|id| now().saturating_sub(*q.observed.entry(id).or_insert_with(now)));
                    return Ok(json!({"waiting":next.is_some(),"age_seconds":age}));
                }
                let Some(name) = next else {
                    return Ok(Value::Null);
                };
                let job = get(&format!("jobs/{}", &name[3..]))?;
                if Self::eligible(&job, label).as_ref() != Some(&name) {
                    return Ok(Value::Null);
                }
                claims.insert(
                    name.clone(),
                    Claim {
                        until: now() + 3600,
                        runner: None,
                    },
                );
                save(&self.path, &claims)?;
                Ok(json!({"id":name}))
            }
            "ready" => {
                let claim = claims.get_mut(id).context("claim missing")?;
                ensure!(
                    claim.runner.is_none() && claim.until > now(),
                    "expired or registered"
                );
                let job = get(&format!("jobs/{}", &id[3..]))?;
                ensure!(
                    Self::eligible(&job, label).as_deref() == Some(id),
                    "job no longer queued"
                );
                let v:Value=api(reqwest::Method::POST,"runners/generate-jitconfig").json(&json!({"name":id,"runner_group_id":1,"labels":[label],"work_folder":"_work"})).send()?.error_for_status()?.json()?;
                claim.runner = Some(v["runner"]["id"].as_u64().context("missing runner ID")?);
                save(&self.path, &claims)?;
                Ok(json!({"jit":v["encoded_jit_config"]}))
            }
            "status" | "deleted" => {
                if let Some(n) = claims.get(id).and_then(|v| v.runner) {
                    let r = api(reqwest::Method::GET, &format!("runners/{n}")).send()?;
                    if r.status() != reqwest::StatusCode::NOT_FOUND {
                        let runner: Value = r.error_for_status()?.json()?;
                        ensure!(runner["name"] == id, "unexpected registration");
                        if op == "status" {
                            return Ok(json!({"release":false}));
                        }
                        api(reqwest::Method::DELETE, &format!("runners/{n}"))
                            .send()?
                            .error_for_status()?;
                    }
                }
                if op == "deleted" {
                    claims.remove(id);
                    save(&self.path, &claims)?;
                    q.refreshed = 0;
                }
                Ok(json!({"release":true}))
            }
            _ => anyhow::bail!("unexpected operation"),
        }
    }
}
#[test]
fn only_exact_queued_job() {
    let mut j = json!({"id":12,"status":"queued","labels":["linux"]});
    assert_eq!(Direct::eligible(&j, "linux").as_deref(), Some("ic-12"));
    assert!(Direct::eligible(&j, "windows").is_none());
    j["status"] = json!("completed");
    assert!(Direct::eligible(&j, "linux").is_none());
}
