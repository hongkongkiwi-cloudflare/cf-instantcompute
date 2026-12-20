//! One serial slot per agent. Provider credentials remain on the operator host.
use super::*;
use serde::{Deserialize, Serialize};
use std::{
    io::Write,
    process::Stdio,
    time::{SystemTime, UNIX_EPOCH},
};
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    name: String,
    provider: String,
    dir: PathBuf,
    label: String,
    daily_limit: u32,
    bootstrap: Option<PathBuf>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fleet {
    agent: String,
    profiles: Vec<Profile>,
    #[serde(default)]
    pooling_approved: bool,
}
#[derive(Default, Serialize, Deserialize)]
struct Journal {
    day: u64,
    used: BTreeMap<String, u32>,
    cursor: usize,
    active: Option<Active>,
}
#[derive(Serialize, Deserialize)]
struct Active {
    account: String,
    id: String,
    provider: String,
    dir: PathBuf,
    native: Option<String>,
    deadline: u64,
    started: bool,
    deleted: bool,
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
impl Profile {
    fn invoke(&self, op: &str, id: &str, cmd: Option<&str>) -> Result<Value> {
        let mut proc = Command::new("ic-panda")
            .arg(&self.dir)
            .args([&self.provider, op, id])
            .env_remove("IC_FLEET_TOKEN")
            .env_remove("IC_TOKEN")
            .env_remove("CLOUDFLARE_API_TOKEN")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        if let Some(cmd) = cmd {
            proc.stdin
                .take()
                .unwrap()
                .write_all(&serde_json::to_vec(cmd)?)?
        }
        let out = proc.wait_with_output()?;
        ensure!(out.status.success(), "{}: {op} failed", self.name);
        Ok(serde_json::from_slice(&out.stdout)?)
    }
    fn exec(&self, id: &str, script: &str) -> Result<()> {
        let result = self.invoke("exec", id, Some(script))?;
        ensure!(
            result["exitCode"] == 0,
            "{}: guest command failed",
            self.name
        );
        Ok(())
    }
}
impl Fleet {
    fn validate(&self) -> Result<()> {
        ensure!(
            valid_label(&self.agent) && !self.profiles.is_empty(),
            "missing agent or profiles"
        );
        ensure!(
            self.profiles.len() == 1 || self.pooling_approved,
            "multiple profiles require provider authorization and pooling_approved"
        );
        for (i, p) in self.profiles.iter().enumerate() {
            ensure!(
                valid_label(&p.name)
                    && valid_label(&p.provider)
                    && p.dir.is_absolute()
                    && p.dir.is_dir()
                    && p.daily_limit > 0,
                "invalid profile"
            );
            ensure!(
                !self.profiles[..i].iter().any(|v| v.name == p.name),
                "duplicate profile"
            );
            ensure!(
                !matches!(p.provider.as_str(), "instabox" | "agentcore" | "railway"),
                "use native quota-aware routing for InstaBox; lifecycle-only providers cannot run CI"
            );
            ensure!(
                matches!(
                    p.label.as_str(),
                    "instantcompute"
                        | "instantcompute-medium"
                        | "instantcompute-small"
                        | "instantcompute-arm64"
                        | "instantcompute-large"
                ),
                "unsupported label"
            );
        }
        Ok(())
    }
    fn step(&self, client: &Client, url: &str, key: &str, path: &Path) -> Result<()> {
        let mut state: Journal = read(path)?;
        let call = |op: &str, id: &str, p: &Profile| -> Result<Value> {
            Ok(client
                .post(url)
                .bearer_auth(key)
                .json(&json!({"op":op,"id":id,"agent":self.agent,"account":p.name,"label":p.label}))
                .send()?
                .error_for_status()?
                .json()?)
        };
        if let Some(job) = &state.active {
            let p = self
                .profiles
                .iter()
                .find(|p| p.name == job.account && p.provider == job.provider && p.dir == job.dir)
                .context("restore the original profile for cleanup")?;
            if !job.deleted {
                if job.started
                    && now() < job.deadline
                    && call("status", &job.id, p)?["release"] == false
                {
                    return Ok(());
                }
                let native=job.native.as_deref().context("ambiguous create: inspect provider for machine named after the journal job before clearing it")?;
                p.invoke("delete", native, None)?;
                state.active.as_mut().unwrap().deleted = true;
                save(path, &state)?;
            }
            call("deleted", &state.active.as_ref().unwrap().id, p)?;
            state.active = None;
            return save(path, &state);
        }
        let today = now() / 86400;
        if state.day != today {
            state.day = today;
            state.used.clear()
        }
        for offset in 0..self.profiles.len() {
            let i = (state.cursor + offset) % self.profiles.len();
            let p = &self.profiles[i];
            if state.used.get(&p.name).copied().unwrap_or(0) >= p.daily_limit
                || p.invoke("check", "", None)
                    .ok()
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0)
                    < 60
            {
                continue;
            }
            let claim = call("claim", "", p)?;
            let Some(id) = claim["id"].as_str() else {
                continue;
            };
            ensure!(valid_label(id), "invalid job name");
            state.cursor = (i + 1) % self.profiles.len();
            *state.used.entry(p.name.clone()).or_default() += 1;
            state.active = Some(Active {
                account: p.name.clone(),
                id: id.into(),
                provider: p.provider.clone(),
                dir: p.dir.clone(),
                native: None,
                deadline: now() + 3600,
                started: false,
                deleted: false,
            });
            save(path, &state)?;
            let machine = p.invoke("create", id, None)?;
            let native = machine["id"]
                .as_str()
                .and_then(|n| n.strip_prefix(&format!("{}:", p.provider)))
                .context("invalid provider response")?;
            state.active.as_mut().unwrap().native = Some(native.into());
            save(path, &state)?;
            if let Some(bootstrap) = &p.bootstrap {
                p.exec(native, &fs::read_to_string(bootstrap)?)?
            }
            let arch = if p.label == "instantcompute-arm64" {
                "aarch64"
            } else {
                "x86_64"
            };
            p.exec(native,&format!("test \"$(uname -sm)\" = 'Linux {arch}' && test -x /opt/actions-runner/run.sh && command -v setsid"))?;
            let response = call("ready", id, p)?;
            let jit = response["jit"]
                .as_str()
                .context("registration unavailable")?;
            ensure!(
                jit.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"+/=_-".contains(&b))
                    && !jit.is_empty(),
                "invalid registration"
            );
            p.exec(native,&format!("set -eu\ncd /opt/actions-runner\nexport RUNNER_ALLOW_RUNASROOT=1\nnohup setsid ./run.sh --jitconfig '{jit}' </dev/null >/tmp/runner.log 2>&1 &\npid=$!\nsleep 1\nkill -0 $pid"))?;
            state.active.as_mut().unwrap().started = true;
            return save(path, &state);
        }
        Ok(())
    }
}
pub fn run(path: &Path, origin: Option<&str>, client: &Client, once: bool) -> Result<()> {
    let fleet: Fleet = serde_json::from_slice(&fs::read(path)?)?;
    fleet.validate()?;
    let journal = path.with_extension("fleet-state.json");
    let _lock = lock(&journal)?;
    let url = reqwest::Url::parse(origin.context("set IC_COORDINATOR")?)?;
    ensure!(url.scheme() == "https", "HTTPS required");
    let endpoint = url.join("/fleet")?;
    let token = env::var("IC_FLEET_TOKEN")?;
    ensure!(token.len() >= 32, "invalid fleet credential");
    loop {
        let result = fleet.step(client, endpoint.as_str(), &token, &journal);
        if once {
            return result;
        }
        if let Err(e) = result {
            eprintln!("Fleet: {e}")
        }
        std::thread::sleep(Duration::from_secs(10))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn profile(name: &str, provider: &str) -> Profile {
        Profile {
            name: name.into(),
            provider: provider.into(),
            dir: std::env::temp_dir(),
            daily_limit: 1,
            label: "instantcompute-arm64".into(),
            bootstrap: None,
        }
    }
    #[test]
    fn single_and_multiple_profiles() {
        let mut f = Fleet {
            agent: "pilot".into(),
            profiles: vec![profile("a", "docker")],
            pooling_approved: false,
        };
        assert!(f.validate().is_ok());
        f.profiles.push(profile("b", "docker"));
        assert!(f.validate().is_err());
        f.pooling_approved = true;
        assert!(f.validate().is_ok());
        f.profiles.push(profile("c", "aws"));
        assert!(f.validate().is_ok());
        f.profiles.push(profile("c", "gcloud"));
        assert!(f.validate().is_err());
    }
    #[test]
    fn rejects_lifecycle_and_native_accounts() {
        for provider in ["instabox", "railway", "agentcore"] {
            let f = Fleet {
                agent: "test".into(),
                profiles: vec![profile("p", provider)],
                pooling_approved: false,
            };
            assert!(f.validate().is_err());
        }
    }
}
