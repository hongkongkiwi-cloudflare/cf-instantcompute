//! Notifications (Slack, Discord, Telegram, Generic webhooks), unified status/top views,
//! audit log CLI, and state backup/restore.
use super::*;
use clap::Subcommand;
use std::io::{BufRead, BufReader};

#[derive(schemars::JsonSchema, Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct NotificationConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slack_webhook_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discord_webhook_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telegram_token_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub telegram_chat_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generic_webhook_env: Option<String>,
    #[serde(default)]
    pub events: Vec<String>,
}

impl NotificationConfig {
    pub fn validate(&self) -> Result<()> {
        for env_name in [
            self.slack_webhook_env.as_deref(),
            self.discord_webhook_env.as_deref(),
            self.telegram_token_env.as_deref(),
            self.generic_webhook_env.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            ensure!(
                safe_id(env_name),
                "invalid notification env var name '{env_name}'"
            );
        }
        if self.telegram_token_env.is_some() {
            ensure!(
                self.telegram_chat_id
                    .as_deref()
                    .is_some_and(|c| !c.trim().is_empty()),
                "telegram_chat_id is required when telegram_token_env is set"
            );
        }
        Ok(())
    }

    pub fn wants_event(&self, event: &str) -> bool {
        self.events.is_empty() || self.events.iter().any(|e| e == event || e == "*")
    }
}

fn validate_https_webhook(url: &str) -> Result<()> {
    let u = reqwest::Url::parse(url).context("invalid webhook URL")?;
    ensure!(
        u.scheme() == "https" && u.host().is_some(),
        "notification webhook must use HTTPS"
    );
    Ok(())
}

pub fn dispatch_notification(
    client: &Client,
    cfg: &NotificationConfig,
    event: &str,
    message: &str,
    dry_run: bool,
) -> Result<Vec<Value>> {
    cfg.validate()?;
    if !cfg.wants_event(event) {
        return Ok(vec![]);
    }
    let mut delivered = Vec::new();
    let payload = json!({
        "event": event,
        "message": message,
        "at": now(),
    });

    if let Some(env_key) = &cfg.slack_webhook_env
        && let Ok(url) = env::var(env_key)
    {
        validate_https_webhook(&url)?;
        if !dry_run {
            client
                .post(&url)
                .json(&json!({"text": format!("[InstantCompute:{event}] {message}")}))
                .send()?
                .error_for_status()?;
        }
        delivered.push(json!({"channel": "slack", "dry_run": dry_run}));
    }
    if let Some(env_key) = &cfg.discord_webhook_env
        && let Ok(url) = env::var(env_key)
    {
        validate_https_webhook(&url)?;
        if !dry_run {
            client
                .post(&url)
                .json(&json!({"content": format!("[InstantCompute:{event}] {message}")}))
                .send()?
                .error_for_status()?;
        }
        delivered.push(json!({"channel": "discord", "dry_run": dry_run}));
    }
    if let (Some(env_key), Some(chat_id)) = (&cfg.telegram_token_env, &cfg.telegram_chat_id)
        && let Ok(token) = env::var(env_key)
    {
        ensure!(!token.trim().is_empty(), "empty Telegram bot token");
        if !dry_run {
            let url = format!("https://api.telegram.org/bot{token}/sendMessage");
            client
                .post(&url)
                .json(&json!({
                    "chat_id": chat_id,
                    "text": format!("[InstantCompute:{event}] {message}")
                }))
                .send()?
                .error_for_status()?;
        }
        delivered.push(json!({"channel": "telegram", "dry_run": dry_run}));
    }
    if let Some(env_key) = &cfg.generic_webhook_env
        && let Ok(url) = env::var(env_key)
    {
        validate_https_webhook(&url)?;
        if !dry_run {
            client
                .post(&url)
                .json(&payload)
                .send()?
                .error_for_status()?;
        }
        delivered.push(json!({"channel": "webhook", "dry_run": dry_run}));
    }
    Ok(delivered)
}

#[derive(Subcommand)]
pub enum AuditCommand {
    /// Verify the cryptographic hash chain of an immutable audit log
    Verify {
        #[arg(long, default_value = "audit.jsonl")]
        file: PathBuf,
    },
    /// Show the most recent audit log entries
    Tail {
        #[arg(long, default_value = "audit.jsonl")]
        file: PathBuf,
        #[arg(long, default_value_t = 20)]
        lines: usize,
    },
}

impl AuditCommand {
    pub fn execute(&self) -> Result<()> {
        match self {
            Self::Verify { file } => {
                let count = policy::verify_audit(file)?;
                println!(
                    "{}",
                    json!({"file": file, "verified_entries": count, "ok": true})
                );
                Ok(())
            }
            Self::Tail { file, lines } => {
                if !file.try_exists()? {
                    println!("[]");
                    return Ok(());
                }
                let all: Vec<Value> = BufReader::new(fs::File::open(file)?)
                    .lines()
                    .map_while(Result::ok)
                    .filter(|l| !l.trim().is_empty())
                    .filter_map(|l| serde_json::from_str(&l).ok())
                    .collect();
                let start = all.len().saturating_sub(*lines);
                println!("{}", serde_json::to_string_pretty(&all[start..])?);
                Ok(())
            }
        }
    }
}

#[derive(Subcommand)]
pub enum NotifyCommand {
    /// Send a test alert to all configured notification channels
    Test {
        #[arg(long, default_value = "runner.json")]
        file: PathBuf,
        #[arg(long, default_value = "test")]
        event: String,
        #[arg(long, default_value = "InstantCompute notification check")]
        message: String,
        #[arg(long)]
        dry_run: bool,
    },
}

impl NotifyCommand {
    pub fn execute(&self, client: &Client) -> Result<()> {
        match self {
            Self::Test {
                file,
                event,
                message,
                dry_run,
            } => {
                let cfg: Config = serde_json::from_slice(&fs::read(file)?)?;
                let notify = cfg.notifications.unwrap_or_default();
                let delivered = dispatch_notification(client, &notify, event, message, *dry_run)?;
                println!("{}", json!({"event": event, "delivered": delivered}));
                Ok(())
            }
        }
    }
}

pub fn unified_status(path: &Path) -> Result<Value> {
    let cfg: Config = serde_json::from_slice(&fs::read(path)?)?;
    let hosts = cfg.hosts()?;
    let day = now() / 86400;
    let spend_totals: BTreeMap<u64, u64> = read(&path.with_extension("runner-spend.json"))?;
    let spent_today = spend_totals.get(&day).copied().unwrap_or(0);
    let mut active_jobs = 0usize;
    let mut total_slots = 0usize;
    let mut host_rows = Vec::new();
    for h in &hosts {
        let p = path.with_extension(format!("{}.runner-state.json", h.name));
        let st: State = read(&p)?;
        let slots = h.shared.as_ref().map_or(1, |s| s.slots);
        active_jobs += st.jobs.len();
        total_slots += slots;
        host_rows.push(json!({
            "host": h.name,
            "provider": h.provider,
            "label": h.label,
            "machine": st.machine,
            "active_jobs": st.jobs.len(),
            "slots": slots,
            "retiring": st.retiring,
            "pending": st.pending,
        }));
    }
    Ok(json!({
        "agent": cfg.agent,
        "hosts_configured": hosts.len(),
        "active_jobs": active_jobs,
        "total_slots": total_slots,
        "daily_spend_cents": spent_today,
        "daily_budget_cents": cfg.daily_budget_cents,
        "trust_tiers": cfg.trust.is_some(),
        "cache_enabled": cfg.cache.is_some(),
        "hosts": host_rows,
    }))
}

pub fn system_top(path: &Path) -> Result<Value> {
    let mut sys = sysinfo::System::new();
    sys.refresh_memory();
    sys.refresh_cpu_usage();
    let status = if path.try_exists()? {
        Some(unified_status(path)?)
    } else {
        None
    };
    let disk_mib = fs2::available_space(env::current_dir()?)? / 1_048_576;
    Ok(json!({
        "at": now(),
        "system": {
            "total_memory_mib": sys.total_memory() / 1_048_576,
            "available_memory_mib": sys.available_memory() / 1_048_576,
            "available_disk_mib": disk_mib,
            "load_one": sysinfo::System::load_average().one,
        },
        "runner": status,
    }))
}

pub fn backup_state(config_path: &Path, output: &Path) -> Result<Value> {
    let cfg: Config = serde_json::from_slice(&fs::read(config_path)?)?;
    let hosts = cfg.hosts()?;
    let mut states = BTreeMap::new();
    let mut budgets = BTreeMap::new();
    for h in &hosts {
        let sp = config_path.with_extension(format!("{}.runner-state.json", h.name));
        if sp.try_exists()? {
            states.insert(h.name.clone(), read::<Value>(&sp)?);
        }
        let bp = config_path.with_extension(format!("{}.runner-budget.json", h.account));
        if bp.try_exists()? {
            budgets.insert(h.account.clone(), read::<Value>(&bp)?);
        }
    }
    let spend_path = config_path.with_extension("runner-spend.json");
    let spend: Value = if spend_path.try_exists()? {
        read(&spend_path)?
    } else {
        json!({})
    };
    let snapshot = json!({
        "backed_up_at": now(),
        "agent": cfg.agent,
        "states": states,
        "budgets": budgets,
        "spend": spend,
    });
    save(output, &snapshot)?;
    Ok(json!({"backup": output, "hosts": states.len(), "accounts": budgets.len()}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_config_validates_env_and_telegram() {
        let mut nc = NotificationConfig {
            slack_webhook_env: Some("IC_SLACK_WEBHOOK".into()),
            events: vec!["cleanup_failed".into()],
            ..Default::default()
        };
        assert!(nc.validate().is_ok());
        assert!(nc.wants_event("cleanup_failed"));
        assert!(!nc.wants_event("other"));

        nc.telegram_token_env = Some("IC_TG_TOKEN".into());
        assert!(nc.validate().is_err());
        nc.telegram_chat_id = Some("-100123456".into());
        assert!(nc.validate().is_ok());
    }

    #[test]
    fn unified_status_and_backup_work_on_example_config() {
        let dir = env::temp_dir().join(format!("ic-status-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let cfg = dir.join("runner.json");
        fs::write(&cfg, include_str!("../../examples/reuse.json")).unwrap();
        let st = unified_status(&cfg).unwrap();
        assert!(st["hosts_configured"].as_u64().unwrap() >= 1);
        let bak = dir.join("backup.json");
        let res = backup_state(&cfg, &bak).unwrap();
        assert_eq!(res["backup"], bak.display().to_string());
        assert!(bak.exists());
        let full_cfg: Config =
            serde_json::from_str(include_str!("../../examples/full-platform.json")).unwrap();
        assert!(full_cfg.hosts().is_ok());
        let _ = fs::remove_dir_all(&dir);
    }
}
