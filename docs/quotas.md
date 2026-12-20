# Start quotas and provider usage

Every local start limit is optional. Omitting a window leaves it unrestricted. Zero blocks new starts. Existing files retain their configured caps. Start quotas do not authorize spending or change the provider's limits.

## Limit an account

```sh
ic init ci.local.json --local-only
ic provider add auto --name builds --file ci.local.json --per-minute 2 --per-hour 10 --per-day 50
ic provider limits builds --file ci.local.json --window 900=4
ic quotas ci.local.json
```

This permits at most two starts in 60 seconds, four in 15 minutes, ten in an hour and 50 per UTC day. The first exhausted limit stops the next start. The CLI also accepts `--daily-limit`, `--hourly-limit` and `--minute-limit`. Use repeatable `--window SECONDS=STARTS` for other durations. The equivalent account fields are:

```json
{"daily_limit":50,"start_limits":{"60":2,"900":4,"3600":10}}
```

- `ic provider limits` updates only the windows supplied. To keep only the daily cap, use `ic provider limits builds --file ci.local.json --clear --per-day 50`. Without replacement flags, `--clear` removes all local start caps. Restart a running service to load changes.
- The daily counter resets at midnight UTC. Rolling windows cross midnight. A reservation expires from a rolling window exactly one interval after admission. Newly enabled windows count retained reservations only. History is kept up to the longest configured interval. No history is reconstructed from provider bills.
- Native pools and CI commands using the same configuration path and account share the persistent budget. A local container consumes one start. A shared VM consumes one start on creation. Using an existing remote slot consumes no additional VM start. Failed starts remain charged. Cleanup is always permitted. Separate configuration paths and machines have independent journals.
- A legacy fleet profile accepts the same two JSON fields. Its journal counts claims independently of native runners. Neither policy affects external clients or the general-purpose provider API passthrough.
- Set the optional private Worker variable `FLEET_START_LIMITS` to a JSON string such as `{"60":4,"3600":30,"86400":100}` for a shared rolling cap across agents. The Worker counts each fleet claim, including reuse, and each direct runner admission. This budget is separate from [estimated spending](capacity.md). It does not cover standalone agents or CLI routing. The dashboard shows the configured windows.
- `ic status --runner ci.local.json` is offline. `starts_remaining` is null when no daily cap exists. `start_windows` lists usage, remaining capacity and retry times for exhausted windows. Zero limits have no retry time. Prometheus exports one series per host and window. Do not sum hosts that share a budget.

## Inspect existing accounts

```sh
ic quotas --signed-in
ic quotas runner.local.json
ic status
```

The first command uses the current scopes of the installed InstaBox and Boat CLIs. The second reads every native account in the indicated file. The last checks the separate InstaBox routing pool. These are read-only queries. They do not log in, register runners or start guests. Unavailable accounts are reported independently and cause a nonzero exit. Keep quota reports private because they may include financial details.

| Source | What is queried |
| --- | --- |
| InstaBox | Workspace usage, plan tier, limits, storage totals, cost, credits and start windows from GET /v1/usage |
| [Boat](https://boat.dev/openapi.yaml) | GET /limits, including creation rates, concurrency, included starts, VM time, trial allowance and wallet overage information when available |
| [Daytona](https://www.npmjs.com/package/@daytonaio/api-client) | Organization usage, regional compute quotas and snapshot and volume quotas. The key's organization is discovered with GET /api-keys/current or set explicitly with the account field `quota_scope`. |
| [E2B](https://github.com/e2b-dev/infra/blob/main/spec/openapi.yml) | Team limits from the unstable team endpoint. Set `quota_scope` to the team ID and `quota_token_env` to the **name** of the environment variable holding an authorized user access token. The sandbox key alone does not provide team access. |
| Apple container, Docker, Podman | Local counters only. There is no cloud account balance to query. |

Reports show what the authenticated scope returns. Missing fields are unknown. Reporting does not automatically increase or replace any configured limit. Provider balances and actual bills can change independently. For a local deployment, retain `local_only` and ensure engine connections point to local hosts.
