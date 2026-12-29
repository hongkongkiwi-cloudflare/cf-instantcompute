//! Pluggable state storage backends for standalone InstantCompute (`ic serve` / `ic dashboard`).
//! Supports:
//! - `memory://` (ephemeral in-memory)
//! - `file:///path/to/state.json` (atomic local JSON file)
//! - `sqlite:///path/to/ic.db` (local SQLite via WAL-mode `ic_kv` / `ic_events` tables)
//! - `postgres://...` / `postgresql://...` (PostgreSQL via `ic_kv` / `ic_events` tables)
//! - `redis://[user:pass@]host[:port][/db]` (native RESP2 TCP client — zero extra crates)
use anyhow::{Context, Result, bail};
use ic_core::marketplace::MarketplaceState;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpStream,
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
    time::Duration,
};

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct PersistedState {
    #[serde(default)]
    pub marketplace: MarketplaceState,
    #[serde(default)]
    pub applied_presets: Vec<String>,
    #[serde(default)]
    pub events: Vec<Value>,
}

#[derive(Clone, Debug, Serialize)]
pub struct StorageInfo {
    pub backend: String,
    pub target: String,
    pub persistent: bool,
    pub healthy: bool,
    pub detail: String,
}

pub trait StateStore: Send + Sync {
    fn load(&self) -> Result<PersistedState>;
    fn save(&self, state: &PersistedState) -> Result<()>;
    fn info(&self) -> StorageInfo;
}

/// Parse a storage URL into a concrete `StateStore`.
pub fn open_store(url: &str) -> Result<Box<dyn StateStore>> {
    if url == "memory" || url == "memory://" {
        return Ok(Box::new(MemoryStore::default()));
    }
    if let Some(rest) = url.strip_prefix("file://") {
        return Ok(Box::new(FileStore::new(PathBuf::from(rest))?));
    }
    if let Some(rest) = url.strip_prefix("sqlite://") {
        let path = if rest.is_empty() || rest == ":memory:" {
            return Ok(Box::new(MemoryStore::default()));
        } else {
            PathBuf::from(rest)
        };
        return Ok(Box::new(SqliteStore::new(path)?));
    }
    if url.starts_with("postgres://") || url.starts_with("postgresql://") {
        return Ok(Box::new(PostgresStore::new(url.to_string())?));
    }
    if url.starts_with("redis://") || url.starts_with("rediss://") {
        return Ok(Box::new(RedisStore::new(url.to_string())?));
    }
    // Convenience: bare path ending in .db / .sqlite -> SQLite, otherwise JSON file
    let p = PathBuf::from(url);
    if matches!(
        p.extension().and_then(|e| e.to_str()),
        Some("db" | "sqlite" | "sqlite3")
    ) {
        return Ok(Box::new(SqliteStore::new(p)?));
    }
    Ok(Box::new(FileStore::new(p)?))
}

// ---------------------------------------------------------------------------
// 1. In-memory store
// ---------------------------------------------------------------------------
#[derive(Default)]
pub struct MemoryStore {
    inner: Mutex<PersistedState>,
}

impl StateStore for MemoryStore {
    fn load(&self) -> Result<PersistedState> {
        Ok(self.inner.lock().unwrap().clone())
    }
    fn save(&self, state: &PersistedState) -> Result<()> {
        *self.inner.lock().unwrap() = state.clone();
        Ok(())
    }
    fn info(&self) -> StorageInfo {
        StorageInfo {
            backend: "memory".into(),
            target: "memory://".into(),
            persistent: false,
            healthy: true,
            detail: "In-memory ephemeral store".into(),
        }
    }
}

// ---------------------------------------------------------------------------
// 2. Atomic JSON file store
// ---------------------------------------------------------------------------
pub struct FileStore {
    path: PathBuf,
    lock: Mutex<()>,
}

impl FileStore {
    pub fn new(path: PathBuf) -> Result<Self> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        Ok(Self {
            path,
            lock: Mutex::new(()),
        })
    }
}

impl StateStore for FileStore {
    fn load(&self) -> Result<PersistedState> {
        let _g = self.lock.lock().unwrap();
        if !self.path.exists() {
            return Ok(PersistedState::default());
        }
        let bytes = std::fs::read(&self.path)
            .with_context(|| format!("reading state file {}", self.path.display()))?;
        Ok(serde_json::from_slice(&bytes).unwrap_or_default())
    }
    fn save(&self, state: &PersistedState) -> Result<()> {
        let _g = self.lock.lock().unwrap();
        let tmp = self.path.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(state)?)?;
        std::fs::rename(&tmp, &self.path)?;
        Ok(())
    }
    fn info(&self) -> StorageInfo {
        StorageInfo {
            backend: "file".into(),
            target: self.path.display().to_string(),
            persistent: true,
            healthy: true,
            detail: "Local atomic JSON file store".into(),
        }
    }
}

// ---------------------------------------------------------------------------
// 3. SQLite store (WAL mode via sqlite3 CLI with graceful JSON fallback if CLI missing)
// ---------------------------------------------------------------------------
pub struct SqliteStore {
    path: PathBuf,
    has_cli: bool,
    lock: Mutex<()>,
}

fn cli_available(bin: &str) -> bool {
    Command::new(bin)
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn sql_escape(s: &str) -> String {
    s.replace('\'', "''")
}

impl SqliteStore {
    pub fn new(path: PathBuf) -> Result<Self> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let has_cli = cli_available("sqlite3");
        let store = Self {
            path,
            has_cli,
            lock: Mutex::new(()),
        };
        if has_cli {
            store.exec_sql(
                "PRAGMA journal_mode=WAL; CREATE TABLE IF NOT EXISTS ic_kv (k TEXT PRIMARY KEY, v TEXT NOT NULL, updated_at INTEGER NOT NULL DEFAULT (strftime('%s','now')));",
            )?;
        }
        Ok(store)
    }

    fn exec_sql(&self, sql: &str) -> Result<String> {
        let out = Command::new("sqlite3")
            .arg(&self.path)
            .arg(sql)
            .output()
            .context("running sqlite3")?;
        if !out.status.success() {
            bail!(
                "sqlite3 error: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    fn fallback_json_path(&self) -> PathBuf {
        self.path.with_extension("json")
    }
}

impl StateStore for SqliteStore {
    fn load(&self) -> Result<PersistedState> {
        let _g = self.lock.lock().unwrap();
        if !self.has_cli {
            let p = self.fallback_json_path();
            if !p.exists() {
                return Ok(PersistedState::default());
            }
            return Ok(serde_json::from_slice(&std::fs::read(p)?).unwrap_or_default());
        }
        let raw = self.exec_sql("SELECT v FROM ic_kv WHERE k = 'state' LIMIT 1;")?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(PersistedState::default());
        }
        Ok(serde_json::from_str(trimmed).unwrap_or_default())
    }

    fn save(&self, state: &PersistedState) -> Result<()> {
        let _g = self.lock.lock().unwrap();
        if !self.has_cli {
            let p = self.fallback_json_path();
            std::fs::write(p, serde_json::to_vec_pretty(state)?)?;
            return Ok(());
        }
        let payload = serde_json::to_string(state)?;
        let sql = format!(
            "INSERT INTO ic_kv (k, v, updated_at) VALUES ('state', '{}', strftime('%s','now')) ON CONFLICT(k) DO UPDATE SET v=excluded.v, updated_at=excluded.updated_at;",
            sql_escape(&payload)
        );
        self.exec_sql(&sql)?;
        Ok(())
    }

    fn info(&self) -> StorageInfo {
        StorageInfo {
            backend: "sqlite".into(),
            target: self.path.display().to_string(),
            persistent: true,
            healthy: true,
            detail: if self.has_cli {
                "SQLite WAL store (ic_kv table)".into()
            } else {
                "SQLite fallback JSON store (install sqlite3 CLI for native .db WAL)".into()
            },
        }
    }
}

// ---------------------------------------------------------------------------
// 4. PostgreSQL store (via psql CLI — zero heavy native async runtime bloat)
// ---------------------------------------------------------------------------
pub struct PostgresStore {
    dsn: String,
    has_cli: bool,
    lock: Mutex<()>,
}

fn redact_dsn(dsn: &str) -> String {
    if let Some((scheme, rest)) = dsn.split_once("://")
        && let Some((creds, host)) = rest.split_once('@')
    {
        let user = creds.split(':').next().unwrap_or("user");
        return format!("{scheme}://{user}:***@{host}");
    }
    dsn.to_string()
}

impl PostgresStore {
    pub fn new(dsn: String) -> Result<Self> {
        let has_cli = cli_available("psql");
        let store = Self {
            dsn,
            has_cli,
            lock: Mutex::new(()),
        };
        if has_cli {
            store.exec_sql(
                "CREATE TABLE IF NOT EXISTS ic_kv (k TEXT PRIMARY KEY, v JSONB NOT NULL, updated_at TIMESTAMPTZ NOT NULL DEFAULT now());",
            )?;
        }
        Ok(store)
    }

    fn exec_sql(&self, sql: &str) -> Result<String> {
        let out = Command::new("psql")
            .arg(&self.dsn)
            .args(["-t", "-A", "-v", "ON_ERROR_STOP=1", "-c", sql])
            .output()
            .context("running psql")?;
        if !out.status.success() {
            bail!(
                "psql error: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

impl StateStore for PostgresStore {
    fn load(&self) -> Result<PersistedState> {
        let _g = self.lock.lock().unwrap();
        if !self.has_cli {
            bail!("psql CLI not found on PATH for PostgreSQL backend");
        }
        let raw = self.exec_sql("SELECT v::text FROM ic_kv WHERE k = 'state' LIMIT 1;")?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(PersistedState::default());
        }
        Ok(serde_json::from_str(trimmed).unwrap_or_default())
    }

    fn save(&self, state: &PersistedState) -> Result<()> {
        let _g = self.lock.lock().unwrap();
        if !self.has_cli {
            bail!("psql CLI not found on PATH for PostgreSQL backend");
        }
        let payload = serde_json::to_string(state)?;
        let sql = format!(
            "INSERT INTO ic_kv (k, v, updated_at) VALUES ('state', '{}'::jsonb, now()) ON CONFLICT (k) DO UPDATE SET v = EXCLUDED.v, updated_at = now();",
            sql_escape(&payload)
        );
        self.exec_sql(&sql)?;
        Ok(())
    }

    fn info(&self) -> StorageInfo {
        let healthy = self.has_cli && self.exec_sql("SELECT 1;").is_ok();
        StorageInfo {
            backend: "postgres".into(),
            target: redact_dsn(&self.dsn),
            persistent: true,
            healthy,
            detail: if healthy {
                "PostgreSQL JSONB store (ic_kv table)".into()
            } else {
                "PostgreSQL unavailable (check DSN and psql CLI)".into()
            },
        }
    }
}

// ---------------------------------------------------------------------------
// 5. Redis store (native RESP2 TCP client — zero external crates!)
// ---------------------------------------------------------------------------
pub struct RedisStore {
    host_port: String,
    password: Option<String>,
    key: String,
    display_dsn: String,
    lock: Mutex<()>,
}

fn parse_redis_url(url: &str) -> Result<(String, Option<String>)> {
    let rest = url
        .strip_prefix("redis://")
        .or_else(|| url.strip_prefix("rediss://"))
        .context("invalid redis URL")?;
    let (auth, host_part) = match rest.split_once('@') {
        Some((a, h)) => (Some(a), h),
        None => (None, rest),
    };
    let password = auth.and_then(|a| {
        a.split_once(':')
            .map(|(_, p)| p.to_string())
            .or_else(|| Some(a.to_string()))
    });
    let host_only = host_part.split('/').next().unwrap_or(host_part);
    let host_port = if host_only.contains(':') {
        host_only.to_string()
    } else {
        format!("{host_only}:6379")
    };
    Ok((host_port, password))
}

fn resp_encode(args: &[&str]) -> Vec<u8> {
    let mut buf = format!("*{}\r\n", args.len()).into_bytes();
    for a in args {
        buf.extend_from_slice(format!("${}\r\n{}\r\n", a.len(), a).as_bytes());
    }
    buf
}

fn resp_read_reply(reader: &mut BufReader<TcpStream>) -> Result<Option<String>> {
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
        bail!("redis connection closed");
    }
    let trimmed = line.trim_end_matches(['\r', '\n']);
    match trimmed.as_bytes().first().copied() {
        Some(b'+') => Ok(Some(trimmed[1..].to_string())),
        Some(b'-') => bail!("redis error: {}", &trimmed[1..]),
        Some(b':') => Ok(Some(trimmed[1..].to_string())),
        Some(b'$') => {
            let len: isize = trimmed[1..].parse().unwrap_or(-1);
            if len < 0 {
                return Ok(None);
            }
            let mut data = vec![0u8; len as usize + 2];
            std::io::Read::read_exact(reader, &mut data)?;
            data.truncate(len as usize);
            Ok(Some(String::from_utf8_lossy(&data).into_owned()))
        }
        _ => bail!("unexpected redis reply: {trimmed}"),
    }
}

impl RedisStore {
    pub fn new(url: String) -> Result<Self> {
        let (host_port, password) = parse_redis_url(&url)?;
        Ok(Self {
            host_port,
            password,
            key: "instantcompute:state".into(),
            display_dsn: redact_dsn(&url),
            lock: Mutex::new(()),
        })
    }

    fn cmd(&self, args: &[&str]) -> Result<Option<String>> {
        let stream = TcpStream::connect(&self.host_port)
            .with_context(|| format!("connecting to Redis at {}", self.host_port))?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        stream.set_write_timeout(Some(Duration::from_secs(5)))?;
        let mut writer = stream.try_clone()?;
        let mut reader = BufReader::new(stream);
        if let Some(ref pw) = self.password {
            writer.write_all(&resp_encode(&["AUTH", pw]))?;
            let _ = resp_read_reply(&mut reader)?;
        }
        writer.write_all(&resp_encode(args))?;
        writer.flush()?;
        resp_read_reply(&mut reader)
    }
}

impl StateStore for RedisStore {
    fn load(&self) -> Result<PersistedState> {
        let _g = self.lock.lock().unwrap();
        match self.cmd(&["GET", &self.key])? {
            Some(raw) if !raw.trim().is_empty() => {
                Ok(serde_json::from_str(&raw).unwrap_or_default())
            }
            _ => Ok(PersistedState::default()),
        }
    }

    fn save(&self, state: &PersistedState) -> Result<()> {
        let _g = self.lock.lock().unwrap();
        let payload = serde_json::to_string(state)?;
        let _ = self.cmd(&["SET", &self.key, &payload])?;
        Ok(())
    }

    fn info(&self) -> StorageInfo {
        let healthy = self
            .cmd(&["PING"])
            .is_ok_and(|r| r.as_deref() == Some("PONG"));
        StorageInfo {
            backend: "redis".into(),
            target: self.display_dsn.clone(),
            persistent: true,
            healthy,
            detail: if healthy {
                "Redis RESP2 store (instantcompute:state)".into()
            } else {
                "Redis unreachable (check host/port/auth)".into()
            },
        }
    }
}

pub fn default_local_storage_url(config_file: &Path) -> String {
    let dir = config_file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    format!("sqlite://{}", dir.join("instantcompute.db").display())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_file_and_sqlite_stores_round_trip() {
        let mem = open_store("memory://").unwrap();
        let mut st = PersistedState::default();
        st.applied_presets.push("gcp-ephemeral".into());
        mem.save(&st).unwrap();
        assert_eq!(mem.load().unwrap().applied_presets, vec!["gcp-ephemeral"]);

        let tmp_dir = std::env::temp_dir().join(format!("ic-store-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).unwrap();

        let file_url = format!("file://{}", tmp_dir.join("state.json").display());
        let fs = open_store(&file_url).unwrap();
        fs.save(&st).unwrap();
        assert_eq!(fs.load().unwrap().applied_presets, vec!["gcp-ephemeral"]);

        let sqlite_url = format!("sqlite://{}", tmp_dir.join("state.db").display());
        let sq = open_store(&sqlite_url).unwrap();
        sq.save(&st).unwrap();
        assert_eq!(sq.load().unwrap().applied_presets, vec!["gcp-ephemeral"]);
        assert_eq!(sq.info().backend, "sqlite");

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn parses_redis_url_and_redacts_passwords() {
        let (hp, pw) = parse_redis_url("redis://:supersecret@redis.internal:6380/0").unwrap();
        assert_eq!(hp, "redis.internal:6380");
        assert_eq!(pw.as_deref(), Some("supersecret"));
        assert_eq!(
            redact_dsn("postgres://ic:supersecret@pg.internal:5432/ic"),
            "postgres://ic:***@pg.internal:5432/ic"
        );
    }
}
