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
pub(super) fn confirm_absent(req: RequestBuilder) -> Result<()> {
    let response = req.send()?;
    ensure!(
        response.status() == reqwest::StatusCode::NOT_FOUND,
        "provider has not confirmed deletion ({})",
        response.status()
    );
    Ok(())
}
impl Controller<'_> {
    #[cfg(test)]
    pub(super) fn fixture(&self, path: &str) -> Option<reqwest::Url> {
        (self.url.scheme() == "http" && self.url.host_str() == Some("127.0.0.1"))
            .then(|| self.url.join(path).unwrap())
    }
    pub(super) fn sandbox_token(&self) -> Result<String> {
        #[cfg(test)]
        if self.fixture("/").is_some() {
            return Ok("fixture-only".into());
        }
        let value = env::var(
            self.host
                .key_env
                .as_ref()
                .context("missing provider credential")?,
        )?;
        ensure!(!value.trim().is_empty(), "empty provider key");
        Ok(value)
    }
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
        #[cfg(test)]
        if self.url.scheme() == "http" && self.url.host_str() == Some("127.0.0.1") {
            return Ok(self.client.request(method, self.url.join(path)?));
        }
        let a = self.account();
        Ok(self
            .client
            .request(method, a.provider.endpoint(path))
            .header("X-API-Key", key(&a)?))
    }
    pub(super) fn capacity(&self) -> Result<bool> {
        if self.sandbox().is_some() || self.host.provider == "daytona" {
            return Ok(!self.sandbox_token()?.is_empty());
        }
        #[cfg(test)]
        if let Some(url) = self.fixture("/usage") {
            let v = self.client.get(url).send()?.error_for_status()?.json()?;
            return Ok(Provider::Instabox
                .capacity(&v)
                .context("invalid usage")?
                .score(self.host.reserve, 0)
                .is_some());
        }
        Ok(usage(&self.client, &self.account())?
            .score(self.host.reserve, 0)
            .is_some())
    }
    pub(super) fn request(&self, id: &str) -> Value {
        let mut body = json!({"name":id,"deleteAfterSeconds":7200,"autoSuspendAfterSeconds":0,"vault":false,"secrets":[],"envSecrets":[]});
        if let Some(shared) = &self.host.shared {
            let cpus = (shared.cpus() * shared.slots).max(4).next_power_of_two();
            body["vcpus"] = json!(cpus);
            body["memMiB"] = json!((cpus * 2048).max(shared.memory() * shared.slots));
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
        if let Some(id) = self
            .host
            .shared
            .as_ref()
            .and_then(|s| s.host_snapshot.as_ref())
        {
            body["snapshotId"] = json!(id);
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
            return owned(&v, "labels", id, owner);
        }
        let req = self
            .api(reqwest::Method::GET, "machines")?
            .query(&[("metadata", format!("ic_owner:{owner}"))]);
        owned(
            &inventory::pages(req, "instabox", "machines")?,
            "metadata",
            id,
            owner,
        )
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
    pub(super) fn still_present(&self, id: &str) -> Result<bool> {
        ensure!(safe_id(id), "invalid machine");
        let get = reqwest::Method::GET;
        let request = if let Some(api) = self.sandbox() {
            api.api(self, get, &format!("/sandboxes/{id}"))?
        } else if self.host.provider == "daytona" {
            self.daytona(get, &format!("/{id}"))?
        } else {
            self.api(get, &format!("machines/{id}"))?
        };
        let response = request.send()?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(false);
        }
        let machine: Value = response.error_for_status()?.json()?;
        let machine = machine.get("sandbox").unwrap_or(&machine);
        ensure!(
            machine["id"]
                .as_str()
                .or_else(|| machine["sandboxID"].as_str())
                == Some(id),
            "unexpected machine identity"
        );
        Ok(true)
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
        confirm_absent(self.api(reqwest::Method::GET, &format!("machines/{id}"))?)
    }
    fn exec(&self, machine: &str, body: Value, input: &str) -> Result<()> {
        ensure!(safe_id(machine), "invalid machine");
        if self.host.provider == "boat" && self.host.shared.is_some() {
            ensure!(
                self.remote_status(machine, body, input)? == 0,
                "Boat guest command failed"
            );
            return Ok(());
        }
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
        ensure!(
            self.remote_status(machine, body, input)? == 0,
            "guest command failed"
        );
        Ok(())
    }
    fn remote_status(&self, machine: &str, mut body: Value, input: &str) -> Result<i64> {
        ensure!(safe_id(machine), "invalid machine");
        if self.host.provider == "boat" {
            return sandbox::Sandbox::Boat.boat_status(self, machine, &boat_command(&body)?, input);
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
        result["exitCode"]
            .as_i64()
            .context("missing guest exit code")
    }
    pub(super) fn probe_runtime(&self, machine: &str, shared: &Shared) -> Result<Runtime> {
        let policy = shared.runtime();
        if shared.mode.is_none() && shared.runtime.is_none() {
            return Ok(Runtime::Docker);
        }
        let script = format!(
            "cpus={}\nmemory={}\npolicy={}\nimage='{}'\n{}",
            shared.cpus(),
            shared.memory(),
            serde_json::to_value(policy)?.as_str().unwrap(),
            shared.image,
            include_str!("probe.sh")
        );
        let code = self.remote_status(machine, json!({"cmd":script}), "")?;
        let selected = match code {
            0 => Runtime::Firecracker,
            41 => Runtime::Docker,
            42 => Runtime::Podman,
            43 => Runtime::Kata,
            44 => Runtime::Gvisor,
            45 => Runtime::Nerdctl,
            _ => anyhow::bail!("no usable guest runtime for {policy:?}"),
        };
        ensure!(
            policy == Runtime::Auto || policy == selected,
            "runtime mismatch"
        );
        eprintln!("{} selected {selected:?}", self.host.name);
        Ok(selected)
    }
    fn engine(&self) -> Result<&'static [&'static str]> {
        Ok(
            match read::<State>(&self.journal)?
                .runtime
                .unwrap_or(Runtime::Docker)
            {
                Runtime::Docker | Runtime::Gvisor => &["docker"],
                Runtime::Kata | Runtime::Nerdctl => &["nerdctl", "--namespace", "instantcompute"],
                Runtime::Podman => &["podman"],
                Runtime::Firecracker => &[
                    "nerdctl",
                    "--namespace",
                    "instantcompute",
                    "--snapshotter",
                    "devmapper",
                ],
                Runtime::Auto => anyhow::bail!("missing resolved runtime"),
            },
        )
    }
    pub(super) fn docker(&self, machine: Option<&str>, args: &[&str], input: &str) -> Result<()> {
        if let Some(m) = machine {
            let mut argv = self.engine()?.to_vec();
            if args[0] == "run"
                && let Some(runtime) = match read::<State>(&self.journal)?.runtime {
                    Some(Runtime::Firecracker) => Some(firecracker::RUNTIME),
                    Some(Runtime::Kata) => Some("io.containerd.kata.v2"),
                    Some(Runtime::Gvisor) => Some("runsc"),
                    _ => None,
                }
            {
                argv.extend(["run", "--runtime", runtime]);
                argv.extend_from_slice(&args[1..]);
            } else {
                argv.extend_from_slice(args);
            }
            return self.exec(m, json!({"argv":argv}), input);
        }
        ensure!(self.host.key_env.is_none(), "missing remote host");
        let offline_args;
        let args = if args[0] == "run" && self.host.shared.as_ref().is_some_and(|s| s.offline) {
            ensure!(
                matches!(self.host.provider.as_str(), "docker" | "podman"),
                "unsupported offline runtime"
            );
            offline_args = [&args[..1], &["--network=none"], &args[1..]].concat();
            offline_args.as_slice()
        } else {
            args
        };
        let mut engine = local::command(&self.host.provider);
        if self.host.provider == firecracker::ENGINE && args[0] == "run" {
            firecracker::launch(&mut engine, args);
        } else if args[0] == "run" && matches!(self.host.provider.as_str(), "kata" | "gvisor") {
            let runtime = if self.host.provider == "kata" {
                "io.containerd.kata.v2"
            } else {
                "runsc"
            };
            engine.args(["run", "--runtime", runtime]).args(&args[1..]);
        } else if self.host.provider == "apple" && args[0] == "exec" {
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
        if let Some(m) = machine {
            ensure!(safe_id(id), "invalid job id");
            let engine = self.engine()?.join(" ");
            let script = format!(
                r#"set -eu
ids=$({engine} ps -aq --filter '{filter}')
if [ -n "$ids" ]; then
    actual=$({engine} inspect --format '{{{{.Name}}}}' "$ids")
    test "$actual" = '/{name}' || test "$actual" = '{name}'
    {engine} rm -f -v "$ids"
fi
left=$({engine} ps -aq --filter '{filter}')
test -z "$left""#
            );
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
            // Explicit host policies fetch the immutable image once during setup.
            if machine.is_some() && s.mode.is_none() && s.runtime.is_none() {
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
                        &format!("--cpus={}", s.cpus()),
                        &format!("--memory={}m", s.memory()),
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
fn boat_command(body: &Value) -> Result<String> {
    if let Some(cmd) = body["cmd"].as_str() {
        return Ok(cmd.to_owned());
    }
    let argv: Vec<String> = serde_json::from_value(body["argv"].clone())?;
    ensure!(!argv.is_empty(), "missing command");
    Ok(argv
        .iter()
        .map(|s| format!("'{}'", s.replace(char::from(39), r#"'"'"'"#)))
        .collect::<Vec<_>>()
        .join(" "))
}
#[test]
fn boat_arguments_are_literal() {
    assert_eq!(
        boat_command(&json!({"argv":["sh","-ec","echo 'ok'","$(id)"]})).unwrap(),
        r#"'sh' '-ec' 'echo '"'"'ok'"'"'' '$(id)'"#
    );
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
