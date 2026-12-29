//! Trust-tier isolation, budget guardrails, resource bin packing, scheduled capacity,
//! provider circuit breakers, fencing tokens, and hash-chained audit logs.
#![allow(dead_code)]
use super::*;
use std::io::{BufRead, BufReader};

#[derive(
    schemars::JsonSchema, Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize,
)]
#[serde(rename_all = "snake_case")]
pub enum UnknownCostPolicy {
    #[default]
    Deny,
    Allow,
}

#[derive(schemars::JsonSchema, Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BudgetPolicy {
    #[serde(default)]
    pub allow_overages: bool,
    #[serde(default)]
    pub allow_paid_starts: bool,
    #[serde(default)]
    pub unknown_cost: UnknownCostPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monthly_budget_cents: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alert_threshold_pct: Option<u8>,
}

impl BudgetPolicy {
    pub fn allows_start(
        &self,
        start_cost_cents: Option<u64>,
        daily_spent: u64,
        daily_cap: Option<u64>,
    ) -> Result<()> {
        match start_cost_cents {
            None => {
                ensure!(
                    self.unknown_cost == UnknownCostPolicy::Allow,
                    "unknown start cost denied by budget policy"
                );
                Ok(())
            }
            Some(0) => Ok(()),
            Some(cost) => {
                ensure!(
                    self.allow_paid_starts || daily_cap.is_some(),
                    "paid starts disabled by budget policy"
                );
                if let Some(cap) = daily_cap
                    && !self.allow_overages
                {
                    ensure!(
                        daily_spent.saturating_add(cost) <= cap,
                        "daily budget cap exceeded ({daily_spent} + {cost} > {cap} cents)"
                    );
                }
                Ok(())
            }
        }
    }
}

#[derive(
    schemars::JsonSchema, Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize,
)]
#[serde(rename_all = "snake_case")]
pub enum SchedulingStrategy {
    #[default]
    LowestCost,
    LowestLatency,
    Balanced,
    Priority,
}

#[derive(schemars::JsonSchema, Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CapacityWindow {
    pub name: String,
    /// UTC hour inclusive (0..=23)
    pub start_hour_utc: u8,
    /// UTC hour exclusive (1..=24)
    pub end_hour_utc: u8,
    /// Days of week (0=Sun..=6=Sat). Empty means every day.
    #[serde(default)]
    pub days: Vec<u8>,
    pub min_warm_hosts: Option<usize>,
    pub max_hosts: Option<usize>,
    pub idle_seconds: Option<u64>,
}

impl CapacityWindow {
    pub fn valid(&self) -> bool {
        !self.name.is_empty()
            && self.start_hour_utc < 24
            && self.end_hour_utc <= 24
            && self.start_hour_utc < self.end_hour_utc
            && self.days.iter().all(|d| *d <= 6)
    }

    pub fn active_at(&self, unix_secs: u64) -> bool {
        let hour = ((unix_secs / 3600) % 24) as u8;
        if !(self.start_hour_utc..self.end_hour_utc).contains(&hour) {
            return false;
        }
        if self.days.is_empty() {
            return true;
        }
        // 1970-01-01 was Thursday (4)
        let dow = (((unix_secs / 86400) + 4) % 7) as u8;
        self.days.contains(&dow)
    }
}

#[derive(schemars::JsonSchema, Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SchedulingPolicy {
    #[serde(default)]
    pub strategy: SchedulingStrategy,
    #[serde(default = "default_true")]
    pub prefer_warm_hosts: bool,
    #[serde(default)]
    pub bin_packing: bool,
    #[serde(default)]
    pub spot_enabled: bool,
    #[serde(default)]
    pub windows: Vec<CapacityWindow>,
}

fn default_true() -> bool {
    true
}

impl SchedulingPolicy {
    pub fn validate(&self) -> Result<()> {
        for w in &self.windows {
            ensure!(w.valid(), "invalid scheduling capacity window '{}'", w.name);
        }
        Ok(())
    }

    pub fn active_window(&self, unix_secs: u64) -> Option<&CapacityWindow> {
        self.windows.iter().find(|w| w.active_at(unix_secs))
    }
}

#[derive(schemars::JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IsolationLevel {
    Container,
    Microvm,
    Vm,
}

#[derive(schemars::JsonSchema, Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkPolicy {
    Full,
    Restricted,
    None,
}

#[derive(schemars::JsonSchema, Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TrustTierPolicy {
    pub isolation: IsolationLevel,
    #[serde(default)]
    pub reuse_host: bool,
    #[serde(default)]
    pub shared_capacity: bool,
    #[serde(default)]
    pub secrets: bool,
    pub network: NetworkPolicy,
    #[serde(default)]
    pub egress_allowlist: Vec<String>,
    #[serde(default = "default_true")]
    pub block_cloud_metadata: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_runtime_seconds: Option<u64>,
}

#[derive(schemars::JsonSchema, Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TrustConfig {
    #[serde(default = "TrustConfig::default_internal")]
    pub internal: TrustTierPolicy,
    #[serde(default = "TrustConfig::default_external")]
    pub external: TrustTierPolicy,
}

impl Default for TrustConfig {
    fn default() -> Self {
        Self {
            internal: Self::default_internal(),
            external: Self::default_external(),
        }
    }
}

impl TrustConfig {
    fn default_internal() -> TrustTierPolicy {
        TrustTierPolicy {
            isolation: IsolationLevel::Container,
            reuse_host: true,
            shared_capacity: true,
            secrets: true,
            network: NetworkPolicy::Full,
            egress_allowlist: Vec::new(),
            block_cloud_metadata: true,
            max_runtime_seconds: Some(3600),
        }
    }

    fn default_external() -> TrustTierPolicy {
        TrustTierPolicy {
            isolation: IsolationLevel::Microvm,
            reuse_host: false,
            shared_capacity: false,
            secrets: false,
            network: NetworkPolicy::Restricted,
            egress_allowlist: Vec::new(),
            block_cloud_metadata: true,
            max_runtime_seconds: Some(1800),
        }
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.external.secrets,
            "external trust tier must not allow secrets"
        );
        ensure!(
            !self.external.reuse_host,
            "external trust tier must not reuse hosts across jobs"
        );
        ensure!(
            self.external.isolation != IsolationLevel::Container,
            "external trust tier requires microvm or vm isolation"
        );
        for host in self
            .internal
            .egress_allowlist
            .iter()
            .chain(&self.external.egress_allowlist)
        {
            ensure!(
                !host.is_empty() && !host.chars().any(char::is_whitespace),
                "invalid egress allowlist entry '{host}'"
            );
        }
        Ok(())
    }

    pub fn tier(&self, external: bool) -> &TrustTierPolicy {
        if external {
            &self.external
        } else {
            &self.internal
        }
    }
}

/// Resource requirement for bin-packing workloads onto existing hosts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct ResourceDemand {
    pub cpus: usize,
    pub memory_mib: usize,
    pub priority: i32,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct HostCapacity {
    pub host_name: String,
    pub total_cpus: usize,
    pub total_memory_mib: usize,
    pub used_cpus: usize,
    pub used_memory_mib: usize,
    pub active_jobs: usize,
    pub max_slots: usize,
    pub quarantined: bool,
}

impl HostCapacity {
    pub fn free_cpus(&self) -> usize {
        self.total_cpus.saturating_sub(self.used_cpus)
    }

    pub fn free_memory_mib(&self) -> usize {
        self.total_memory_mib.saturating_sub(self.used_memory_mib)
    }

    pub fn fits(&self, demand: ResourceDemand) -> bool {
        !self.quarantined
            && self.active_jobs < self.max_slots
            && self.free_cpus() >= demand.cpus
            && self.free_memory_mib() >= demand.memory_mib
    }

    /// Best-fit residual score: smaller residual means tighter packing.
    pub fn residual_score(&self, demand: ResourceDemand) -> usize {
        let rem_cpu = self.free_cpus().saturating_sub(demand.cpus);
        let rem_mem = self.free_memory_mib().saturating_sub(demand.memory_mib) / 256;
        rem_cpu * 100 + rem_mem
    }
}

/// Best-fit decreasing bin-packer for placing workloads onto warm/existing hosts.
pub fn select_best_fit_host(
    hosts: &[HostCapacity],
    demand: ResourceDemand,
) -> Option<&HostCapacity> {
    hosts
        .iter()
        .filter(|h| h.fits(demand))
        .min_by_key(|h| (h.residual_score(demand), h.host_name.as_str()))
}

/// Provider circuit breaker for automatic failover and half-open recovery.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BreakerState {
    Closed,
    Open,
    HalfOpen,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct CircuitBreaker {
    pub consecutive_failures: u32,
    pub opened_at: Option<u64>,
    pub cooldown_seconds: u64,
    pub failure_threshold: u32,
    pub quarantined: bool,
    pub quarantine_reason: Option<String>,
}

impl CircuitBreaker {
    pub fn new(failure_threshold: u32, cooldown_seconds: u64) -> Self {
        Self {
            consecutive_failures: 0,
            opened_at: None,
            cooldown_seconds: cooldown_seconds.max(10),
            failure_threshold: failure_threshold.max(1),
            quarantined: false,
            quarantine_reason: None,
        }
    }

    pub fn state(&self, now_secs: u64) -> BreakerState {
        if self.quarantined {
            return BreakerState::Open;
        }
        match self.opened_at {
            None => BreakerState::Closed,
            Some(opened) => {
                if now_secs.saturating_sub(opened) >= self.cooldown_seconds {
                    BreakerState::HalfOpen
                } else {
                    BreakerState::Open
                }
            }
        }
    }

    pub fn allows_request(&self, now_secs: u64) -> bool {
        !self.quarantined && self.state(now_secs) != BreakerState::Open
    }

    pub fn record_success(&mut self) {
        self.consecutive_failures = 0;
        self.opened_at = None;
    }

    pub fn record_failure(&mut self, now_secs: u64) {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        let threshold = self.failure_threshold.max(3);
        if self.consecutive_failures >= threshold {
            self.opened_at = Some(now_secs);
        }
    }

    pub fn quarantine(&mut self, reason: impl Into<String>) {
        self.quarantined = true;
        self.quarantine_reason = Some(reason.into());
    }

    pub fn clear_quarantine(&mut self) {
        self.quarantined = false;
        self.quarantine_reason = None;
        self.consecutive_failures = 0;
        self.opened_at = None;
    }
}

/// Monotonic fencing token persisted locally to prevent split-brain actions.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct FencingState {
    pub epoch: u64,
    pub holder: String,
    pub updated_at: u64,
}

impl FencingState {
    pub fn acquire(path: &Path, holder: &str) -> Result<Self> {
        let mut cur: Self = read(path)?;
        cur.epoch = cur.epoch.saturating_add(1);
        cur.holder = holder.to_owned();
        cur.updated_at = now();
        save(path, &cur)?;
        Ok(cur)
    }

    pub fn validate(&self, presented_epoch: u64) -> Result<()> {
        ensure!(
            presented_epoch >= self.epoch,
            "stale fencing token {presented_epoch} < current epoch {}",
            self.epoch
        );
        Ok(())
    }
}

/// Deterministic FNV-1a + Sip-style 256-bit digest chain (zero extra dependencies)
/// for tamper-evident append-only audit logs.
fn chain_hash(prev: &str, payload: &str) -> String {
    // Four independent 64-bit FNV-1a lanes with distinct offsets & primes for a 256-bit hex digest.
    const OFFSETS: [u64; 4] = [
        0xcbf29ce484222325,
        0x84222325cbf29ce4,
        0xaf63dc4c8601ec8c,
        0x100000001b3a5f29,
    ];
    const PRIMES: [u64; 4] = [
        0x00000100000001b3,
        0x00000100000001c5,
        0x00000100000001d1,
        0x00000100000001f7,
    ];
    let mut out = String::with_capacity(64);
    for lane in 0..4 {
        let mut h = OFFSETS[lane];
        for b in prev
            .as_bytes()
            .iter()
            .chain(b"|".iter())
            .chain(payload.as_bytes())
        {
            h ^= u64::from(*b);
            h = h.wrapping_mul(PRIMES[lane]);
        }
        out.push_str(&format!("{h:016x}"));
    }
    out
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct AuditEntry {
    pub seq: u64,
    pub at: u64,
    pub actor: String,
    pub action: String,
    pub target: String,
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<Value>,
    pub prev_hash: String,
    pub hash: String,
}

impl AuditEntry {
    fn canonical_payload(&self) -> String {
        json!({
            "seq": self.seq,
            "at": self.at,
            "actor": self.actor,
            "action": self.action,
            "target": self.target,
            "outcome": self.outcome,
            "detail": self.detail,
        })
        .to_string()
    }
}

pub fn append_audit(
    path: &Path,
    actor: &str,
    action: &str,
    target: &str,
    outcome: &str,
    detail: Option<Value>,
) -> Result<AuditEntry> {
    let mut seq = 0u64;
    let mut prev_hash = "0".repeat(64);
    if path.try_exists()? {
        for line in BufReader::new(fs::File::open(path)?).lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let e: AuditEntry = serde_json::from_str(&line)?;
            seq = e.seq;
            prev_hash = e.hash;
        }
    }
    let mut entry = AuditEntry {
        seq: seq + 1,
        at: now(),
        actor: actor.to_owned(),
        action: action.to_owned(),
        target: target.to_owned(),
        outcome: outcome.to_owned(),
        detail,
        prev_hash: prev_hash.clone(),
        hash: String::new(),
    };
    entry.hash = chain_hash(&prev_hash, &entry.canonical_payload());
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(f, "{}", serde_json::to_string(&entry)?)?;
    Ok(entry)
}

pub fn verify_audit(path: &Path) -> Result<u64> {
    if !path.try_exists()? {
        return Ok(0);
    }
    let mut expected_prev = "0".repeat(64);
    let mut count = 0u64;
    for (idx, line) in BufReader::new(fs::File::open(path)?).lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let e: AuditEntry = serde_json::from_str(&line)
            .with_context(|| format!("malformed audit entry at line {}", idx + 1))?;
        ensure!(
            e.seq == count + 1,
            "audit sequence gap at line {}: expected {}, got {}",
            idx + 1,
            count + 1,
            e.seq
        );
        ensure!(
            e.prev_hash == expected_prev,
            "audit chain broken at seq {}",
            e.seq
        );
        let recomputed = chain_hash(&e.prev_hash, &e.canonical_payload());
        ensure!(e.hash == recomputed, "audit hash mismatch at seq {}", e.seq);
        expected_prev = e.hash;
        count += 1;
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_policy_blocks_unknown_and_overages() {
        let strict = BudgetPolicy::default();
        assert!(strict.allows_start(None, 0, Some(100)).is_err());
        assert!(strict.allows_start(Some(0), 0, None).is_ok());
        assert!(strict.allows_start(Some(10), 0, None).is_err());
        assert!(strict.allows_start(Some(10), 95, Some(100)).is_err());
        assert!(strict.allows_start(Some(10), 90, Some(100)).is_ok());

        let lenient = BudgetPolicy {
            allow_overages: true,
            allow_paid_starts: true,
            unknown_cost: UnknownCostPolicy::Allow,
            ..Default::default()
        };
        assert!(lenient.allows_start(None, 0, None).is_ok());
        assert!(lenient.allows_start(Some(50), 90, Some(100)).is_ok());
    }

    #[test]
    fn trust_config_enforces_external_isolation() {
        let mut tc = TrustConfig::default();
        assert!(tc.validate().is_ok());
        tc.external.secrets = true;
        assert!(tc.validate().is_err());
        tc.external.secrets = false;
        tc.external.isolation = IsolationLevel::Container;
        assert!(tc.validate().is_err());
    }

    #[test]
    fn bin_packer_picks_tightest_fit_and_skips_quarantined() {
        let hosts = vec![
            HostCapacity {
                host_name: "big".into(),
                total_cpus: 16,
                total_memory_mib: 32768,
                used_cpus: 2,
                used_memory_mib: 4096,
                active_jobs: 1,
                max_slots: 8,
                quarantined: false,
            },
            HostCapacity {
                host_name: "tight".into(),
                total_cpus: 8,
                total_memory_mib: 16384,
                used_cpus: 4,
                used_memory_mib: 8192,
                active_jobs: 1,
                max_slots: 4,
                quarantined: false,
            },
            HostCapacity {
                host_name: "sick".into(),
                total_cpus: 4,
                total_memory_mib: 8192,
                used_cpus: 0,
                used_memory_mib: 0,
                active_jobs: 0,
                max_slots: 4,
                quarantined: true,
            },
        ];
        let demand = ResourceDemand {
            cpus: 4,
            memory_mib: 8192,
            priority: 0,
        };
        let picked = select_best_fit_host(&hosts, demand).unwrap();
        assert_eq!(picked.host_name, "tight");
    }

    #[test]
    fn circuit_breaker_opens_and_recovers_half_open() {
        let mut cb = CircuitBreaker::new(3, 60);
        assert!(cb.allows_request(100));
        cb.record_failure(100);
        cb.record_failure(101);
        assert_eq!(cb.state(102), BreakerState::Closed);
        cb.record_failure(102);
        assert_eq!(cb.state(103), BreakerState::Open);
        assert!(!cb.allows_request(150));
        assert_eq!(cb.state(162), BreakerState::HalfOpen);
        assert!(cb.allows_request(162));
        cb.record_success();
        assert_eq!(cb.state(163), BreakerState::Closed);
    }

    #[test]
    fn audit_log_detects_tampering() {
        let dir = env::temp_dir().join(format!("ic-audit-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("audit.jsonl");
        let _ = fs::remove_file(&path);
        append_audit(&path, "runner", "launch", "host-0", "ok", None).unwrap();
        append_audit(
            &path,
            "runner",
            "retire",
            "host-0",
            "ok",
            Some(json!({"secs":12})),
        )
        .unwrap();
        assert_eq!(verify_audit(&path).unwrap(), 2);

        let content = fs::read_to_string(&path)
            .unwrap()
            .replace("launch", "tamper");
        fs::write(&path, content).unwrap();
        assert!(verify_audit(&path).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn capacity_window_matches_utc_hour_and_day() {
        let w = CapacityWindow {
            name: "workdays".into(),
            start_hour_utc: 9,
            end_hour_utc: 17,
            days: vec![1, 2, 3, 4, 5],
            min_warm_hosts: Some(2),
            max_hosts: Some(8),
            idle_seconds: Some(600),
        };
        assert!(w.valid());
        // 1970-01-01 10:00 UTC is Thursday (dow=4)
        assert!(w.active_at(10 * 3600));
        // 1970-01-01 20:00 UTC is outside 9..17
        assert!(!w.active_at(20 * 3600));
        // 1970-01-03 10:00 UTC is Saturday (dow=6)
        assert!(!w.active_at(2 * 86400 + 10 * 3600));
    }
}
