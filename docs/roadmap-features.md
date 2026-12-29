# Universal Compute & CI Orchestration Features

This document summarizes the platform capabilities implemented across the `0.9.x` through `1.1+` roadmap.

## 1. Cost-Aware Scheduling, Budgets & Trust Tiers (`src/runner/policy.rs`)

Runner configuration files support optional `budget_policy`, `scheduling`, and `trust` sections:

- **Budget guardrails**: `allow_overages`, `allow_paid_starts`, `unknown_cost` (`allow` | `deny`), and `monthly_budget_cents`.
- **Scheduling policies**: `lowest_cost`, `lowest_latency`, `balanced`, `priority`, `prefer_warm_hosts`, `bin_packing`, `spot_enabled`, and UTC capacity `windows`.
- **Trust-tier isolation**: Separate `internal` and `external` policies enforcing `microvm` or `vm` isolation, disabled host reuse, disabled secrets, and egress allowlists for untrusted workloads.
- **High availability primitives**: `CircuitBreaker` for automatic provider failover/recovery, `FencingState` for monotonic split-brain prevention, and hash-chained `append_audit` / `verify_audit` immutable logs.

## 2. External Provider Plugin Protocol (`ic plugin`)

External provider binaries named `ic-provider-<name>` communicate over JSON stdin/stdout using protocol version 1.

```bash
ic plugin init mycloud --dir ./plugins
ic plugin list
ic plugin check mycloud
ic plugin call mycloud discover --input '{}'
```

Supported lifecycle operations: `discover`, `capabilities`, `authenticate`, `quotas`, `images`, `create`, `inspect`, `exec`, `transfer`, `suspend`, `resume`, `snapshot`, `destroy`, `verify_cleanup`.

## 3. Proxmox VE & Bring-Your-Own SSH Hosts (`ic proxmox`, `ic ssh`)

- **Proxmox VE**: HTTPS-only API token authentication (`IC_PROXMOX_TOKEN_ID`, `IC_PROXMOX_TOKEN_SECRET`) for node status, listing QEMU/LXC guests, cloning templates, and destroying guests.
- **SSH Hosts**: Hardened SSH transport (`BatchMode=yes`, `StrictHostKeyChecking=yes`, `ClearAllForwardings=yes`) for OS/CPU/memory/runtime discovery (`ic ssh probe`), remote execution (`ic ssh exec`), and file copy (`ic ssh cp`).

## 4. Shared Build Caching (`ic cache`)

Supports `local`, `r2`, and `s3` backends with environment injection for `sccache`, Docker BuildKit, Cargo, npm, Go, and pip:

```bash
ic cache status --file runner.local.json
eval "$(ic cache env --file runner.local.json --shell)"
ic cache prune --file runner.local.json --dry-run
```

## 5. Additional CI Platforms (`ic ci`)

In addition to GitHub Actions, GitLab, Azure Pipelines, Buildkite, Jenkins, Forgejo, Gitea, and Woodpecker, `ic ci` supports:

- `circleci` (`IC_CIRCLECI_TOKEN`)
- `drone` (`IC_DRONE_RPC_SECRET`)
- `bitbucket` (`IC_BITBUCKET_TOKEN`)
- `teamcity` (`IC_TEAMCITY_TOKEN`)

## 6. Disposable Developer Workspaces & AI Agents (`ic workspace`, `ic agent`)

```bash
ic workspace create dev-main --os ubuntu --cpus 4 --memory-mib 8192
ic workspace fork dev-main dev-experiment
ic workspace suspend dev-main
ic workspace resume dev-main
ic workspace devcontainer --file .devcontainer/devcontainer.json
ic agent run --offline -- cargo test
```

## 7. Cost Analytics, Forecasting, Simulation & Benchmarking

```bash
ic cost --file runner.local.json --days 30 --recommendations
ic quota-forecast --file runner.local.json --horizon-days 7
ic simulate instantcompute-shared-linux-x64 20 --days 30 --compare-strategies
ic explain instantcompute-shared-linux-x64 --cpus 2 --memory-mib 4096 --external
ic benchmark --engine docker --image alpine:latest --iterations 3
```

## 8. Observability, Audit Logs, Notifications & Backups

```bash
ic top --file runner.local.json
ic backup --file runner.local.json --output ic-backup.json
ic audit verify --file audit.jsonl
ic audit tail --file audit.jsonl --lines 20
ic notify test --file runner.local.json --dry-run
```

## 9. Deployment Packaging (`packaging/`)

Generic deployment templates are provided in `packaging/`:

- `packaging/docker-compose.yml`
- `packaging/helm/` (Kubernetes Helm chart)
- `packaging/terraform/main.tf`
- `packaging/ansible/playbook.yml`
- `packaging/cloud-init/user-data.yaml`
- `packaging/nix/flake.nix`
