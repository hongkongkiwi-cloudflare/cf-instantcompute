-- Cloudflare D1 / SQLite schema for InstantCompute state & routing telemetry.
-- Apply to Cloudflare D1 with:
--   npx wrangler d1 migrations apply instantcompute --remote
CREATE TABLE IF NOT EXISTS ic_kv (
  k TEXT PRIMARY KEY,
  v TEXT NOT NULL,
  updated_at INTEGER NOT NULL DEFAULT (strftime('%s', 'now'))
);

CREATE TABLE IF NOT EXISTS ic_events (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  ts INTEGER NOT NULL,
  kind TEXT NOT NULL,
  label TEXT,
  chosen_account TEXT,
  strategy TEXT NOT NULL,
  outcome TEXT NOT NULL,
  cost_cents INTEGER NOT NULL DEFAULT 0,
  latency_ms INTEGER NOT NULL DEFAULT 0,
  payload TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_ic_events_ts ON ic_events(ts DESC);
