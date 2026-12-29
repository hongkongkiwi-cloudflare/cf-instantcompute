//! OpenBot-style service marketplace catalog, multi-account bindings, and routing overrides.
use crate::{Account, Pool, Provider, Strategy, valid_label};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServiceCategory {
    Compute,
    SelfHosted,
    CiPlatform,
    Cache,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceField {
    pub name: String,
    pub label: String,
    pub kind: String,
    pub required: bool,
    pub placeholder: String,
    pub secret_env: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogService {
    pub id: String,
    pub name: String,
    pub category: ServiceCategory,
    pub summary: String,
    pub capabilities: Vec<String>,
    pub multi_account: bool,
    pub supports_direct_pool: bool,
    pub default_key_env: Option<String>,
    pub default_endpoint: Option<String>,
    pub fields: Vec<ServiceField>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServiceAccount {
    pub id: String,
    pub service: String,
    pub label: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub key_env: Option<String>,
    #[serde(default)]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub runner: Option<String>,
    #[serde(default)]
    pub reserve: u32,
    #[serde(default = "default_priority")]
    pub priority: u32,
    #[serde(default = "default_weight")]
    pub weight: u32,
    #[serde(default)]
    pub daily_limit: Option<u32>,
    #[serde(default)]
    pub cost_cents: Option<u64>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub config: Value,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub updated_at: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RoutingOverride {
    #[serde(default)]
    pub strategy: Option<Strategy>,
    #[serde(default)]
    pub shadow_strategy: Option<Strategy>,
    #[serde(default)]
    pub pooling_approved: Option<bool>,
    #[serde(default)]
    pub fallback_order: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MarketplaceState {
    #[serde(default)]
    pub accounts: Vec<ServiceAccount>,
    #[serde(default)]
    pub routing_override: RoutingOverride,
}

fn default_true() -> bool {
    true
}
fn default_priority() -> u32 {
    100
}
fn default_weight() -> u32 {
    100
}

pub fn builtin_catalog() -> Vec<CatalogService> {
    vec![
        CatalogService {
            id: "instabox".into(),
            name: "InstaBox Cloud".into(),
            category: ServiceCategory::Compute,
            summary: "Managed microVMs with snapshots, quota APIs, and multi-account pooling.".into(),
            capabilities: vec!["microvm".into(), "snapshots".into(), "usage-api".into(), "pooling".into()],
            multi_account: true,
            supports_direct_pool: true,
            default_key_env: Some("IB_PRIMARY".into()),
            default_endpoint: Some("https://api.instabox.sh/v1".into()),
            fields: vec![
                ServiceField {
                    name: "key_env".into(),
                    label: "API Key Secret Name".into(),
                    kind: "text".into(),
                    required: true,
                    placeholder: "IB_SECONDARY".into(),
                    secret_env: true,
                },
                ServiceField {
                    name: "runner".into(),
                    label: "Runner Label (optional)".into(),
                    kind: "text".into(),
                    required: false,
                    placeholder: "instabox-medium".into(),
                    secret_env: false,
                },
            ],
        },
        CatalogService {
            id: "boat".into(),
            name: "Boat Compute".into(),
            category: ServiceCategory::Compute,
            summary: "Dedicated and shared cloud compute hosts with fast container starts.".into(),
            capabilities: vec!["containers".into(), "shared-reuse".into(), "billing".into()],
            multi_account: true,
            supports_direct_pool: false,
            default_key_env: Some("BOAT_API_KEY".into()),
            default_endpoint: None,
            fields: vec![
                ServiceField {
                    name: "key_env".into(),
                    label: "API Key Secret Name".into(),
                    kind: "text".into(),
                    required: true,
                    placeholder: "BOAT_API_KEY".into(),
                    secret_env: true,
                },
            ],
        },
        CatalogService {
            id: "e2b".into(),
            name: "E2B Sandboxes".into(),
            category: ServiceCategory::Compute,
            summary: "Fast ephemeral cloud sandboxes ideal for untrusted CI and AI agent runs.".into(),
            capabilities: vec!["microvm".into(), "fast-boot".into(), "ephemeral".into()],
            multi_account: true,
            supports_direct_pool: false,
            default_key_env: Some("E2B_API_KEY".into()),
            default_endpoint: Some("https://api.e2b.dev".into()),
            fields: vec![
                ServiceField {
                    name: "key_env".into(),
                    label: "API Key Secret Name".into(),
                    kind: "text".into(),
                    required: true,
                    placeholder: "E2B_API_KEY".into(),
                    secret_env: true,
                },
            ],
        },
        CatalogService {
            id: "daytona".into(),
            name: "Daytona Workspaces".into(),
            category: ServiceCategory::Compute,
            summary: "Developer and CI workspaces with persistent snapshots and multi-org accounts.".into(),
            capabilities: vec!["workspaces".into(), "snapshots".into(), "ci".into()],
            multi_account: true,
            supports_direct_pool: false,
            default_key_env: Some("DAYTONA_API_KEY".into()),
            default_endpoint: None,
            fields: vec![
                ServiceField {
                    name: "key_env".into(),
                    label: "API Key Secret Name".into(),
                    kind: "text".into(),
                    required: true,
                    placeholder: "DAYTONA_API_KEY".into(),
                    secret_env: true,
                },
                ServiceField {
                    name: "endpoint".into(),
                    label: "API Base URL".into(),
                    kind: "url".into(),
                    required: false,
                    placeholder: "https://app.daytona.io/api".into(),
                    secret_env: false,
                },
            ],
        },
        CatalogService {
            id: "proxmox".into(),
            name: "Proxmox VE".into(),
            category: ServiceCategory::SelfHosted,
            summary: "Self-hosted QEMU/LXC clusters routed via HTTPS API tokens.".into(),
            capabilities: vec!["qemu".into(), "lxc".into(), "self-hosted".into(), "cloning".into()],
            multi_account: true,
            supports_direct_pool: false,
            default_key_env: Some("IC_PROXMOX_TOKEN_SECRET".into()),
            default_endpoint: Some("https://pve.internal:8006".into()),
            fields: vec![
                ServiceField {
                    name: "endpoint".into(),
                    label: "Proxmox API URL".into(),
                    kind: "url".into(),
                    required: true,
                    placeholder: "https://pve.internal:8006".into(),
                    secret_env: false,
                },
                ServiceField {
                    name: "key_env".into(),
                    label: "Token Secret Name".into(),
                    kind: "text".into(),
                    required: true,
                    placeholder: "IC_PROXMOX_TOKEN_SECRET".into(),
                    secret_env: true,
                },
            ],
        },
        CatalogService {
            id: "ssh".into(),
            name: "BYO SSH Host".into(),
            category: ServiceCategory::SelfHosted,
            summary: "Bring-your-own Linux, macOS, or bare-metal servers over hardened SSH.".into(),
            capabilities: vec!["bare-metal".into(), "self-hosted".into(), "docker".into(), "podman".into()],
            multi_account: true,
            supports_direct_pool: false,
            default_key_env: None,
            default_endpoint: Some("ssh://runner@host.internal:22".into()),
            fields: vec![
                ServiceField {
                    name: "endpoint".into(),
                    label: "SSH Target".into(),
                    kind: "text".into(),
                    required: true,
                    placeholder: "ssh://runner@10.0.0.12:22".into(),
                    secret_env: false,
                },
            ],
        },
        CatalogService {
            id: "local".into(),
            name: "Local Fleet Agent".into(),
            category: ServiceCategory::SelfHosted,
            summary: "Run jobs on local Apple container, Docker, Podman, Firecracker, Kubernetes, or Incus.".into(),
            capabilities: vec!["apple-container".into(), "docker".into(), "podman".into(), "firecracker".into(), "k8s".into()],
            multi_account: true,
            supports_direct_pool: false,
            default_key_env: None,
            default_endpoint: None,
            fields: vec![
                ServiceField {
                    name: "runner".into(),
                    label: "Fleet Agent / Label".into(),
                    kind: "text".into(),
                    required: false,
                    placeholder: "instantcompute-shared-linux-x64".into(),
                    secret_env: false,
                },
            ],
        },
        CatalogService {
            id: "github".into(),
            name: "GitHub Actions".into(),
            category: ServiceCategory::CiPlatform,
            summary: "Route workflow_job webhooks or Action calls without needing a GitHub Bot.".into(),
            capabilities: vec!["webhooks".into(), "oidc".into(), "ephemeral-runners".into()],
            multi_account: true,
            supports_direct_pool: false,
            default_key_env: Some("WEBHOOK_SECRET".into()),
            default_endpoint: Some("https://api.github.com".into()),
            fields: vec![
                ServiceField {
                    name: "key_env".into(),
                    label: "Webhook / Token Secret Name".into(),
                    kind: "text".into(),
                    required: false,
                    placeholder: "WEBHOOK_SECRET".into(),
                    secret_env: true,
                },
            ],
        },
        CatalogService {
            id: "gitlab".into(),
            name: "GitLab CI".into(),
            category: ServiceCategory::CiPlatform,
            summary: "Custom executor and pipeline webhook integration for GitLab projects.".into(),
            capabilities: vec!["webhooks".into(), "custom-executor".into()],
            multi_account: true,
            supports_direct_pool: false,
            default_key_env: Some("GITLAB_WEBHOOK_TOKEN".into()),
            default_endpoint: Some("https://gitlab.com".into()),
            fields: vec![
                ServiceField {
                    name: "key_env".into(),
                    label: "Webhook Token Secret Name".into(),
                    kind: "text".into(),
                    required: false,
                    placeholder: "GITLAB_WEBHOOK_TOKEN".into(),
                    secret_env: true,
                },
            ],
        },
        CatalogService {
            id: "buildkite".into(),
            name: "Buildkite".into(),
            category: ServiceCategory::CiPlatform,
            summary: "Elastic ephemeral Buildkite agents triggered by job webhooks.".into(),
            capabilities: vec!["webhooks".into(), "elastic-agents".into()],
            multi_account: true,
            supports_direct_pool: false,
            default_key_env: Some("BUILDKITE_WEBHOOK_TOKEN".into()),
            default_endpoint: None,
            fields: vec![
                ServiceField {
                    name: "key_env".into(),
                    label: "Webhook Token Secret Name".into(),
                    kind: "text".into(),
                    required: false,
                    placeholder: "BUILDKITE_WEBHOOK_TOKEN".into(),
                    secret_env: true,
                },
            ],
        },
        CatalogService {
            id: "r2_cache".into(),
            name: "Shared Build Cache (R2 / S3)".into(),
            category: ServiceCategory::Cache,
            summary: "Shared sccache, BuildKit, Cargo, npm, and Go cache across all routed runners.".into(),
            capabilities: vec!["sccache".into(), "buildkit".into(), "r2".into(), "s3".into()],
            multi_account: true,
            supports_direct_pool: false,
            default_key_env: Some("R2_ACCESS_KEY_ID".into()),
            default_endpoint: None,
            fields: vec![
                ServiceField {
                    name: "endpoint".into(),
                    label: "Bucket / Endpoint URL".into(),
                    kind: "url".into(),
                    required: true,
                    placeholder: "https://<account>.r2.cloudflarestorage.com/ic-cache".into(),
                    secret_env: false,
                },
                ServiceField {
                    name: "key_env".into(),
                    label: "Credential Secret Name".into(),
                    kind: "text".into(),
                    required: false,
                    placeholder: "R2_ACCESS_KEY_ID".into(),
                    secret_env: true,
                },
            ],
        },
    ]
}

pub fn valid_env_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        && name
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_uppercase() || b == b'_')
}

impl ServiceAccount {
    pub fn validate(&self) -> Result<(), String> {
        if !valid_label(&self.id) {
            return Err(format!("invalid account id '{}'", self.id));
        }
        let catalog = builtin_catalog();
        if !catalog.iter().any(|c| c.id == self.service) {
            return Err(format!("unknown marketplace service '{}'", self.service));
        }
        if self.label.trim().is_empty() || self.label.len() > 80 {
            return Err("account label must be 1..80 characters".into());
        }
        if let Some(ref key_env) = self.key_env
            && !key_env.is_empty()
            && !valid_env_name(key_env)
        {
            return Err(
                "key_env must be an uppercase environment variable name (e.g. IB_SECONDARY), never a raw secret"
                    .into(),
            );
        }
        if let Some(ref runner) = self.runner
            && !runner.is_empty()
            && !valid_label(runner)
        {
            return Err(format!("invalid runner label '{}'", runner));
        }
        Ok(())
    }
}

impl MarketplaceState {
    pub fn upsert(&mut self, mut acct: ServiceAccount, now_sec: u64) -> Result<(), String> {
        acct.validate()?;
        if let Some(existing) = self.accounts.iter_mut().find(|a| a.id == acct.id) {
            acct.created_at = existing.created_at;
            acct.updated_at = now_sec;
            *existing = acct;
        } else {
            acct.created_at = now_sec;
            acct.updated_at = now_sec;
            self.accounts.push(acct);
        }
        self.accounts
            .sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| a.id.cmp(&b.id)));
        Ok(())
    }

    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.accounts.len();
        self.accounts.retain(|a| a.id != id);
        self.accounts.len() != before
    }

    pub fn set_enabled(&mut self, id: &str, enabled: bool, now_sec: u64) -> bool {
        if let Some(a) = self.accounts.iter_mut().find(|a| a.id == id) {
            a.enabled = enabled;
            a.updated_at = now_sec;
            true
        } else {
            false
        }
    }

    /// Merge enabled direct-pool marketplace accounts and routing overrides into the effective Pool.
    pub fn effective_pool(&self, base: &Pool) -> Pool {
        let mut out = base.clone();
        if let Some(strategy) = self.routing_override.strategy {
            out.strategy = strategy;
        }
        if let Some(pooling) = self.routing_override.pooling_approved {
            out.pooling_approved = pooling;
        }

        let mut seen_names: BTreeSet<String> =
            out.accounts.iter().map(|a| a.name.clone()).collect();
        let mut seen_keys: BTreeSet<String> =
            out.accounts.iter().map(|a| a.key_env.clone()).collect();
        let mut seen_runners: BTreeSet<String> = out
            .accounts
            .iter()
            .filter_map(|a| a.runner.clone())
            .collect();

        // Apply enabled InstaBox marketplace accounts into the live routing pool.
        let mut sorted: Vec<&ServiceAccount> = self
            .accounts
            .iter()
            .filter(|a| a.enabled && a.service == "instabox")
            .collect();
        sorted.sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| a.id.cmp(&b.id)));

        for acct in sorted {
            let Some(key_env) = acct.key_env.as_ref().filter(|k| !k.is_empty()) else {
                continue;
            };
            if seen_names.contains(&acct.id) || seen_keys.contains(key_env) {
                continue;
            }
            let runner = acct
                .runner
                .clone()
                .filter(|r| !r.is_empty() && !seen_runners.contains(r));
            seen_names.insert(acct.id.clone());
            seen_keys.insert(key_env.clone());
            if let Some(ref r) = runner {
                seen_runners.insert(r.clone());
            }
            out.accounts.push(Account {
                name: acct.id.clone(),
                key_env: key_env.clone(),
                provider: Provider::Instabox,
                reserve: acct.reserve,
                runner,
            });
        }

        // Apply explicit fallback ordering if configured.
        if !self.routing_override.fallback_order.is_empty() {
            let order = &self.routing_override.fallback_order;
            out.accounts.sort_by_key(|a| {
                order
                    .iter()
                    .position(|n| n == &a.name)
                    .unwrap_or(usize::MAX)
            });
        }

        // If user added multiple accounts via marketplace, auto-approve pooling unless explicitly denied.
        if out.accounts.len() > 1
            && self.routing_override.pooling_approved.is_none()
            && !self.accounts.is_empty()
        {
            out.pooling_approved = true;
        }

        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marketplace_merges_multiple_accounts_into_pool() {
        let base = Pool {
            accounts: vec![Account {
                name: "primary".into(),
                key_env: "IB_PRIMARY".into(),
                provider: Provider::Instabox,
                reserve: 10,
                runner: Some("instabox-medium".into()),
            }],
            strategy: Strategy::Cheapest,
            pooling_approved: false,
        };
        let mut mp = MarketplaceState::default();
        mp.upsert(
            ServiceAccount {
                id: "ib-burst".into(),
                service: "instabox".into(),
                label: "InstaBox Burst".into(),
                enabled: true,
                key_env: Some("IB_BURST".into()),
                endpoint: None,
                runner: Some("instabox-burst".into()),
                reserve: 5,
                priority: 50,
                weight: 100,
                daily_limit: Some(200),
                cost_cents: Some(2),
                tags: vec!["burst".into()],
                config: Value::Null,
                created_at: 0,
                updated_at: 0,
            },
            1000,
        )
        .unwrap();
        mp.routing_override.strategy = Some(Strategy::Balanced);

        let merged = mp.effective_pool(&base);
        assert_eq!(merged.accounts.len(), 2);
        assert_eq!(merged.strategy, Strategy::Balanced);
        assert!(merged.pooling_approved);
        assert!(merged.validate().is_ok());
    }

    #[test]
    fn marketplace_rejects_raw_secret_in_key_env() {
        let acct = ServiceAccount {
            id: "bad-acct".into(),
            service: "instabox".into(),
            label: "Bad".into(),
            enabled: true,
            key_env: Some("sk_live_1234567890".into()),
            endpoint: None,
            runner: None,
            reserve: 0,
            priority: 100,
            weight: 100,
            daily_limit: None,
            cost_cents: None,
            tags: vec![],
            config: Value::Null,
            created_at: 0,
            updated_at: 0,
        };
        assert!(acct.validate().is_err());
    }
}
