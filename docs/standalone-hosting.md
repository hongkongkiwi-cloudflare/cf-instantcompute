# Hosting & Deployment Modes

InstantCompute runs the same single-source-of-truth Dashboard UI (`worker/src/dashboard.html`), Provider Catalog (all 20+ GCP, AWS, Cloud VM, Sandbox, Self-Hosted, and PandaCode-parity providers), and Curated Presets Engine across three deployment modes:

## 1. Standalone Local (Zero-Setup SQLite)

```bash
# Launch local web dashboard and open browser automatically (SQLite persisted next to runner.local.json)
ic ui

# Or run explicitly as a headless/hostable server on any interface
ic server --bind 0.0.0.0:8787 --storage sqlite://./instantcompute.db
```

In local mode without `--admin-token` / `ADMIN_TOKEN`, the dashboard auto-connects immediately with no login barrier. For public/team hosting, set `ADMIN_TOKEN` (and optionally `VIEWER_TOKEN` and `IC_CORS_ORIGIN`).

## 2. Self-Hosted Container (Docker / Kubernetes + SQLite, PostgreSQL, or Redis)

```bash
# Default SQLite volume
docker compose -f packaging/docker-compose.standalone.yml up -d

# PostgreSQL backend
docker compose -f packaging/docker-compose.standalone.yml --profile postgres up -d

# Redis backend (native RESP2 client)
docker compose -f packaging/docker-compose.standalone.yml --profile redis up -d
```

Supported `--storage` / `IC_STORAGE_URL` schemes:
- `sqlite:///path/to/ic.db` (WAL mode; automatic JSON fallback if `sqlite3` CLI is absent)
- `postgres://user:pass@host:5432/db` (JSONB `ic_kv` table)
- `redis://[:pass@]host:6379` (native RESP2 TCP client)
- `file:///path/to/state.json` (atomic temp-file + rename)
- `memory://` (ephemeral in-memory)

## 3. Cloudflare Workers + Durable Objects + Optional Cloudflare D1

```bash
cd worker
npx wrangler d1 create instantcompute
# Uncomment [[d1_databases]] in worker/wrangler.toml and set database_id
npx wrangler d1 migrations apply instantcompute --remote
npx wrangler deploy
```

When a `DB` D1 binding is configured in `worker/wrangler.toml`, marketplace state is mirrored to `ic_kv` in D1 alongside Durable Object SQLite storage.

## Cloud Provider CLI & Ephemeral Execution

```bash
# List all GCP, AWS, Cloud VM, and PandaCode-parity providers
ic cloud list

# Probe local CLIs and environment credentials
ic cloud check

# Inspect an ephemeral provisioning & auto-cleanup plan without creating resources
ic cloud run gcloud --spot --dry-run -- uname -a
ic cloud run aws-fargate --spot --dry-run -- cargo test --locked
```
