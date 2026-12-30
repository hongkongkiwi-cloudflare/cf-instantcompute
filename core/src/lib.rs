//! Shared, deterministic routing. Provider credentials never enter the scheduler.
pub mod marketplace;
pub mod presets;
mod quota;
pub mod telemetry;
pub use quota::StartLimits;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    pub name: String,
    pub key_env: String,
    #[serde(default)]
    pub provider: Provider,
    #[serde(default)]
    pub reserve: u32,
    #[serde(default)]
    pub runner: Option<String>,
}
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    #[default]
    Instabox,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Pool {
    pub accounts: Vec<Account>,
    #[serde(default)]
    pub strategy: Strategy,
    #[serde(default)]
    pub pooling_approved: bool,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Strategy {
    #[default]
    Balanced,
    Priority,
    Cheapest,
}
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct Window {
    pub window: String,
    pub included: u32,
    pub used: u32,
}
#[derive(Debug, Deserialize, Serialize, Clone, PartialEq, Eq)]
pub struct MachineSpec {
    pub vcpus: u32,
    #[serde(rename = "memMiB")]
    pub mem_mib: u32,
}
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct Capacity {
    pub windows: Vec<Window>,
    #[serde(rename = "nextStartUSD")]
    pub price: Option<f64>,
    #[serde(rename = "extraStarts")]
    pub extras: String,
    #[serde(default)]
    pub machines: Option<u32>,
    #[serde(default, rename = "maxMachines")]
    pub max_machines: Option<u32>,
    #[serde(default, rename = "machineSpecs")]
    pub machine_specs: Vec<MachineSpec>,
}
impl Provider {
    pub fn endpoint(self, resource: &str) -> String {
        match self {
            Self::Instabox => format!("https://api.instabox.sh/v1/{resource}"),
        }
    }
    pub fn capacity(self, v: &Value) -> Option<Capacity> {
        match self {
            Self::Instabox => {
                let mut cap: Capacity =
                    serde_json::from_value(v.pointer("/cost/starts")?.clone()).ok()?;
                cap.machines = v
                    .get("machines")
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok());
                let max_machines_unlimited = v
                    .pointer("/limits/unlimited")
                    .and_then(Value::as_array)
                    .is_some_and(|arr| arr.iter().any(|x| x.as_str() == Some("maxMachines")));
                if !max_machines_unlimited {
                    cap.max_machines = v
                        .pointer("/limits/maxMachines")
                        .and_then(Value::as_u64)
                        .and_then(|n| u32::try_from(n).ok());
                }
                if let Some(specs) = v
                    .pointer("/limits/machineSpecs")
                    .and_then(|s| serde_json::from_value::<Vec<MachineSpec>>(s.clone()).ok())
                    .filter(|s| !s.is_empty())
                {
                    cap.machine_specs = specs;
                } else if let Some(spec) = v
                    .pointer("/limits/machineSpec")
                    .and_then(|s| serde_json::from_value::<MachineSpec>(s.clone()).ok())
                {
                    cap.machine_specs = vec![spec];
                }
                Some(cap)
            }
        }
    }
}
impl Capacity {
    pub fn supports_spec(&self, vcpus: Option<u32>, mem_mib: Option<u32>) -> bool {
        if (vcpus.is_none() && mem_mib.is_none()) || self.machine_specs.is_empty() {
            return true;
        }
        self.machine_specs
            .iter()
            .any(|s| vcpus.is_none_or(|c| s.vcpus == c) && mem_mib.is_none_or(|m| s.mem_mib == m))
    }
    pub fn score(&self, reserve: u32, pending: u32) -> Option<u64> {
        // Never rely solely on a price check. Concurrent clients could spend after it.
        if self.extras != "fail" || self.price != Some(0.) {
            return None;
        }
        if let (Some(used), Some(max)) = (self.machines, self.max_machines) {
            let left = max.checked_sub(used)?.checked_sub(pending)?;
            if left == 0 {
                return None;
            }
        }
        let mut score = 1_000_000;
        for (name, required) in [("minute", false), ("hour", true), ("day", true)] {
            let Some(w) = self.windows.iter().find(|w| w.window == name) else {
                if required {
                    return None;
                }
                continue;
            };
            let left = w
                .included
                .checked_sub(w.used)?
                .checked_sub(pending)?
                .checked_sub(if name == "day" { reserve } else { 0 })?;
            if left == 0 || w.included == 0 {
                return None;
            }
            score = score.min(u64::from(left) * 1_000_000 / u64::from(w.included));
        }
        Some(score)
    }
}
#[derive(Default, Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Filter {
    pub account: Option<String>,
    #[serde(default)]
    pub runner: bool,
    #[serde(default)]
    pub exclude: Vec<String>,
    #[serde(default)]
    pub vcpus: Option<u32>,
    #[serde(default, rename = "memMiB")]
    pub mem_mib: Option<u32>,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Lease {
    pub account: String,
    pub expires: u64,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Choice {
    pub account: String,
    pub runner: Option<String>,
}

/// Only the outbound runner agent may claim these platform-specific jobs.
pub fn managed_label(label: &str) -> bool {
    (valid_label(label)
        && (label.starts_with("instantcompute-pool-")
            || label.starts_with("instantcompute-shared-pool-"))
        && (label.ends_with("-x64") || label.ends_with("-arm64")))
        || matches!(
            label,
            "instantcompute-linux-x64"
                | "instantcompute-linux-arm64"
                | "instantcompute-shared-linux-x64"
                | "instantcompute-shared-linux-arm64"
                | "instantcompute-macos-arm64"
                | "instantcompute-windows-x64"
        )
}
pub fn valid_label(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 100
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
}
impl Pool {
    pub fn validate(&self) -> Result<(), &'static str> {
        for (i, a) in self.accounts.iter().enumerate() {
            if !valid_label(&a.name)
                || !valid_label(&a.key_env)
                || a.runner.as_deref().is_some_and(|r| !valid_label(r))
            {
                return Err("invalid account, key variable or runner label");
            }
            if self.accounts[..i].iter().any(|b| {
                b.name == a.name
                    || b.key_env == a.key_env
                    || a.runner.is_some() && a.runner == b.runner
            }) {
                return Err("duplicate account, key variable or runner label");
            }
        }
        Ok(())
    }
    pub fn select(
        &self,
        filter: &Filter,
        usage: &[Option<Capacity>],
        leases: &[Lease],
    ) -> Option<Choice> {
        if self.accounts.len() > 1 && !self.pooling_approved && filter.account.is_none() {
            return None;
        }
        let mut best = None;
        let mut high = None;
        for (a, c) in self.accounts.iter().zip(usage) {
            if filter.account.as_ref().is_some_and(|v| v != &a.name)
                || filter.exclude.contains(&a.name)
                || filter.runner && a.runner.is_none()
            {
                continue;
            }
            let pending = leases.iter().filter(|l| l.account == a.name).count() as u32;
            let Some(cap) = c.as_ref() else {
                continue;
            };
            if !cap.supports_spec(filter.vcpus, filter.mem_mib) {
                continue;
            }
            let Some(score) = cap.score(a.reserve, pending) else {
                continue;
            };
            // Only included starts qualify, so cheapest ties break in config order.
            if high.is_none() || matches!(self.strategy, Strategy::Balanced) && Some(score) > high {
                high = Some(score);
                best = Some(Choice {
                    account: a.name.clone(),
                    runner: a.runner.clone(),
                })
            }
        }
        best
    }
}
