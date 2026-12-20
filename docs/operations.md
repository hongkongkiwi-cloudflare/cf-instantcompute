# Operating a runner

## Choose a coordinator

One trusted private GitHub repository can use a single always-on agent with `repository` set in its JSON. It polls GitHub directly and needs no public URL. Keep one agent per repository in this mode.

Use the [Cloudflare coordinator](runners.md) when several repositories or agents share the queue. Agents make outbound HTTPS requests. The Worker can also provision its original InstaBox labels without an agent. Managed pool labels require a running agent. A sleeping laptop cannot supply local capacity.

## First local job

Install the matching [release](https://github.com/hongkongkiwi-cloudflare/cf-instantcompute/releases) or build with `cargo install --locked --path .`. Verify downloaded archives against the release's SHA256SUMS before extraction. Checksums detect corrupted files and require a trusted release source. The release includes a Homebrew formula and Scoop manifest. Download the formula into a local tap or install the downloaded Scoop manifest with `scoop install ./ic.json`.

### Choose a local engine

On an Apple silicon Mac with Apple’s `container` CLI, build the Linux guest from the repository root.

```sh
container system start
container build -f bridge/Dockerfile -t ic-runner:local bridge
```

If you already built the image in Docker, import it with `docker save ic-runner:local | container image load`. For Docker or Podman alone, use `docker build -t ic-runner:local - <bridge/Dockerfile` or `podman build -t ic-runner:local - <bridge/Dockerfile`.

Initialize a private configuration. The wizard also accepts `auto` as its default source.

```sh
mkdir -p "$HOME/.config/instantcompute"
cd "$HOME/.config/instantcompute"
umask 077
ic init --repository OWNER/PRIVATE_REPO
ic provider list
ic provider add auto --daily-limit 5
ic serve --check
```

At enrollment, `auto` tries Apple on Apple silicon, Kata Firecracker on Linux, Kata, gVisor, Docker, Podman, then nerdctl. It needs a running engine with a local Linux runner image. Select an engine explicitly with [host register](platforms.md#enroll-a-host). The agent stores the engine and image digest. Apple’s CLI uses the local tag, so the agent checks its digest before claiming and verifies the actual guest before handing over registration. A tag change requires an explicit configuration update. Drain before changing engines so cleanup still reaches the original guests. For ongoing failover, configure separate eligible sources with independent limits and names. The agent never silently moves a claimed job to another engine.

Apple guests run Linux ARM64 jobs. Native macOS builds such as Xcode require a macOS runner. Keep the host awake with the selected engine running and on the service PATH.

For coordinated mode omit `--repository` when initializing. Set [the appropriate service credentials](capacity.md) and use the label from the check in a trusted workflow. Run `ic serve` in the foreground. No guest starts until work arrives. To inspect the journal or wait for completion after stopping the poller, run

```sh
ic report
ic report --prometheus
ic serve --drain
```

Use a separate configuration directory per deployment. The agent holds exclusive locks. Keep names and credentials stable while draining. Never put a production config or service environment in the public checkout.

## Provider recipes

Use one command below on an initialized account-free configuration. Adding further sources requires the appropriate authorization and top-level `pooling_approved`. The CLI stores key variable names. Set their values in the service environment.

```sh
ic provider add instabox --key-env IB_PRIMARY
ic provider add boat --key-env BOAT_API_KEY --snapshot clean-runner
ic provider add e2b --key-env E2B_API_KEY --snapshot template-id
ic provider add daytona --key-env DAYTONA_API_KEY --snapshot clean-runner
```

Start limits are optional. See [quota configuration](quotas.md). Each sandbox needs a trusted Linux x64 image with the unpacked GitHub runner and dependencies in /opt/actions-runner, no existing registration and no baked secrets. Verify permissions and outbound networking before enabling jobs.

- [Boat](https://docs.boat.dev/api/v1.md) uses the boat.dev compatibility API, saved snapshots, account secrets disabled, ownership labels, idempotency and command stdin. Its TTL stops a sandbox. Verify actual deletion separately.
- [E2B](https://e2b.dev/docs) requires a secure template with an envd access token. The adapter uses a one-hour timeout and the e2b.app domain. The sandbox receives its own JIT registration through the process API. Protect process records.
- [Daytona](https://www.daytona.io/docs/en/sandboxes/) uses a snapshot and a toolbox command. These three services have no live included-start probe here. Start with a supervised job and verify cleanup before increasing the limit.
- Other PandaCode integrations remain in the optional [bridge](fleet.md). A matching name does not guarantee support for a particular guest, accelerator or background process.

## Placement

Use `instantcompute` for generic dedicated Linux x64 jobs. The Worker gives its original native route priority on this label. Use `instantcompute-linux-x64` for agent-only dedicated jobs or `instantcompute-shared-linux-arm64` for trusted ARM containers. The alias `instantcompute-linux-arm64` also uses a local shared container. Name custom pools with `instantcompute-pool-NAME-x64` or `instantcompute-shared-pool-NAME-x64` (also arm64 for local shared hosts). Use exactly one GitHub label. Pools with the same label must be interchangeable.

Within one agent, eligible hosts prefer reusable shared capacity, lower configured start cents, lower average startup time and then host name. Unknown prices sort last. The controller skips a host briefly after errors or exhausted quota. Separate agents compete for claims. Confirmed cleanup before JIT allows one further Worker placement. After JIT issuance, investigate a stuck workflow before rerunning it.

For a shared InstaBox pool set `idle_seconds` between 0 and 1800 to retain the empty VM briefly. Zero deletes immediately. The agent never keeps a completed job container for reuse. Warm VMs still cost money. Set both `vcpus` and `memory_mib` for explicit Linux or Windows InstaBox sizes supported by the plan. Size shared hosts for all their slots. See [capacity limits](capacity.md).

## Services and monitoring

- Linux or macOS: put exported variables in a user-owned, mode-600 `~/.config/instantcompute/runner.env` and run `packaging/service install` from the checkout. This is a shell file, so use only trusted input. Remove with `packaging/service remove`. User services depend on a login session and an available container engine. Drain before changing the installation.
- Windows: set service credentials in the operator's user environment and run `packaging/service.ps1` under that user. This installs a sign-in scheduled task. Use `-Remove` to remove it.
- Container: `docker build -f packaging/Dockerfile -t ic-controller .` builds the non-root controller for remote providers. Mount a private writable /data owned by UID 65532 and inject credentials at runtime. The controller image contains no Docker client. Keep the Docker daemon socket out of job containers.
- For Prometheus, schedule `ic report --prometheus` into a temporary textfile collector file and atomically rename it to a .prom file. Alert on increases of instantcompute_errors_total or prolonged unavailable capacity. The adjacent per-host JSONL files contain reservation, startup and failure events. Apply local log rotation. A zero estimate can mean a missing price. Use actual invoices for savings comparisons.

## Setup shortcuts, forecasts and GPU jobs

From a reviewed checkout, `packaging/install` fetches the pinned Linux or macOS release, checks its SHA-256 digest and installs it under ~/.local/bin. Put that directory on PATH. After preparing your guest image, `packaging/wizard` creates a first configuration interactively. It refuses to overwrite an existing file. For alerts, adapt [these Prometheus rules](../packaging/monitoring/alerts.yml) to your monitoring stack.

Set `start_cost_cents` on matching pools. Run `ic simulate instantcompute-linux-x64 6 --file runner.local.json` to forecast six simultaneous jobs against a fresh UTC allowance. Simulation starts with cold hosts and uses configured reservations. It ignores live quota, current spend, network health and retries. Run `ic report` for local history.

A GPU pool requires a clean InstaBox GPU snapshot with the runner installed, a positive reservation, an account limit and a top-level daily budget. Example pool for a pair of L4s, using an illustrative reservation only

```json
{"name":"accelerated","label":"instantcompute-pool-gpu-l4-2-x64","gpu":"l4:2","start_cost_cents":200}
```

Set the parent account's `snapshot` to its snapshot ID. The agent sends the requested GPU type and count, then checks for NVIDIA hardware before registration. Use the exact matching label. Verify supported counts, snapshot compatibility and actual pricing in your account. No paid GPU test has been run.

## Inventory and invoice reconciliation

Run `ic inventory runner.local.json` to compare native pool journals against visible guests. Local engines count matching InstantCompute labels and names. Remote adapters follow provider cursors and E2B continuation headers. Inventory and ownership recovery stop on repeated cursors, conflicting pagination hints, more than 100 pages or more than 50,000 rows. The report includes no guest IDs or credentials. A nonzero exit means a request failed, a recorded machine was absent from the visible listing, or a creation is pending. Inspect the provider before acting. Pagination and concurrent changes can affect the result. The command never deletes resources.

For invoice reconciliation, normalize the provider's charge export to one total in USD cents per configured account over a common interval. Use UTC Unix seconds, inclusive start and exclusive end. For example, an invoice for a configured account named `builds` could look like this.

```json
{
  "from": 1767225600,
  "until": 1769904000,
  "accounts": [{"account":"builds","provider":"boat","actual_cents":275}]
}
```

```sh
ic reconcile invoice.local.json --file runner.local.json --strict
```

The command reads local reservation events and compares each total to the imported charge. Positive `delta_cents` means actual charges exceeded estimates. Null means a bill, log or price is missing. Strict mode also fails for legacy events without provider identity. Only currently configured hosts and retained logs are included. Preserve historical configs and their journals together when retiring pools. Avoid changing an account's provider mid-period. Include a zero charge explicitly for free accounts. This report never changes admission counters. It does not fetch invoices, account for currency conversion or infer taxes, credits and storage costs.

## Operate from one binary

On macOS or Linux, `ic service wizard` prompts for the source, account limit and optional private repository. It writes a new configuration under `~/.config/instantcompute`. Supply credentials separately in a private, owner-only `runner.env` in that directory. The Unix service sources this file as shell code. Allow only the service owner to edit it. On Windows, use `ic init` and `ic provider add` in that directory, and configure the scheduled task owner's environment.

```sh
cd "$HOME/.config/instantcompute"
ic doctor --runner runner.local.json
ic runner install
ic status --runner runner.local.json
ic report runner.local.json --prometheus
```

Doctor validates configuration and compares the inventory with local journals. Status reads the journals offline. An untracked guest could belong to another agent. Check the provider, job ID and owner before deletion. The agent recovers its own interrupted creates and expired guests using persistent journals. Preserve these on restart. The retry delay after a host error doubles from 60 seconds up to 15 minutes and resets on a successful launch. Cleanup remains eligible during cooldown.

Unix standalone binary upgrades use `ic service upgrade` and require an authenticated GitHub CLI. This replaces the invoking binary after checksum and provenance verification. For a copied service executable, pause new work, wait until active and pending counts are zero and warm guests have drained, run `ic runner remove`, then reinstall with the updated binary. Use the package manager for package-managed installations. Windows operators can download the executable directly. Release assets include an SPDX inventory of the source tree.

```sh
gh attestation verify ic-windows-x64.exe --repo hongkongkiwi-cloudflare/cf-instantcompute
```

Load the [alert rules](../packaging/monitoring/alerts.yml) in Prometheus and configure an Alertmanager receiver. Account starts and fleet spending appear on each host using the same ledger. Avoid summing duplicate series. Invoice reconciliation measures actual charges separately.

## Pause and recover a coordinator

Sign in at `/dashboard` over HTTPS with the administrator token. Pause new admissions before maintenance. Existing jobs, pending creates and cleanup continue. The control applies to Worker routing and runner admission. Separate standalone agents and other API clients operate independently. The dashboard shows recent job states and up to 30 previous UTC days of estimated reservations with activity. Job console output stays with the CI service.

Keep the deployment bundle, private configuration, provider settings, encrypted credentials and agent journals backed up separately. To recover an existing deployment, restore the previous reviewed bundle while preserving the Durable Object namespace, binding and name. Confirm the ledger, account inventory and active jobs before resuming. Never restore a stale claim or reset a daily budget while a guest may still be running. An admin JSON report is for reconciliation only and cannot recreate a lost namespace.

### Notification destinations

The [Alertmanager sample](../packaging/monitoring/alertmanager.example.yml) groups alerts and sends resolved notifications. Delete unused routes before enabling it, replace the chat and channel placeholders, and mount only the secret files required by your chosen receivers. Validate with `amtool check-config` against your installed [Alertmanager version](https://prometheus.io/docs/alerting/latest/configuration/). Treat alerts as private because they can contain host identifiers. No notification destination is enabled by the CLI.
