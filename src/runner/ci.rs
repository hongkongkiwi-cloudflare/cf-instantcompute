//! One job per guest. No inbound listener or GitHub registration.
use super::*;
use clap::Subcommand;

#[derive(Clone, Copy, clap::ValueEnum)]
pub enum ClientKind {
    Github,
    Gitlab,
    Azure,
    Buildkite,
    Jenkins,
    Forgejo,
    Gitea,
    Woodpecker,
    Circleci,
    Drone,
    Bitbucket,
    Teamcity,
}
impl ClientKind {
    fn command(self) -> &'static str {
        match self {
            Self::Forgejo => "forgejo-runner --version",
            Self::Gitea => "act_runner --version",
            Self::Woodpecker => "woodpecker-agent --version",
            Self::Github => "/opt/actions-runner/bin/Runner.Listener --version",
            Self::Gitlab => "gitlab-runner --version",
            Self::Azure => "/opt/azp/bin/Agent.Listener --version",
            Self::Buildkite => "buildkite-agent --version",
            Self::Jenkins => "java -jar /opt/jenkins/agent.jar -version",
            Self::Circleci => "circleci-agent --version",
            Self::Drone => "drone-runner-exec --version",
            Self::Bitbucket => "java -jar /opt/atlassian/runner.jar --version",
            Self::Teamcity => "test -x /opt/buildagent/bin/agent.sh",
        }
    }
}
#[derive(Subcommand)]
pub enum Task {
    /// Check isolation and client binaries in one local guest, without registering
    Check {
        #[arg(value_enum, default_value = "github")]
        clients: Vec<ClientKind>,
    },
    /// Start a one-off interactive shell in the configured guest
    Shell,
    /// Run a command, optionally copying the committed tree from HEAD
    Run {
        /// Require an isolated network namespace with loopback only
        #[arg(long)]
        offline: bool,
        /// Narrow CPU and memory below the configured slot ceiling
        #[arg(long)]
        cpu: Option<usize>,
        #[arg(long)]
        memory_mib: Option<usize>,
        #[arg(long)]
        checkout: bool,
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// Start an isolated Forgejo daemon with IC_FORGEJO_RUNNER_JSON
    Forgejo,
    /// Start an isolated Gitea daemon with IC_GITEA_RUNNER_JSON
    Gitea,
    /// Run a trusted single workflow with IC_WOODPECKER_SECRET
    Woodpecker {
        #[arg(long)]
        server: String,
    },
    /// Run one trusted Buildkite job in a dedicated queue
    Buildkite {
        #[arg(long)]
        queue: String,
    },
    /// Connect a preconfigured single-use Jenkins inbound node
    Jenkins {
        #[arg(long)]
        url: String,
        #[arg(long)]
        node: String,
    },
    /// Poll GitLab for one trusted job using IC_GITLAB_TOKEN
    Gitlab {
        #[arg(long, default_value = "https://gitlab.com")]
        url: String,
        #[arg(long,default_value_t=120,value_parser=clap::value_parser!(u32).range(1..=1800))]
        wait: u32,
    },
    /// Run one Azure Pipelines job using IC_AZURE_PAT
    Azure {
        #[arg(long)]
        organization: String,
        #[arg(long)]
        pool: String,
    },
    /// Run one CircleCI self-hosted runner job using IC_CIRCLECI_TOKEN
    Circleci {
        #[arg(long)]
        resource_class: String,
    },
    /// Run one Drone CI runner job using IC_DRONE_RPC_SECRET
    Drone {
        #[arg(long)]
        server: String,
    },
    /// Run one Bitbucket Pipelines self-hosted runner job using IC_BITBUCKET_TOKEN
    Bitbucket {
        #[arg(long)]
        account_uuid: String,
        #[arg(long)]
        runner_uuid: String,
    },
    /// Run one TeamCity build agent job using IC_TEAMCITY_TOKEN
    Teamcity {
        #[arg(long)]
        url: String,
    },
}
impl Task {
    fn probe(&self) -> &'static str {
        match self {
            Self::Run { offline: true, .. } => {
                r#"command -v tar && test "$(ls /sys/class/net)" = lo"#
            }
            Self::Run { .. } => "command -v tar",
            Self::Check { .. } | Self::Shell => "command -v sh",
            Self::Forgejo => "command -v forgejo-runner && command -v git",
            Self::Gitea => "command -v act_runner && command -v git",
            Self::Woodpecker { .. } => "command -v woodpecker-agent && command -v git",
            Self::Buildkite { .. } => "command -v buildkite-agent && command -v git",
            Self::Jenkins { .. } => "command -v java && test -r /opt/jenkins/agent.jar",
            Self::Gitlab { .. } => "command -v gitlab-runner && command -v bash",
            Self::Azure { .. } => {
                "test -x /opt/azp/config.sh && test -x /opt/azp/run.sh && command -v jq"
            }
            Self::Circleci { .. } => "command -v circleci-launch-agent && command -v git",
            Self::Drone { .. } => "command -v drone-runner-exec && command -v git",
            Self::Bitbucket { .. } => "command -v java && test -r /opt/atlassian/runner.jar",
            Self::Teamcity { .. } => "test -x /opt/buildagent/bin/agent.sh",
        }
    }
    fn credential(&self) -> Result<String> {
        let key = match self {
            Self::Run { .. } | Self::Check { .. } | Self::Shell => return Ok(String::new()),
            Self::Forgejo | Self::Gitea => {
                let key = if matches!(self, Self::Forgejo) {
                    "IC_FORGEJO_RUNNER_JSON"
                } else {
                    "IC_GITEA_RUNNER_JSON"
                };
                let v: Value =
                    serde_json::from_str(&env::var(key).with_context(|| format!("set {key}"))?)
                        .context("invalid runner JSON")?;
                ensure!(
                    v["address"]
                        .as_str()
                        .is_some_and(|s| reqwest::Url::parse(s).is_ok_and(|u| u.scheme()
                            == "https"
                            && u.host().is_some()
                            && u.username().is_empty()
                            && u.password().is_none()))
                        && v["token"].as_str().is_some_and(|s| !s.is_empty()),
                    "expected HTTPS runner identity"
                );
                return Ok(v.to_string());
            }
            Self::Woodpecker { server } => {
                let (host, port) = server.split_once(':').context("expected hostname:port")?;
                ensure!(
                    valid_label(host) && port.parse::<u16>().is_ok_and(|p| p > 0),
                    "invalid Woodpecker server"
                );
                "IC_WOODPECKER_SECRET"
            }
            Self::Buildkite { queue } => {
                ensure!(safe_id(queue), "invalid Buildkite queue");
                "IC_BUILDKITE_TOKEN"
            }
            Self::Jenkins { node, .. } if !safe_id(node) => anyhow::bail!("invalid Jenkins node"),
            Self::Jenkins { url, .. } | Self::Gitlab { url, .. } => {
                let u = reqwest::Url::parse(url)?;
                ensure!(
                    u.scheme() == "https"
                        && u.host().is_some()
                        && u.username().is_empty()
                        && u.password().is_none()
                        && u.query().is_none()
                        && u.fragment().is_none(),
                    "expected HTTPS server URL"
                );
                if matches!(self, Self::Jenkins { .. }) {
                    "IC_JENKINS_SECRET"
                } else {
                    "IC_GITLAB_TOKEN"
                }
            }
            Self::Azure { organization, pool } => {
                ensure!(
                    safe_id(organization)
                        && !pool.trim().is_empty()
                        && !pool.chars().any(char::is_control),
                    "invalid organization or pool"
                );
                "IC_AZURE_PAT"
            }
            Self::Circleci { resource_class } => {
                let (ns, cls) = resource_class
                    .split_once('/')
                    .context("expected namespace/class for CircleCI resource_class")?;
                ensure!(
                    safe_id(ns) && safe_id(cls),
                    "invalid CircleCI resource_class"
                );
                "IC_CIRCLECI_TOKEN"
            }
            Self::Drone { server } => {
                let u = reqwest::Url::parse(server)?;
                ensure!(
                    u.scheme() == "https" && u.host().is_some(),
                    "expected HTTPS server URL"
                );
                "IC_DRONE_RPC_SECRET"
            }
            Self::Bitbucket {
                account_uuid,
                runner_uuid,
            } => {
                ensure!(
                    safe_id(account_uuid) && safe_id(runner_uuid),
                    "invalid Bitbucket account_uuid or runner_uuid"
                );
                "IC_BITBUCKET_TOKEN"
            }
            Self::Teamcity { url } => {
                let u = reqwest::Url::parse(url)?;
                ensure!(
                    u.scheme() == "https" && u.host().is_some(),
                    "expected HTTPS server URL"
                );
                "IC_TEAMCITY_TOKEN"
            }
        };
        let value = env::var(key).with_context(|| format!("set {key}"))?;
        ensure!(
            !value.trim().is_empty() && !value.chars().any(char::is_control),
            "invalid credential"
        );
        Ok(value)
    }
}
struct Guest<'a> {
    engine: &'a str,
    name: String,
}
impl Guest<'_> {
    fn exec(&self, input: bool) -> Command {
        let mut cmd = local::command(self.engine);
        cmd.args(["exec", "--user", "1000:1000"]);
        if input {
            cmd.arg("-i");
        }
        cmd.arg(&self.name);
        cmd
    }
    fn pipe_token(&self, token: &str, script: &str, args: &[&str]) -> Result<i32> {
        let mut child = self
            .exec(true)
            .args(["sh", "-ec", script, "ic"])
            .args(args)
            .stdin(Stdio::piped())
            .spawn()?;
        let written = child.stdin.take().unwrap().write_all(token.as_bytes());
        let status = child.wait()?;
        written?;
        Ok(exit(status))
    }
    fn execute(&self, task: &Task, token: &str, client: &Client) -> Result<i32> {
        match task {
            Task::Check{clients}=>{
                let mut script=String::from(r#"set -eu
test "$(id -u)" = 1000
test ! -S /var/run/docker.sock
test ! -S /run/podman/podman.sock
test -z "${IC_FLEET_TOKEN-}${IC_ADMIN_TOKEN-}${IC_GITHUB_TOKEN-}${IC_GITLAB_TOKEN-}${IC_AZURE_PAT-}${IC_BUILDKITE_TOKEN-}${IC_JENKINS_SECRET-}"
echo 'Guest checks passed'
"#);
                for client in clients {
                    script.push_str(client.command());script.push('\n');
                }
                let status=self.exec(false).args(["sh","-c",&script]).stdin(Stdio::null()).status()?;
                ensure!(status.success(),"guest or client check failed");
                Ok(0)
            }
            Task::Shell=>Ok(exit(local::command(self.engine).args(["exec","--user","1000:1000","-i","-t",&self.name,"sh"]).status()?)),
            Task::Run { checkout, command,.. } => {
                if *checkout {
                    let mut archive = Command::new("git")
                        .args(["archive", "--format=tar", "HEAD"])
                        .env_remove("IC_GITLAB_TOKEN")
                        .env_remove("IC_AZURE_PAT").env_remove("IC_BUILDKITE_TOKEN").env_remove("IC_JENKINS_SECRET")
                        .stdout(Stdio::piped())
                        .spawn()?;
                    let extracted = self
                        .exec(true)
                        .args([
                            "sh",
                            "-ec",
                            "mkdir /tmp/ic-work && tar -xf - -C /tmp/ic-work",
                        ])
                        .stdin(archive.stdout.take().unwrap())
                        .status();
                    ensure!(
                        archive.wait()?.success() && extracted?.success(),
                        "checkout failed"
                    );
                }
                let mut cmd = self.exec(false);
                if *checkout {
                    cmd.args(["sh", "-ec", "cd /tmp/ic-work; exec \"$@\"", "ic"]);
                }
                Ok(exit(cmd.args(command).stdin(Stdio::null()).status()?))
            }
            Task::Forgejo|Task::Gitea=>self.pipe_token(token,r#"umask 077
cd "$(mktemp -d)"
cat > .runner
if [ "$1" = forgejo-runner ]; then
  forgejo-runner generate-config > config.yml
  exec forgejo-runner -c config.yml daemon
fi
exec act_runner daemon"#,&[if matches!(task,Task::Forgejo){"forgejo-runner"}else{"act_runner"}]),
            Task::Woodpecker{server}=>self.pipe_token(token,r#"umask 077
cd "$(mktemp -d)"
WOODPECKER_AGENT_SECRET=$(cat)
export WOODPECKER_AGENT_SECRET WOODPECKER_SERVER="$1" WOODPECKER_GRPC_SECURE=true WOODPECKER_BACKEND=local WOODPECKER_AGENT_SINGLE_WORKFLOW=true WOODPECKER_MAX_WORKFLOWS=1
exec woodpecker-agent"#,&[server]),
            Task::Buildkite{queue} => self.pipe_token(token,r#"cd /tmp
BUILDKITE_AGENT_TOKEN=$(cat); export BUILDKITE_AGENT_TOKEN
exec buildkite-agent start --name "$1" --tags "queue=$2" --build-path /tmp/builds --disconnect-after-job --disconnect-after-idle-timeout 120"#,&[&self.name,queue]),
            Task::Jenkins{url,node} => self.pipe_token(token,r#"cd /tmp
umask 077
secret=$(mktemp)
cat > "$secret"
exec java -jar /opt/jenkins/agent.jar -url "$1" -secret "@$secret" -name "$2" -webSocket -noReconnect -workDir /tmp/jenkins"#,&[url,node]),
            Task::Gitlab { url, wait } => {
                let mut cmd = self.exec(true);
                cmd.args(["sh","-ec",r#"cd /tmp; CI_SERVER_TOKEN=$(cat); export CI_SERVER_TOKEN; exec gitlab-runner run-single --url "$1" --executor shell --shell bash --max-builds 1 --wait-timeout "$2""#,"ic",url,&wait.to_string()]);
                let mut child = cmd.stdin(Stdio::piped()).spawn()?;
                child.stdin.take().unwrap().write_all(token.as_bytes())?;
                Ok(exit(child.wait()?))
            }
            Task::Azure { organization, pool } => {
                let url = format!("https://dev.azure.com/{organization}");
                let mut child = self
                    .exec(true)
                    .args([
                        "sh",
                        "-ec",
                        r#"cd /opt/azp
VSTS_AGENT_INPUT_TOKEN=$(cat); export VSTS_AGENT_INPUT_TOKEN
./config.sh --unattended --url "$1" --auth pat --pool "$2" --agent "$3" --work _work >&2
jq -ce --arg n "$3" 'select(.agentName==$n) | [.poolId,.agentId]' .agent"#,
                        "ic",
                        &url,
                        pool,
                        &self.name,
                    ])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()?;
                child.stdin.take().unwrap().write_all(token.as_bytes())?;
                let out = child.wait_with_output()?;
                ensure!(
                    out.status.success(),
                    "Azure registration failed, check pool for {}",
                    self.name
                );
                let (pool_id, agent_id): (u64, u64) = serde_json::from_slice(&out.stdout)
                    .context("invalid Azure registration, inspect agent pool")?;
                let result = self
                    .exec(false)
                    .args(["sh", "-ec", "cd /opt/azp; exec ./run.sh --once"])
                    .stdin(Stdio::null())
                    .status();
                let endpoint = format!(
                    "{url}/_apis/distributedtask/pools/{pool_id}/agents/{agent_id}?api-version=7.1"
                );
                let current = client
                    .get(&endpoint)
                    .basic_auth("", Some(token))
                    .send()
                    .with_context(|| format!("check Azure registration {}", self.name))?;
                if current.status().as_u16() == 404 {
                    return Ok(exit(result?));
                }
                let identity: Value = current.error_for_status()?.json()?;
                ensure!(
                    identity["name"] == self.name && identity["id"] == agent_id,
                    "refusing to remove mismatched Azure agent"
                );
                let response = client
                    .delete(endpoint)
                    .basic_auth("", Some(token))
                    .send()
                    .with_context(|| format!("check Azure registration {}", self.name))?;
                ensure!(
                    response.status().is_success() || response.status().as_u16() == 404,
                    "remove Azure agent {} manually",
                    self.name
                );
                Ok(exit(result?))
            }
            Task::Circleci { resource_class } => self.pipe_token(
                token,
                r#"cd /tmp
CIRCLECI_API_AUTH_TOKEN=$(cat); export CIRCLECI_API_AUTH_TOKEN
exec circleci-launch-agent --resource-class "$1" --name "$2" --max-run-time 60m"#,
                &[resource_class, &self.name],
            ),
            Task::Drone { server } => {
                let u = reqwest::Url::parse(server)?;
                let host = u.host_str().context("missing Drone host")?;
                self.pipe_token(
                    token,
                    r#"cd /tmp
DRONE_RPC_SECRET=$(cat); export DRONE_RPC_SECRET DRONE_RPC_PROTO=https DRONE_RPC_HOST="$1" DRONE_RUNNER_CAPACITY=1 DRONE_RUNNER_NAME="$2"
exec drone-runner-exec daemon"#,
                    &[host, &self.name],
                )
            }
            Task::Bitbucket {
                account_uuid,
                runner_uuid,
            } => self.pipe_token(
                token,
                r#"cd /tmp
OAUTH_CLIENT_SECRET=$(cat); export OAUTH_CLIENT_SECRET
exec java -jar /opt/atlassian/runner.jar --accountUuid "$1" --runnerUuid "$2" --workingDirectory /tmp/bb"#,
                &[account_uuid, runner_uuid],
            ),
            Task::Teamcity { url } => self.pipe_token(
                token,
                r#"cd /opt/buildagent
TEAMCITY_AGENT_TOKEN=$(cat); export TEAMCITY_AGENT_TOKEN SERVER_URL="$1" AGENT_NAME="$2"
exec /opt/buildagent/bin/agent.sh run"#,
                &[url, &self.name],
            ),
        }
    }
}
fn try_slot(p: &Path, slots: usize) -> Result<Option<(fs::File, PathBuf)>> {
    for n in 0..slots {
        let file = fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(p.with_extension(format!("slot-{n}.lock")))?;
        match fs2::FileExt::try_lock_exclusive(&file) {
            Ok(()) => return Ok(Some((file, p.with_extension(format!("slot-{n}.json"))))),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(None)
}
pub fn run(path: &Path, label: Option<&str>, task: &Task, client: &Client) -> Result<i32> {
    let cfg: Config = serde_json::from_slice(&fs::read(path)?)?;
    let mut hosts = cfg.hosts()?;
    if let Task::Run {
        cpu,
        memory_mib,
        offline,
        ..
    } = task
    {
        hosts.retain_mut(|h| {
            let Some(s) = h.shared.as_mut() else {
                return false;
            };
            if *offline && !matches!(h.provider.as_str(), "docker" | "podman") {
                return false;
            }
            s.offline = *offline;
            if cpu.is_some_and(|n| n == 0 || n > s.cpus())
                || memory_mib.is_some_and(|n| n < 128 || n > s.memory())
            {
                return false;
            }
            s.cpus = cpu.or(s.cpus);
            s.memory_mib = memory_mib.or(s.memory_mib);
            true
        });
        ensure!(!hosts.is_empty(), "no slot fits requested resources");
    }
    if let Some(a) = &cfg.admission {
        ensure!(a.allows()?, "host resource threshold reached");
    }
    let token = task.credential()?;
    let mut capped = vec![];
    for h in hosts
        .iter()
        .filter(|h| h.key_env.is_none() && label.is_none_or(|l| l == h.label))
    {
        let journal = path.with_extension(format!("{}.runner-state.json", h.name));
        let guard = fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(journal.with_extension("lock"))?;
        if fs2::FileExt::try_lock_shared(&guard).is_err() {
            continue;
        }
        let state: State = read(&journal)?;
        if state.pending || !state.jobs.is_empty() || state.machine.is_some() {
            continue;
        }
        let Some((_slot, marker)) = try_slot(
            &journal,
            h.shared.as_ref().context("local image required")?.slots,
        )?
        else {
            continue;
        };
        let c = Controller {
            admission: None,
            client: client.clone(),
            url: reqwest::Url::parse("https://localhost")?,
            agent: &cfg.agent,
            token: String::new(),
            host: h,
            journal,
            budget: path.with_extension(format!("{}.runner-budget.json", h.account)),
            peers: vec![],
            direct: None,
            spending: None,
        };
        if marker.try_exists()? {
            let previous: Value = read(&marker)?;
            let id = previous["id"].as_str().context("invalid slot journal")?;
            ensure!(
                previous["engine"] == h.provider
                    && id
                        .strip_prefix("ci-")
                        .is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())),
                "restore original slot configuration"
            );
            c.remove_container(None, id)?;
            fs::remove_file(&marker)?;
        }
        if c.local_check().is_err() {
            continue;
        }
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("entropy unavailable"))?;
        let id = format!("ci-{:032x}", u128::from_le_bytes(bytes));
        let guest = Guest {
            engine: &h.provider,
            name: format!("ic-runner-{id}"),
        };
        {
            let _lock = lock(&c.budget)?;
            let day = now() / 86400;
            let mut b: Budget = read(&c.budget)?;
            b.rollover(now())?;
            if h.daily_limit.is_some_and(|limit| b.used >= limit)
                || !h.start_limits.allows(&b.starts, now())
            {
                capped.push(h.account.as_str());
                continue;
            }
            if let Some(limit) = cfg.daily_budget_cents {
                let spend = path.with_extension("runner-spend.json");
                let _guard = lock(&spend)?;
                let mut totals: BTreeMap<u64, u64> = read(&spend)?;
                let total = totals.entry(day).or_default();
                let cost = h.start_cost_cents.context("missing start price")?;
                if cost > limit.saturating_sub(*total) {
                    continue;
                }
                *total += cost;
                save(&spend, &totals)?;
            }
            b.reserve(h, now())?;
            save(&c.budget, &b)?;
            c.record("reserved", 0)?;
        }
        save(&marker, &json!({"id":id,"engine":h.provider}))?;
        let start = now();
        let result = c.prepare_guest(None, &id, task.probe()).and_then(|_| {
            let guard = lock(&c.budget)?;
            c.record("started", now().saturating_sub(start))?;
            drop(guard);
            guest.execute(task, &token, client)
        });
        let cleanup = c.remove_container(None, &id);
        if result.is_err() || cleanup.is_err() {
            let _guard = lock(&c.budget)?;
            c.record("error", 0)?;
        }
        cleanup.with_context(|| format!("check cleanup for {}", guest.name))?;
        fs::remove_file(&marker)?;
        return result;
    }
    ensure!(
        capped.is_empty(),
        "start quota reached for {}. See ic quotas {}",
        capped.join(", "),
        path.display()
    );
    anyhow::bail!("no available local slot with matching label, image and budget")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refuses_invalid_agent_destinations() {
        for t in [
            Task::Buildkite {
                queue: "foo,queue=other".into(),
            },
            Task::Jenkins {
                url: "http://localhost".into(),
                node: "one".into(),
            },
            Task::Jenkins {
                url: "https://example.org".into(),
                node: "../node".into(),
            },
        ] {
            assert!(
                t.credential()
                    .unwrap_err()
                    .to_string()
                    .starts_with("invalid")
                    || t.credential()
                        .unwrap_err()
                        .to_string()
                        .starts_with("expected HTTPS")
            );
        }
    }
}
