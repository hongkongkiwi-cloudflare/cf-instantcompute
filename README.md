# cf-instantcompute

[![CI](https://github.com/hongkongkiwi-cloudflare/cf-instantcompute/actions/workflows/ci.yml/badge.svg)](https://github.com/hongkongkiwi-cloudflare/cf-instantcompute/actions/workflows/ci.yml)

**Choose where a job runs before it spends a start.** `ic` is a Rust CLI and GitHub Action for routing work across authorized compute workspaces. Run it locally, or deploy the optional Cloudflare Worker when several repositories compete for the same capacity.

[Quick start](#quick-start) · [GitHub Actions](#github-actions) · [Cloudflare setup](docs/cloudflare.md) · [Ephemeral runners](docs/runners.md) · [Webhooks (optional)](docs/webhooks.md) · [Development](CONTRIBUTING.md)

Suppose a workspace includes 500 starts today and you keep 10 in reserve. At 489 starts, one more test job fits. At 490, the Action sends the job to `ubuntu-latest`. The CLI leaves an existing machine where it is, so you can still inspect it, download artifacts or delete it.

**Status** · Apple container has run live private GitHub jobs through the coordinator. Docker has run them in standalone and coordinated mode. Rootless Podman passed a two-guest isolation test. Windows x64 and macOS ARM64 passed runner bootstrap tests on GitHub-hosted VMs. Remote provider provisioning is experimental. GitHub-hosted runners remain available through the routing Action.

[Download binaries](https://github.com/hongkongkiwi-cloudflare/cf-instantcompute/releases) · [Install and operate an agent](docs/operations.md)

## Choose where a job runs

Use a local engine, a rented host or an existing cluster. Start with these read-only checks.

```sh
ic host probe
ic batch --file examples/kubernetes.json -- id
ic batch --file examples/incus.json -- id
```

The batch commands render plans offline. Submission requires `--submit`. The examples also block starts until you change their zero daily limits. Read [the backend guide](docs/platforms.md) for Kubernetes Jobs, Incus containers and VMs, Kata, gVisor, containerd, image profiles and provider recommendations. These new paths are experimental.

## Reuse a host across jobs

One rented machine can run jobs **sequentially** or **concurrently**. Each job starts in a new guest. For example, four slots serving three full batches can run 12 jobs on one provider start. Runtime and machine-size charges still apply.

Run `ic provider probe` to check local engine availability without launching a guest. For rented Linux hosts, choose automatic runtime selection or require an exact engine. See [host reuse and isolation](docs/reuse.md) and the [mixed pool example](examples/reuse.json).

## Choose an execution environment

| Need | Start here |
| --- | --- |
| Local Linux jobs with Apple container, Docker or Podman | [First local job](docs/operations.md#first-local-job) |
| A Linux microVM for each job | [Experimental Firecracker backend using Kata and KVM](docs/firecracker.md) |
| Shared queues, per-source priorities, rolling limits and dashboard controls | [Coordinator operations](docs/coordination.md) |
| Provider capabilities and verification status | [Coverage matrix](docs/provider-audit.md) |
| Lifecycle and restart tests | [Recovery checks](docs/certification.md) |

## GitLab, Azure Pipelines and other CI systems

[CI client setup](docs/ci.md) also covers experimental Forgejo, Gitea and Woodpecker sessions.

To start without a cloud account, [check the runner clients locally](docs/ci.md#test-without-ci-accounts). Use `ic init --local-only` to restrict a native runner file to local engines. The wizard enables this when you select a local engine.

Use [the CI guide](docs/ci.md) to prepare a local host. From any trusted checkout, run a command in a fresh Linux guest. The exit code goes back to the calling pipeline.

```sh
ic ci --file "$HOME/.config/instantcompute/ci.local.json" run --checkout -- cargo test --locked
```

Experimental GitLab, Azure and Buildkite launchers handle one job. The Jenkins launcher connects to a dedicated inbound node. Other CI systems can use the command above from an existing executor. Use [inventory and reconciliation](docs/operations.md#inventory-and-invoice-reconciliation) to compare native pools with provider lists and imported charges.

## Self-hosted runner pools

[Inspect quotas and set optional limits](docs/quotas.md). Use `ic quotas --signed-in` for existing InstaBox and Boat CLI sessions, or `ic quotas runner.local.json` for a configured fleet.

On macOS and Linux, start with `ic service wizard`. The [service guide](docs/operations.md#operate-from-one-binary) covers installation, diagnostics, signed upgrades and recovery. The optional [dashboard](docs/operations.md#pause-and-recover-a-coordinator) shows job status and spending and can pause new admissions.

Run standalone against a trusted private GitHub repository or connect to the optional Cloudflare coordinator. Start the Rust agent with `ic runner runner.local.json`. Give each account several pools under one start budget. For example, reserve two dedicated Linux VMs for builds and run four test containers on one shared VM. Windows x64 and macOS ARM64 have separate experimental labels and billing opt-ins. Shared mode is for trusted Linux workloads. The agent includes Apple container, Docker, Podman, InstaBox, Boat, E2B and Daytona adapters. Daily reservations can span pools and accounts.

[Set up the agent](docs/capacity.md) · [Mixed configuration](examples/runner.json) · [Provider and API coverage](docs/provider-audit.md)

## GitHub App runners

Install your own [InstantCompute GitHub App](docs/runners.md) once for trusted private repositories. Then request a fresh machine directly in your workflow.

```yaml
jobs:
  test:
    runs-on: instantcompute-medium
    steps:
      - uses: actions/checkout@v7
      - run: cargo test --locked
```

The coordinator receives a signed job event, checks capacity, registers a one-job runner and deletes its machine after completion. No preliminary routing job is required. For public repositories or automatic GitHub-hosted fallback use the [routing Action](#github-actions).

## Provider fleets and operations

For local Linux jobs, [build or import the guest image](docs/operations.md#choose-a-local-engine) and run `ic provider add auto` after `ic init`. It checks Apple container on Apple silicon, Firecracker, Kata, gVisor, Docker, Podman and nerdctl in order, then saves the selected engine and image digest. Apple runs Linux ARM64 guests. Native macOS jobs need a macOS runner.

Use [a local fleet](docs/fleet.md) for one Docker host, several authorized profiles or mixed providers. The optional helper exposes PandaCode’s 22-provider catalog. Use `ic-panda catalog` to see available routes, `ic fleet FILE --check` to check profiles and `ic fleet FILE --inventory` to compare visible capacity with the local journal. Support ranges from lifecycle operations to ephemeral CI. The generated helper is separate from InstantCompute. **This is a fork of PandaCode** (the optional helper). [PandaCode upstream](https://github.com/aicodeking/pandacode).

Use `ic setup --wrangler-config worker/wrangler.toml` for a deployment preview. Add `--pulumi-dir PATH` for an already configured independent infrastructure stack. Add `--apply` to approve both changes. Wrangler owns the Worker and Durable Object. Pulumi runs first after a successful dry run. Changes are not transactional. Configure credentials separately through [Cloudflare setup](docs/cloudflare.md) and [GitHub registration](docs/runners.md).

## Quick start

Use a recent Git with SHA-256 repository support. Install [stable Rust](https://rustup.rs/) and the [InstaBox CLI](https://instabox.sh/docs/quickstart). The latter is needed for machine commands. The router and API client can run on their own.

```sh
git clone --depth 1 https://github.com/hongkongkiwi-cloudflare/cf-instantcompute
cd cf-instantcompute
cargo install --locked --path .
ic --help
ic add primary IB_PRIMARY --runner instabox-medium --reserve 10
ic accounts
```

Set `IB_PRIMARY` in your shell using your secret manager. It should contain a [workspace API key](https://instabox.sh/docs/security/api-keys). The config stores the variable name only. Start with `machines:read` for routing. Use a separate key with the required write and deletion scopes for provisioning.

```sh
ic doctor
ic status
ic route --dry-run
ic route --runner --dry-run
```

These commands create no machines. For an offline check, leave the key unset and run `ic route --runner`. The last line on stdout should be `ubuntu-latest`.

**Before starting machines**, set the workspace's extra starts policy to **Blocked** in InstaBox Billing. The scheduler skips workspaces that allow paid extra starts, even when the next one is currently included. This protects against another client consuming the final start between the quota check and creation. Compute, storage, network and fallback runner charges can still apply. See [InstaBox limits](https://instabox.sh/docs/account/limits#starts).

## Run a command or keep a machine

```sh
# One disposable box. The command's exit status reaches your shell.
ic run --timeout 5m -- 'uname -a'

# Keep a named machine across commands.
ic create --name build-42
ic exec build-42 -- 'mkdir -p /tmp/project'
ic push build-42 . /tmp/project
ic exec build-42 -- 'cd /tmp/project && ls'
ic ssh build-42
ic delete build-42 --yes
```

| Task | Command |
| --- | --- |
| Show quota windows as one JSON object per account | `ic status` or `ic usage` |
| Choose a workspace | `ic route` |
| Keep a specific workspace | `ic --account primary run -- 'pwd'` |
| Inspect a machine | `ic get build-42` |
| Manage its lifecycle | `ic suspend build-42`, `ic resume build-42`, `ic stop build-42` |
| Copy files out | `ic pull build-42 /tmp/project ./artifacts` |
| Use any native CLI command | `ic --account primary native snapshot ls --json` |
| Call a JSON API endpoint | `ic --account primary api GET /v1/machines` |

`ic create --name NAME` waits for confirmation, prints provider JSON and records the name in a local ownership file next to the config. Use unique names across workspaces. On another computer, or for machines created outside `ic`, supply `--account`. Fork and snapshot sources must be pinned when using multiple workspaces. The wrapper does not replicate disks, secrets or snapshots.

For a write through `ic api`, supply a JSON body on stdin for POST, PATCH and PUT. Pass `--idempotency-key` for lifecycle changes and `--confirm-delete` for deletions that require confirmation. See the [upstream API schema](https://instabox.sh/docs/api-reference/openapi.yaml). **The `api` and `native` commands bypass routing and reservations.** Use them only with trusted arguments.

## GitHub Actions

Install the [InstaBox GitHub App](https://instabox.sh/docs/use-cases/ci) for the repository. Set the `IB_PRIMARY` Actions secret to a read-only workspace key. This example uses the [bundled pool](examples/pool.json) and needs no hosted coordinator.

```yaml
name: Tests
on: [push]
permissions:
  contents: read
jobs:
  route:
    runs-on: ubuntu-latest
    outputs:
      runner: ${{ steps.select.outputs.runner }}
    steps:
      - uses: hongkongkiwi-cloudflare/cf-instantcompute@main
        id: select
        env:
          IB_PRIMARY: ${{ secrets.IB_PRIMARY }}
  test:
    needs: route
    runs-on: ${{ needs.route.outputs.runner }}
    steps:
      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1
      - run: cargo test --locked
```

Pin the Action to a reviewed commit in production. The setup job consumes GitHub minutes. Local mode builds the Rust CLI from the Action checkout. [Hosted mode](docs/cloudflare.md) calls the Rust Worker directly, skips the build and supports GitHub OIDC.

**One decision covers one start.** A matrix of 20 jobs needs 20 decisions to account for every start. GitHub locks in the runner label before steps run. A quota change after selection may still leave the job queued. A native InstaBox label selects a machine size on the linked installation. Changing an API key does not rebind that installation. Use the [experimental controller](docs/runners.md) for direct workspace placement.

## Configure a pool

`ic add` writes to `~/.config/instantcompute/pool.json`. Set `IC_CONFIG` or use `--config` to choose another file. Here is an example with two independently addressable workspaces.

```json
{
  "strategy": "balanced",
  "pooling_approved": false,
  "accounts": [
    {"name": "primary", "provider": "instabox", "key_env": "IB_PRIMARY", "reserve": 10, "runner": "instabox-medium"},
    {"name": "builds", "provider": "instabox", "key_env": "IB_BUILDS", "reserve": 5}
  ]
}
```

With multiple accounts, routing requires `--account` or `IC_ACCOUNT` by default. Only enable `pooling_approved` for a pool your provider authorizes. [InstaBox terms §2(b)](https://instabox.sh/terms) restrict quota circumvention. The flag records your decision and grants no provider permissions. Configure each workspace once. Two keys for the same workspace share capacity.

### How a decision works

1. Read live usage from `GET /v1/usage`. Skip missing credentials, unhealthy responses, blocked starts and incomplete quota data.
2. Subtract pending reservations from minute, hour and day headroom. Subtract the configured reserve from the day. Any exhausted window rules the account out.
3. **Balanced** ranks accounts by their tightest remaining percentage. **Priority** picks the first eligible account. **Cheapest** currently breaks ties in config order because all eligible starts cost zero. It does not estimate runtime costs.
4. Runner requests consider only accounts with a unique configured runner label. If none fit, the Action returns its `fallback` input, defaulting to `ubuntu-latest`. A CLI compute request fails without starting anything.
5. A confirmed create rate refusal can try another approved workspace. A timeout or a failed test never triggers a second execution. Check `ic --account NAME native ls` after an ambiguous create.

## Which setup fits?

| Use case | Start here | What you operate |
| --- | --- | --- |
| Developer shell or a single build script | Local CLI | Config and environment variables |
| Native GitHub Actions with a fallback | Composite Action | One routing job |
| Shared capacity across repositories | [Worker and Durable Object](docs/cloudflare.md) | One Worker deployment per pool |
| A dedicated `runs-on: cf-instantcompute` label | [Ephemeral controller](docs/runners.md) | Worker, webhook and registration credentials |

Local routing is advisory. Only clients using the same Worker share reservations. A reservation lasts 60 seconds, so a recently consumed start may be counted twice briefly. Starts made outside the coordinator and delayed CI jobs can race. Keep the provider's billing policy in force.

## Project boundaries

This is an independent integration. It does not provide an InstaBox service or sell access to machines. The [shared Rust crate](core/src/lib.rs) owns placement decisions, the [CLI](src/main.rs) owns local execution and the [Worker](worker/src/lib.rs) owns shared reservations. See [adding a provider](CONTRIBUTING.md#adding-a-provider) for the extension points.
