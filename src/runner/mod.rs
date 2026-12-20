//! Outbound, demand-driven GitHub runner pools. Pools share an account budget.
use super::*;
use serde::{Deserialize, Serialize};
use std::{
    io::Write,
    process::Stdio,
    time::{SystemTime, UNIX_EPOCH},
};
mod billing;
#[derive(schemars::JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
struct Admission {
    min_available_memory_mib: Option<u64>,
    min_free_disk_mib: Option<u64>,
    max_load_one: Option<u32>,
}
impl Admission {
    fn allows(&self) -> Result<bool> {
        if let Some(limit) = self.max_load_one {
            ensure!(!cfg!(windows), "load average unavailable on Windows");
            if sysinfo::System::load_average().one >= f64::from(limit) {
                return Ok(false);
            }
        }
        if let Some(min) = self.min_available_memory_mib {
            let mut sys = sysinfo::System::new();
            sys.refresh_memory();
            if sys.available_memory() / 1048576 < min {
                return Ok(false);
            }
        }
        if let Some(min) = self.min_free_disk_mib
            && fs2::available_space(env::current_dir()?)? / 1048576 < min
        {
            return Ok(false);
        }
        Ok(true)
    }
}
pub mod ci;
pub use billing::reconcile;
mod daytona;
mod direct;
mod firecracker;
mod guest;
mod inventory;
mod local;
pub use inventory::inventory;
mod ops;
pub mod quotas;
mod sandbox;
pub use ops::{add, init, providers, report, set_limits, simulate};

#[derive(schemars::JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    admission: Option<Admission>,
    agent: String,
    #[serde(default)]
    pooling_approved: bool,
    #[serde(default)]
    local_only: bool,
    repository: Option<String>,
    daily_budget_cents: Option<u64>,
    accounts: Vec<Source>,
}
#[derive(schemars::JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    quota_scope: Option<String>,
    quota_token_env: Option<String>,
    name: String,
    provider: String,
    snapshot: Option<String>,
    key_env: Option<String>,
    daily_limit: Option<u32>,
    #[serde(default)]
    #[schemars(with = "BTreeMap<String,u32>")]
    start_limits: StartLimits,
    #[serde(default)]
    reserve: u32,
    pools: Vec<Spec>,
}
fn empty_limits(l: &StartLimits) -> bool {
    l.0.is_empty()
}
fn one() -> usize {
    1
}
#[derive(schemars::JsonSchema, Deserialize)]
#[serde(deny_unknown_fields)]
struct Spec {
    #[serde(default)]
    priority: i32,
    #[serde(default = "one")]
    weight: usize,
    name: String,
    label: String,
    #[serde(default = "one")]
    max_hosts: usize,
    start_cost_cents: Option<u64>,
    #[serde(default)]
    idle_seconds: u64,
    #[serde(default)]
    vcpus: Option<u32>,
    #[serde(default)]
    memory_mib: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gpu: Option<String>,
    #[serde(default)]
    accept_24h_minimum: bool,
    #[serde(default)]
    accept_windows_license: bool,
    shared: Option<Shared>,
}
#[derive(Serialize)]
struct Host {
    #[serde(skip)]
    priority: i32,
    #[serde(skip)]
    weight: usize,
    provider: String,
    snapshot: Option<String>,
    start_cost_cents: Option<u64>,
    #[serde(default)]
    idle_seconds: u64,
    #[serde(default)]
    vcpus: Option<u32>,
    #[serde(default)]
    memory_mib: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gpu: Option<String>,
    name: String,
    account: String,
    label: String,
    daily_limit: Option<u32>,
    #[serde(default, skip_serializing_if = "empty_limits")]
    start_limits: StartLimits,
    key_env: Option<String>,
    reserve: u32,
    #[serde(default)]
    accept_24h_minimum: bool,
    #[serde(default)]
    accept_windows_license: bool,
    shared: Option<Shared>,
}
#[derive(schemars::JsonSchema, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Shared {
    slots: usize,
    image: String,
}
#[derive(Default, Serialize, Deserialize)]
struct Budget {
    day: u64,
    used: u32,
    #[serde(default)]
    starts: Vec<u64>,
}
impl Budget {
    fn rollover(&mut self, t: u64) -> Result<()> {
        ensure!(self.day <= t / 86400, "budget clock moved backwards");
        if self.day != t / 86400 {
            self.day = t / 86400;
            self.used = 0;
        }
        Ok(())
    }
    fn reserve(&mut self, h: &Host, t: u64) -> Result<()> {
        self.rollover(t)?;
        ensure!(
            h.daily_limit.is_none_or(|n| self.used < n) && h.start_limits.allows(&self.starts, t),
            "start quota unavailable"
        );
        self.used = self.used.saturating_add(1);
        h.start_limits.record(&mut self.starts, t);
        Ok(())
    }
}
#[derive(Default, Serialize, Deserialize)]
struct State {
    binding: Option<Value>,
    machine: Option<String>,
    pending: bool,
    #[serde(default)]
    owner: Option<String>,
    born: u64,
    #[serde(default)]
    idle_until: u64,
    jobs: BTreeMap<usize, Job>,
}
#[derive(Serialize, Deserialize)]
struct Job {
    id: String,
    deadline: u64,
    running: bool,
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}
fn safe_id(id: &str) -> bool {
    valid_label(id)
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}
impl Config {
    fn hosts(&self) -> Result<Vec<Host>> {
        ensure!(
            safe_id(&self.agent) && self.agent.len() <= 32 && !self.accounts.is_empty(),
            "invalid agent or missing accounts"
        );
        ensure!(
            self.accounts.len() == 1 || self.pooling_approved,
            "multiple accounts require authorization and pooling_approved"
        );
        if let Some(repo) = &self.repository {
            ensure!(
                repo.split_once('/').is_some_and(|(a, b)| valid_label(a)
                    && valid_label(b)
                    && !matches!(a, "." | "..")
                    && !matches!(b, "." | "..")),
                "expected owner/repository"
            )
        }
        if self.local_only {
            ensure!(
                self.accounts.iter().all(|a| matches!(
                    a.provider.as_str(),
                    "apple" | "docker" | "podman" | "firecracker"
                ) && a.key_env.is_none()),
                "local-only configuration permits only Apple container, Docker, Podman and Firecracker"
            );
        }
        let mut hosts = vec![];
        for (i, a) in self.accounts.iter().enumerate() {
            ensure!(
                safe_id(&a.name)
                    && a.name.len() <= 24
                    && a.start_limits.valid()
                    && !a.pools.is_empty(),
                "invalid account or missing pools"
            );
            ensure!(
                !self.accounts[..i].iter().any(|b| b.name == a.name
                    || (b.key_env == a.key_env
                        && (a.key_env.is_some() || a.provider == b.provider))),
                "duplicate account or local engine"
            );
            match a.provider.as_str() {
                "apple" | "docker" | "podman" | "firecracker" => ensure!(
                    a.key_env.is_none()
                        && a.reserve == 0
                        && a.snapshot.as_deref().is_none_or(local::valid_tag),
                    "local engine needs no API key or reserve"
                ),
                "boat" | "e2b" | "daytona" => ensure!(
                    a.key_env.as_deref().is_some_and(safe_id)
                        && a.snapshot.as_deref().is_some_and(valid_label)
                        && a.reserve == 0,
                    "Sandbox provider needs a key and snapshot"
                ),
                "instabox" => ensure!(a.key_env.as_deref().is_some_and(safe_id), "missing key_env"),
                _ => anyhow::bail!("unknown provider"),
            }
            for p in &a.pools {
                ensure!(
                    !p.label
                        .starts_with("instantcompute-shared-pool-firecracker-")
                        || a.provider == firecracker::ENGINE,
                    "reserved Firecracker label requires Kata Firecracker"
                );
                if let Some(gpu) = &p.gpu {
                    let (model, count) = gpu.split_once(':').unwrap_or((gpu, "1"));
                    ensure!(
                        safe_id(model)
                            && count
                                .parse::<u32>()
                                .is_ok_and(|n| n.is_power_of_two() && n <= 16)
                            && a.provider == "instabox"
                            && a.snapshot.as_deref().is_some_and(safe_id)
                            && p.label == format!("instantcompute-pool-gpu-{model}-{count}-x64")
                            && p.start_cost_cents.is_some_and(|c| c > 0)
                            && self.daily_budget_cents.is_some(),
                        "GPU needs a dedicated InstaBox snapshot, GPU model/count label, price and budget"
                    );
                } else {
                    ensure!(
                        !p.label.starts_with("instantcompute-pool-gpu-"),
                        "GPU label requires gpu"
                    );
                }

                ensure!(
                    !matches!(a.provider.as_str(), "daytona" | "boat" | "e2b")
                        || matches!(
                            p.label.as_str(),
                            "instantcompute-linux-x64" | "instantcompute"
                        )
                        || (p.label.starts_with("instantcompute-pool-")
                            && p.label.ends_with("-x64")),
                    "Sandbox provider requires dedicated Linux x64"
                );
                ensure!(
                    self.daily_budget_cents.is_none() || p.start_cost_cents.is_some_and(|n| n > 0),
                    "budget requires positive start_cost_cents for every pool"
                );
                ensure!(
                    safe_id(&p.name)
                        && p.name.len() <= 24
                        && (managed_label(&p.label) || p.label == "instantcompute")
                        && (1..=1000).contains(&p.weight)
                        && (1..=16).contains(&p.max_hosts),
                    "invalid pool, label or max_hosts"
                );
                ensure!(
                    a.key_env.is_some() || p.max_hosts == 1,
                    "local engine manages one existing host"
                );
                for index in 0..p.max_hosts {
                    let name = format!("{}-{}-{index}", a.name, p.name);
                    ensure!(
                        hosts.len() < 64 && !hosts.iter().any(|h: &Host| h.name == name),
                        "duplicate pool or too many hosts"
                    );
                    let h = Host {
                        priority: p.priority,
                        weight: p.weight,
                        idle_seconds: p.idle_seconds,
                        vcpus: p.vcpus,
                        memory_mib: p.memory_mib,
                        gpu: p.gpu.clone(),
                        provider: a.provider.clone(),
                        snapshot: a.snapshot.clone(),
                        start_cost_cents: p.start_cost_cents,
                        name,
                        account: a.name.clone(),
                        key_env: a.key_env.clone(),
                        reserve: a.reserve,
                        daily_limit: a.daily_limit,
                        start_limits: a.start_limits.clone(),
                        label: p.label.clone(),
                        shared: p.shared.clone(),
                        accept_24h_minimum: p.accept_24h_minimum,
                        accept_windows_license: p.accept_windows_license,
                    };
                    ensure!(
                        h.idle_seconds == 0
                            || (h.idle_seconds <= 1800
                                && h.shared.is_some()
                                && h.provider == "instabox"),
                        "idle_seconds requires a shared InstaBox pool and must be at most 1800"
                    );
                    ensure!(
                        h.vcpus.is_none() && h.memory_mib.is_none()
                            || h.provider == "instabox"
                                && !h.label.contains("macos")
                                && h.vcpus.is_some_and(|n| n > 0)
                                && h.memory_mib.is_some_and(|n| n > 0),
                        "custom sizes require InstaBox vcpus and memory_mib"
                    );
                    ensure!(
                        !h.label.ends_with("arm64")
                            || h.label == "instantcompute-macos-arm64"
                            || h.key_env.is_none(),
                        "ARM64 Linux requires a local ARM64 engine"
                    );
                    ensure!(
                        (h.label.starts_with("instantcompute-shared-")
                            || h.label == "instantcompute-linux-arm64")
                            == h.shared.is_some(),
                        "shared mode requires a shared label"
                    );
                    ensure!(
                        h.key_env
                            .as_deref()
                            .map(safe_id)
                            .unwrap_or(h.shared.is_some()),
                        "dedicated VMs require key_env"
                    );
                    ensure!(
                        h.accept_24h_minimum == (h.label == "instantcompute-macos-arm64"),
                        "Mac accounts must explicitly accept the 24-hour minimum"
                    );
                    ensure!(
                        h.accept_windows_license == (h.label == "instantcompute-windows-x64"),
                        "Windows accounts must explicitly accept license charges"
                    );
                    if let Some(s) = &h.shared {
                        let digest = if h.key_env.is_some() {
                            s.image
                                .split_once("@sha256:")
                                .filter(|(repo, _)| {
                                    repo.starts_with("ghcr.io/")
                                        && repo.bytes().all(|b| {
                                            b.is_ascii_alphanumeric() || b"./_-".contains(&b)
                                        })
                                })
                                .map(|(_, d)| d)
                        } else {
                            s.image.strip_prefix("sha256:")
                        };
                        ensure!(
                            (1..=16).contains(&s.slots)
                                && digest
                                    .is_some_and(|d| d.len() == 64
                                        && d.bytes().all(|b| b.is_ascii_hexdigit())),
                            "expected 1-16 slots and pinned image digest"
                        );
                        ensure!(
                            h.key_env.is_none() || h.label.ends_with("-x64"),
                            "InstaBox shared hosts require x64"
                        );
                    }
                    hosts.push(h);
                }
            }
        }
        Ok(hosts)
    }
}
#[derive(Debug, PartialEq)]
enum Placement {
    StartVm,
    LocalContainer,
    ReuseVm,
}
impl Host {
    fn placement(&self, state: &State, used: u32, waiting: bool, time: u64) -> Option<Placement> {
        if !waiting
            || state.pending
            || state.jobs.len() >= self.shared.as_ref().map_or(1, |pool| pool.slots)
        {
            return None;
        }
        if state.machine.is_some() {
            return (self.shared.is_some() && self.key_env.is_some() && time < state.born + 3500)
                .then_some(Placement::ReuseVm);
        }
        if self.daily_limit.is_some_and(|limit| used >= limit) {
            return None;
        }
        Some(if self.key_env.is_some() {
            Placement::StartVm
        } else {
            Placement::LocalContainer
        })
    }
}
struct Controller<'a> {
    admission: Option<&'a Admission>,
    client: Client,
    url: reqwest::Url,
    token: String,
    agent: &'a str,
    host: &'a Host,
    journal: PathBuf,
    budget: PathBuf,
    peers: Vec<(&'a Host, PathBuf)>,
    direct: Option<&'a direct::Direct>,
    spending: Option<(PathBuf, u64)>,
}
impl Controller<'_> {
    fn call(&self, slot: usize, op: &str, id: &str) -> Result<Value> {
        if let Some(d) = self.direct {
            return d.call(self, op, id);
        }
        let h = self.host;
        let agent = format!("{}-{}-{slot}", self.agent, h.name);
        Ok(self
            .client
            .post(self.url.clone())
            .bearer_auth(&self.token)
            .json(&json!({"op":op,"id":id,"agent":agent,"account":h.account,"label":h.label}))
            .send()?
            .error_for_status()?
            .json()?)
    }
    fn step(&self, drain: bool) -> Result<bool> {
        let h = self.host;
        let mut state: State = read(&self.journal)?;
        let binding = json!([
            self.url.origin().ascii_serialization(),
            self.agent,
            h,
            self.direct.map(|d| &d.repo)
        ]);
        ensure!(
            state.binding.as_ref().is_none_or(|v| {
                let mut old = v.clone();
                let mut new = binding.clone();
                for b in [&mut old, &mut new] {
                    if let Some(host) = b.get_mut(2).and_then(Value::as_object_mut) {
                        host.remove("start_limits");
                        host.remove("daily_limit");
                    }
                }
                old == new
            }),
            "restore original configuration to drain active jobs"
        );
        if state.pending {
            let owner = state.owner.as_deref().context("missing ownership marker")?;
            let id = &state
                .jobs
                .values()
                .next()
                .context("missing pending job")?
                .id;
            state.machine = Some(self.recover(id, owner)?);
            state.pending = false;
            save(&self.journal, &state)?;
        }
        let remote = h.key_env.is_some();
        if state.jobs.is_empty()
            && let Some(machine) = state.machine.as_ref()
            && (drain || now() >= state.idle_until || now() >= state.born + 3500)
        {
            self.delete(machine)?;
            state.machine = None;
            state.binding = None;
            save(&self.journal, &state)?;
        }
        for (&slot, job) in state.jobs.iter() {
            if job.running
                && now() < job.deadline
                && self.call(slot, "status", &job.id)?["release"] == false
            {
                continue;
            }
            let warm = !drain
                && job.running
                && now() < job.deadline
                && h.idle_seconds > 0
                && now() < state.born + 3500;
            if h.shared.is_some() && (!remote || state.jobs.len() > 1 || warm) {
                self.remove_container(state.machine.as_deref(), &job.id)?;
            }
            if state.jobs.len() == 1
                && !warm
                && let Some(id) = &state.machine
            {
                self.delete(id)?;
                state.machine = None;
                save(&self.journal, &state)?;
            }
            self.call(slot, "deleted", &job.id)?;
            state.jobs.remove(&slot);
            if state.jobs.is_empty() {
                if warm {
                    state.idle_until = now() + h.idle_seconds;
                } else {
                    state.binding = None
                }
            }
            save(&self.journal, &state)?;
            return Ok(false);
        }
        if drain {
            return Ok(state.jobs.is_empty());
        }
        let slots = h.shared.as_ref().map_or(1, |s| s.slots);
        let Some(slot) = (0..slots).find(|i| !state.jobs.contains_key(i)) else {
            return Ok(false);
        };
        let demand = self.call(slot, "demand", "")?;
        let waiting = demand["waiting"]
            .as_bool()
            .context("upgrade the coordinator to support runner demand")?;
        if !waiting {
            return Ok(false);
        }
        if self.cooling()? || (self.admission.is_some_and(|a| !a.allows().unwrap_or(false))) {
            return Ok(false);
        }
        let guard = lock(&self.budget)?;
        let mut budget: Budget = read(&self.budget)?;
        let day = now() / 86400;
        budget.rollover(now())?;
        let Some(placement) = h.placement(&state, budget.used, waiting, now()) else {
            return Ok(false);
        };
        if placement != Placement::ReuseVm && !h.start_limits.allows(&budget.starts, now()) {
            return Ok(false);
        }
        let create = placement == Placement::StartVm;
        if self.prefer_peer(&state)? {
            return Ok(false);
        }
        if create && !self.capacity()? {
            self.record("unavailable", 0)?;
            return Ok(false);
        }
        if !remote {
            self.local_check()?
        }
        let reservation = if placement != Placement::ReuseVm
            && let Some((path, limit)) = &self.spending
        {
            let guard = lock(path)?;
            let mut totals: BTreeMap<u64, u64> = read(path)?;
            let total = totals.entry(day).or_default();
            let cost = h.start_cost_cents.context("missing start price")?;
            if cost > limit.saturating_sub(*total) {
                return Ok(false);
            }
            *total += cost;
            Some((guard, path, totals))
        } else {
            None
        };
        let started = now();
        let reply = self.call(slot, "claim", "")?;
        let Some(id) = reply["id"].as_str() else {
            return Ok(false);
        };
        ensure!(safe_id(id) && id.starts_with("ic-"), "invalid job ID");
        state.jobs.insert(
            slot,
            Job {
                id: id.into(),
                deadline: now() + 3600,
                running: false,
            },
        );
        state.binding = Some(binding);
        state.pending = create;
        if let Some((_lock, path, totals)) = reservation {
            save(path, &totals)?
        }
        if create {
            let mut bytes = [0u8; 16];
            getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("entropy unavailable"))?;
            state.owner = Some(format!("{:032x}", u128::from_le_bytes(bytes)));
        }
        if placement != Placement::ReuseVm {
            budget.reserve(h, now())?;
            save(&self.budget, &budget)?
        }
        save(&self.journal, &state)?;
        if placement != Placement::ReuseVm {
            self.record("reserved", 0)?;
        }
        if create {
            state.born = now();
            let (machine, op) = self.create(id, state.owner.as_deref().unwrap())?;
            state.pending = false;
            state.machine = Some(machine);
            save(&self.journal, &state)?;
            drop(guard);
            self.wait(&op)?;
        } else {
            drop(guard)
        }
        let machine = state.machine.as_deref();
        self.prepare(machine, id)?;
        let response = self.call(slot, "ready", id)?;
        let jit = response["jit"]
            .as_str()
            .context("registration unavailable")?;
        ensure!(
            !jit.is_empty()
                && jit
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"+/=_-".contains(&b)),
            "invalid registration"
        );
        self.launch(machine, id, jit)?;
        state.jobs.get_mut(&slot).unwrap().running = true;
        save(&self.journal, &state)?;
        self.record("started", now().saturating_sub(started))?;
        eprintln!("{} slot {slot} started {id}", h.name);
        Ok(false)
    }
}
pub fn run(path: &Path, origin: Option<&str>, check: bool, drain: bool) -> Result<()> {
    let cfg: Config = serde_json::from_slice(&fs::read(path)?)?;
    let hosts = cfg.hosts()?;
    if check {
        for h in &hosts {
            println!(
                "{}  {}  {} slot(s)",
                h.name,
                h.label,
                h.shared.as_ref().map_or(1, |s| s.slots)
            )
        }
        return Ok(());
    }
    for h in &hosts {
        if let Some(shared) = &h.shared {
            ensure!(
                !shared.image.ends_with(&"0".repeat(64)),
                "replace the example image digest before starting"
            );
        }
    }
    let origin = if cfg.repository.is_some() {
        "https://api.github.com"
    } else {
        origin.context("set IC_COORDINATOR")?
    };
    let url = reqwest::Url::parse(origin)?;
    ensure!(
        url.scheme() == "https"
            && url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none(),
        "HTTPS coordinator required"
    );
    let token = env::var(if cfg.repository.is_some() {
        "IC_GITHUB_TOKEN"
    } else {
        "IC_FLEET_TOKEN"
    })?;
    ensure!(token.len() >= 32, "invalid fleet credential");
    let client = Client::builder()
        .user_agent("cf-instantcompute")
        .timeout(Duration::from_secs(210))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let direct = cfg
        .repository
        .as_deref()
        .map(|r| direct::Direct::new(r, path, &client, &token))
        .transpose()?;
    let mut agents = vec![];
    for host in &hosts {
        let budget = path.with_extension(format!("{}.runner-budget.json", host.account));
        let journal = path.with_extension(format!("{}.runner-state.json", host.name));
        let guard = fs::File::options()
            .create(true)
            .append(true)
            .open(journal.with_extension("lock"))?;
        fs2::FileExt::try_lock_exclusive(&guard).context("account already managed")?;
        let controller = Controller {
            admission: cfg.admission.as_ref(),
            direct: direct.as_ref(),
            spending: cfg
                .daily_budget_cents
                .map(|n| (path.with_extension("runner-spend.json"), n)),
            client: client.clone(),
            url: url.join("/fleet")?,
            token: token.clone(),
            agent: &cfg.agent,
            host,
            peers: hosts
                .iter()
                .filter(|v| v.name != host.name && v.label == host.label)
                .map(|v| {
                    (
                        v,
                        path.with_extension(format!("{}.runner-state.json", v.name)),
                    )
                })
                .collect(),
            journal,
            budget,
        };
        agents.push((controller, guard))
    }
    std::thread::scope(|scope| {
        for (controller, guard) in agents {
            scope.spawn(move || {
                let _lock = guard;
                loop {
                    match controller.step(drain) {
                        Ok(true) => break,
                        Ok(false) => (),
                        Err(e) => {
                            let _ = controller.record("error", 0);
                            eprintln!("{}: {e}", controller.host.name)
                        }
                    }
                    std::thread::sleep(Duration::from_secs(10))
                }
            });
        }
    });
    Ok(())
}

pub fn schema() -> Result<()> {
    println!(
        "{}",
        serde_json::to_string_pretty(&schemars::schema_for!(Config))?
    );
    Ok(())
}

pub fn logs(path: &Path, tail: usize) -> Result<()> {
    use std::io::BufRead;
    ensure!(tail <= 10000, "tail exceeds 10000");
    let cfg: Config = serde_json::from_slice(&fs::read(path)?)?;
    for h in cfg.hosts()? {
        let p = path.with_extension(format!("{}.runner-state.jsonl", h.name));
        if !p.try_exists()? {
            continue;
        }
        let mut lines = std::collections::VecDeque::new();
        for line in std::io::BufReader::new(fs::File::open(p)?).lines() {
            lines.push_back(line?);
            if lines.len() > tail {
                lines.pop_front();
            }
        }
        for line in lines {
            println!("{}", serde_json::from_str::<Value>(&line)?);
        }
    }
    Ok(())
}
pub fn copy_config(path: &Path, out: Option<&Path>) -> Result<()> {
    let raw = fs::read(path)?;
    serde_json::from_slice::<Config>(&raw)?.hosts()?;
    let data = serde_json::to_string_pretty(&serde_json::from_slice::<Value>(&raw)?)?;
    if let Some(out) = out {
        fs::File::create_new(out)?.write_all(data.as_bytes())?
    } else {
        println!("{data}")
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn example() -> Value {
        serde_json::from_str(include_str!("../../examples/runner.json")).unwrap()
    }
    fn hosts(v: Value) -> Result<Vec<Host>> {
        serde_json::from_value::<Config>(v)?.hosts()
    }
    #[test]
    fn queue_spends_starts_only_on_new_vms() {
        let hosts = hosts(example()).unwrap();
        let dedicated = &hosts[0];
        let shared = &hosts[2];
        let mut state = State::default();
        let mut used = shared.daily_limit.unwrap() - 1;
        assert_eq!(shared.placement(&state, used, false, 100), None);
        for slot in 0..4 {
            let plan = shared.placement(&state, used, true, 100);
            if slot == 0 {
                assert_eq!(plan, Some(Placement::StartVm));
                used += 1;
                state.machine = Some("m".into());
                state.born = 100;
            } else {
                assert_eq!(plan, Some(Placement::ReuseVm));
            }
            state.jobs.insert(
                slot,
                Job {
                    id: format!("ic-{slot}"),
                    running: true,
                    deadline: 3700,
                },
            );
            assert_eq!(
                dedicated.placement(&State::default(), used, true, 100),
                None
            );
        }
        assert_eq!(used, shared.daily_limit.unwrap());
        assert_eq!(shared.placement(&state, used, true, 200), None);
        state.jobs.remove(&2);
        assert_eq!(
            shared.placement(&state, used, true, 201),
            Some(Placement::ReuseVm)
        );
        assert_eq!(shared.placement(&state, used, true, 3600), None);
        state.pending = true;
        assert_eq!(shared.placement(&state, 0, true, 201), None);
    }
    #[test]
    fn standalone_and_spending_validation() {
        let mut v = example();
        v["repository"] = json!("org/private");
        v["daily_budget_cents"] = json!(100);
        assert!(hosts(v.clone()).is_err());
        for p in v["accounts"][0]["pools"].as_array_mut().unwrap() {
            p["start_cost_cents"] = json!(20)
        }
        assert!(hosts(v.clone()).is_ok());
        v["repository"] = json!("org/../public");
        assert!(hosts(v).is_err());
    }
    #[test]
    fn gpu_requires_budget_and_exact_label() {
        let mut v = json!({"agent":"local","accounts":[{"name":"paid","provider":"instabox","daily_limit":1,"key_env":"IB","snapshot":"snap_12","pools":[{"name":"gpu","label":"instantcompute-pool-gpu-l4-2-x64","gpu":"l4:2","start_cost_cents":200}]}]});
        assert!(hosts(v.clone()).is_err());
        v["daily_budget_cents"] = json!(300);
        let h = hosts(v.clone()).unwrap();
        let body = controller(&h[0]).request("ic-1");
        assert_eq!(body["gpu"], "l4:2");
        assert_eq!(body["snapshotId"], "snap_12");
        assert!(body.get("templateId").is_none());
        v["accounts"][0]["pools"][0]["gpu"] = json!("l4:3");
        assert!(hosts(v).is_err());
    }
    #[test]
    fn mixed_pools_share_source() {
        let h = hosts(example()).unwrap();
        assert_eq!(h.len(), 3);
        assert_eq!(h[0].account, h[2].account);
        assert_eq!(
            h.iter()
                .map(|v| v.shared.as_ref().map_or(1, |s| s.slots))
                .sum::<usize>(),
            6
        );
        let mut v = example();
        v["accounts"][0]["pools"][1]["label"] = json!("instantcompute-linux-x64");
        assert!(hosts(v).is_err());
    }
    #[test]
    fn paid_guests_require_specific_consent() {
        for (label, flag, template) in [
            (
                "instantcompute-windows-x64",
                "accept_windows_license",
                "windows",
            ),
            ("instantcompute-macos-arm64", "accept_24h_minimum", "macos"),
        ] {
            let mut v = example();
            v["accounts"][0]["pools"][0]["label"] = json!(label);
            assert!(hosts(v.clone()).is_err());
            v["accounts"][0]["pools"][0][flag] = json!(true);
            let h = hosts(v).unwrap();
            let request = controller(&h[0]).request("ic-1");
            assert_eq!(request["templateId"], template);
            assert_eq!(request["acceptMinimumLease"] == true, template == "macos");
            assert_eq!(request["secrets"], json!([]));
            assert_eq!(request["deleteAfterSeconds"], 7200);
        }
    }
    #[test]
    fn reject_unsafe_pools() {
        for (field, value) in [
            ("max_hosts", json!(0)),
            ("max_hosts", json!(17)),
            ("label", json!("instantcompute-windows-arm64")),
            ("name", json!("../pool")),
            ("accept_24h_minimum", json!(true)),
        ] {
            let mut v = example();
            v["accounts"][0]["pools"][0][field] = value;
            assert!(hosts(v).is_err());
        }
        for (field, value) in [
            ("image", json!("latest")),
            ("slots", json!(0)),
            ("slots", json!(17)),
        ] {
            let mut v = example();
            v["accounts"][0]["pools"][1]["shared"][field] = value;
            assert!(hosts(v).is_err());
        }
    }
    fn controller(host: &Host) -> Controller<'_> {
        Controller {
            admission: None,
            client: Client::new(),
            url: reqwest::Url::parse("https://example.invalid").unwrap(),
            token: String::new(),
            agent: "test",
            host,
            journal: PathBuf::new(),
            budget: PathBuf::new(),
            peers: vec![],
            direct: None,
            spending: None,
        }
    }
    #[test]
    #[ignore = "requires local IC_TEST_IMAGE and IC_TEST_ARCH"]
    fn concurrent_docker_jobs() -> Result<()> {
        let image = env::var("IC_TEST_IMAGE")?;
        let engine = env::var("IC_TEST_ENGINE").unwrap_or_else(|_| "docker".into());
        let arch = env::var("IC_TEST_ARCH")?;
        let h = hosts(
            json!({"agent":"local","accounts":[{"name":"docker","provider":engine,"daily_limit":2,"pools":[{"name":"tests","label":format!("instantcompute-shared-linux-{arch}"),"shared":{"slots":2,"image":image}}]}]}),
        )?;
        let c = controller(&h[0]);
        c.local_check()?;
        let a = format!("ic-smoke-{}-a", std::process::id());
        let b = format!("ic-smoke-{}-b", std::process::id());
        let result = (|| -> Result<()> {
            c.prepare(None, &a)?;
            c.prepare(None, &b)?;
            c.docker(
                None,
                &[
                    "exec",
                    &format!("ic-runner-{a}"),
                    "touch",
                    "/tmp/test-marker",
                ],
                "",
            )?;
            c.remove_container(None, &a)?;
            c.docker(None,&["exec",&format!("ic-runner-{b}"),"sh","-ec","test ! -e /tmp/test-marker && test $(id -u) = 1000 && test ! -e /var/run/docker.sock && ./bin/Runner.Listener --version"],"")
        })();
        c.remove_container(None, &a)?;
        c.remove_container(None, &b)?;
        result
    }
}
