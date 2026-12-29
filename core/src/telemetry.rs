//! Shared routing telemetry, bottleneck detection, and historical strategy replay.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoutingEvent {
    pub ts: u64,
    pub kind: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub requested_account: Option<String>,
    #[serde(default)]
    pub chosen_account: Option<String>,
    #[serde(default)]
    pub shadow_account: Option<String>,
    #[serde(default)]
    pub strategy: String,
    pub outcome: String,
    #[serde(default)]
    pub reused: bool,
    #[serde(default)]
    pub cost_cents: u64,
    #[serde(default)]
    pub latency_ms: u64,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountTelemetry {
    pub account: String,
    pub placements: u64,
    pub reused: u64,
    pub fallbacks: u64,
    pub cost_cents: u64,
    pub avg_latency_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bottleneck {
    pub severity: String,
    pub category: String,
    pub title: String,
    pub detail: String,
    pub recommendation: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TelemetryInsights {
    pub total_events: usize,
    pub placed: u64,
    pub reused: u64,
    pub fallbacks: u64,
    pub denied: u64,
    pub reuse_rate_pct: f64,
    pub fallback_rate_pct: f64,
    pub avg_latency_ms: u64,
    pub p95_latency_ms: u64,
    pub total_cost_cents: u64,
    pub shadow_comparisons: u64,
    pub shadow_divergence_pct: f64,
    pub by_account: Vec<AccountTelemetry>,
    pub hourly_demand: Vec<u64>,
    pub bottlenecks: Vec<Bottleneck>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplayAccountProfile {
    pub name: String,
    pub daily_limit: u32,
    pub reserve: u32,
    pub cost_cents: u64,
    pub priority: u32,
    pub supports_reuse: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReplayStrategyOutcome {
    pub strategy: String,
    pub placed: u64,
    pub reused: u64,
    pub fallbacks: u64,
    pub estimated_cost_cents: u64,
    pub avoided_cost_cents: u64,
    pub savings_vs_baseline_pct: f64,
    pub max_utilization_pct: f64,
    pub account_distribution: BTreeMap<String, u64>,
    pub recommended: bool,
    pub rationale: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PolicyProposal {
    pub recommended_strategy: String,
    pub shadow_strategy: Option<String>,
    pub summary: String,
    pub expected_savings_pct: f64,
    pub expected_fallback_delta: i64,
    pub strategies: Vec<ReplayStrategyOutcome>,
}

pub fn analyze_events(events: &[RoutingEvent]) -> TelemetryInsights {
    let total_events = events.len();
    let mut placed = 0u64;
    let mut reused = 0u64;
    let mut fallbacks = 0u64;
    let mut denied = 0u64;
    let mut total_cost_cents = 0u64;
    let mut latencies: Vec<u64> = Vec::with_capacity(events.len());
    let mut shadow_comparisons = 0u64;
    let mut shadow_diverged = 0u64;
    let mut hourly_demand = vec![0u64; 24];

    // (placements, reused, fallbacks, cost_cents, latency_sum, latency_count)
    let mut acct_map: BTreeMap<String, (u64, u64, u64, u64, u64, u64)> = BTreeMap::new();

    for ev in events {
        let hour = ((ev.ts / 3600) % 24) as usize;
        hourly_demand[hour] += 1;
        total_cost_cents = total_cost_cents.saturating_add(ev.cost_cents);
        if ev.latency_ms > 0 {
            latencies.push(ev.latency_ms);
        }
        if ev.shadow_account.is_some() {
            shadow_comparisons += 1;
            if ev.shadow_account != ev.chosen_account {
                shadow_diverged += 1;
            }
        }
        match ev.outcome.as_str() {
            "placed" | "reused" => {
                placed += 1;
                if ev.reused || ev.outcome == "reused" {
                    reused += 1;
                }
            }
            "fallback" | "exhausted" => fallbacks += 1,
            "denied" | "paused" => denied += 1,
            _ => {}
        }
        if let Some(acct) = ev
            .chosen_account
            .as_deref()
            .or(ev.requested_account.as_deref())
        {
            let e = acct_map.entry(acct.to_string()).or_default();
            if ev.outcome == "placed" || ev.outcome == "reused" {
                e.0 += 1;
            }
            if ev.reused || ev.outcome == "reused" {
                e.1 += 1;
            }
            if ev.outcome == "fallback" || ev.outcome == "exhausted" {
                e.2 += 1;
            }
            e.3 = e.3.saturating_add(ev.cost_cents);
            if ev.latency_ms > 0 {
                e.4 = e.4.saturating_add(ev.latency_ms);
                e.5 += 1;
            }
        }
    }

    latencies.sort_unstable();
    let avg_latency_ms = if latencies.is_empty() {
        0
    } else {
        latencies.iter().sum::<u64>() / latencies.len() as u64
    };
    let p95_latency_ms = if latencies.is_empty() {
        0
    } else {
        latencies[(latencies.len() * 95 / 100).min(latencies.len() - 1)]
    };

    let reuse_rate_pct = if placed > 0 {
        ((reused as f64 / placed as f64) * 1000.0).round() / 10.0
    } else {
        0.0
    };
    let fallback_rate_pct = if total_events > 0 {
        ((fallbacks as f64 / total_events as f64) * 1000.0).round() / 10.0
    } else {
        0.0
    };
    let shadow_divergence_pct = if shadow_comparisons > 0 {
        ((shadow_diverged as f64 / shadow_comparisons as f64) * 1000.0).round() / 10.0
    } else {
        0.0
    };

    let by_account: Vec<AccountTelemetry> = acct_map
        .into_iter()
        .map(|(account, (p, r, f, c, lsum, lcnt))| AccountTelemetry {
            account,
            placements: p,
            reused: r,
            fallbacks: f,
            cost_cents: c,
            avg_latency_ms: lsum.checked_div(lcnt).unwrap_or(0),
        })
        .collect();

    let mut bottlenecks = Vec::new();
    if fallback_rate_pct >= 15.0 && total_events >= 5 {
        bottlenecks.push(Bottleneck {
            severity: "high".into(),
            category: "capacity".into(),
            title: format!("High fallback/exhaustion rate ({fallback_rate_pct}%)"),
            detail: format!("{fallbacks} of {total_events} routing attempts could not be placed in the pool."),
            recommendation: "Add another provider account in the Service Marketplace or switch strategy to 'balanced' to spread burst load.".into(),
        });
    }
    if placed >= 5 && reuse_rate_pct < 25.0 && total_cost_cents > 0 {
        bottlenecks.push(Bottleneck {
            severity: "medium".into(),
            category: "reuse".into(),
            title: format!("Low warm-host reuse ({reuse_rate_pct}%)"),
            detail: format!("Only {reused} of {placed} placed jobs reused an existing host, costing {total_cost_cents}¢."),
            recommendation: "Enable shared host reuse or adaptive idle windows on trusted runners to avoid billable cold starts.".into(),
        });
    }
    if p95_latency_ms >= 5000 {
        bottlenecks.push(Bottleneck {
            severity: "medium".into(),
            category: "latency".into(),
            title: format!("Elevated p95 routing latency ({p95_latency_ms}ms)"),
            detail: format!("Average routing decision took {avg_latency_ms}ms with p95 at {p95_latency_ms}ms."),
            recommendation: "Check degraded provider APIs or move slower accounts lower in the routing priority order.".into(),
        });
    }
    if let Some(peak) = hourly_demand.iter().copied().max() {
        let avg_hour = total_events as f64 / 24.0;
        if peak >= 5 && (peak as f64) > avg_hour * 3.0 {
            let peak_hour = hourly_demand.iter().position(|&v| v == peak).unwrap_or(0);
            bottlenecks.push(Bottleneck {
                severity: "low".into(),
                category: "capacity".into(),
                title: format!("Bursty demand spike at {:02}:00 UTC ({peak} events)", peak_hour),
                detail: "Traffic concentrates heavily in a narrow UTC window.".into(),
                recommendation: "Configure a scheduled capacity window or keep a secondary burst account enabled in the Marketplace.".into(),
            });
        }
    }
    if shadow_comparisons >= 5 && shadow_divergence_pct >= 20.0 {
        bottlenecks.push(Bottleneck {
            severity: "low".into(),
            category: "cost".into(),
            title: format!("Shadow strategy diverges on {shadow_divergence_pct}% of traffic"),
            detail: format!("{shadow_diverged} of {shadow_comparisons} decisions would route differently under the shadow strategy."),
            recommendation: "Run Historical Strategy Replay to compare cost and utilization before promoting the shadow strategy.".into(),
        });
    }

    TelemetryInsights {
        total_events,
        placed,
        reused,
        fallbacks,
        denied,
        reuse_rate_pct,
        fallback_rate_pct,
        avg_latency_ms,
        p95_latency_ms,
        total_cost_cents,
        shadow_comparisons,
        shadow_divergence_pct,
        by_account,
        hourly_demand,
        bottlenecks,
    }
}

/// Deterministically replay historical routing events across candidate strategies.
pub fn replay_strategies(
    events: &[RoutingEvent],
    accounts: &[ReplayAccountProfile],
) -> PolicyProposal {
    if accounts.is_empty() {
        return PolicyProposal {
            recommended_strategy: "cheapest".into(),
            shadow_strategy: Some("balanced".into()),
            summary: "No accounts available for replay; add provider accounts in the Marketplace."
                .into(),
            expected_savings_pct: 0.0,
            expected_fallback_delta: 0,
            strategies: vec![],
        };
    }

    let strategies = ["cheapest", "balanced", "priority", "reuse_first"];
    let mut outcomes = Vec::with_capacity(strategies.len());

    // First compute baseline ("cheapest") for savings comparison.
    let mut baseline_cost = 0u64;
    let mut baseline_fallbacks = 0u64;

    for (idx, strat) in strategies.iter().enumerate() {
        let mut day_used: BTreeMap<(u64, String), u32> = BTreeMap::new();
        let mut last_warm: BTreeMap<String, u64> = BTreeMap::new();
        let mut dist: BTreeMap<String, u64> = BTreeMap::new();
        let mut placed = 0u64;
        let mut reused = 0u64;
        let mut fallbacks = 0u64;
        let mut cost = 0u64;
        let mut avoided = 0u64;

        for ev in events {
            let day = ev.ts / 86400;
            let mut candidates: Vec<&ReplayAccountProfile> = accounts
                .iter()
                .filter(|a| {
                    let used = *day_used.get(&(day, a.name.clone())).unwrap_or(&0);
                    let usable = a.daily_limit.saturating_sub(a.reserve);
                    used < usable
                })
                .collect();

            if candidates.is_empty() {
                fallbacks += 1;
                continue;
            }

            let chosen = match *strat {
                "cheapest" => {
                    candidates.sort_by(|a, b| {
                        a.cost_cents
                            .cmp(&b.cost_cents)
                            .then_with(|| a.priority.cmp(&b.priority))
                    });
                    candidates[0]
                }
                "balanced" => {
                    candidates.sort_by(|a, b| {
                        let rem_a = a.daily_limit.saturating_sub(
                            *day_used.get(&(day, a.name.clone())).unwrap_or(&0) + a.reserve,
                        );
                        let rem_b = b.daily_limit.saturating_sub(
                            *day_used.get(&(day, b.name.clone())).unwrap_or(&0) + b.reserve,
                        );
                        let ratio_a = (rem_a as u64 * 1000) / a.daily_limit.max(1) as u64;
                        let ratio_b = (rem_b as u64 * 1000) / b.daily_limit.max(1) as u64;
                        ratio_b
                            .cmp(&ratio_a)
                            .then_with(|| a.cost_cents.cmp(&b.cost_cents))
                    });
                    candidates[0]
                }
                "priority" => {
                    candidates.sort_by_key(|a| a.priority);
                    candidates[0]
                }
                "reuse_first" => {
                    candidates.sort_by(|a, b| {
                        let warm_a = a.supports_reuse
                            && last_warm
                                .get(&a.name)
                                .is_some_and(|&t| ev.ts.saturating_sub(t) <= 600);
                        let warm_b = b.supports_reuse
                            && last_warm
                                .get(&b.name)
                                .is_some_and(|&t| ev.ts.saturating_sub(t) <= 600);
                        warm_b
                            .cmp(&warm_a)
                            .then_with(|| b.supports_reuse.cmp(&a.supports_reuse))
                            .then_with(|| a.cost_cents.cmp(&b.cost_cents))
                    });
                    candidates[0]
                }
                _ => candidates[0],
            };

            let is_warm_reuse = chosen.supports_reuse
                && last_warm
                    .get(&chosen.name)
                    .is_some_and(|&t| ev.ts.saturating_sub(t) <= 600);

            placed += 1;
            *dist.entry(chosen.name.clone()).or_default() += 1;
            last_warm.insert(chosen.name.clone(), ev.ts);

            if is_warm_reuse {
                reused += 1;
                avoided = avoided.saturating_add(chosen.cost_cents);
            } else {
                *day_used.entry((day, chosen.name.clone())).or_default() += 1;
                cost = cost.saturating_add(chosen.cost_cents);
            }
        }

        let max_util = accounts
            .iter()
            .map(|a| {
                let peak = day_used
                    .iter()
                    .filter(|((_, name), _)| name == &a.name)
                    .map(|(_, &u)| u)
                    .max()
                    .unwrap_or(0);
                if a.daily_limit > 0 {
                    ((peak as f64 / a.daily_limit as f64) * 1000.0).round() / 10.0
                } else {
                    0.0
                }
            })
            .fold(0.0f64, f64::max);

        if idx == 0 {
            baseline_cost = cost;
            baseline_fallbacks = fallbacks;
        }
        let savings_pct = if baseline_cost > 0 {
            (((baseline_cost as f64 - cost as f64) / baseline_cost as f64) * 1000.0).round() / 10.0
        } else {
            0.0
        };

        let rationale = match *strat {
            "cheapest" => "Minimizes per-start cost; drains lowest-cost accounts first.".into(),
            "balanced" => {
                "Spreads load by remaining quota ratio to prevent single-account exhaustion.".into()
            }
            "priority" => "Follows explicit Marketplace account priority order.".into(),
            "reuse_first" => {
                "Prefers warm reusable hosts within 10m idle window to cut billable starts.".into()
            }
            _ => String::new(),
        };

        outcomes.push(ReplayStrategyOutcome {
            strategy: (*strat).into(),
            placed,
            reused,
            fallbacks,
            estimated_cost_cents: cost,
            avoided_cost_cents: avoided,
            savings_vs_baseline_pct: savings_pct,
            max_utilization_pct: max_util,
            account_distribution: dist,
            recommended: false,
            rationale,
        });
    }

    // Pick best: fewest fallbacks first, then lowest estimated cost, then lowest max utilization.
    let best_idx = outcomes
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| {
            a.fallbacks
                .cmp(&b.fallbacks)
                .then_with(|| a.estimated_cost_cents.cmp(&b.estimated_cost_cents))
                .then_with(|| {
                    a.max_utilization_pct
                        .partial_cmp(&b.max_utilization_pct)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
        })
        .map(|(i, _)| i)
        .unwrap_or(0);

    outcomes[best_idx].recommended = true;
    let best = &outcomes[best_idx];
    let shadow = if best.strategy == "balanced" {
        Some("cheapest".into())
    } else {
        Some("balanced".into())
    };
    let expected_fallback_delta = best.fallbacks as i64 - baseline_fallbacks as i64;
    let summary = if events.is_empty() {
        format!(
            "No historical routing events yet; defaulting recommendation to '{}' with '{}' as shadow.",
            best.strategy,
            shadow.as_deref().unwrap_or("none")
        )
    } else {
        format!(
            "Replayed {} events: '{}' placed {}/{} jobs ({} reused, {} fallbacks, {}¢ est. cost, {:.1}% savings vs cheapest).",
            events.len(),
            best.strategy,
            best.placed,
            events.len(),
            best.reused,
            best.fallbacks,
            best.estimated_cost_cents,
            best.savings_vs_baseline_pct
        )
    };

    PolicyProposal {
        recommended_strategy: best.strategy.clone(),
        shadow_strategy: shadow,
        summary,
        expected_savings_pct: best.savings_vs_baseline_pct,
        expected_fallback_delta,
        strategies: outcomes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_prefers_reuse_when_bursty() {
        let events: Vec<RoutingEvent> = (0..10)
            .map(|i| RoutingEvent {
                ts: 1_700_000_000 + i * 60,
                kind: "reserve".into(),
                label: Some("linux-x64".into()),
                requested_account: None,
                chosen_account: Some("acct-a".into()),
                shadow_account: Some("acct-b".into()),
                strategy: "cheapest".into(),
                outcome: "placed".into(),
                reused: false,
                cost_cents: 5,
                latency_ms: 120,
                reason: None,
            })
            .collect();
        let profiles = vec![
            ReplayAccountProfile {
                name: "acct-a".into(),
                daily_limit: 5,
                reserve: 0,
                cost_cents: 5,
                priority: 10,
                supports_reuse: false,
            },
            ReplayAccountProfile {
                name: "acct-b".into(),
                daily_limit: 5,
                reserve: 0,
                cost_cents: 6,
                priority: 20,
                supports_reuse: true,
            },
        ];
        let proposal = replay_strategies(&events, &profiles);
        assert_eq!(proposal.recommended_strategy, "reuse_first");
        let reuse = proposal
            .strategies
            .iter()
            .find(|s| s.strategy == "reuse_first")
            .unwrap();
        assert_eq!(reuse.fallbacks, 0);
        assert_eq!(reuse.reused, 9);
        assert!(reuse.estimated_cost_cents < 50);

        let insights = analyze_events(&events);
        assert_eq!(insights.total_events, 10);
        assert_eq!(insights.shadow_divergence_pct, 100.0);
    }
}
