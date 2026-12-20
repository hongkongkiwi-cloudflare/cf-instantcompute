# Shared routing on Cloudflare

A single Rust Worker fronts one SQLite-backed Durable Object per deployment. The object serializes selections, fetches fresh quotas in parallel, records short reservations and runs alarms. No CI source, build output or provider keys travel through the routing response.

## Deploy your own pool

Use a dedicated Worker name and check the Cloudflare account selected by Wrangler. Deployment and subsequent compute can incur charges.

```sh
rustup target add wasm32-unknown-unknown
cargo install worker-build --version 0.9.0 --locked
cd worker
wrangler whoami
wrangler deploy --dry-run
```

Edit [wrangler.toml](../worker/wrangler.toml). Set `name` and replace `POOL` with the contents of your trusted pool JSON as a TOML string. Keep all key values out of that file. Account names should match local CLI configuration. Leave the Durable Object migration in place.

```sh
wrangler deploy
wrangler secret put IB_PRIMARY
wrangler secret put IC_TOKEN
```

Use a separate restricted workspace key for each `key_env` binding and a long random value for `IC_TOKEN`. The Worker rejects routing calls until authentication is configured. Check the deployed URL before sending it any credentials.

```sh
export IC_COORDINATOR=https://your-worker.example.workers.dev
# Supply IC_TOKEN from the same secret store as the Worker.
curl -fsS "$IC_COORDINATOR/health"
ic route --runner --dry-run
ic route --runner
```

A CLI that executes commands still needs local provider credentials. A client that only selects runner labels needs only coordinator access. Health reports that the Worker answers requests. Use preview to check selection.

## GitHub Actions with OIDC

Add these variables under `[vars]` beside `POOL` and redeploy. Use your actual GitHub subject and exact Worker URL, including the same trailing-slash convention. The example uses a branch subject. Match any [custom subject or immutable ID format](https://docs.github.com/en/actions/reference/security/oidc) configured for your repository.

```toml
OIDC_SUBJECT = "repo:OWNER/REPO:ref:refs/heads/main"
OIDC_AUDIENCE = "https://your-worker.example.workers.dev"
```

Replace the routing job in the README with this job. The Action obtains a short-lived signed GitHub token. The Worker verifies the signature against GitHub's public keys and checks issuer, audience, subject and time bounds.

```yaml
route:
  permissions:
    id-token: write
  runs-on: ubuntu-latest
  outputs:
    runner: ${{ steps.select.outputs.runner }}
  steps:
    - uses: hongkongkiwi-cloudflare/cf-instantcompute@main
      id: select
      with:
        coordinator: https://your-worker.example.workers.dev
        fallback: ubuntu-latest
```

For several trusted repositories, pass `token: ${{ secrets.IC_TOKEN }}` alongside `coordinator` instead of using OIDC. The current Worker accepts one exact OIDC subject per deployment. Any authorized caller can reserve capacity across the configured pool. Separate deployments isolate trust boundaries.

## HTTP contract

| Request | Result |
| --- | --- |
| `GET /health` | Public liveness check |
| `POST /preview` | Choice without reserving |
| `POST /reserve` | Choice and a 60-second reservation |
| `POST /github` | Optional [signed runner events](runners.md) |

Use `Authorization: Bearer …` on both routing endpoints. An empty JSON object selects compute. Send `{"runner":true}` for a label, `{"account":"primary"}` to pin, or `{"exclude":["builds"]}` to skip a workspace. A response is either `{"account":"primary","runner":"instabox-medium"}` or JSON `null`. An account with no label can be selected for compute only. Bad authentication returns HTTP 401.

Reservations expire automatically. Preview is safe to repeat. Each reserve call consumes another reservation, so avoid automatic retries on ambiguous responses. Check Worker logs and `ic status` when routing consistently falls back. A missing quota field, wrong key scope or enabled extra starts can all make a workspace ineligible.
