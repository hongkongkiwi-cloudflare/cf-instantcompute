//! Explicit destinations. A failed create may have succeeded, so never retry it.
use super::*;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    provider: String,
    target: String,
    namespace: String,
    image: String,
    runtime_class: Option<String>,
    profile: Option<String>,
    cpus: u32,
    memory_mib: u32,
    deadline_seconds: u32,
    daily_limit: Option<u32>,
    #[serde(default)]
    start_limits: StartLimits,
}
fn digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
fn dns(s: &str) -> bool {
    (1..=63).contains(&s.len())
        && !s.starts_with('-')
        && !s.ends_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
impl Batch {
    fn plan(&self, name: &str, args: &[String]) -> Result<Value> {
        ensure!(
            self.start_limits.valid()
                && dns(&self.namespace)
                && valid_label(&self.target)
                && !self.target.starts_with('-')
                && (1..=64).contains(&self.cpus)
                && (128..=262144).contains(&self.memory_mib)
                && (1..=86400).contains(&self.deadline_seconds)
                && args.first().is_some_and(|s| !s.is_empty()),
            "invalid target, command or limits"
        );
        if self.provider == "kubernetes" {
            ensure!(
                self.image
                    .split_once("@sha256:")
                    .is_some_and(|(r, d)| local::valid_tag(r) && digest(d))
                    && self.profile.is_none()
                    && self.runtime_class.as_deref().is_none_or(dns),
                "require pinned OCI image and valid RuntimeClass"
            );
            // Escape the kubelet's $(NAME) substitution to preserve literal argv.
            let command: Vec<_> = args.iter().map(|s| s.replace('$', "$$")).collect();
            let resources = json!({"cpu":self.cpus.to_string(),"memory":format!("{}Mi",self.memory_mib),"ephemeral-storage":"4Gi"});
            let mut pod = json!({"automountServiceAccountToken":false,"enableServiceLinks":false,"restartPolicy":"Never",
            "nodeSelector":{"kubernetes.io/os":"linux"},"terminationGracePeriodSeconds":10,
            "securityContext":{"runAsNonRoot":true,"runAsUser":1000,"runAsGroup":1000,"seccompProfile":{"type":"RuntimeDefault"}},
            "containers":[{"name":"task","image":self.image,"command":command,
                "resources":{"requests":resources,"limits":resources},
                "securityContext":{"allowPrivilegeEscalation":false,"capabilities":{"drop":["ALL"]}}}]});
            if let Some(r) = &self.runtime_class {
                pod["runtimeClassName"] = json!(r)
            }
            let labels = json!({"app.kubernetes.io/managed-by":"instantcompute","ic-job":name});
            return Ok(
                json!({"apiVersion":"batch/v1","kind":"Job","metadata":{"name":name,"namespace":self.namespace,"labels":labels},
            "spec":{"backoffLimit":0,"activeDeadlineSeconds":self.deadline_seconds,"ttlSecondsAfterFinished":300,"template":{"metadata":{"labels":labels},"spec":pod}}}),
            );
        }
        let vm = self.provider == "incus-vm";
        ensure!(
            (vm || self.provider == "incus") && self.runtime_class.is_none() && digest(&self.image),
            "expected Incus image fingerprint"
        );
        let profile = self
            .profile
            .as_deref()
            .filter(|s| dns(s))
            .context("supply a restricted Incus profile")?;
        let instance = format!("{}:{name}", self.target);
        let mut launch = vec![
            "launch".to_string(),
            format!("{}:{}", self.target, self.image),
            instance.clone(),
            "--ephemeral".into(),
            "--profile".into(),
            profile.into(),
            "-c".into(),
            format!("limits.cpu={}", self.cpus),
            "-c".into(),
            format!("limits.memory={}MiB", self.memory_mib),
            "-c".into(),
            format!("user.ic-job={name}"),
            "-c".into(),
            "boot.autostart=false".into(),
        ];
        if vm {
            launch.push("--vm".into())
        } else {
            launch.extend([
                "-c".into(),
                "security.privileged=false".into(),
                "-c".into(),
                "security.nesting=false".into(),
            ])
        }
        let mut exec = vec![
            "exec".to_string(),
            instance.clone(),
            "--mode".into(),
            "non-interactive".into(),
            "--user".into(),
            "1000".into(),
            "--group".into(),
            "1000".into(),
            "--cwd".into(),
            "/tmp".into(),
            "--".into(),
            "/usr/bin/timeout".into(),
            "-k".into(),
            "10".into(),
            self.deadline_seconds.to_string(),
        ];
        exec.extend_from_slice(args);
        Ok(
            json!({"project":self.namespace,"launch":launch,"exec":exec,"delete":["delete","--force",instance]}),
        )
    }
    fn kube(&self) -> Command {
        let mut c = local::command("kubectl");
        c.args([
            "--context",
            &self.target,
            "--namespace",
            &self.namespace,
            "--request-timeout=20s",
        ]);
        c
    }
    fn submit_job(&self, name: &str, plan: &Value) -> Result<i32> {
        let mut child = self
            .kube()
            .args(["create", "-f", "-", "-o", "json"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let write = child
            .stdin
            .take()
            .unwrap()
            .write_all(&serde_json::to_vec(plan)?);
        let out = child.wait_with_output()?;
        write?;
        ensure!(
            out.status.success(),
            "check submission of {name} before retrying"
        );
        let job: Value = serde_json::from_slice(&out.stdout)?;
        let uid = job["metadata"]["uid"].as_str().context("missing Job UID")?;
        let end =
            std::time::Instant::now() + Duration::from_secs(self.deadline_seconds as u64 + 90);
        loop {
            ensure!(
                std::time::Instant::now() < end,
                "check Job {name} status, deadline exceeded"
            );
            let o = self
                .kube()
                .args(["get", "job", name, "-o", "json"])
                .output()?;
            ensure!(o.status.success(), "check Job {name} status");
            let live: Value = serde_json::from_slice(&o.stdout)?;
            ensure!(live["metadata"]["uid"] == uid, "Job replaced");
            if let Some(code) = terminal(&live) {
                let status = self
                    .kube()
                    .args(["logs", &format!("job/{name}"), "-c", "task"])
                    .status()?;
                if !status.success() {
                    eprintln!("logs unavailable for {name}")
                }
                return Ok(code);
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    }
    fn incus(&self, plan: &Value, op: &str) -> Result<Command> {
        let mut c = local::command("incus");
        c.args(["--project", &self.namespace])
            .args(serde_json::from_value::<Vec<String>>(plan[op].clone())?)
            .stdin(Stdio::null());
        Ok(c)
    }
    fn owned(&self, name: &str) -> Result<()> {
        let out = local::command("incus")
            .args([
                "--project",
                &self.namespace,
                "config",
                "get",
                &format!("{}:{name}", self.target),
                "user.ic-job",
            ])
            .output()?;
        ensure!(
            out.status.success() && std::str::from_utf8(&out.stdout)?.trim() == name,
            "inspect {name}, cannot confirm ownership"
        );
        Ok(())
    }
    fn submit_incus(&self, name: &str, plan: &Value) -> Result<i32> {
        ensure!(
            self.incus(plan, "launch")?.status()?.success(),
            "inspect {name} before retrying launch"
        );
        self.owned(name)?;
        let result = (|| -> Result<i32> {
            for _ in 0..30 {
                let ready = local::command("incus")
                    .args([
                        "--project",
                        &self.namespace,
                        "exec",
                        &format!("{}:{name}", self.target),
                        "--user",
                        "1000",
                        "--group",
                        "1000",
                        "--cwd",
                        "/tmp",
                        "--",
                        "/usr/bin/timeout",
                        "1",
                        "/usr/bin/true",
                    ])
                    .output()?;
                if ready.status.success() {
                    return Ok(self.incus(plan, "exec")?.status()?.code().unwrap_or(1));
                }
                std::thread::sleep(Duration::from_secs(1));
            }
            anyhow::bail!("Incus guest agent or timeout unavailable")
        })();
        ensure!(
            {
                self.owned(name)?;
                self.incus(plan, "delete")?.status()?.success()
            },
            "verify cleanup of {name}"
        );
        result
    }
}
fn terminal(job: &Value) -> Option<i32> {
    job["status"]["conditions"]
        .as_array()?
        .iter()
        .find_map(|c| match (c["status"].as_str()?, c["type"].as_str()?) {
            ("True", "Complete") => Some(0),
            ("True", "Failed") => Some(1),
            _ => None,
        })
}
pub fn run(path: &Path, submit: bool, args: &[String]) -> Result<i32> {
    let cfg: Batch = serde_json::from_slice(&fs::read(path)?)?;
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("entropy unavailable"))?;
    let name = format!("ic-{:032x}", u128::from_le_bytes(bytes));
    let plan = cfg.plan(&name, args)?;
    if !submit {
        println!("{}", serde_json::to_string_pretty(&plan)?);
        return Ok(0);
    }
    let path = path.with_extension("batch-budget.json");
    {
        let _lock = lock(&path)?;
        let mut b: Budget = read(&path)?;
        let t = now();
        b.rollover(t)?;
        ensure!(
            cfg.daily_limit.is_none_or(|n| b.used < n) && cfg.start_limits.allows(&b.starts, t),
            "batch quota exhausted"
        );
        b.used = b.used.saturating_add(1);
        cfg.start_limits.record(&mut b.starts, t);
        save(&path, &b)?;
    }
    eprintln!("{} job {name}", cfg.provider);
    if cfg.provider == "kubernetes" {
        cfg.submit_job(&name, &plan)
    } else {
        cfg.submit_incus(&name, &plan)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restricted_jobs() {
        let mut b: Batch =
            serde_json::from_str(include_str!("../../examples/kubernetes.json")).unwrap();
        let args = ["echo".into(), "$(id)".into()];
        let j = b.plan("ic-test", &args).unwrap();
        let p = &j["spec"]["template"]["spec"];
        assert_eq!(p["containers"][0]["command"], json!(["echo", "$$(id)"]));
        assert_eq!(p["automountServiceAccountToken"], false);
        assert_eq!(p["runtimeClassName"], "kata-qemu");
        assert_eq!(j["spec"]["backoffLimit"], 0);
        assert_eq!(
            terminal(
                &json!({"status":{"conditions":[{"type":"Complete","status":"False"},{"type":"Failed","status":"True"}]}})
            ),
            Some(1)
        );
        b.image = "ubuntu:latest".into();
        assert!(b.plan("ic-test", &args).is_err());
    }
    #[test]
    fn isolated_instances() {
        let mut b: Batch = serde_json::from_str(include_str!("../../examples/incus.json")).unwrap();
        let args = ["id".into()];
        for (engine, vm) in [("incus", false), ("incus-vm", true)] {
            b.provider = engine.into();
            let j = b.plan("ic-test", &args).unwrap();
            assert_eq!(j["launch"].as_array().unwrap().contains(&json!("--vm")), vm);
            assert_eq!(j["exec"][1], j["delete"][2]);
        }
        b.target = "--help".into();
        assert!(b.plan("ic-test", &args).is_err());
    }
}
