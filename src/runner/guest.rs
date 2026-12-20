use super::*;
use reqwest::blocking::RequestBuilder;

fn owned(rows: &Value, field: &str, name: &str, owner: &str) -> Result<String> {
    ensure!(
        owner.len() == 32 && owner.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid ownership marker"
    );
    let mut matches = rows
        .as_array()
        .context("missing inventory")?
        .iter()
        .filter(|m| m["name"] == name && m[field]["ic_owner"] == owner);
    let id = matches
        .next()
        .and_then(|m| m["id"].as_str())
        .filter(|id| safe_id(id))
        .context("no owned machine found, retrying inventory")?;
    ensure!(matches.next().is_none(), "ambiguous ownership");
    Ok(id.to_owned())
}
impl Controller<'_> {
    fn account(&self) -> Account {
        Account {
            name: self.host.name.clone(),
            key_env: self.host.key_env.clone().unwrap(),
            provider: Provider::Instabox,
            reserve: self.host.reserve,
            runner: None,
        }
    }
    fn api(&self, method: reqwest::Method, path: &str) -> Result<RequestBuilder> {
        let a = self.account();
        Ok(self
            .client
            .request(method, a.provider.endpoint(path))
            .header("X-API-Key", key(&a)?))
    }
    pub(super) fn capacity(&self) -> Result<bool> {
        if self.sandbox().is_some() || self.host.provider == "daytona" {
            return Ok(!env::var(self.host.key_env.as_ref().unwrap())?.is_empty());
        }
        Ok(usage(&self.client, &self.account())?
            .score(self.host.reserve, 0)
            .is_some())
    }
    pub(super) fn request(&self, id: &str) -> Value {
        let mut body = json!({"name":id,"deleteAfterSeconds":7200,"autoSuspendAfterSeconds":0,"vault":false,"secrets":[],"envSecrets":[]});
        if let Some(shared) = &self.host.shared {
            let cpus = (2 * shared.slots).max(4).next_power_of_two();
            body["vcpus"] = json!(cpus);
            body["memMiB"] = json!(cpus * 2048);
        }
        if let (Some(cpu), Some(mem)) = (self.host.vcpus, self.host.memory_mib) {
            body["vcpus"] = json!(cpu);
            body["memMiB"] = json!(mem);
        }
        if let Some(gpu) = &self.host.gpu {
            body["snapshotId"] = json!(self.host.snapshot);
            body["gpu"] = json!(gpu);
            return body;
        }
        body["templateId"] = match self.host.label.as_str() {
            "instantcompute-macos-arm64" => {
                body["acceptMinimumLease"] = json!(true);
                json!("macos")
            }
            "instantcompute-windows-x64" => json!("windows"),
            _ => json!("ci"),
        };
        body
    }
    pub(super) fn recover(&self, id: &str, owner: &str) -> Result<String> {
        if let Some(api) = self.sandbox() {
            return api.recover(self, id, owner);
        }
        if self.host.provider == "daytona" {
            let v = self.dt_find(owner)?;
            return owned(v.get("items").unwrap_or(&v), "labels", id, owner);
        }
        let v: Value = self
            .api(reqwest::Method::GET, "machines")?
            .query(&[("metadata", format!("ic_owner:{owner}"))])
            .send()?
            .error_for_status()?
            .json()?;
        ensure!(
            v["nextCursor"].as_str().unwrap_or("").is_empty(),
            "ambiguous inventory"
        );
        owned(&v["machines"], "metadata", id, owner)
    }
    pub(super) fn create(&self, id: &str, owner: &str) -> Result<(String, String)> {
        if let Some(api) = self.sandbox() {
            return api.create(self, id, owner);
        }
        if self.host.provider == "daytona" {
            return self.dt_create(id, owner);
        }
        let mut request = self.request(id);
        request["metadata"] = json!({"ic_owner":owner});
        let op: Value = self
            .api(reqwest::Method::POST, "machines")?
            .header("Idempotency-Key", owner)
            .json(&request)
            .send()?
            .error_for_status()?
            .json()?;
        let field = |k: &str| {
            op[k]
                .as_str()
                .filter(|v| safe_id(v))
                .map(str::to_owned)
                .context("invalid operation ID")
        };
        Ok((field("machineId")?, field("id")?))
    }
    pub(super) fn wait(&self, op: &str) -> Result<()> {
        if let Some(api) = self.sandbox() {
            return api.wait(self, op);
        }
        if self.host.provider == "daytona" {
            return self.dt_wait(op);
        }
        let start = std::time::Instant::now();
        while start.elapsed().as_secs() < 600 {
            let v: Value = self
                .api(reqwest::Method::GET, &format!("operations/{op}?wait=25s"))?
                .send()?
                .error_for_status()?
                .json()?;
            match v["state"].as_str() {
                Some("succeeded") => return Ok(()),
                Some("failed") => anyhow::bail!("machine operation failed"),
                _ => std::thread::sleep(Duration::from_secs(2)),
            }
        }
        anyhow::bail!("machine operation timed out")
    }
    pub(super) fn delete(&self, id: &str) -> Result<()> {
        ensure!(safe_id(id), "invalid machine");
        if let Some(api) = self.sandbox() {
            return api.delete(self, id);
        }
        if self.host.provider == "daytona" {
            return self.dt_delete(id);
        }
        let r = self
            .api(reqwest::Method::DELETE, &format!("machines/{id}"))?
            .header("X-Confirm-Delete", id)
            .header("Idempotency-Key", format!("end-{id}"))
            .send()?;
        if r.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(());
        }
        let r = r.error_for_status()?;
        if r.status() == reqwest::StatusCode::ACCEPTED {
            let op: Value = r.json()?;
            self.wait(
                op["id"]
                    .as_str()
                    .filter(|v| safe_id(v))
                    .context("missing delete operation")?,
            )?;
        }
        Ok(())
    }
    fn exec(&self, machine: &str, mut body: Value, input: &str) -> Result<()> {
        ensure!(safe_id(machine), "invalid machine");
        if let Some(api) = self.sandbox() {
            return api.exec(
                self,
                machine,
                body["cmd"].as_str().context("missing command")?,
                input,
            );
        }
        if self.host.provider == "daytona" {
            return self.dt_exec(
                machine,
                body["cmd"].as_str().context("missing script")?,
                input,
            );
        }
        body["stdin"] = json!(input);
        body["noHistory"] = json!(true);
        body["timeoutSeconds"] = json!(180);
        let result: Value = self
            .api(reqwest::Method::POST, &format!("machines/{machine}/exec"))?
            .json(&body)
            .send()?
            .error_for_status()?
            .json()?;
        ensure!(result["exitCode"] == 0, "guest command failed");
        Ok(())
    }
    pub(super) fn docker(&self, machine: Option<&str>, args: &[&str], input: &str) -> Result<()> {
        if let Some(m) = machine {
            let argv: Vec<_> = std::iter::once("docker")
                .chain(args.iter().copied())
                .collect();
            return self.exec(m, json!({"argv":argv}), input);
        }
        ensure!(self.host.key_env.is_none(), "missing remote host");
        let mut engine = local::command(&self.host.provider);
        if self.host.provider == "apple" && args[0] == "exec" {
            engine
                .args(["exec", "--user", "1000:1000"])
                .args(&args[1..]);
        } else {
            engine.args(args);
        }
        let mut child = engine
            .env_remove("IC_FLEET_TOKEN")
            .env_remove("IC_GITHUB_TOKEN")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        child.stdin.take().unwrap().write_all(input.as_bytes())?;
        ensure!(
            child.wait()?.success(),
            "{} {} failed",
            self.host.provider,
            args[0]
        );
        Ok(())
    }
    pub(super) fn local_check(&self) -> Result<()> {
        let expected = &self.host.shared.as_ref().unwrap().image;
        let image = if self.host.provider == "apple" {
            self.host.snapshot.as_deref().unwrap_or(local::TAG)
        } else {
            expected.as_str()
        };
        let (id, arch) = local::inspect(&self.host.provider, image)?;
        ensure!(
            &id == expected && self.host.label.ends_with(&arch),
            "local image digest or architecture mismatch"
        );
        Ok(())
    }
    pub(super) fn remove_container(&self, machine: Option<&str>, id: &str) -> Result<()> {
        // Only remove our labelled container. A timed-out container may already be gone.
        let name = format!("ic-runner-{id}");
        let filter = format!("label=ic.job={id}");
        let script = format!(
            "set -eu; ids=$(docker ps -aq --filter '{filter}' --filter 'name=^/{name}$'); if [ -n \"$ids\" ]; then docker rm -f \"$ids\"; fi"
        );
        if let Some(m) = machine {
            return self.exec(m, json!({"cmd":script}), "");
        }
        if self.host.provider == "apple" {
            let out = local::command("apple")
                .args(["list", "-a", "-q", "--label", &format!("ic.job={id}")])
                .output()?;
            ensure!(out.status.success(), "cannot inspect Apple guests");
            if std::str::from_utf8(&out.stdout)?.lines().any(|s| s == name) {
                self.docker(None, &["rm", "-f", &name], "")?
            }
            return Ok(());
        }
        let out = local::command(&self.host.provider)
            .args([
                "ps",
                "-aq",
                "--filter",
                &filter,
                "--filter",
                &format!("name=^/?{name}$"),
            ])
            .env_remove("IC_FLEET_TOKEN")
            .env_remove("IC_GITHUB_TOKEN")
            .output()?;
        ensure!(out.status.success(), "cannot inspect Docker containers");
        let container = std::str::from_utf8(&out.stdout)?.trim();
        if !container.is_empty() {
            self.docker(None, &["rm", "-f", container], "")?
        }
        Ok(())
    }
    pub(super) fn prepare(&self, machine: Option<&str>, id: &str) -> Result<()> {
        self.prepare_guest(machine, id, "test -x /opt/actions-runner/run.sh")
    }
    pub(super) fn prepare_guest(&self, machine: Option<&str>, id: &str, probe: &str) -> Result<()> {
        if let Some(s) = &self.host.shared {
            let name = format!("ic-runner-{id}");
            if machine.is_some() {
                self.docker(machine, &["pull", &s.image], "")?
            }
            if self.host.provider == "apple" {
                self.apple_start(&name, id, &s.image)?;
            } else {
                self.docker(
                    machine,
                    &[
                        "run",
                        "--pull=never",
                        "--rm",
                        "-d",
                        "--name",
                        &name,
                        "--label",
                        &format!("ic.job={id}"),
                        "--cap-drop=ALL",
                        "--security-opt=no-new-privileges",
                        "--pids-limit=512",
                        "--cpus=2",
                        "--memory=4g",
                        "--user=1000:1000",
                        &s.image,
                        "sleep",
                        "3600",
                    ],
                    "",
                )?;
            }
            let arch = if self.host.label.ends_with("arm64") {
                "aarch64"
            } else {
                "x86_64"
            };
            return self.docker(
                machine,
                &[
                    "exec",
                    &name,
                    "sh",
                    "-ec",
                    &format!("test \"$(uname -sm)\" = 'Linux {arch}' && {probe}"),
                ],
                "",
            );
        }
        if self.host.gpu.is_some() {
            self.exec(
                machine.context("missing GPU guest")?,
                json!({"cmd":"nvidia-smi -L | grep -q GPU"}),
                "",
            )?;
        }
        let body = match self.host.label.as_str() {
            "instantcompute-windows-x64" => powershell(include_str!("windows.ps1")),
            "instantcompute-macos-arm64" => json!({"cmd":include_str!("macos.sh")}),
            _ => {
                json!({"cmd":format!("set -eu\ntest \"$(uname -sm)\" = 'Linux x86_64'\n{LINUX_DIR}")})
            }
        };
        self.exec(machine.context("missing VM")?, body, "")
    }
    pub(super) fn launch(&self, machine: Option<&str>, id: &str, jit: &str) -> Result<()> {
        if self.host.shared.is_some() {
            return self.docker(machine,&["exec","-i",&format!("ic-runner-{id}"),"sh","-ec","cd /opt/actions-runner; config=$(cat); nohup setsid ./run.sh --jitconfig \"$config\" </dev/null >/tmp/runner.log 2>&1 & pid=$!; sleep 1; kill -0 $pid"],jit);
        }
        let body = match self.host.label.as_str() {
            "instantcompute-windows-x64" => powershell(
                r#"$ErrorActionPreference='Stop'
Set-Location "$HOME\ic-runner"
$config=[Console]::In.ReadToEnd()
$p=Start-Process -FilePath '.\bin\Runner.Listener.exe' -ArgumentList @('run','--jitconfig',$config) -PassThru
Start-Sleep 1
if ($p.HasExited) { exit 1 }"#,
            ),
            "instantcompute-macos-arm64" => {
                json!({"cmd":format!("set -eu\ncd \"$HOME/ic-runner\"\n{START}")})
            }
            _ => {
                json!({"cmd":format!("set -eu\n{LINUX_DIR}\nexport RUNNER_ALLOW_RUNASROOT=1\n{START}")})
            }
        };
        self.exec(machine.context("missing VM")?, body, jit)
    }
}
fn powershell(script: &str) -> Value {
    json!({"argv":["powershell.exe","-NoProfile","-NonInteractive","-Command",script]})
}
const LINUX_DIR: &str = r#"runner=$(find /opt /home /data /usr/local -type f -name Runner.Listener -print -quit 2>/dev/null || true)
test -n "$runner"
cd "$(dirname "$runner")/.."
test -x ./run.sh"#;
const START: &str = r#"config=$(cat)
nohup ./run.sh --jitconfig "$config" </dev/null >/tmp/ic-runner.log 2>&1 &
pid=$!
sleep 1
kill -0 "$pid""#;

#[test]
fn exact_ownership_only() {
    let marker = "a".repeat(32);
    let row = json!({"name":"ic-1","id":"m1","metadata":{"ic_owner":marker}});
    assert_eq!(
        owned(&json!([row]), "metadata", "ic-1", &marker).unwrap(),
        "m1"
    );
    assert!(owned(&json!([row]), "metadata", "ic-1", &"b".repeat(32)).is_err());
    assert!(owned(&json!([row, row]), "metadata", "ic-1", &marker).is_err());
}
