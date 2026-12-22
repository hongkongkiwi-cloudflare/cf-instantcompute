# Webhooks (Optional)

Webhooks in InstantCompute are **100% optional** and **fail closed**.

- If you do **not** configure a webhook secret for a provider account or CI service, its webhook endpoint returns `404 webhook disabled`.
- Existing polling, Durable Object alarms, and CLI runners continue to work normally with zero webhooks configured.
- When enabled, webhooks act as a low-latency additive layer on top of polling: they accelerate boot detection, surface mid-job provider errors or plan-limit suspensions immediately, confirm machine deletion, and stream live events into the `/dashboard` **Webhooks & Events** tab.

---

## Security Model

Every webhook receiver enforces:

1. **Optional opt-in (fail-closed)**: Unconfigured routes return `404`.
2. **Per-service / per-account secret isolation**: Compromise of one account's secret cannot forge events for another account or service.
3. **Cryptographic signature or constant-time token verification**: Invalid signatures return `401`.
4. **Replay protection**: Timestamped webhook protocols (Standard Webhooks / Svix, Buildkite) reject payloads older or newer than 300 seconds (5 minutes).
5. **Fast acknowledgement**: The Worker verifies the signature, reconciles state in the Durable Object, schedules an alarm if follow-up work is needed, and returns `200 OK` immediately.

---

## Compute Provider Webhooks

### Routes

| Provider | Endpoint | Secret Env Var(s) | Verification |
| --- | --- | --- | --- |
| **InstaBox** | `POST /webhooks/instabox/<account>`<br>(alias: `POST /webhooks/provider/instabox/<account>`) | `INSTABOX_WEBHOOK_SECRETS` or `PROVIDER_WEBHOOK_SECRETS` | Standard Webhooks (`webhook-id`, `webhook-timestamp`, `webhook-signature`, `whsec_...`) |
| **Daytona** | `POST /webhooks/provider/daytona/<account>` | `PROVIDER_WEBHOOK_SECRETS` | Standard Webhooks / Svix (`svix-*` or `webhook-*`) |
| **E2B** | `POST /webhooks/provider/e2b/<account>` | `PROVIDER_WEBHOOK_SECRETS` | `e2b-signature` (`sha256=<hex>`) or Standard Webhooks |
| **Proxmox** | `POST /webhooks/provider/proxmox/<account>` | `PROVIDER_WEBHOOK_SECRETS` | Standard Webhooks or `X-IC-Signature` (`sha256=<hex>`) |
| **Kubernetes** | `POST /webhooks/provider/kubernetes/<account>` | `PROVIDER_WEBHOOK_SECRETS` | Standard Webhooks or `X-IC-Signature` (`sha256=<hex>`) |
| **Generic** | `POST /webhooks/provider/generic/<account>` | `PROVIDER_WEBHOOK_SECRETS` | Standard Webhooks or `X-IC-Signature` (`sha256=<hex>`) |

`<account>` must match the account name in your `POOL` configuration (e.g. `primary`, `secondary`).

### Configuring InstaBox Webhooks

In each InstaBox account (`https://dashboard.instabox.sh/webhooks`):

1. Create a webhook endpoint pointing to:
   ```text
   https://<your-worker-domain>/webhooks/instabox/<account>
   ```
2. Subscribe to lifecycle events (recommended minimum):
   - `sandbox.started`
   - `sandbox.suspended`
   - `sandbox.stopped`
   - `sandbox.deleted`
   - `sandbox.error`
3. Copy each account's signing secret (`whsec_...`) and store the JSON map in Cloudflare Workers:
   ```bash
   wrangler secret put INSTABOX_WEBHOOK_SECRETS
   # Paste JSON mapping account name -> signing secret:
   {"primary":"whsec_...","secondary":"whsec_..."}
   ```

### Configuring Other Compute Providers

Store a JSON map of `"<provider>/<account>"` (or `"<provider>/*"` wildcard) to signing secret in `PROVIDER_WEBHOOK_SECRETS`:

```bash
wrangler secret put PROVIDER_WEBHOOK_SECRETS
# Example:
{"daytona/prod":"whsec_...","e2b/main":"your-e2b-hmac-secret","proxmox/lab":"your-hmac-secret"}
```

### Provider Lifecycle Reconciliation

When a verified provider event arrives and matches an active job on that account:

- **`started`**: Marks `webhook_state = "started"` and wakes the Durable Object alarm in 1 second if the job is in `boot`, avoiding the 5-second poll delay.
- **`error`**: Marks `webhook_state = "error"`, records `webhook_reason`, moves active jobs to `delete`, and wakes the alarm immediately for fast cleanup and failure reporting.
- **`suspended`**: Marks `webhook_state = "suspended"` and records `webhook_reason`; if the reason indicates a plan/quota limit, wakes the alarm immediately and highlights it in `/dashboard`.
- **`deleted`**: Immediately transitions jobs in `delete` phase to `done` (confirmed cleanup), or closes unexpectedly deleted active jobs so they do not wait for expiry.

---

## CI Service Webhooks

GitHub Actions uses the existing `POST /github` endpoint with `WEBHOOK_SECRET`. All other supported CI services use `/webhooks/ci/<service>` (or `/webhooks/ci/<service>/<target>` for per-org/per-project secrets) configured via the single optional `CI_WEBHOOK_SECRETS` JSON map.

### Supported CI Endpoints

| CI Service | Endpoint | Verification Header(s) |
| --- | --- | --- |
| **GitHub** | `POST /github` | `X-Hub-Signature-256` (`sha256=<hex>`, secret in `WEBHOOK_SECRET`) |
| **GitLab** | `POST /webhooks/ci/gitlab` | `X-Gitlab-Token` (constant-time token match) |
| **Forgejo** | `POST /webhooks/ci/forgejo` | `X-Forgejo-Signature` or `X-Hub-Signature-256` (HMAC-SHA256 hex) |
| **Gitea** | `POST /webhooks/ci/gitea` | `X-Gitea-Signature` or `X-Hub-Signature-256` (HMAC-SHA256 hex) |
| **Buildkite** | `POST /webhooks/ci/buildkite` | `X-Buildkite-Signature` (`timestamp=<ts>,signature=<hex>`) or `X-Buildkite-Token` |
| **Bitbucket** | `POST /webhooks/ci/bitbucket` | `X-Hub-Signature` or `X-Hub-Signature-256` (`sha256=<hex>`) |
| **CircleCI** | `POST /webhooks/ci/circleci` | `circleci-signature` (`v1=<hex>`) |
| **Azure DevOps** | `POST /webhooks/ci/azure` | `X-Azure-Signature` / `X-Hub-Signature-256` or `X-Azure-Token` / `Authorization: Bearer <secret>` |
| **Jenkins** | `POST /webhooks/ci/jenkins` | `X-Jenkins-Signature` / `X-Hub-Signature-256` or `X-Jenkins-Token` |
| **Woodpecker** | `POST /webhooks/ci/woodpecker` | `X-Woodpecker-Signature` / `X-Hub-Signature-256` or `X-Woodpecker-Token` / `Authorization` |
| **Drone** | `POST /webhooks/ci/drone` | `X-Drone-Signature` / `X-Hub-Signature-256` or `X-Drone-Token` / `Authorization` |
| **TeamCity** | `POST /webhooks/ci/teamcity` | `X-TeamCity-Signature` / `X-Hub-Signature-256` or `X-TeamCity-Token` |
| **Generic CI** | `POST /webhooks/ci/generic` | Standard Webhooks or `X-IC-Signature` / `X-Hub-Signature-256` (`sha256=<hex>`) |

### Configuring CI Webhooks

```bash
wrangler secret put CI_WEBHOOK_SECRETS
# Example JSON (include only the CI services you want to enable):
{
  "gitlab": "my-gitlab-secret-token",
  "gitlab/team-a": "team-a-specific-token",
  "forgejo": "my-forgejo-hmac-secret",
  "buildkite": "my-buildkite-signing-secret",
  "circleci": "my-circleci-signing-secret"
}
```

If a request targets `/webhooks/ci/<service>/<target>`, InstantCompute looks up `"<service>/<target>"` first and falls back to `"<service>"`.

---

## Dashboard Visibility

Open `https://<your-worker-domain>/dashboard` and authenticate with your `VIEWER_TOKEN` or `ADMIN_TOKEN`:

- The **Webhooks & Events** tab displays:
  - Which optional provider and CI webhook receivers are currently configured (names only — never secrets).
  - A searchable, filterable feed of the 100 most recent verified webhook events (deduplicated by delivery ID).
- The **Overview** and **Jobs & Runs** tabs display the latest provider webhook state pill (`started`, `suspended`, `error`, `deleted`) inline on each job row.
