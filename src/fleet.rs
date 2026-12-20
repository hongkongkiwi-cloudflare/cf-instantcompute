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
    #[cfg(test)]
    #[serde(skip)]
    helper: Option<PathBuf>,
    name: String,
    provider: String,
    dir: PathBuf,
    label: String,
    daily_limit: Option<u32>,
    #[serde(default)]
    start_limits: StartLimits,
    bootstrap: Option<PathBuf>,
    #[serde(default)]
    keep_alive: bool,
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
    #[serde(default)]
    starts: BTreeMap<String, Vec<u64>>,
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
        #[cfg(test)]
        let program = self
            .helper
            .as_deref()
            .unwrap_or_else(|| Path::new("ic-panda"));
        #[cfg(not(test))]
        let program = "ic-panda";
        let mut helper = Command::new(program);
        helper.arg(&self.dir).args([&self.provider, op, id]);
        if op == "keep-alive" {
            helper.arg("60");
        }
        let mut proc = helper
            .env_remove("IC_ADMIN_TOKEN")
            .env_remove("IC_GITHUB_TOKEN")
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
    fn eligible(&self) -> Result<u64> {
        if let Some(path) = &self.bootstrap {
            ensure!(
                path.is_file() && fs::read_to_string(path).is_ok(),
                "bootstrap unavailable"
            );
        }
        let minutes = self
            .invoke("check", "", None)?
            .as_u64()
            .context("missing lifetime")?;
        ensure!(minutes >= 60, "unattended lifetime under 60 minutes");
        Ok(minutes)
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
                    && p.start_limits.valid(),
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
        let call = |op: &str, id: &str, p: &Profile| -> Result<Value> {
            Ok(client
                .post(url)
                .bearer_auth(key)
                .json(&json!({"op":op,"id":id,"agent":self.agent,"account":p.name,"label":p.label}))
                .send()?
                .error_for_status()?
                .json()?)
        };
        self.advance(path, call)
    }
    fn advance(
        &self,
        path: &Path,
        mut call: impl FnMut(&str, &str, &Profile) -> Result<Value>,
    ) -> Result<()> {
        let mut state: Journal = read(path)?;
        if let Some(job) = &state.active {
            let p = self
                .profiles
                .iter()
                .find(|p| p.name == job.account && p.provider == job.provider && p.dir == job.dir)
                .context("restore the original profile for cleanup")?;
            if !job.deleted {
                if job.started
                    && now() < job.deadline
                    && !call("status", &job.id, p)?["release"]
                        .as_bool()
                        .context("invalid release decision")?
                {
                    return Ok(());
                }
                let native=job.native.as_deref().context("ambiguous create: inspect provider for machine named after the journal job before clearing it")?;
                ensure!(
                    p.invoke("delete", native, None)? == true,
                    "provider did not acknowledge deletion"
                );
                state.active.as_mut().unwrap().deleted = true;
                save(path, &state)?;
            }
            // The helper may acknowledge deletion before its inventory converges.
            let inventory = p.invoke("list", "", None)?;
            let rows = inventory.as_array().context("invalid provider inventory")?;
            let prefix = format!("{}:", p.provider);
            ensure!(
                rows.iter().all(|r| r["id"]
                    .as_str()
                    .is_some_and(|id| id.starts_with(&prefix) && id.len() > prefix.len())),
                "inventory contains unidentified machines"
            );
            ensure!(
                summarize(p, &state, &inventory)?["journal"] == "deleted",
                "provider still lists the deleted machine"
            );
            ensure!(
                call("deleted", &state.active.as_ref().unwrap().id, p)?["release"].is_boolean(),
                "missing cleanup acknowledgement"
            );
            state.active = None;
            return save(path, &state);
        }
        let today = now() / 86400;
        ensure!(state.day <= today, "budget clock moved backwards");
        if state.day != today {
            state.day = today;
            state.used.clear()
        }
        for offset in 0..self.profiles.len() {
            let i = (state.cursor + offset) % self.profiles.len();
            let p = &self.profiles[i];
            if p.daily_limit
                .is_some_and(|n| state.used.get(&p.name).copied().unwrap_or(0) >= n)
                || !p
                    .start_limits
                    .allows(state.starts.entry(p.name.clone()).or_default(), now())
                || p.eligible().is_err()
            {
                continue;
            }
            let claim = call("claim", "", p)?;
            let Some(id) = claim["id"].as_str() else {
                continue;
            };
            ensure!(valid_label(id), "invalid job name");
            state.cursor = (i + 1) % self.profiles.len();
            let t = now();
            if state.day != t / 86400 {
                state.day = t / 86400;
                state.used.clear();
            }
            p.start_limits
                .record(state.starts.entry(p.name.clone()).or_default(), t);
            let used = state.used.entry(p.name.clone()).or_default();
            *used = used.saturating_add(1);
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
                .filter(|id| !id.is_empty())
                .context("invalid provider response")?;
            state.active.as_mut().unwrap().native = Some(native.into());
            save(path, &state)?;
            if p.keep_alive {
                p.invoke("keep-alive", native, None)?;
            }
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
fn summarize(p: &Profile, journal: &Journal, list: &Value) -> Result<Value> {
    let rows = list.as_array().context("expected a machine list")?;
    let active = journal.active.as_ref().filter(|job| job.account == p.name);
    let status = match active {
        None => "idle",
        Some(j) if j.dir != p.dir || j.provider != p.provider => "profile_changed",
        Some(j) => match &j.native {
            None => "ambiguous_create",
            Some(id) => {
                let full = format!("{}:{id}", p.provider);
                let found = rows.iter().any(|row| row["id"] == full);
                match (j.deleted, found) {
                    (true, true) => "still_visible",
                    (true, false) => "deleted",
                    (false, true) => "present",
                    (false, false) => "missing",
                }
            }
        },
    };
    let used = if journal.day == now() / 86400 {
        journal.used.get(&p.name).copied().unwrap_or(0)
    } else {
        0
    };
    Ok(
        json!({"name":p.name,"provider":p.provider,"visible":rows.len(),"journal":status,"start_windows":p.start_limits.status(journal.starts.get(&p.name).map(Vec::as_slice).unwrap_or_default(),now()),"remaining":p.daily_limit.map(|n|n.saturating_sub(used))}),
    )
}
pub fn inventory(path: &Path) -> Result<()> {
    let fleet: Fleet = serde_json::from_slice(&fs::read(path)?)?;
    fleet.validate()?;
    let journal: Journal = read(&path.with_extension("fleet-state.json"))?;
    let mut ok = true;
    if let Some(j) = &journal.active {
        ensure!(
            fleet.profiles.iter().any(|p| p.name == j.account),
            "active profile missing from configuration"
        );
    }
    for p in &fleet.profiles {
        match p
            .invoke("list", "", None)
            .and_then(|v| summarize(p, &journal, &v))
        {
            Ok(report) => println!("{report}"),
            Err(_) => {
                ok = false;
                println!(
                    "{}",
                    json!({"name":p.name,"provider":p.provider,"error":"inventory unavailable"})
                );
            }
        }
    }
    ensure!(ok, "incomplete inventory");
    Ok(())
}
pub fn check(path: &Path) -> Result<()> {
    let fleet: Fleet = serde_json::from_slice(&fs::read(path)?)?;
    fleet.validate()?;
    let mut ok = true;
    for p in &fleet.profiles {
        let result = p.eligible();
        ok &= result.is_ok();
        println!(
            "{}",
            json!({"name":p.name,"provider":p.provider,"label":p.label,"daily_limit":p.daily_limit,"eligible":result.is_ok(),"max_unattended_minutes":result.as_ref().ok(),"error":result.err().map(|e|e.to_string())})
        );
    }
    ensure!(ok, "one or more profiles unavailable");
    Ok(())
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
            helper: None,
            name: name.into(),
            provider: provider.into(),
            dir: std::env::temp_dir(),
            daily_limit: Some(1),
            start_limits: StartLimits::default(),
            label: "instantcompute-arm64".into(),
            bootstrap: None,
            keep_alive: false,
        }
    }
    #[test]
    fn inventory_requires_exact_identity() {
        let p = profile("a", "docker");
        let mut j = Journal {
            active: Some(Active {
                account: p.name.clone(),
                provider: p.provider.clone(),
                dir: p.dir.clone(),
                id: "job".into(),
                native: None,
                deadline: 0,
                started: false,
                deleted: false,
            }),
            ..Default::default()
        };
        let list = json!([{"id":"docker:other","name":"job","detail":"private"}]);
        assert_eq!(
            summarize(&p, &j, &list).unwrap()["journal"],
            "ambiguous_create"
        );
        j.active.as_mut().unwrap().native = Some("known".into());
        let v = summarize(&p, &j, &list).unwrap();
        assert_eq!(v["journal"], "missing");
        assert!(!v.to_string().contains("private"));
        let found = json!([{"id":"docker:known"}]);
        assert_eq!(summarize(&p, &j, &found).unwrap()["journal"], "present");
        j.active.as_mut().unwrap().deleted = true;
        assert_eq!(
            summarize(&p, &j, &found).unwrap()["journal"],
            "still_visible"
        );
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
    #[cfg(unix)]
    #[test]
    fn bridge_restart_matrix() -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let root = env::temp_dir().join(format!("ic-bridge-{}-{}", std::process::id(), now()));
        fs::create_dir(&root)?;
        let helper = root.join("helper");
        fs::write(
            &helper,
            r#"#!/bin/sh
set -eu
cd "$1"
echo "$3" >> calls
case "$3" in
  check) echo 60 ;;
  create) [ ! -f lost ] || exit 1; printf '{"id":"%s:guest"}\n' "$2" ;;
  exec) cat >/dev/null; test "$4" = guest; echo '{"exitCode":0}' ;;
  keep-alive) test "$4" = guest; echo true ;;
  delete) test "$4" = guest; [ ! -f fail ] || exit 1; echo true ;;
  list) cat inventory ;;
  *) exit 2 ;;
esac
"#,
        )?;
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700))?;
        let mut tested = 0;
        for provider in include_str!("../tests/provider-ids").split_whitespace() {
            let dir = root.join(provider);
            fs::create_dir(&dir)?;
            let mut p = profile("a", provider);
            p.helper = Some(helper.clone());
            p.dir = dir.clone();
            p.keep_alive = true;
            let fleet = Fleet {
                agent: "matrix".into(),
                profiles: vec![p],
                pooling_approved: false,
            };
            if matches!(provider, "agentcore" | "railway" | "instabox") {
                assert!(fleet.validate().is_err());
                continue;
            }
            fleet.validate()?;
            let file = dir.join("state.json");
            let inventory = dir.join("inventory");
            let claim = |op: &str, _: &str, _: &Profile| {
                Ok(match op {
                    "claim" => json!({"id":"ic-1"}),
                    "ready" => json!({"jit":"fake"}),
                    "status" => json!({"release":true}),
                    "deleted" => json!({"release":true}),
                    _ => panic!("unexpected operation"),
                })
            };
            fleet.advance(&file, claim)?;
            assert!(read::<Journal>(&file)?.active.unwrap().started);
            fs::write(dir.join("fail"), "")?;
            assert!(fleet.advance(&file, claim).is_err());
            assert!(!read::<Journal>(&file)?.active.unwrap().deleted);
            fs::remove_file(dir.join("fail"))?;
            fs::write(
                &inventory,
                json!([{"id":format!("{provider}:guest")}]).to_string(),
            )?;
            assert!(fleet.advance(&file, claim).is_err());
            assert!(read::<Journal>(&file)?.active.unwrap().deleted);
            fs::write(&inventory, "[{}]")?;
            assert!(fleet.advance(&file, claim).is_err());
            fs::write(&inventory, "[]")?;
            assert!(
                fleet
                    .advance(&file, |op, _, _| {
                        assert_eq!(op, "deleted");
                        anyhow::bail!("unreachable")
                    })
                    .is_err()
            );
            fleet.advance(&file, claim)?;
            fleet.advance(&file, |_, _, _| panic!("daily limit bypassed"))?;
            let state: Journal = read(&file)?;
            assert!(state.active.is_none() && state.used["a"] == 1);
            let calls = fs::read_to_string(dir.join("calls"))?;
            assert_eq!(calls.lines().filter(|op| *op == "create").count(), 1);
            assert_eq!(calls.lines().filter(|op| *op == "delete").count(), 2);
            let lost = dir.join("lost.json");
            fs::write(dir.join("lost"), "")?;
            assert!(fleet.advance(&lost, claim).is_err());
            let before = fs::read(dir.join("calls"))?;
            assert!(
                fleet
                    .advance(&lost, |_, _, _| panic!("ambiguous create"))
                    .is_err()
            );
            assert_eq!(fs::read(dir.join("calls"))?, before);
            tested += 1;
        }
        assert_eq!(tested, 19);
        fs::remove_dir_all(root)?;
        Ok(())
    }
}
