# One agent, mixed runner pools

Run `ic runner` on a trusted, always-on machine. Choose direct GitHub polling or the [GitHub App coordinator](runners.md) over outbound HTTPS. The Worker receives signed GitHub webhooks and generates just-in-time (JIT) registrations. The Rust binary manages machines, containers and cleanup. GitHub's own runner executes each job inside its guest. No PandaCode build or Kubernetes cluster is required for this path.

Use a private repo with trusted workflows. For standalone operation follow the next section. For coordinated operation update the Worker from the same checkout first. Set a random Worker secret `FLEET_TOKEN` of at least 32 bytes and give the agent the same value as `IC_FLEET_TOKEN`. Set `IC_COORDINATOR` to the HTTPS origin. Protect these values as deployment secrets. For agent-only provisioning, set the Worker `POOL` to `{"accounts":[]}`. Keep provider keys on the agent.

## Standalone GitHub mode

Add `"repository": "owner/private-repo"` at the top level of the local Docker example below. Set `IC_GITHUB_TOKEN` in the agent service environment. The token needs repository Actions read and Administration write for [job lookup](https://docs.github.com/en/rest/actions/workflow-jobs) and [JIT runner management](https://docs.github.com/en/rest/actions/self-hosted-runners). Use a dedicated credential scoped to one trusted private repository. Keep it out of job environments.

Run the same `ic runner runner.local.json` command. Specifying a repository selects direct mode even if a coordinator environment variable exists. No Worker, inbound port or GitHub App is required. Run a single agent per repository. Disable overlapping App routes. GitHub matches by label and can assign another eligible job to a registration.

The queue cache refreshes every 30 seconds and covers the first 100 queued and 100 in-progress runs and first 100 jobs per run. Busy repositories may hit API limits. Recovery checks GitHub's ephemeral registration by ID and cleans up when it disappears. Use the App for larger queues.

## Spending controls

Set `daily_budget_cents` at the root and a positive `start_cost_cents` on every pool. For example, 500 and 25 allow up to 20 equal reservations per UTC day across the file. Choose conservative estimates covering the full lifetime, including any minimum lease. Local containers count individually. Remote slots reuse an existing VM without another reservation. Reservations are persisted before launch and never refunded automatically.

For multiple agents using one Worker, set the private Worker variable `FLEET_BUDGET` to a JSON string such as

```json
{"daily_cents":500,"labels":{"instantcompute-shared-linux-x64":25,"instantcompute-linux-x64":60}}
```

This second limit charges each fleet claim (including reuse) and each new direct Worker runner reservation against one UTC daily ledger. Before upgrading, add a positive price for every allowed label, including direct labels such as `cf-instantcompute`. Missing and zero-priced labels cannot start jobs under this policy. Failed starts stay charged. The authenticated admin report includes the last recorded `spend.day` (Unix day) and `spend.used` in cents. This limit excludes CLI routing, external API use and independent standalone agents. Neither ledger measures invoices. Use provider billing controls too.

## Other native providers

See [Boat and E2B setup](operations.md#provider-recipes) for dedicated Linux snapshots and templates.

- `provider: "podman"` uses the Podman CLI with the same local image ID and shared Linux configuration. Verify rootless resource limits on the host.
- `provider: "daytona"` uses the REST API directly. Set account fields `key_env` and `snapshot` to the key variable and a trusted snapshot name. Use dedicated `instantcompute-linux-x64` pools only. The snapshot needs a working GitHub runner under /opt, /home, /data or /usr/local. Daytona receives the short-lived JIT config in a toolbox command, so protect provider logs. There is no live quota probe for this adapter. Use a small local limit and check provider auto-stop and deletion.

Podman and Daytona are experimental. See [local engine setup](operations.md#choose-a-local-engine) for Apple, Docker and automatic selection.

## Choose the isolation boundary

An **account** identifies one source of capacity and one start budget. A **pool** specifies the workflow label and how many machines may exist. A **slot** runs one ephemeral GitHub runner. Omitting `shared` gives every job a fresh VM. Setting `shared.slots` allows that many separate Linux containers per host. Shared labels are explicit. A dedicated request never moves into a shared container.

| Single workflow label | Where the job runs |
| --- | --- |
| `instantcompute-linux-x64` | Dedicated InstaBox CI VM |
| `instantcompute-windows-x64` | Dedicated InstaBox Windows VM with PowerShell |
| `instantcompute-macos-arm64` | Dedicated InstaBox Mac |
| `instantcompute-shared-linux-x64` | Docker or Podman on an existing host or Docker or on an on-demand InstaBox CI VM |
| `instantcompute-shared-linux-arm64` | Apple container, Docker or Podman with a Linux ARM64 image |

The [mixed example](../examples/runner.json) allows two dedicated VMs and one shared VM for four concurrent test jobs. Six simultaneous jobs can fit on three machines. All pools spend from the same ten-start UTC daily limit. No idle VMs are preallocated. For one dedicated runner per account, keep just the first pool and set `max_hosts` to 1.

### Try a local Docker host

Install Docker. Build the supplied image on the target architecture. From the repository root, with the coordinator and fleet credential set, run

```sh
cargo build --release --locked --bin ic
docker build -t ic-runner:local - < bridge/Dockerfile
image=$(docker image inspect ic-runner:local --format '{{.Id}}')
case "$(docker info --format '{{.Architecture}}')" in
  aarch64|arm64) arch=arm64 ;;
  x86_64|amd64) arch=x64 ;;
  *) exit 1 ;;
esac
umask 077
cat > runner.local.json <<JSON
{"agent":"builder","accounts":[
  {"name":"local","provider":"docker","daily_limit":20,"pools":[
    {"name":"tests","label":"instantcompute-shared-linux-$arch",
     "shared":{"slots":2,"image":"$image"}}
  ]}
]}
JSON
target/release/ic runner runner.local.json --check
target/release/ic runner runner.local.json
```

Use the exact label printed by `--check`. An x64 example follows.

```yaml
jobs:
  test:
    runs-on: instantcompute-shared-linux-x64
    timeout-minutes: 40
    permissions:
      contents: read
    steps:
      - run: cargo --version
```

The local engine stays up. Each container gets a new filesystem, non-root UID 1000, no added host mounts or Docker socket, all capabilities dropped and limits of 2 CPUs and 4 GiB. Docker and Podman request no new privileges and a PID limit of 512. Apple uses a separate Linux VM per guest and a per-user nproc limit of 512. Size the host for all slots plus host overhead. Docker and Podman containers can share a kernel and may reach the same network. Use a dedicated engine, restrict network access and keep jobs from different trust domains on separate deployments. Never run untrusted PR code here.

### Add on-demand VMs

Copy [runner.json](../examples/runner.json) to a private file. Set the named API key in the service environment. Replace the placeholder with a public, reviewed Linux x64 image built from [the Dockerfile](../bridge/Dockerfile) and pinned by GHCR digest. Remote shared hosts need Docker, access to GHCR and a plan supporting the requested machine size. The agent requests two vCPUs per slot rounded up to a power of two, at least four, and 2 GiB per vCPU. A failed request never silently changes platforms. For dedicated-only use, remove the shared pool.

These pool entries explicitly accept additional provider charges. Add only those the account owner approves.

```json
[
  {"name":"win","label":"instantcompute-windows-x64","accept_windows_license":true},
  {"name":"mac","label":"instantcompute-macos-arm64","accept_24h_minimum":true}
]
```

[Windows](https://instabox.sh/docs/machines/windows) incurs a license fee. [Mac leases](https://instabox.sh/docs/machines/macos) cost at least 24 hours even after deletion. A single short CI job may trigger that minimum. Neither charge is covered by the start counter. These guest paths are experimental. Run a supervised canary before depending on them.

### Budgets and recovery

- Up to 16 hosts per pool, 64 host controllers total and 16 slots per shared host. Docker uses one existing engine. Set top-level `pooling_approved` to true for multiple authorized accounts. One account can have several pools without that flag.
- Idle agents check the queue every ten seconds. Eligible pools compete for exact-label claims. Within one agent, reusable machines and lower configured prices take priority. See [placement](operations.md#placement). The agent tries to fill an existing shared VM in the same pool before opening another. It removes the VM when the last slot finishes unless an idle window is configured.
- A local container consumes one unit. A remote VM create attempt consumes one unit even if it fails. Additional jobs sharing that VM consume no extra starts. The agent also checks InstaBox minute, hour and day availability, daily reserve, zero quoted start price and `extraStarts=fail`. Usage is provider-reported. The local counter is shared only within this configuration. Run one controller per account and avoid simultaneous independent schedulers.
- Registration is requested after guest preparation. The one-hour lease includes setup. Shared VMs stop accepting jobs after 3,500 seconds and have a two-hour provider deletion deadline. Configure shorter workflow timeouts. A stopped agent cannot perform prompt cleanup.
- Stop the service, then run `ic runner runner.local.json --drain` before changing names, credentials, pools or slot counts. Restart after a crash with the same configuration and adjacent state files. Protect this directory. After a lost create response the agent searches provider inventory for the journal job name and random ownership marker. A unique match is cleaned up. Missing or ambiguous matches block that host for manual reconciliation. Losing the journal also loses the ownership proof. Check GitHub for queued jobs after a failed bootstrap. A job may need cancellation and rerun.
- `--check` is offline validation. It cannot verify permissions, capacity or guest compatibility. A legacy plaintext fleet token authorizes all labels. Prefer the scoped grants below. Use separate coordinators for separate trust domains. Collect redacted runner diagnostics externally before relying on ephemeral guests in production.

See [GitHub's ephemeral runner guidance](https://docs.github.com/en/actions/reference/runners/self-hosted-runners). This integration uses workflow job webhooks and REST JIT registration. GitHub's Actions Runner Controller is an alternative for Kubernetes deployments.

## Restrict an agent to a repository and pool

A Worker accepts either one legacy bearer as `FLEET_TOKEN` or a JSON object mapping SHA-256 hex digests of high-entropy bearers to arrays of grants. Store the JSON as a Worker secret. Give each agent only its own original bearer via `IC_FLEET_TOKEN`. Never put the bearer in a tracked file or command argument. For a credential already in the environment, generate the digest with `printf %s "$IC_FLEET_TOKEN" | shasum -a 256`.

```json
{
  "REPLACE_WITH_64_LOWERCASE_HEX_DIGITS": [
    {"repo":"owner/private","account":"local","label":"instantcompute-shared-linux-arm64","agent":"builder-local-tests-0-0"}
  ]
}
```

Each row grants one exact combination. The native agent identifier uses `AGENT-ACCOUNT-POOL-HOSTINDEX-SLOTINDEX`, with both indexes starting at zero. The optional bridge sends its configured agent name verbatim. Include every authorized slot. Demand and claim filter by repository. Registration, status and deletion also check the original assignment. No wildcards are supported. Keep the GitHub App repository allowlist and runner groups restricted separately.

Drain existing work before changing grants. Deploy compatible Worker code first, then replace the secret. Verify an authorized demand request and a forbidden account before enabling new jobs. Keep an independent rollback credential in private storage.

### Zero paid runner starts

Set `FLEET_BUDGET` to a JSON string like the following to permit only explicitly free runner labels. Only grant those labels to known local agents. Never include a label eligible for paid placement. A label listed both as free and priced is rejected.

```json
{"daily_cents":0,"free_labels":["instantcompute-shared-linux-arm64"],"labels":{}}
```

### Enrol a dedicated desktop pool

Each example assumes a fresh configuration and explicitly accepts provider charges. Only use a flag after approving those terms. Existing mixed configurations can add the pool entries above directly.

```sh
ic provider add instabox --key-env IB_WINDOWS --platform windows-x64 --accept-windows-license
ic provider add instabox --key-env IB_MAC --platform macos-arm64 --accept-24h-minimum
```
