use super::*;
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Stats {
    reused: u64,
    avoided_cents: u64,
    released: u64,
    occupied_seconds: u64,
    last_launch: u64,
    gap_seconds: u64,
    reservations: u64,
    estimated_cents: u64,
    started: u64,
    errors: u64,
    unavailable: u64,
    boot_seconds: u64,
    #[serde(default)]
    consecutive_errors: u32,
    retry_at: u64,
    updated: u64,
}
impl Stats {
    fn fits(&self, h: &Host, state: &State, t: u64) -> bool {
        h.shared
            .as_ref()
            .and_then(|s| s.finish_by_age_seconds)
            .is_none_or(|age| {
                let expected = self
                    .occupied_seconds
                    .checked_div(self.released)
                    .unwrap_or(3600);
                let boot = self.boot_seconds.checked_div(self.started).unwrap_or(60);
                t.saturating_sub(state.born)
                    .saturating_add(expected)
                    .saturating_add(boot)
                    .saturating_add(30)
                    <= age
            })
    }
    fn idle(&self, h: &Host, t: u64) -> u64 {
        if h.shared
            .as_ref()
            .is_some_and(|s| s.adaptive_idle == Some(true))
        {
            if self.gap_seconds == 0
                || t.saturating_sub(self.last_launch) > 3600
                || self.gap_seconds > h.idle_seconds
            {
                return 0;
            }
            return h.idle_seconds.min(self.gap_seconds.saturating_mul(2));
        }
        h.idle_seconds
    }
}
fn backoff(errors: u32) -> u64 {
    (60 << errors.saturating_sub(1).min(4)).min(900)
}
fn rank<'a>(
    host: &'a Host,
    s: &State,
    stats: &Stats,
) -> (bool, std::cmp::Reverse<i32>, u64, u128, u64, &'a str) {
    (
        s.machine.is_none(),
        std::cmp::Reverse(host.priority),
        host.start_cost_cents.unwrap_or(u64::MAX),
        (u128::from(stats.reservations) * 1_000_000) / host.weight as u128,
        stats.boot_seconds.checked_div(stats.started).unwrap_or(0),
        &host.name,
    )
}
impl Controller<'_> {
    pub(super) fn fits(&self, state: &State) -> Result<bool> {
        Ok(read::<Stats>(&self.journal.with_extension("stats"))?.fits(self.host, state, now()))
    }
    pub(super) fn idle_window(&self) -> Result<u64> {
        Ok(read::<Stats>(&self.journal.with_extension("stats"))?.idle(self.host, now()))
    }
    pub(super) fn record(&self, event: &str, duration: u64) -> Result<()> {
        let path = self.journal.with_extension("stats");
        let mut stats: Stats = read(&path)?;
        stats.updated = now();
        match event {
            "reused" => {
                stats.reused += 1;
                stats.avoided_cents = stats
                    .avoided_cents
                    .saturating_add(self.host.start_cost_cents.unwrap_or(0))
            }
            "released" => {
                stats.released += 1;
                stats.occupied_seconds = stats.occupied_seconds.saturating_add(duration)
            }
            "started" => {
                if stats.last_launch > 0 {
                    let gap = now().saturating_sub(stats.last_launch).clamp(1, 3600);
                    stats.gap_seconds = if stats.gap_seconds == 0 {
                        gap
                    } else {
                        (stats.gap_seconds * 3 + gap) / 4
                    };
                }
                stats.last_launch = now();
                stats.started += 1;
                stats.boot_seconds += duration;
                stats.consecutive_errors = 0;
                stats.retry_at = 0
            }
            "reserved" => {
                stats.reservations += 1;
                stats.estimated_cents = stats
                    .estimated_cents
                    .saturating_add(self.host.start_cost_cents.unwrap_or(0))
            }
            "error" => {
                stats.errors += 1;
                stats.consecutive_errors = stats.consecutive_errors.saturating_add(1);
                stats.retry_at = now() + backoff(stats.consecutive_errors)
            }
            _ => {
                stats.unavailable += 1;
                stats.retry_at = now() + 30
            }
        }
        save(&path, &stats)?;
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.journal.with_extension("jsonl"))?;
        writeln!(
            f,
            "{}",
            json!({"at":stats.updated,"provider":self.host.provider,"account":self.host.account,"host":self.host.name,"event":event,"seconds":duration,"price_cents":self.host.start_cost_cents})
        )?;
        Ok(())
    }
    pub(super) fn cooling(&self) -> Result<bool> {
        Ok(read::<Stats>(&self.journal.with_extension("stats"))?.retry_at > now())
    }
    pub(super) fn prefer_peer(&self, state: &State) -> Result<bool> {
        let mine: Stats = read(&self.journal.with_extension("stats"))?;
        for (h, path) in &self.peers {
            let other: State = read(path)?;
            let stats: Stats = read(&path.with_extension("stats"))?;
            if stats.retry_at > now()
                || (other.machine.is_some() && !stats.fits(h, &other, now()))
                || rank(h, &other, &stats) >= rank(self.host, state, &mine)
            {
                continue;
            }
            let budget = if h.account == self.host.account {
                self.budget.clone()
            } else {
                let name = self
                    .budget
                    .file_name()
                    .and_then(|n| n.to_str())
                    .context("invalid budget path")?;
                let prefix = name
                    .strip_suffix(&format!("{}.runner-budget.json", self.host.account))
                    .context("bad budget")?;
                self.budget
                    .with_file_name(format!("{prefix}{}.runner-budget.json", h.account))
            };
            let b: Budget = read(&budget)?;
            if other.machine.is_none() && !h.start_limits.allows(&b.starts, now()) {
                continue;
            }
            if h.placement(
                &other,
                if b.day == now() / 86400 { b.used } else { 0 },
                true,
                now(),
            )
            .is_some()
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
}
pub fn report(path: &Path, prom: bool) -> Result<()> {
    let cfg: Config = serde_json::from_slice(&fs::read(path)?)?;
    for h in cfg.hosts()? {
        let p = path.with_extension(format!("{}.runner-state.json", h.name));
        let stats: Stats = read(&p.with_extension("stats"))?;
        let state: State = read(&p)?;
        let b: Budget = read(&path.with_extension(format!("{}.runner-budget.json", h.account)))?;
        let day = now() / 86400;
        let used = if b.day == day { b.used } else { 0 };
        let remaining = h.daily_limit.map(|n| n.saturating_sub(used));
        let windows = h.start_limits.status(&b.starts, now());
        let retry = stats.retry_at.saturating_sub(now());
        let totals: BTreeMap<u64, u64> = read(&path.with_extension("runner-spend.json"))?;
        let spent = totals.get(&day).copied().unwrap_or(0);
        let blocked = cfg
            .daily_budget_cents
            .is_some_and(|n| h.start_cost_cents.unwrap_or(0) > n.saturating_sub(spent));
        let slots = h.shared.as_ref().map_or(1, |s| s.slots);
        let mut markers = 0;
        if h.key_env.is_none() {
            for i in 0..slots {
                if p.with_extension(format!("slot-{i}.json")).try_exists()? {
                    markers += 1;
                }
            }
        }
        let occupied = state.jobs.len() + markers;
        let cleanup_pending = state.retiring || state.cleaned_slot.is_some();
        let free = if cleanup_pending {
            0
        } else {
            slots.saturating_sub(occupied)
        };
        if prom {
            if let Some(n) = remaining {
                println!(
                    r#"instantcompute_starts_remaining{{host="{}"}} {n}"#,
                    h.name
                )
            }
            for w in &windows {
                println!(
                    r#"instantcompute_window_remaining{{host="{}",seconds="{}"}} {}"#,
                    h.name, w.seconds, w.remaining
                )
            }
            for (metric, value) in [
                ("reservations_total", stats.reservations),
                ("starts_saved_total", stats.reused),
                ("estimated_savings_cents_total", stats.avoided_cents),
                ("released_total", stats.released),
                ("occupied_seconds_total", stats.occupied_seconds),
                ("errors_total", stats.errors),
                ("launches_total", stats.started),
                ("estimated_cents_total", stats.estimated_cents),
                ("boot_seconds_total", stats.boot_seconds),
                ("jobs", state.jobs.len() as u64),
                ("ci_markers", markers as u64),
                ("slots_free", free as u64),
                ("backoff_seconds", retry),
                ("pending_create", state.pending.into()),
                ("retiring", state.retiring.into()),
                ("cleanup_pending", cleanup_pending.into()),
                ("spending_blocked", blocked.into()),
                ("daily_spend_cents", spent),
            ] {
                println!("instantcompute_{metric}{{host=\"{}\"}} {value}", h.name)
            }
        } else {
            println!(
                "{}",
                json!({"estimated_cents_per_release":stats.estimated_cents.checked_div(stats.released),"idle_window_seconds":stats.idle(&h,now()),"occupied_slots_pct":occupied*100/slots,"mode":h.shared.as_ref().map(Shared::mode),"runtime":state.runtime,"host_assignments":state.assigned,"host":h.name,"provider":h.provider,"account":h.account,"local_only":cfg.local_only,"slots":slots,"slots_free":free,"ci_markers":markers,"label":h.label,"active":state.jobs.len(),"pending":state.pending,"retiring":state.retiring,"cleanup_pending":cleanup_pending,"warm":!cleanup_pending&&state.machine.is_some()&&state.jobs.is_empty(),"stats":stats,"daily_limit":h.daily_limit,"daily_used":used,"start_windows":windows,"starts_remaining":remaining,"retry_seconds":retry,"daily_spend_cents":spent,"spending_blocked":blocked})
            )
        }
    }
    Ok(())
}
pub fn providers() {
    for (name, platform, mode) in [
        (
            "instabox",
            "linux-x64 windows-x64 macos-arm64",
            "dedicated/shared",
        ),
        ("apple", "linux-arm64", "shared"),
        ("firecracker", "linux-x64 linux-arm64", "Kata/KVM"),
        ("docker", "linux-x64 linux-arm64", "shared"),
        ("podman", "linux-x64 linux-arm64", "shared"),
        ("nerdctl", "linux-x64 linux-arm64", "shared"),
        ("kata", "linux-x64 linux-arm64", "shared"),
        ("gvisor", "linux-x64 linux-arm64", "shared"),
        ("kubernetes", "linux", "batch"),
        ("incus", "linux", "batch"),
        ("incus-vm", "linux", "batch"),
        ("boat", "linux-x64", "snapshot"),
        ("daytona", "linux-x64", "snapshot"),
        ("e2b", "linux-x64", "template"),
    ] {
        println!("{name:12} {mode:18} {platform}");
    }
    println!();
    println!("Cloud & ephemeral providers (`ic cloud list` / `ic cloud check` / `ic cloud run`):");
    for p in super::cloud::CLOUD_PROVIDERS {
        println!("{:14} {:24} {}", p.id, p.mode, p.platforms);
    }
}
pub fn init(path: &Path, agent: &str, repo: Option<&str>, local_only: bool) -> Result<()> {
    ensure!(safe_id(agent) && agent.len() <= 32, "invalid agent");
    let mut v = json!({"agent":agent,"accounts":[]});
    if local_only {
        v["local_only"] = json!(true);
    }
    if let Some(r) = repo {
        v["repository"] = json!(r)
    }
    fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)?
        .write_all(&serde_json::to_vec_pretty(&v)?)?;
    println!("Add a source with ic provider add");
    Ok(())
}
pub fn set_limits(path: &Path, name: &str, clear: bool, limits: &LimitArgs) -> Result<()> {
    let _guard = lock(path)?;
    let mut v: Value = serde_json::from_slice(&fs::read(path)?)?;
    let account = v["accounts"]
        .as_array_mut()
        .context("missing accounts")?
        .iter_mut()
        .find(|a| a["name"] == name)
        .context("unknown account")?;
    if clear {
        let map = account.as_object_mut().context("invalid account")?;
        map.remove("daily_limit");
        map.remove("start_limits");
    }
    limits.apply(account)?;
    serde_json::from_value::<Config>(v.clone())?.hosts()?;
    save(path, &v)
}
pub fn add(
    path: &Path,
    provider: &str,
    name: &str,
    key: Option<&str>,
    snapshot: Option<&str>,
    limits: &LimitArgs,
    (platform, windows, mac): (Option<&str>, bool, bool),
) -> Result<()> {
    let _guard = lock(path)?;
    let mut v: Value = serde_json::from_slice(&fs::read(path)?)?;
    let mut account = json!({"name":name,"provider":provider,"key_env":key,"snapshot":snapshot,"pools":[{"name":"default","label":"instantcompute-linux-x64"}]});
    limits.apply(&mut account)?;
    if let Some(platform) = platform {
        ensure!(provider == "instabox", "guest platform requires InstaBox");
        account["pools"][0] = json!({"name":"default","label":format!("instantcompute-{platform}"),"accept_windows_license":windows,"accept_24h_minimum":mac});
    }
    if matches!(
        provider,
        "auto" | "apple" | "docker" | "podman" | "firecracker" | "kata" | "gvisor" | "nerdctl"
    ) {
        let (engine, id, suffix) = local::choose(provider, snapshot.unwrap_or(local::TAG))?;
        println!("Selected {engine} ({suffix})");
        let class = if engine == firecracker::ENGINE {
            "pool-firecracker"
        } else {
            "linux"
        };
        account["provider"] = json!(engine);
        account["pools"][0] = json!({"name":"tests","label":format!("instantcompute-shared-{class}-{suffix}"),"shared":{"slots":1,"image":id}});
    }
    v["accounts"]
        .as_array_mut()
        .context("missing accounts")?
        .push(account);
    serde_json::from_value::<Config>(v.clone())?.hosts()?;
    save(path, &v)
}

/// Cold, simultaneous demand. A reused container slot costs no additional VM start.
pub fn simulate(path: &Path, label: &str, jobs: u32) -> Result<()> {
    let cfg: Config = serde_json::from_slice(&fs::read(path)?)?;
    let mut hosts = cfg.hosts()?;
    hosts.retain(|h| h.label == label);
    ensure!(
        !hosts.is_empty() && jobs > 0,
        "expected a configured label and a positive job count"
    );
    hosts.sort_by_key(|h| (h.start_cost_cents.unwrap_or(u64::MAX), h.name.clone()));
    let mut remaining = jobs;
    let mut cost = 0u64;
    let mut used = BTreeMap::<String, u32>::new();
    let mut plan = vec![];
    for h in hosts {
        if remaining == 0 {
            break;
        }
        let slots = h.shared.as_ref().map_or(1, |s| s.slots as u32);
        let starts = used.entry(h.account.clone()).or_default();
        let unit = h
            .start_cost_cents
            .context("set start_cost_cents on each matching pool to simulate")?;
        let allowed = cfg
            .daily_budget_cents
            .unwrap_or(u64::MAX)
            .saturating_sub(cost)
            .checked_div(unit)
            .unwrap_or(u64::MAX);
        let cap = h
            .start_limits
            .0
            .values()
            .copied()
            .chain(h.daily_limit)
            .min()
            .unwrap_or(u32::MAX);
        let count = remaining.min(slots).min(if h.key_env.is_none() {
            cap.saturating_sub(*starts)
        } else if *starts < cap {
            slots
        } else {
            0
        });
        let bill = if h.key_env.is_some() {
            u32::from(count > 0)
        } else {
            count
        }
        .min(allowed.min(u32::MAX as u64) as u32);
        if bill == 0 {
            continue;
        }
        let placed = if h.key_env.is_some() { count } else { bill };
        remaining -= placed;
        *starts += bill;
        cost += u64::from(bill) * unit;
        plan.push(json!({"host":h.name,"starts":bill,"jobs":placed}));
    }
    println!(
        "{}",
        json!({"cold_burst":plan,"estimated_cents":cost,"unplaced":remaining})
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn warm_windows_and_deadline() {
        let cfg: Config = serde_json::from_str(include_str!("../../examples/reuse.json")).unwrap();
        let mut h = cfg
            .hosts()
            .unwrap()
            .into_iter()
            .find(|h| h.shared.is_some())
            .unwrap();
        h.idle_seconds = 90;
        let s = h.shared.as_mut().unwrap();
        s.adaptive_idle = Some(true);
        s.finish_by_age_seconds = Some(600);
        let state = State {
            born: 100,
            ..Default::default()
        };
        let stats = Stats {
            gap_seconds: 30,
            last_launch: 120,
            started: 2,
            boot_seconds: 20,
            released: 2,
            occupied_seconds: 200,
            ..Default::default()
        };
        assert_eq!(stats.idle(&h, 200), 60);
        assert_eq!(stats.idle(&h, 4000), 0);
        assert!(stats.fits(&h, &state, 560));
        assert!(!stats.fits(&h, &state, 561));
        assert!(!Stats::default().fits(&h, &state, 100));
    }
    #[test]
    fn capped_backoff() {
        assert_eq!(
            [1, 2, 3, 4, 5, u32::MAX].map(backoff),
            [60, 120, 240, 480, 900, 900]
        );
    }
    #[test]
    fn priority_then_weighted_fairness() {
        let config: Config =
            serde_json::from_str(include_str!("../../examples/runner.json")).unwrap();
        let mut h = config.hosts().unwrap();
        let state = State::default();
        let stats = Stats {
            reservations: 10,
            ..Stats::default()
        };
        h[0].start_cost_cents = None;
        h[1].start_cost_cents = None;
        h[1].weight = 2;
        assert!(rank(&h[1], &state, &stats) < rank(&h[0], &state, &stats));
        h[0].priority = 1;
        assert!(rank(&h[0], &state, &stats) < rank(&h[1], &state, &stats));
    }
    #[test]
    fn reuse_then_price_then_latency() {
        let config: Config =
            serde_json::from_str(include_str!("../../examples/runner.json")).unwrap();
        let mut h = config.hosts().unwrap();
        h[0].start_cost_cents = Some(20);
        h[1].start_cost_cents = Some(5);
        let cold = State::default();
        let warm = State {
            machine: Some("vm".into()),
            ..Default::default()
        };
        let stats = Stats::default();
        assert!(rank(&h[1], &cold, &stats) < rank(&h[0], &cold, &stats));
        assert!(rank(&h[0], &warm, &stats) < rank(&h[1], &cold, &stats));
        h[1].start_cost_cents = Some(20);
        assert!(
            rank(&h[1], &cold, &stats)
                < rank(
                    &h[0],
                    &cold,
                    &Stats {
                        started: 1,
                        boot_seconds: 45,
                        ..Default::default()
                    }
                )
        );
    }
    #[test]
    fn shared_boat_needs_explicit_mode() {
        let mut v = json!({"agent":"demo","accounts":[{"provider":"boat","key_env":"TOKEN","name":"remote","daily_limit":1,"snapshot":"runner","pools":[{"name":"build","label":"instantcompute-shared-linux-x64","shared":{"image":format!("ghcr.io/example/guest@sha256:{}","a".repeat(64)),"slots":2,"runtime":"kata"}}]}]});
        assert!(
            serde_json::from_value::<Config>(v.clone())
                .unwrap()
                .hosts()
                .is_err()
        );
        v["accounts"][0]["pools"][0]["shared"]["mode"] = json!("concurrent");
        assert!(serde_json::from_value::<Config>(v).unwrap().hosts().is_ok());
    }
    #[test]
    fn snapshot_providers_reject_shared_and_windows() {
        for provider in ["boat", "e2b", "daytona"] {
            let mut v = json!({"agent":"demo","accounts":[{"provider":provider,"key_env":"TOKEN","name":"remote","daily_limit":1,"snapshot":"runner","pools":[{"name":"build","label":"instantcompute-pool-rust-x64"}]}]});
            assert!(
                serde_json::from_value::<Config>(v.clone())
                    .unwrap()
                    .hosts()
                    .is_ok()
            );
            for label in [
                "instantcompute-windows-x64",
                "instantcompute-shared-linux-x64",
                "instantcompute-linux-arm64",
            ] {
                v["accounts"][0]["pools"][0]["label"] = json!(label);
                assert!(
                    serde_json::from_value::<Config>(v.clone())
                        .unwrap()
                        .hosts()
                        .is_err()
                )
            }
        }
    }
}
