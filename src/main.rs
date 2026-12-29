mod control;
mod fleet;
mod github;
mod mcp;
mod runner;
use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use ic_core::*;
use reqwest::blocking::Client;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

#[derive(Parser)]
#[command(
    version,
    about = "Route compute jobs across authorized workspaces",
    after_help = "Forwarded commands: run, create, fork, get, exec, ssh, push, pull, files, start, stop, suspend, resume, pause, wake, rm, delete. Use ic native for everything else."
)]
struct Cli {
    #[arg(long, env = "IC_CONFIG")]
    config: Option<PathBuf>,
    #[arg(long, env = "IC_ACCOUNT")]
    account: Option<String>,
    #[arg(long, env = "IC_COORDINATOR")]
    coordinator: Option<String>,
    #[command(subcommand)]
    command: Cmd,
}
#[derive(Subcommand)]
enum RunnerAction {
    /// Install the per-user runner service
    Install,
    /// Remove the per-user runner service
    Remove,
}
#[derive(clap::Args)]
struct LimitArgs {
    /// Optional UTC day cap. Zero blocks starts
    #[arg(long, visible_alias = "per-day")]
    daily_limit: Option<u32>,
    #[arg(long, visible_alias = "per-hour")]
    hourly_limit: Option<u32>,
    #[arg(long, visible_alias = "per-minute")]
    minute_limit: Option<u32>,
    /// Repeatable rolling SECONDS=STARTS rule
    #[arg(long)]
    window: Vec<String>,
}
impl LimitArgs {
    fn apply(&self, v: &mut Value) -> Result<()> {
        if let Some(n) = self.daily_limit {
            v["daily_limit"] = json!(n);
        }
        let mut limits = StartLimits::default();
        for (s, n) in [(60, self.minute_limit), (3600, self.hourly_limit)] {
            if let Some(n) = n {
                limits.0.insert(s, n);
            }
        }
        for arg in &self.window {
            let (s, n) = arg.split_once('=').context("use --window SECONDS=STARTS")?;
            ensure!(
                limits.0.insert(s.parse()?, n.parse()?).is_none(),
                "duplicate start window"
            );
        }
        ensure!(limits.valid(), "window must be positive");
        for (secs, n) in limits.0 {
            v["start_limits"][secs.to_string()] = json!(n);
        }
        Ok(())
    }
}
#[derive(Subcommand)]
enum ProviderCmd {
    /// Inspect local engines and a pinned Linux image without starting a guest
    Probe {
        #[arg(long, default_value = "ic-runner:local")]
        image: String,
    },
    /// Update only specified limits. Clear first to replace all limits
    Limits {
        name: String,
        #[arg(long, default_value = "runner.local.json")]
        file: PathBuf,
        #[arg(long)]
        clear: bool,
        #[command(flatten)]
        limits: LimitArgs,
    },
    List,
    Add {
        provider: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        key_env: Option<String>,
        /// Remote snapshot or local engine image tag
        #[arg(long, visible_alias = "image")]
        snapshot: Option<String>,
        /// Dedicated InstaBox guest platform and explicit billing acknowledgement
        #[arg(long,value_parser=["windows-x64","macos-arm64"])]
        platform: Option<String>,
        #[arg(long, requires = "platform")]
        accept_windows_license: bool,
        #[arg(long, requires = "platform")]
        accept_24h_minimum: bool,
        #[command(flatten)]
        limits: LimitArgs,
        #[arg(long, default_value = "runner.local.json")]
        file: PathBuf,
    },
}
#[derive(Subcommand)]
enum Cmd {
    /// Forward a remote loopback service to local loopback for a limited time
    Expose {
        #[command(flatten)]
        preview: runner::tunnel::Preview,
        #[arg(long)]
        listen: Option<std::num::NonZeroU16>,
    },
    /// Share a local loopback service with an existing remote Unix account over SSH
    Share {
        #[command(flatten)]
        preview: runner::tunnel::Preview,
        #[arg(long)]
        user: String,
    },
    /// Inspect, enroll or serve an existing machine
    #[command(subcommand)]
    Host(runner::tools::HostCommand),
    /// Build, inspect and publish runner images
    Image(runner::tools::Image),
    /// Render a Kubernetes Job or Incus launch plan. Only --submit starts work
    Batch {
        #[arg(long)]
        file: PathBuf,
        #[arg(long)]
        submit: bool,
        #[arg(required = true, last = true)]
        command: Vec<String>,
    },
    /// Fetch recent coordinator jobs as JSON
    Jobs,
    /// Watch the coordinator in a terminal
    Dashboard,
    /// Pause, resume or drain admissions. An account targets fleet claims only.
    Control {
        operation: control::Operation,
        #[arg(long)]
        source: Option<String>,
    },
    /// Print the most recent local runner events
    Logs {
        file: PathBuf,
        #[arg(long, default_value_t = 50)]
        tail: usize,
    },
    /// Validate and export a runner configuration, or import into a new file
    Config {
        file: PathBuf,
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Print the JSON Schema for runner configurations
    Schema,
    /// Generate shell completions
    Completions { shell: clap_complete::Shell },
    /// Initialize a new runner configuration
    Init {
        #[arg(default_value = "runner.local.json")]
        file: PathBuf,
        #[arg(long, default_value = "builder")]
        agent: String,
        #[arg(long)]
        repository: Option<String>,
        /// Reject cloud provider accounts in this runner configuration
        #[arg(long)]
        local_only: bool,
    },
    #[command(subcommand)]
    Provider(ProviderCmd),
    /// Forecast a cold burst offline or compare scheduling strategies
    Simulate {
        label: String,
        jobs: u32,
        #[arg(long, default_value = "runner.local.json")]
        file: PathBuf,
        #[arg(long, default_value_t = 30)]
        days: u32,
        /// Compare dedicated, sequential, concurrent, and adaptive strategies
        #[arg(long)]
        compare_strategies: bool,
    },
    /// Generic external provider plugin management
    #[command(subcommand)]
    Plugin(runner::plugin::PluginCommand),
    /// Run ephemeral jobs and check readiness across GCP, AWS, Cloud VM, and Sandbox providers
    #[command(subcommand)]
    Cloud(runner::cloud::CloudCommand),
    /// Start an optional local web dashboard (opens in browser; shares the Worker UI)
    Ui {
        #[arg(long, default_value = "runner.local.json")]
        file: PathBuf,
        #[arg(long, default_value = "127.0.0.1:8787")]
        bind: String,
        /// State backend URL: sqlite:///path.db, postgres://..., redis://..., file://..., or memory://
        #[arg(long, env = "IC_STORAGE_URL")]
        storage: Option<String>,
        /// Do not automatically open the dashboard URL in a browser
        #[arg(long)]
        no_open: bool,
    },
    /// Run InstantCompute as a hostable standalone server (Docker/K8s/bare-metal with SQLite, Postgres, or Redis)
    Server {
        #[arg(long, default_value = "runner.local.json")]
        file: PathBuf,
        #[arg(long, default_value = "0.0.0.0:8787", env = "IC_BIND")]
        bind: String,
        /// State backend URL: sqlite:///data/ic.db, postgres://..., redis://..., file://..., or memory://
        #[arg(long, env = "IC_STORAGE_URL")]
        storage: Option<String>,
        /// Bearer token required for mutating/admin API endpoints
        #[arg(long, env = "ADMIN_TOKEN")]
        admin_token: Option<String>,
        /// Optional read-only viewer Bearer token
        #[arg(long, env = "VIEWER_TOKEN")]
        viewer_token: Option<String>,
        /// Optional Access-Control-Allow-Origin header (e.g. '*' or 'https://ops.example.com')
        #[arg(long, env = "IC_CORS_ORIGIN")]
        cors_origin: Option<String>,
    },
    /// Manage QEMU VMs and LXC containers on Proxmox VE
    #[command(subcommand)]
    Proxmox(runner::proxmox::ProxmoxCommand),
    /// Manage bring-your-own-server SSH hosts
    #[command(subcommand)]
    Ssh(runner::ssh_host::SshCommand),
    /// Manage shared build caches (sccache, BuildKit, Cargo, npm, Go, pip)
    #[command(subcommand)]
    Cache(runner::cache::CacheCommand),
    /// Manage disposable developer workspaces and devcontainer specs
    #[command(subcommand)]
    Workspace(runner::workspace::WorkspaceCommand),
    /// Run isolated AI coding agents in disposable sandboxes
    #[command(subcommand)]
    Agent(runner::workspace::AgentCommand),
    /// Run local stdio MCP server for coding agents (insights, replay, marketplace)
    Mcp {
        #[arg(long, default_value = "runner.local.json")]
        file: PathBuf,
    },
    /// Replay real historical routing traces against candidate strategies
    Replay {
        #[arg(long, default_value = "runner.local.json")]
        file: PathBuf,
        #[arg(long, default_value_t = 30)]
        days: u64,
    },
    /// Show cost analytics, savings, anomalies, and optimization recommendations
    Cost {
        #[arg(long, default_value = "runner.local.json")]
        file: PathBuf,
        #[arg(long, default_value_t = 30)]
        days: u64,
        #[arg(long)]
        recommendations: bool,
    },
    /// Project quota utilization and estimated days to exhaustion
    QuotaForecast {
        #[arg(long, default_value = "runner.local.json")]
        file: PathBuf,
        #[arg(long, default_value_t = 7)]
        horizon_days: u64,
    },
    /// Explain host selection, trust-tier matching, and budget eligibility for a job
    Explain {
        label: String,
        #[arg(long, default_value = "runner.local.json")]
        file: PathBuf,
        #[arg(long, default_value_t = 2)]
        cpus: usize,
        #[arg(long, default_value_t = 4096)]
        memory_mib: usize,
        /// Evaluate under external/untrusted pull-request isolation policy
        #[arg(long)]
        external: bool,
    },
    /// Benchmark local container runtime cold-start latency
    Benchmark {
        #[arg(long, default_value = "docker")]
        engine: String,
        #[arg(long, default_value = "alpine:latest")]
        image: String,
        #[arg(long, default_value_t = 3)]
        iterations: u32,
        #[arg(long)]
        dry_run: bool,
    },
    /// Verify or inspect hash-chained immutable audit logs
    #[command(subcommand)]
    Audit(runner::notify::AuditCommand),
    /// Test Slack, Discord, Telegram, or webhook notifications
    #[command(subcommand)]
    Notify(runner::notify::NotifyCommand),
    /// Show live host resource utilization and active runner slots
    Top {
        #[arg(long, default_value = "runner.local.json")]
        file: PathBuf,
    },
    /// Back up runner state, budgets, and spend journals to a snapshot file
    Backup {
        #[arg(long, default_value = "runner.local.json")]
        file: PathBuf,
        #[arg(long, default_value = "ic-backup.json")]
        output: PathBuf,
    },
    /// Run a pipeline step or one native CI agent in a disposable local guest
    Ci {
        #[arg(long, default_value = "ci.local.json")]
        file: PathBuf,
        #[arg(long)]
        label: Option<String>,
        #[command(subcommand)]
        task: runner::ci::Task,
    },
    /// Query live account limits alongside local counters without starting a guest
    Quotas {
        /// Read the current InstaBox and Boat CLI sessions instead of a runner file
        #[arg(long, conflicts_with = "file")]
        signed_in: bool,
        #[arg(default_value = "runner.local.json")]
        file: PathBuf,
    },
    /// Compare native pool journals with the visible provider inventory
    Inventory {
        #[arg(default_value = "runner.local.json")]
        file: PathBuf,
    },
    /// Compare a normalized invoice against local reservation events
    Reconcile {
        invoice: PathBuf,
        #[arg(long, default_value = "runner.local.json")]
        file: PathBuf,
        /// Fail on a discrepancy or incomplete evidence
        #[arg(long)]
        strict: bool,
    },
    /// Print JSON lines or Prometheus textfile metrics
    Report {
        #[arg(default_value = "runner.local.json")]
        file: PathBuf,
        #[arg(long)]
        prometheus: bool,
    },
    /// Install or remove the per-user runner, or run interactive setup or upgrade
    Service {
        #[arg(value_parser=["install","remove","wizard","upgrade"])]
        action: String,
    },
    /// Preview or apply a self-hosted Worker and optional independent Pulumi stack
    Setup {
        #[arg(long)]
        wrangler_config: PathBuf,
        #[arg(long)]
        pulumi_dir: Option<PathBuf>,
        #[arg(long)]
        apply: bool,
    },
    /// Scale dedicated VMs and shared hosts via GitHub directly or a Worker
    #[command(alias = "serve")]
    Runner {
        #[command(subcommand)]
        action: Option<RunnerAction>,
        #[arg(default_value = "runner.local.json")]
        config: PathBuf,
        /// Validate configuration without contacting any service
        #[arg(long)]
        check: bool,
        /// Finish active jobs, remove capacity and exit
        #[arg(long, conflicts_with = "check")]
        drain: bool,
    },
    /// Poll for fallback CI work using a local provider fleet
    Fleet {
        profiles: PathBuf,
        /// Query visible machine counts and compare against the local journal
        #[arg(long,conflicts_with_all=["once","check"])]
        inventory: bool,
        /// Validate profiles and report local adapter eligibility without claiming a job
        #[arg(long, conflicts_with = "once")]
        check: bool,
        #[arg(long)]
        once: bool,
    },
    /// Register and configure a GitHub App
    #[command(subcommand)]
    Github(github::Github),
    /// Register a workspace by environment variable name
    Add {
        name: String,
        key_env: String,
        #[arg(long)]
        runner: Option<String>,
        #[arg(long, default_value_t = 0)]
        reserve: u32,
    },
    /// List configured accounts without reading credentials
    Accounts,
    /// Fetch current quota windows and next start prices
    #[command(alias = "usage")]
    Status {
        #[arg(long)]
        runner: Option<PathBuf>,
    },
    /// Check CLI and live quota access
    Doctor {
        #[arg(long)]
        runner: Option<PathBuf>,
    },
    /// Select a workspace or a GitHub runner
    Route {
        #[arg(long)]
        runner: bool,
        #[arg(long, default_value = "ubuntu-latest")]
        fallback: String,
        #[arg(long)]
        dry_run: bool,
    },
    /// Call a provider API under /v1 with an optional JSON request body on stdin
    Api {
        method: String,
        path: String,
        #[arg(long)]
        idempotency_key: Option<String>,
        #[arg(long)]
        confirm_delete: Option<String>,
    },
    /// Delegate an arbitrary command to the pinned provider
    Native {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
        args: Vec<String>,
    },
    /// Run a one-shot job, create a machine or operate on an existing machine
    #[command(external_subcommand)]
    Forward(Vec<String>),
}
fn read<T: serde::de::DeserializeOwned + Default>(p: &Path) -> Result<T> {
    if !p.try_exists()? {
        return Ok(T::default());
    }
    Ok(serde_json::from_slice(&fs::read(p)?)?)
}
fn save<T: serde::Serialize>(p: &Path, v: &T) -> Result<()> {
    let tmp = p.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(&tmp, serde_json::to_vec_pretty(v)?)?;
    fs::rename(tmp, p).context("replace journal")
}
fn lock(path: &Path) -> Result<fs::File> {
    let f = fs::File::options()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(path.with_extension("lock"))?;
    fs2::FileExt::lock_exclusive(&f).context("lock journal for update")?;
    Ok(f)
}
fn key(a: &Account) -> Result<String> {
    let v = env::var(&a.key_env).with_context(|| format!("missing {}", a.key_env))?;
    ensure!(!v.trim().is_empty(), "empty {}", a.key_env);
    Ok(v)
}
fn usage(c: &Client, a: &Account) -> Result<Capacity> {
    a.provider
        .capacity(&usage_data(c, a)?)
        .context("missing cost.starts")
}
fn usage_data(c: &Client, a: &Account) -> Result<Value> {
    let res = c
        .get(a.provider.endpoint("usage"))
        .header("X-API-Key", key(a)?)
        .send()?
        .error_for_status()?;
    Ok(res.json()?)
}
fn select(cli: &Cli, c: &Client, pool: &Pool, f: &Filter, dry: bool) -> Result<Option<Choice>> {
    if let Some(url) = &cli.coordinator {
        ensure!(
            url.starts_with("https://") || url.starts_with("http://127.0.0.1:"),
            "coordinator requires HTTPS"
        );
        let token = env::var("IC_TOKEN").context("missing IC_TOKEN")?;
        let path = if dry { "preview" } else { "reserve" };
        return Ok(c
            .post(format!("{}/{path}", url.trim_end_matches('/')))
            .bearer_auth(token)
            .json(f)
            .send()?
            .error_for_status()?
            .json()?);
    }
    ensure!(!pool.accounts.is_empty(), "no accounts configured");
    ensure!(
        pool.accounts.len() == 1 || pool.pooling_approved || f.account.is_some(),
        "select --account or configure approved pooling"
    );
    let capacities = pool
        .accounts
        .iter()
        .map(|a| {
            if f.account.as_ref().is_some_and(|n| n != &a.name) {
                return None;
            }
            usage(c, a)
                .map_err(|e| eprintln!("{} unavailable: {e}", a.name))
                .ok()
        })
        .collect::<Vec<_>>();
    Ok(pool.select(f, &capacities, &[]))
}
fn account<'a>(pool: &'a Pool, name: Option<&str>) -> Result<&'a Account> {
    if name.is_none() && pool.accounts.len() == 1 {
        return Ok(&pool.accounts[0]);
    }
    pool.accounts
        .iter()
        .find(|a| Some(a.name.as_str()) == name)
        .context("unknown workspace or missing --account")
}
fn native(a: &Account, args: &[String], pool: &Pool) -> Result<Command> {
    let mut cmd = Command::new(match a.provider {
        Provider::Instabox => "instabox",
    });
    for other in &pool.accounts {
        cmd.env_remove(&other.key_env);
    }
    cmd.env_remove("IC_TOKEN")
        .env("INSTABOX_API_KEY", key(a)?)
        .args(args);
    Ok(cmd)
}
fn exit(s: std::process::ExitStatus) -> i32 {
    s.code().unwrap_or(1)
}
fn forward(cli: &Cli, c: &Client, pool: &Pool, path: &Path, args: &[String]) -> Result<i32> {
    let op = args[0].as_str();
    let state = path.with_extension("machines.json");
    let creating = matches!(op, "run" | "create" | "fork");
    let mut filter = Filter {
        account: cli.account.clone(),
        ..Default::default()
    };
    if creating {
        let named = args
            .windows(2)
            .find(|v| v[0] == "--name")
            .map(|v| v[1].clone());
        if op == "create" {
            ensure!(
                !args.iter().any(|a| a == "--no-wait"),
                "create must wait for confirmation"
            );
            ensure!(named.is_some(), "use create --name NAME")
        }
        if op == "fork"
            || args
                .iter()
                .take_while(|v| *v != "--")
                .any(|v| v == "--snapshot" || v == "--from")
        {
            filter.account = Some(account(pool, cli.account.as_deref())?.name.clone())
        }
        loop {
            let choice =
                select(cli, c, pool, &filter, false)?.context("no eligible included capacity")?;
            ensure!(
                !filter.exclude.contains(&choice.account),
                "coordinator repeated refused account"
            );
            let a = account(pool, Some(&choice.account))?;
            eprintln!("ic: {}", a.name);
            ensure!(
                filter.account.as_ref().is_none_or(|p| p == &a.name),
                "coordinator changed pinned account"
            );
            if op != "create" {
                return Ok(exit(native(a, args, pool)?.status()?));
            }
            let name = named.as_ref().unwrap();
            let _guard = lock(&state)?;
            let mut owners: BTreeMap<String, String> = read(&state)?;
            ensure!(!owners.contains_key(name), "name already tracked");
            let out = native(a, args, pool)?.arg("--json").output()?;
            let body: Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
            if !out.status.success()
                && body["error"]["code"] == "rate_limited"
                && body["error"]["operationId"].is_null()
                && filter.account.is_none()
                && pool.pooling_approved
                && pool.accounts.len() > filter.exclude.len() + 1
            {
                filter.exclude.push(a.name.clone());
                continue;
            }
            use std::io::Write;
            std::io::stdout().write_all(&out.stdout)?;
            std::io::stderr().write_all(&out.stderr)?;
            if out.status.success() {
                owners.insert(name.clone(), a.name.clone());
                save(&state, &owners)?
            }
            return Ok(exit(out.status));
        }
    }
    ensure!(
        matches!(
            op,
            "exec"
                | "ssh"
                | "get"
                | "start"
                | "stop"
                | "suspend"
                | "resume"
                | "rm"
                | "delete"
                | "push"
                | "pull"
                | "files"
                | "wake"
                | "pause"
        ),
        "use ic native for other commands"
    );
    let name = args.get(1).context("missing machine name")?;
    let owners: BTreeMap<String, String> = read(&state)?;
    let a = account(
        pool,
        cli.account
            .as_ref()
            .or(owners.get(name))
            .map(String::as_str),
    )?;
    ensure!(
        owners.get(name).is_none_or(|owner| owner == &a.name),
        "tracked machine belongs to a different workspace"
    );
    let mut argv = args.to_vec();
    if op == "delete" {
        argv[0] = "rm".into()
    }
    let result = native(a, &argv, pool)?.status()?;
    if argv[0] == "rm" && result.success() {
        let _guard = lock(&state)?;
        let mut owners: BTreeMap<String, String> = read(&state)?;
        if owners.get(name) == Some(&a.name) {
            owners.remove(name);
            save(&state, &owners)?
        }
    }
    Ok(exit(result))
}
fn service(action: &str) -> Result<i32> {
    let exe = env::current_exe()?;
    let mut paths = vec![
        exe.parent()
            .context("missing executable directory")?
            .to_path_buf(),
    ];
    paths.extend(env::split_paths(&env::var_os("PATH").unwrap_or_default()));
    let mut cmd = if cfg!(windows) {
        ensure!(
            matches!(action, "install" | "remove"),
            "use ic init and the Windows release package"
        );
        let mut c = Command::new("powershell.exe");
        c.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!(
                "& {{ {} }} {}",
                include_str!("../packaging/service.ps1"),
                if action == "remove" { "-Remove" } else { "" }
            ),
        ]);
        c
    } else {
        let mut c = Command::new("sh");
        let script = match action {
            "wizard" => include_str!("../packaging/wizard"),
            "upgrade" => include_str!("../packaging/install"),
            _ => include_str!("../packaging/service"),
        };
        c.args(["-c", script, "ic"]);
        if action == "upgrade" {
            c.env("IC_BIN_DIR", exe.parent().unwrap())
                .env("IC_VERIFY_ATTESTATION", "1")
                .arg("latest");
        } else if action != "wizard" {
            c.arg(action);
        }
        c
    };
    Ok(exit(cmd.env("PATH", env::join_paths(paths)?).status()?))
}
fn main() -> Result<std::process::ExitCode> {
    let cli = Cli::parse();
    let path = cli.config.clone().unwrap_or_else(|| {
        PathBuf::from(env::var_os("HOME").unwrap_or_default())
            .join(".config/instantcompute/pool.json")
    });
    let mut pool: Pool = read(&path)?;
    pool.validate().map_err(anyhow::Error::msg)?;
    let c = Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let code = match &cli.command {
        Cmd::Expose { preview, listen } => {
            preview.open(*listen, None)?;
            0
        }
        Cmd::Share { preview, user } => {
            preview.open(None, Some(user))?;
            0
        }
        Cmd::Host(cmd) => {
            cmd.execute(cli.coordinator.as_deref())?;
            0
        }
        Cmd::Image(cmd) => {
            cmd.execute()?;
            0
        }
        Cmd::Batch {
            file,
            submit,
            command,
        } => runner::batch::run(file, *submit, command)?,
        Cmd::Jobs | Cmd::Dashboard => {
            control::jobs(&cli, &c, matches!(cli.command, Cmd::Dashboard))?
        }
        Cmd::Control { operation, source } => {
            control::change(&cli, &c, *operation, source.as_deref())?
        }
        Cmd::Logs { file, tail } => {
            runner::logs(file, *tail)?;
            0
        }
        Cmd::Config { file, output } => {
            runner::copy_config(file, output.as_deref())?;
            0
        }
        Cmd::Schema => {
            runner::schema()?;
            0
        }
        Cmd::Completions { shell } => {
            use clap::CommandFactory;
            clap_complete::generate(*shell, &mut Cli::command(), "ic", &mut std::io::stdout());
            0
        }
        Cmd::Service { action } => service(action)?,
        Cmd::Setup {
            wrangler_config,
            pulumi_dir,
            apply,
        } => {
            let config = wrangler_config.canonicalize()?;
            let deploy = |dry: bool| -> Result<()> {
                let mut cmd = Command::new("wrangler");
                cmd.current_dir(config.parent().context("missing Worker directory")?)
                    .args(["deploy", "--keep-vars", "--config"])
                    .arg(&config);
                if dry {
                    cmd.arg("--dry-run");
                }
                ensure!(cmd.status()?.success(), "Worker deploy failed");
                Ok(())
            };
            deploy(true)?;
            if let Some(dir) = pulumi_dir {
                let mut cmd = Command::new("pulumi");
                cmd.current_dir(dir);
                if *apply {
                    cmd.args(["up", "--yes"]);
                } else {
                    cmd.args(["preview", "--diff"]);
                }
                ensure!(cmd.status()?.success(), "Pulumi failed");
            }
            if *apply {
                deploy(false)?;
            }
            0
        }
        Cmd::Init {
            file,
            agent,
            repository,
            local_only,
        } => {
            runner::init(file, agent, repository.as_deref(), *local_only)?;
            0
        }
        Cmd::Provider(cmd) => {
            match cmd {
                ProviderCmd::Probe { image } => runner::probe(image)?,
                ProviderCmd::List => runner::providers(),
                ProviderCmd::Limits {
                    name,
                    file,
                    clear,
                    limits,
                } => runner::set_limits(file, name, *clear, limits)?,
                ProviderCmd::Add {
                    provider,
                    name,
                    key_env,
                    snapshot,
                    platform,
                    accept_windows_license,
                    accept_24h_minimum,
                    limits,
                    file,
                } => runner::add(
                    file,
                    provider,
                    name.as_deref().unwrap_or(provider),
                    key_env.as_deref(),
                    snapshot.as_deref(),
                    limits,
                    (
                        platform.as_deref(),
                        *accept_windows_license,
                        *accept_24h_minimum,
                    ),
                )?,
            };
            0
        }
        Cmd::Simulate {
            file,
            label,
            jobs,
            days,
            compare_strategies,
        } => {
            if *compare_strategies {
                let out = runner::analytics::compare_strategies(file, label, *jobs, *days)?;
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                runner::simulate(file, label, *jobs)?;
            }
            0
        }
        Cmd::Plugin(cmd) => {
            cmd.execute()?;
            0
        }
        Cmd::Cloud(cmd) => {
            runner::cloud::run_command(cmd)?;
            0
        }
        Cmd::Ui {
            file,
            bind,
            storage,
            no_open,
        } => {
            runner::dashboard::serve_with_options(runner::dashboard::ServeOptions {
                config_file: file.clone(),
                bind: bind.clone(),
                storage_url: storage.clone(),
                admin_token: None,
                viewer_token: None,
                cors_origin: None,
                open_browser: !*no_open,
            })?;
            0
        }
        Cmd::Server {
            file,
            bind,
            storage,
            admin_token,
            viewer_token,
            cors_origin,
        } => {
            runner::dashboard::serve_with_options(runner::dashboard::ServeOptions {
                config_file: file.clone(),
                bind: bind.clone(),
                storage_url: storage.clone(),
                admin_token: admin_token.clone(),
                viewer_token: viewer_token.clone(),
                cors_origin: cors_origin.clone(),
                open_browser: false,
            })?;
            0
        }
        Cmd::Proxmox(cmd) => {
            cmd.execute(&c)?;
            0
        }
        Cmd::Ssh(cmd) => {
            cmd.execute()?;
            0
        }
        Cmd::Cache(cmd) => {
            cmd.execute()?;
            0
        }
        Cmd::Workspace(cmd) => {
            cmd.execute()?;
            0
        }
        Cmd::Agent(cmd) => {
            cmd.execute(&c)?;
            0
        }
        Cmd::Mcp { file } => {
            mcp::serve_stdio(file)?;
            0
        }
        Cmd::Replay { file, days } => {
            let out = runner::analytics::replay_history(file, *days)?;
            println!("{}", serde_json::to_string_pretty(&out)?);
            0
        }
        Cmd::Cost {
            file,
            days,
            recommendations,
        } => {
            let out = runner::analytics::cost_report(file, *days, *recommendations)?;
            println!("{}", serde_json::to_string_pretty(&out)?);
            0
        }
        Cmd::QuotaForecast { file, horizon_days } => {
            let out = runner::analytics::quota_forecast(file, *horizon_days)?;
            println!("{}", serde_json::to_string_pretty(&out)?);
            0
        }
        Cmd::Explain {
            label,
            file,
            cpus,
            memory_mib,
            external,
        } => {
            let out =
                runner::analytics::explain_placement(file, label, *cpus, *memory_mib, *external)?;
            println!("{}", serde_json::to_string_pretty(&out)?);
            0
        }
        Cmd::Benchmark {
            engine,
            image,
            iterations,
            dry_run,
        } => {
            let out = runner::analytics::benchmark_runtime(engine, image, *iterations, *dry_run)?;
            println!("{}", serde_json::to_string_pretty(&out)?);
            0
        }
        Cmd::Audit(cmd) => {
            cmd.execute()?;
            0
        }
        Cmd::Notify(cmd) => {
            cmd.execute(&c)?;
            0
        }
        Cmd::Top { file } => {
            let out = runner::notify::system_top(file)?;
            println!("{}", serde_json::to_string_pretty(&out)?);
            0
        }
        Cmd::Backup { file, output } => {
            let out = runner::notify::backup_state(file, output)?;
            println!("{}", serde_json::to_string_pretty(&out)?);
            0
        }
        Cmd::Ci { file, label, task } => runner::ci::run(file, label.as_deref(), task, &c)?,
        Cmd::Quotas { file, signed_in } => {
            if *signed_in {
                runner::quotas::sessions()?
            } else {
                runner::quotas::report(file, &c)?;
            }
            0
        }
        Cmd::Inventory { file } => {
            runner::inventory(file, &c)?;
            0
        }
        Cmd::Reconcile {
            file,
            invoice,
            strict,
        } => {
            runner::reconcile(file, invoice, *strict)?;
            0
        }
        Cmd::Report { file, prometheus } => {
            runner::report(file, *prometheus)?;
            0
        }
        Cmd::Runner {
            action: Some(a), ..
        } => service(match a {
            RunnerAction::Install => "install",
            RunnerAction::Remove => "remove",
        })?,
        Cmd::Runner {
            action: None,
            config,
            check,
            drain,
        } => {
            runner::run(config, cli.coordinator.as_deref(), *check, *drain)?;
            0
        }
        Cmd::Fleet {
            profiles,
            inventory,
            once,
            check,
        } => {
            if *check {
                fleet::check(profiles)?;
            } else if *inventory {
                fleet::inventory(profiles)?;
            } else {
                fleet::run(profiles, cli.coordinator.as_deref(), &c, *once)?;
            }
            0
        }
        Cmd::Github(cmd) => {
            github::run(cmd, cli.coordinator.as_deref(), &c)?;
            0
        }
        Cmd::Add {
            name,
            key_env,
            runner,
            reserve,
        } => {
            if let Some(dir) = path.parent() {
                fs::create_dir_all(dir)?
            }
            let _guard = lock(&path)?;
            pool = read(&path)?;
            pool.accounts.push(Account {
                name: name.clone(),
                provider: Provider::Instabox,
                key_env: key_env.clone(),
                runner: runner.clone(),
                reserve: *reserve,
            });
            pool.validate().map_err(anyhow::Error::msg)?;
            save(&path, &pool)?;
            0
        }
        Cmd::Accounts => {
            println!("{}", serde_json::to_string_pretty(&pool)?);
            0
        }
        Cmd::Doctor { runner: Some(file) } => {
            runner::run(file, None, true, false)?;
            runner::inventory(file, &c)?;
            runner::report(file, false)?;
            0
        }
        Cmd::Status { runner: Some(file) } => {
            runner::report(file, false)?;
            0
        }
        Cmd::Doctor { runner: None } | Cmd::Status { runner: None } => {
            ensure!(!pool.accounts.is_empty(), "no accounts configured");
            if matches!(cli.command, Cmd::Doctor { .. }) {
                ensure!(
                    Command::new("instabox")
                        .arg("--version")
                        .status()?
                        .success(),
                    "install instabox"
                )
            }
            let mut failed = false;
            for a in &pool.accounts {
                match usage_data(&c, a) {
                    Ok(raw) => {
                        let v = a.provider.capacity(&raw);
                        failed |= v.is_none();
                        println!(
                            "{}",
                            json!({"account":a.name,"capacity":v,"provider_quota":runner::quotas::instabox(&raw),"eligible":v.is_some_and(|v|v.score(a.reserve,0).is_some())})
                        )
                    }
                    Err(e) => {
                        failed = true;
                        eprintln!("{}: {e}", a.name)
                    }
                }
            }
            i32::from(failed)
        }
        Cmd::Route {
            runner,
            fallback,
            dry_run,
        } => {
            let f = Filter {
                account: cli.account.clone(),
                runner: *runner,
                ..Default::default()
            };
            let choice = select(&cli, &c, &pool, &f, *dry_run);
            if *runner {
                let label = choice
                    .unwrap_or_else(|e| {
                        eprintln!("ic: {e}");
                        None
                    })
                    .and_then(|v| v.runner)
                    .unwrap_or_else(|| fallback.clone());
                ensure!(valid_label(&label), "invalid label");
                println!("{label}")
            } else {
                println!("{}", choice?.context("no eligible capacity")?.account)
            }
            0
        }
        Cmd::Native { args } => {
            exit(native(account(&pool, cli.account.as_deref())?, args, &pool)?.status()?)
        }
        Cmd::Forward(args) => forward(&cli, &c, &pool, &path, args)?,
        Cmd::Api {
            method,
            path,
            idempotency_key,
            confirm_delete,
        } => {
            let a = account(&pool, cli.account.as_deref())?;
            ensure!(path.starts_with("/v1/"), "expected /v1/ path");
            let mut r = c
                .request(method.parse()?, a.provider.endpoint(&path[4..]))
                .header("X-API-Key", key(a)?);
            if let Some(k) = idempotency_key {
                r = r.header("Idempotency-Key", k)
            }
            if let Some(k) = confirm_delete {
                r = r.header("X-Confirm-Delete", k)
            }
            if matches!(method.as_str(), "POST" | "PATCH" | "PUT") {
                r = r.json(&serde_json::from_reader::<_, Value>(std::io::stdin())?)
            }
            let res = r.send()?;
            let ok = res.status().is_success();
            println!("{}", res.text()?);
            i32::from(!ok)
        }
    };
    Ok(std::process::ExitCode::from(code as u8))
}
