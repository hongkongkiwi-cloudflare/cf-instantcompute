# Admission, scheduling and operations

## Share a queue

Enroll the engines separately with their own images, credentials and budgets. Give interchangeable pools the same label. On a single native agent, ready warm VMs come first. Higher pool `priority` wins next, then lower configured start cost. For ties the agent compares cumulative reservations divided by `weight`, then mean startup time and name. Priority defaults to 0 and weight defaults to 1 with a range of 1 through 1000. Weights are approximate across eligible peers on that agent. Separate agents compete for serialized claims. Local `ic ci` tries sources in configuration order.

For existing ARM64 installations, a scoped fleet grant can set `allow_arm64_fallback` to true on an exact `instantcompute-arm64` or `instantcompute-shared-linux-arm64` rule. This also accepts `runs-on: instantcompute-linux-arm64` for that same repository, account and slot. Authorize the requested label in your budget as well. The coordinator bills that label, registers it with GitHub and binds subsequent status and cleanup calls to the claiming route. Only enable this for interchangeable trusted environments. Jobs requesting either original label still require its exact route.

## Configure optional limits

Use `ic provider add` with `--per-minute`, `--per-hour`, `--per-day` or repeated `--window SECONDS=COUNT`. For example, `--window 604800=100 --window 2592000=300` sets rolling seven-day and thirty-day limits. Only the daily cap resets at midnight UTC. A zero cap blocks new starts. Omitted caps impose no additional limit.

Set the optional Worker variable `FLEET_SCOPES` to a JSON string like the following. All matching rules must pass. These limits cover coordinator runner reservations, including retries. They do not affect direct CLI operations.

```json
{
  "fleet": {"concurrent": 12},
  "repo/example/api": {"starts": {"60": 3, "3600": 12}},
  "org/example": {"concurrent": 6},
  "label/instantcompute-linux-arm64": {"starts": {"604800": 50}},
  "user/example-bot": {"concurrent": 2}
}
```

User matching uses the signed webhook sender login. Treat it as a supplemental rule since automated events may use a bot identity. Use exact case. Keep scope counts and rolling histories small enough for Durable Object storage. The independent account and fleet budget checks still apply.

An optional top-level runner config field `"admission": {"min_available_memory_mib": 4096, "min_free_disk_mib": 8192, "max_load_one": 8}` checks the controller host before admitting work. Disk refers to the working volume. Load is the one-minute load average and is unavailable on Windows. These are point-in-time checks. They do not reserve resources across processes.

## Operate the fleet

Set `IC_COORDINATOR` to the HTTPS origin. Use `IC_VIEWER_TOKEN` matching the optional `VIEWER_TOKEN` Worker secret for read-only access or `IC_ADMIN_TOKEN` for mutations. Keep each secret unique and at least 32 characters. Protect dashboard paths with your identity provider when available. The application itself checks bearer roles.

```sh
ic jobs
ic dashboard
ic control pause --source docker
ic control drain --source docker
ic control resume --source docker
ic logs runner.local.json --tail 20
ic schema > runner.schema.json
ic completions zsh > _ic
ic config runner.local.json --output review.local.json
```

A source is the exact fleet account name. Omit it to pause or resume globally. Drain pauses new admissions and waits up to one hour for observed active coordinator jobs. It leaves admissions paused. The existing `ic serve FILE --drain` handles local cleanup. Use the original provider commands with `ic pause` and `ic resume` for individual machines. Config export validates and copies settings to a new path. Journals, counters, secrets and running guests do not migrate. Avoid deploying copies against the same capacity.
