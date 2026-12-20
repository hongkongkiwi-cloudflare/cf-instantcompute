# Local provider fleets

The Cloudflare Worker handles GitHub events and InstaBox natively. An optional Rust poller on a trusted host adds providers from a separate PandaCode build. It needs outbound HTTPS, no inbound port. Running this helper is optional for InstaBox.

## Bring up Docker

1. Configure the [GitHub App](runners.md) for one trusted private repository. Install Docker and use a trusted PandaCode source checkout with its desktop Rust build prerequisites. The helper build uses the pinned commit below by default (override with a reviewed `IC_PANDA_REV`) in a temporary directory. It does not modify the source checkout. Tested against PandaCode commit `c268c7500f87d948b8f4ef8da45b2d0c1b5ee4f3`.
2. From the InstantCompute checkout build the helper and runner image.

```sh
bridge/build /path/to/pandacode
ic-panda providers
docker build -t ic-pilot:2.339.1 - <bridge/Dockerfile
bridge/docker-smoke
```

3. Generate a dedicated random fleet credential of at least 32 bytes, supply it as the Worker secret `FLEET_TOKEN` and export it as `IC_FLEET_TOKEN` on the poller. Set `IC_COORDINATOR` to the Worker origin. Prefer [scoped agent grants](capacity.md#restrict-an-agent-to-a-repository-and-pool). Treat every holder of the fleet token as an operator who can receive runner registrations.
4. Use a dedicated profile directory per account. The example below creates a fresh Docker profile in a new directory. Use `instantcompute-arm64` on ARM64 Linux and `instantcompute-medium` on x64 Linux.

```sh
umask 077
dir=$(mktemp -d)
jq -n '{"app.pandacode.cloud/settings":({providers:{docker:{image:"ic-pilot:2.339.1"}}}|tojson)}' > "$dir/secrets.json"
jq -n --arg dir "$dir" '{agent:"local-one",profiles:[
  {name:"docker-one",provider:"docker",dir:$dir,label:"instantcompute-arm64",daily_limit:5}
]}' > pilot.local.json
ic fleet pilot.local.json --check
ic fleet pilot.local.json --inventory
ic fleet pilot.local.json
```

The poller handles one job at a time. `--once` processes one step and can create a machine. Keep the process running through completion. After a crash restart with the same file, agent identifier and journal. The journal records the provider and machine ID before bootstrap. A lost create response freezes that slot until you inspect the provider and reconcile the journal. Never delete a live journal to force retries. A stopped host cannot clean up until it restarts. Set provider-side lifetime limits as well.

## Inspect a fleet before launching work

- `ic-panda catalog` lists all provider IDs, the routing path, whether a separate stop operation is allowed and whether the adapter supports key login. It needs no credentials.
- `ic-panda PROFILE_DIR PROVIDER ready` checks local adapter configuration. `info` reports persistence and unattended runtime for sandbox adapters.
- `ic fleet FILE --check` checks bootstrap readability, adapter configuration and the one-hour minimum for every profile. It prints JSON lines and exits unsuccessfully if any profile fails. It needs no coordinator credentials. This cannot prove API permissions, image compatibility, available quota or pricing.
- `ic fleet FILE --inventory` queries provider lists and compares the active journal entry by exact provider ID. It reports the visible count, journal status and remaining local starts. Lists can include unrelated resources or omit resources outside the current scope. A missing ID or an ambiguous create needs operator investigation. The report never deletes machines or resets reservations. Both inspection modes work without starting the poller.

For adapters marked `keyLogin`, create a dedicated directory with mode 0700. Pipe a JSON object containing `key` and optional provider-specific `options` directly from a secret manager into `ic-panda PROFILE_DIR PROVIDER connect`. The helper validates the connection and stores credentials in the profile's private secrets file. Keep that directory out of version control and logs. `disconnect --yes` removes the configured connection. Drain jobs first. Other providers use their own credential setup.

Set `"keep_alive": true` on a profile to request 60 minutes of unattended runtime before bootstrapping each new machine. This is off by default because it can extend billing or disable auto-stop. Set independent lifetime limits at the provider. The bridge blocks `stop` on providers without a reviewed separate stop operation, including Railway and Colab. Review storage and billing semantics before using power operations.

## Multiple accounts and providers

Append profiles to the array, give each account a unique name and absolute profile directory, and set the top-level `pooling_approved` flag only when authorized. Use distinct agent names and state files for independent pollers. A single poller rotates profiles after claims and skips unconfigured profiles or exhausted local daily budgets. The daily count is local to the journal, resets at UTC midnight and includes failed attempts. It does not measure external usage, cost or provider billing. Configure paid usage controls at the provider. Do not point several pollers at one budget.

The Worker first tries native InstaBox capacity for x64. ARM64 goes directly to the fleet. A job pinned to `instantcompute-instabox-medium` stays on InstaBox. If no native capacity is eligible, an agent can claim matching work atomically. No migration after a claim. A profile label declares the resources offered, it does not resize a provider machine. Set the actual instance size in the profile. Use an image with a current GitHub runner in /opt/actions-runner and setsid, or set `bootstrap` to a trusted local shell script path. The optional script runs on the guest before registration. Keep provider credentials off the guest. Only use isolated machines with trusted workloads. Provider command logs may contain the short-lived registration.

## Provider coverage

Run `ic-panda PROFILE_DIR PROVIDER list`, `create NAME`, `state ID`, `exec ID` (JSON command string on stdin) or `delete ID`. Where the upstream adapter supports them, use `start ID`, `stop ID`, `keep-alive ID MINUTES`, `spawn ID` (JSON command string on stdin), `upload ID PATH` (binary stdin up to 16 MiB, overwrites the destination) or `download ID PATH [OFFSET]` (binary stdout, up to 1 MiB per request). Increment the byte offset by the number of bytes received until EOF. AgentCore is lifecycle-only. ID is the native part after the provider prefix. These raw operations bypass coordination and can incur costs. Profiles use PandaCode's settings and credentials format. Some services also depend on local CLIs and their authenticated profiles. Use separate operating system users where a CLI shares global credentials.

| Integration | Provider IDs |
| --- | --- |
| Native quota-aware CI | instabox |
| Docker lifecycle tested locally | docker |
| Experimental sandbox adapters, require compatible runner images, credentials, network access and at least 60 minutes of unattended runtime | daytona, digitalocean, vultr, hetzner, runpod, cloudflare, aws, gcloud, e2b, modal, vercel, codesandbox, runloop, blaxel, tensorlake, freestyle, boat, colab |
| List, create and delete only | railway, agentcore |

Only Docker has been exercised with real machines in the bridge. No claim of CI compatibility across the catalog. The generated helper is separate from the coordinator. **This is a fork of PandaCode** (the optional helper). [Upstream source and license](https://github.com/aicodeking/pandacode). Retain the license installed beside the helper when distributing it.

## Operations dashboard

Set a separate random Worker secret `ADMIN_TOKEN` of at least 32 bytes. Open `/dashboard` and enter it to refresh. The HTML shell is public. Data comes from authenticated POST /admin, without persistent browser storage. It shows native workspace daily usage, reserve, quoted next start price, recent job phases and reservations. This is a short-lived operational view, not an invoice or a permanent audit log. The dashboard does not read external fleet billing.

For public projects, keep pull requests on GitHub-hosted runners. Use a private manual workflow to fetch a reviewed public main commit by full SHA without credentials. Do not give public repositories access to the pilot group.
