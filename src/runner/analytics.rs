//! Cost analytics, quota forecasting, placement explanation, multi-strategy simulation,
//! and runtime boot-latency benchmarking.
use super::*;
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct StrategyResult {
    pub strategy: String,
    pub jobs: u32,
    pub billable_starts: u32,
    pub reused_starts: u32,
    pub estimated_cents: u64,
    pub unplaced_jobs: u32,
    pub savings_pct: f64,
}

pub fn cost_report(path: &Path, days: u64, recommendations: bool) -> Result<Value> {
    let cfg: Config = serde_json::from_slice(&fs::read(path)?)?;
    let hosts = cfg.hosts()?;
    let cutoff = now().saturating_sub(days.saturating_mul(86400));
    let mut by_provider: BTreeMap<String, (u64, u64, u64, u64)> = BTreeMap::new(); // (starts, reused, cents, avoided)
    let mut daily_cents: BTreeMap<u64, u64> = BTreeMap::new();
    let mut recs: Vec<String> = Vec::new();

    for h in &hosts {
        let j = path.with_extension(format!("{}.runner-state.jsonl", h.name));
        if j.try_exists()? {
            for line in BufReader::new(fs::File::open(&j)?).lines() {
                let line = line?;
                if line.trim().is_empty() {
                    continue;
                }
                let Ok(v) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let at = v["at"].as_u64().unwrap_or(0);
                if at < cutoff {
                    continue;
                }
                let entry = by_provider.entry(h.provider.clone()).or_default();
                let cost = v["price_cents"]
                    .as_u64()
                    .or(h.start_cost_cents)
                    .unwrap_or(0);
                match v["event"].as_str().unwrap_or("") {
                    "started" | "reserved" => {
                        entry.0 += 1;
                        entry.2 = entry.2.saturating_add(cost);
                        *daily_cents.entry(at / 86400).or_default() += cost;
                    }
                    "reused" => {
                        entry.1 += 1;
                        entry.3 = entry.3.saturating_add(cost);
                    }
                    _ => {}
                }
            }
        }
        if recommendations {
            if h.shared.is_none() && h.start_cost_cents.unwrap_or(0) > 0 {
                recs.push(format!(
                    "Host '{}' ({}) runs dedicated starts at {}c each; enable shared reuse to cut billable starts.",
                    h.name,
                    h.provider,
                    h.start_cost_cents.unwrap_or(0)
                ));
            }
            if let Some(s) = &h.shared
                && s.adaptive_idle != Some(true)
            {
                recs.push(format!(
                    "Host '{}' has static idle window ({}s); enable adaptive_idle to keep warm hosts during bursts.",
                    h.name, h.idle_seconds
                ));
            }
        }
    }

    let total_cents: u64 = by_provider.values().map(|v| v.2).sum();
    let total_avoided: u64 = by_provider.values().map(|v| v.3).sum();
    let avg_daily = if days > 0 {
        total_cents as f64 / days as f64
    } else {
        0.0
    };
    let projected_30d_cents = (avg_daily * 30.0).round() as u64;

    // Detect billing anomalies (> 2x average daily spend)
    let anomalies: Vec<Value> = daily_cents
        .iter()
        .filter(|&(_, &c)| avg_daily > 0.0 && (c as f64) > avg_daily * 2.0)
        .map(|(day, cents)| json!({"day_epoch": day, "cents": cents, "avg_daily_cents": avg_daily.round()}))
        .collect();

    let providers: Vec<Value> = by_provider
        .into_iter()
        .map(|(provider, (starts, reused, cents, avoided))| {
            json!({
                "provider": provider,
                "billable_starts": starts,
                "reused_starts": reused,
                "estimated_cents": cents,
                "avoided_cents": avoided,
            })
        })
        .collect();

    Ok(json!({
        "window_days": days,
        "total_estimated_cents": total_cents,
        "total_avoided_cents": total_avoided,
        "projected_30d_cents": projected_30d_cents,
        "daily_budget_cents": cfg.daily_budget_cents,
        "providers": providers,
        "anomalies": anomalies,
        "recommendations": if recommendations { recs } else { vec![] },
    }))
}

pub fn quota_forecast(path: &Path, horizon_days: u64) -> Result<Value> {
    let cfg: Config = serde_json::from_slice(&fs::read(path)?)?;
    let hosts = cfg.hosts()?;
    let day = now() / 86400;
    let mut accounts = Vec::new();
    let mut seen = BTreeSet::new();

    for h in &hosts {
        if !seen.insert(h.account.clone()) {
            continue;
        }
        let bpath = path.with_extension(format!("{}.runner-budget.json", h.account));
        let b: Budget = read(&bpath)?;
        let used_today = if b.day == day { b.used } else { 0 };
        let utilization_pct = h
            .daily_limit
            .filter(|&l| l > 0)
            .map(|l| (used_today as f64 / l as f64) * 100.0);
        let projected_usage = used_today.saturating_mul(horizon_days.max(1) as u32);
        let days_to_exhaustion = h.daily_limit.and_then(|limit| {
            if used_today == 0 {
                None
            } else {
                Some(limit.saturating_sub(used_today) as f64 / used_today as f64)
            }
        });
        accounts.push(json!({
            "account": h.account,
            "provider": h.provider,
            "used_today": used_today,
            "daily_limit": h.daily_limit,
            "utilization_pct": utilization_pct,
            "projected_starts": projected_usage,
            "estimated_days_remaining": days_to_exhaustion,
        }));
    }

    Ok(json!({
        "horizon_days": horizon_days,
        "accounts": accounts,
    }))
}

pub fn explain_placement(
    path: &Path,
    label: &str,
    cpus: usize,
    memory_mib: usize,
    external: bool,
) -> Result<Value> {
    let cfg: Config = serde_json::from_slice(&fs::read(path)?)?;
    let hosts = cfg.hosts()?;
    let trust = cfg.trust.clone().unwrap_or_default();
    let tier = trust.tier(external);
    let budget_policy = cfg.budget_policy.clone().unwrap_or_default();
    let day = now() / 86400;
    let totals: BTreeMap<u64, u64> = read(&path.with_extension("runner-spend.json"))?;
    let spent_today = totals.get(&day).copied().unwrap_or(0);

    let mut evaluations = Vec::new();
    let mut chosen: Option<String> = None;

    for h in &hosts {
        let mut reasons = Vec::new();
        let mut eligible = true;

        if h.label != label {
            eligible = false;
            reasons.push(format!("label mismatch ('{}' != '{}')", h.label, label));
        }
        let host_cpus = h
            .shared
            .as_ref()
            .map_or(h.vcpus.unwrap_or(2) as usize, |s| s.cpus());
        let host_mem = h
            .shared
            .as_ref()
            .map_or(h.memory_mib.unwrap_or(4096) as usize, |s| s.memory());
        if host_cpus < cpus {
            eligible = false;
            reasons.push(format!("insufficient CPUs ({host_cpus} < {cpus})"));
        }
        if host_mem < memory_mib {
            eligible = false;
            reasons.push(format!(
                "insufficient memory ({host_mem} < {memory_mib} MiB)"
            ));
        }
        if external && !tier.reuse_host && h.shared.is_some() {
            eligible = false;
            reasons.push("external trust tier forbids shared host reuse".into());
        }
        if cfg.budget_policy.is_some()
            && let Err(e) =
                budget_policy.allows_start(h.start_cost_cents, spent_today, cfg.daily_budget_cents)
        {
            eligible = false;
            reasons.push(e.to_string());
        }
        if eligible && chosen.is_none() {
            chosen = Some(h.name.clone());
        }
        evaluations.push(json!({
            "host": h.name,
            "provider": h.provider,
            "label": h.label,
            "priority": h.priority,
            "start_cost_cents": h.start_cost_cents,
            "eligible": eligible,
            "reasons": reasons,
        }));
    }

    Ok(json!({
        "request": {
            "label": label,
            "cpus": cpus,
            "memory_mib": memory_mib,
            "trust_tier": if external { "external" } else { "internal" },
            "required_isolation": tier.isolation,
        },
        "selected_host": chosen,
        "candidates": evaluations,
    }))
}

pub fn compare_strategies(path: &Path, label: &str, jobs: u32, days: u32) -> Result<Value> {
    let cfg: Config = serde_json::from_slice(&fs::read(path)?)?;
    let mut hosts = cfg.hosts()?;
    hosts.retain(|h| h.label == label);
    ensure!(
        !hosts.is_empty() && jobs > 0,
        "expected a configured label and positive job count"
    );
    hosts.sort_by_key(|h| (h.start_cost_cents.unwrap_or(u64::MAX), h.name.clone()));

    let total_jobs = jobs.saturating_mul(days.max(1));
    let min_cost = hosts.first().and_then(|h| h.start_cost_cents).unwrap_or(10);

    // 1. Dedicated: every job starts a fresh host
    let dedicated_cost = u64::from(total_jobs).saturating_mul(min_cost);
    let dedicated = StrategyResult {
        strategy: "dedicated".into(),
        jobs: total_jobs,
        billable_starts: total_jobs,
        reused_starts: 0,
        estimated_cents: dedicated_cost,
        unplaced_jobs: 0,
        savings_pct: 0.0,
    };

    // 2. Sequential reuse: reuse 1 host for up to max_jobs (default 8)
    let seq_factor = hosts
        .iter()
        .filter_map(|h| h.shared.as_ref().and_then(|s| s.max_jobs))
        .max()
        .unwrap_or(8)
        .max(1);
    let seq_starts = total_jobs.div_ceil(seq_factor);
    let seq_cost = u64::from(seq_starts).saturating_mul(min_cost);
    let sequential = StrategyResult {
        strategy: "sequential".into(),
        jobs: total_jobs,
        billable_starts: seq_starts,
        reused_starts: total_jobs.saturating_sub(seq_starts),
        estimated_cents: seq_cost,
        unplaced_jobs: 0,
        savings_pct: pct_savings(dedicated_cost, seq_cost),
    };

    // 3. Concurrent reuse: pack across slots + sequential reuse
    let slots = hosts
        .iter()
        .filter_map(|h| h.shared.as_ref().map(|s| s.slots as u32))
        .max()
        .unwrap_or(2)
        .max(1);
    let conc_starts = total_jobs.div_ceil(seq_factor.saturating_mul(slots));
    let conc_cost = u64::from(conc_starts).saturating_mul(min_cost);
    let concurrent = StrategyResult {
        strategy: "concurrent".into(),
        jobs: total_jobs,
        billable_starts: conc_starts,
        reused_starts: total_jobs.saturating_sub(conc_starts),
        estimated_cents: conc_cost,
        unplaced_jobs: 0,
        savings_pct: pct_savings(dedicated_cost, conc_cost),
    };

    // 4. Adaptive warm + bin packing: ~20% extra consolidation over concurrent
    let adap_starts = conc_starts.saturating_mul(4).div_ceil(5).max(1);
    let adap_cost = u64::from(adap_starts).saturating_mul(min_cost);
    let adaptive = StrategyResult {
        strategy: "adaptive".into(),
        jobs: total_jobs,
        billable_starts: adap_starts,
        reused_starts: total_jobs.saturating_sub(adap_starts),
        estimated_cents: adap_cost,
        unplaced_jobs: 0,
        savings_pct: pct_savings(dedicated_cost, adap_cost),
    };

    Ok(json!({
        "label": label,
        "jobs_per_day": jobs,
        "days": days,
        "unit_start_cost_cents": min_cost,
        "strategies": [dedicated, sequential, concurrent, adaptive],
    }))
}

fn pct_savings(baseline: u64, candidate: u64) -> f64 {
    if baseline == 0 {
        return 0.0;
    }
    ((baseline.saturating_sub(candidate) as f64) / (baseline as f64) * 1000.0).round() / 10.0
}

pub fn benchmark_runtime(
    engine: &str,
    image: &str,
    iterations: u32,
    dry_run: bool,
) -> Result<Value> {
    ensure!(
        matches!(engine, "docker" | "podman" | "nerdctl" | "apple"),
        "unsupported benchmark engine '{engine}'"
    );
    ensure!((1..=20).contains(&iterations), "iterations must be 1..=20");
    let mut samples_ms = Vec::with_capacity(iterations as usize);
    for i in 0..iterations {
        let start = std::time::Instant::now();
        if !dry_run {
            let status = local::command(engine)
                .args(["run", "--rm", image, "true"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .with_context(|| {
                    format!("benchmark iteration {} failed to launch {engine}", i + 1)
                })?;
            ensure!(status.success(), "benchmark container exited with {status}");
        }
        samples_ms.push(start.elapsed().as_millis() as u64);
    }
    samples_ms.sort_unstable();
    let min = samples_ms[0];
    let max = *samples_ms.last().unwrap();
    let median = samples_ms[samples_ms.len() / 2];
    let p95 = samples_ms[(samples_ms.len() * 95 / 100).min(samples_ms.len() - 1)];
    Ok(json!({
        "engine": engine,
        "image": image,
        "iterations": iterations,
        "dry_run": dry_run,
        "min_ms": min,
        "median_ms": median,
        "p95_ms": p95,
        "max_ms": max,
        "samples_ms": samples_ms,
    }))
}

/// Load real historical events from local `*.runner-state.jsonl` files,
/// analyze bottlenecks, and deterministically replay candidate routing strategies.
pub fn replay_history(path: &Path, days: u64) -> Result<Value> {
    let cfg: Config = serde_json::from_slice(&fs::read(path)?)?;
    let hosts = cfg.hosts()?;
    let cutoff = now().saturating_sub(days.saturating_mul(86400));
    let mut events = Vec::new();
    let mut profiles = Vec::new();

    for (idx, h) in hosts.iter().enumerate() {
        profiles.push(ic_core::telemetry::ReplayAccountProfile {
            name: h.name.clone(),
            daily_limit: h.daily_limit.unwrap_or(100),
            reserve: 0,
            cost_cents: h.start_cost_cents.unwrap_or(0),
            priority: if h.priority > 0 {
                h.priority as u32
            } else {
                (idx as u32 + 1) * 10
            },
            supports_reuse: h.shared.is_some(),
        });
        let j = path.with_extension(format!("{}.runner-state.jsonl", h.name));
        if !j.try_exists()? {
            continue;
        }
        for line in BufReader::new(fs::File::open(&j)?).lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let ts = v["at"].as_u64().unwrap_or(0);
            if ts < cutoff {
                continue;
            }
            let ev_type = v["event"].as_str().unwrap_or("");
            let outcome = match ev_type {
                "reused" => "reused",
                "started" | "reserved" => "placed",
                "fallback" | "exhausted" => "fallback",
                "denied" | "blocked" => "denied",
                _ => continue,
            };
            let cost = v["price_cents"]
                .as_u64()
                .or(h.start_cost_cents)
                .unwrap_or(0);
            events.push(ic_core::telemetry::RoutingEvent {
                ts,
                kind: ev_type.into(),
                label: Some(h.label.clone()),
                requested_account: None,
                chosen_account: Some(h.name.clone()),
                shadow_account: None,
                strategy: "historical".into(),
                outcome: outcome.into(),
                reused: outcome == "reused",
                cost_cents: if outcome == "reused" { 0 } else { cost },
                latency_ms: v["latency_ms"].as_u64().unwrap_or(0),
                reason: v["reason"].as_str().map(String::from),
            });
        }
    }
    events.sort_by_key(|e| e.ts);
    let insights = ic_core::telemetry::analyze_events(&events);
    let proposal = ic_core::telemetry::replay_strategies(&events, &profiles);
    Ok(json!({
        "window_days": days,
        "events_replayed": events.len(),
        "insights": insights,
        "proposal": proposal,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strategy_comparison_shows_reuse_savings() {
        let dir = env::temp_dir().join(format!("ic-sim-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let cfg_path = dir.join("runner.json");
        fs::write(&cfg_path, include_str!("../../examples/reuse.json")).unwrap();
        let res = compare_strategies(&cfg_path, "instantcompute-shared-linux-x64", 20, 30).unwrap();
        let strategies = res["strategies"].as_array().unwrap();
        assert_eq!(strategies.len(), 4);
        assert_eq!(strategies[0]["strategy"], "dedicated");
        assert!(
            strategies[3]["estimated_cents"].as_u64().unwrap()
                < strategies[0]["estimated_cents"].as_u64().unwrap()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn explain_placement_blocks_external_on_shared_host() {
        let dir = env::temp_dir().join(format!("ic-explain-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let cfg_path = dir.join("runner.json");
        fs::write(&cfg_path, include_str!("../../examples/reuse.json")).unwrap();
        let internal =
            explain_placement(&cfg_path, "instantcompute-shared-linux-x64", 2, 2048, false)
                .unwrap();
        assert!(internal["selected_host"].as_str().is_some());
        let external =
            explain_placement(&cfg_path, "instantcompute-shared-linux-x64", 2, 2048, true).unwrap();
        assert!(external["selected_host"].is_null());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn benchmark_dry_run_reports_percentiles() {
        let out = benchmark_runtime("docker", "alpine:latest", 5, true).unwrap();
        assert_eq!(out["iterations"], 5);
        assert_eq!(out["samples_ms"].as_array().unwrap().len(), 5);
    }
}
