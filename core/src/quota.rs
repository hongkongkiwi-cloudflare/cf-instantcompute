//! Rolling start windows. The caller serializes admission and persists timestamps.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct StartLimits(pub BTreeMap<u64, u32>);
#[derive(Serialize)]
pub struct WindowStatus {
    pub seconds: u64,
    pub limit: u32,
    pub used: usize,
    pub remaining: u32,
    pub retry_after_seconds: Option<u64>,
}
impl StartLimits {
    pub fn valid(&self) -> bool {
        self.0.keys().all(|s| *s > 0)
    }
    pub fn status(&self, log: &[u64], now: u64) -> Vec<WindowStatus> {
        self.0
            .iter()
            .map(|(&seconds, &limit)| {
                let active = &log[log.partition_point(|t| t.saturating_add(seconds) <= now)..];
                let used = active.len();
                let remaining = limit.saturating_sub(u32::try_from(used).unwrap_or(u32::MAX));
                let retry_after_seconds = (remaining == 0 && limit > 0).then(|| {
                    active[used - limit as usize]
                        .saturating_add(seconds)
                        .saturating_sub(now)
                });
                WindowStatus {
                    seconds,
                    limit,
                    used,
                    remaining,
                    retry_after_seconds,
                }
            })
            .collect()
    }
    pub fn allows(&self, log: &[u64], now: u64) -> bool {
        self.valid()
            && log.windows(2).all(|w| w[0] <= w[1])
            && log.last().is_none_or(|t| *t <= now)
            && self.status(log, now).iter().all(|v| v.remaining > 0)
    }
    pub fn record(&self, log: &mut Vec<u64>, now: u64) {
        let Some(&longest) = self.0.keys().next_back() else {
            log.clear();
            return;
        };
        log.retain(|t| t.saturating_add(longest) > now);
        log.push(now);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn independent_windows_survive_midnight() {
        let limits = StartLimits(BTreeMap::from([(60, 2), (3600, 3)]));
        let mut log = vec![];
        for t in [86340, 86399] {
            assert!(limits.allows(&log, t));
            limits.record(&mut log, t);
        }
        assert!(!limits.allows(&log, 86399));
        assert!(limits.allows(&log, 86400));
        limits.record(&mut log, 86400);
        assert!(!limits.allows(&log, 86500));
        assert_eq!(
            limits.status(&log, 86500)[1].retry_after_seconds,
            Some(3440)
        );
        assert!(limits.allows(&log, 89940));
        assert!(!limits.allows(&log, 86200));
    }
    #[test]
    fn optional_and_zero() {
        assert!(StartLimits::default().allows(&[], 0));
        assert!(!StartLimits(BTreeMap::from([(60, 0)])).allows(&[], 1));
        assert!(!StartLimits(BTreeMap::from([(0, 1)])).valid());
    }
}
