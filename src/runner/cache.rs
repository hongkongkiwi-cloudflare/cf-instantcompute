//! Shared build cache configuration, environment injection, and local cache pruning.
use super::*;
use clap::Subcommand;

#[derive(
    schemars::JsonSchema, Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize,
)]
#[serde(rename_all = "lowercase")]
pub enum CacheBackend {
    #[default]
    Local,
    R2,
    S3,
}

#[derive(schemars::JsonSchema, Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CacheConfig {
    #[serde(default)]
    pub backend: CacheBackend,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bucket: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_dir: Option<String>,
    #[serde(default = "default_max_size_gb")]
    pub max_size_gb: u64,
    #[serde(default = "default_retention_days")]
    pub retention_days: u64,
    #[serde(default)]
    pub sccache: bool,
    #[serde(default)]
    pub buildkit: bool,
    #[serde(default)]
    pub ccache: bool,
    #[serde(default)]
    pub cargo: bool,
    #[serde(default)]
    pub npm: bool,
    #[serde(default)]
    pub go: bool,
    #[serde(default)]
    pub pip: bool,
}

fn default_max_size_gb() -> u64 {
    50
}
fn default_retention_days() -> u64 {
    14
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            backend: CacheBackend::Local,
            endpoint: None,
            bucket: None,
            local_dir: None,
            max_size_gb: default_max_size_gb(),
            retention_days: default_retention_days(),
            sccache: true,
            buildkit: true,
            ccache: false,
            cargo: true,
            npm: true,
            go: true,
            pip: true,
        }
    }
}

impl CacheConfig {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.max_size_gb > 0 && self.retention_days > 0,
            "cache max_size_gb and retention_days must be positive"
        );
        if matches!(self.backend, CacheBackend::R2 | CacheBackend::S3) {
            ensure!(
                self.bucket.as_deref().is_some_and(valid_label),
                "remote S3/R2 cache requires a valid bucket name"
            );
            if let Some(ep) = &self.endpoint {
                let u = reqwest::Url::parse(ep).context("invalid cache endpoint URL")?;
                ensure!(u.scheme() == "https", "cache endpoint must use HTTPS");
            }
        }
        Ok(())
    }

    pub fn resolved_local_dir(&self) -> PathBuf {
        if let Some(d) = &self.local_dir {
            return PathBuf::from(d);
        }
        env::var_os("HOME")
            .map(|h| PathBuf::from(h).join(".cache/instantcompute"))
            .unwrap_or_else(|| PathBuf::from(".ic-cache"))
    }

    /// Generate tool-specific environment variables for build acceleration.
    pub fn env_vars(&self) -> BTreeMap<String, String> {
        let mut vars = BTreeMap::new();
        let base = self.resolved_local_dir();
        if self.sccache {
            vars.insert("RUSTC_WRAPPER".into(), "sccache".into());
            match self.backend {
                CacheBackend::Local => {
                    vars.insert(
                        "SCCACHE_DIR".into(),
                        base.join("sccache").display().to_string(),
                    );
                    vars.insert(
                        "SCCACHE_CACHE_SIZE".into(),
                        format!("{}G", self.max_size_gb),
                    );
                }
                CacheBackend::R2 | CacheBackend::S3 => {
                    if let Some(b) = &self.bucket {
                        vars.insert("SCCACHE_BUCKET".into(), b.clone());
                    }
                    if let Some(ep) = &self.endpoint {
                        vars.insert("SCCACHE_ENDPOINT".into(), ep.clone());
                    }
                }
            }
        }
        if self.ccache {
            vars.insert(
                "CCACHE_DIR".into(),
                base.join("ccache").display().to_string(),
            );
            vars.insert("CCACHE_MAXSIZE".into(), format!("{}G", self.max_size_gb));
        }
        if self.buildkit {
            vars.insert("DOCKER_BUILDKIT".into(), "1".into());
            if let (CacheBackend::R2 | CacheBackend::S3, Some(b)) = (self.backend, &self.bucket) {
                vars.insert(
                    "IC_BUILDKIT_CACHE_REF".into(),
                    format!("type=s3,bucket={b},name=buildkit"),
                );
            }
        }
        if self.cargo {
            vars.insert(
                "CARGO_HOME".into(),
                base.join("cargo").display().to_string(),
            );
        }
        if self.npm {
            vars.insert(
                "npm_config_cache".into(),
                base.join("npm").display().to_string(),
            );
        }
        if self.go {
            vars.insert(
                "GOMODCACHE".into(),
                base.join("gomod").display().to_string(),
            );
            vars.insert("GOCACHE".into(), base.join("gocache").display().to_string());
        }
        if self.pip {
            vars.insert(
                "PIP_CACHE_DIR".into(),
                base.join("pip").display().to_string(),
            );
        }
        vars
    }
}

#[derive(Subcommand)]
pub enum CacheCommand {
    /// Inspect configured build cache backend, size and retention status
    Status {
        #[arg(long, default_value = "runner.json")]
        file: PathBuf,
    },
    /// Emit build cache environment variables (JSON or shell exports)
    Env {
        #[arg(long, default_value = "runner.json")]
        file: PathBuf,
        #[arg(long)]
        shell: bool,
    },
    /// Prune expired local build cache entries older than retention_days
    Prune {
        #[arg(long, default_value = "runner.json")]
        file: PathBuf,
        #[arg(long)]
        dry_run: bool,
    },
}

fn dir_stats(root: &Path) -> (u64, u64) {
    let mut files = 0u64;
    let mut bytes = 0u64;
    let Ok(entries) = fs::read_dir(root) else {
        return (0, 0);
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            let (f, b) = dir_stats(&p);
            files += f;
            bytes += b;
        } else if let Ok(meta) = entry.metadata() {
            files += 1;
            bytes = bytes.saturating_add(meta.len());
        }
    }
    (files, bytes)
}

fn prune_dir(root: &Path, cutoff_secs: u64, dry_run: bool) -> Result<(u64, u64)> {
    let mut removed_files = 0u64;
    let mut removed_bytes = 0u64;
    let Ok(entries) = fs::read_dir(root) else {
        return Ok((0, 0));
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            let (f, b) = prune_dir(&p, cutoff_secs, dry_run)?;
            removed_files += f;
            removed_bytes += b;
        } else if let Ok(meta) = entry.metadata() {
            let modified = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(u64::MAX, |d| d.as_secs());
            if modified < cutoff_secs {
                removed_files += 1;
                removed_bytes = removed_bytes.saturating_add(meta.len());
                if !dry_run {
                    let _ = fs::remove_file(&p);
                }
            }
        }
    }
    Ok((removed_files, removed_bytes))
}

fn load_cache_config(path: &Path) -> Result<CacheConfig> {
    if !path.try_exists()? {
        return Ok(CacheConfig::default());
    }
    let cfg: Config = serde_json::from_slice(&fs::read(path)?)?;
    Ok(cfg.cache.unwrap_or_default())
}

impl CacheCommand {
    pub fn execute(&self) -> Result<()> {
        match self {
            Self::Status { file } => {
                let cache = load_cache_config(file)?;
                cache.validate()?;
                let dir = cache.resolved_local_dir();
                let (files, bytes) = dir_stats(&dir);
                println!(
                    "{}",
                    json!({
                        "backend": cache.backend,
                        "bucket": cache.bucket,
                        "endpoint": cache.endpoint,
                        "local_dir": dir,
                        "local_files": files,
                        "local_bytes": bytes,
                        "max_size_gb": cache.max_size_gb,
                        "retention_days": cache.retention_days,
                        "tools": {
                            "sccache": cache.sccache,
                            "buildkit": cache.buildkit,
                            "ccache": cache.ccache,
                            "cargo": cache.cargo,
                            "npm": cache.npm,
                            "go": cache.go,
                            "pip": cache.pip,
                        }
                    })
                );
                Ok(())
            }
            Self::Env { file, shell } => {
                let cache = load_cache_config(file)?;
                cache.validate()?;
                let vars = cache.env_vars();
                if *shell {
                    for (k, v) in vars {
                        println!("export {k}='{}'", v.replace('\'', "'\\''"));
                    }
                } else {
                    println!("{}", serde_json::to_string_pretty(&vars)?);
                }
                Ok(())
            }
            Self::Prune { file, dry_run } => {
                let cache = load_cache_config(file)?;
                cache.validate()?;
                let dir = cache.resolved_local_dir();
                let cutoff = now().saturating_sub(cache.retention_days.saturating_mul(86400));
                let (files, bytes) = prune_dir(&dir, cutoff, *dry_run)?;
                println!(
                    "{}",
                    json!({"local_dir": dir, "dry_run": dry_run, "pruned_files": files, "pruned_bytes": bytes})
                );
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_r2_cache_env() {
        let cfg = CacheConfig {
            backend: CacheBackend::R2,
            endpoint: Some("https://account.r2.cloudflarestorage.com".into()),
            bucket: Some("ic-build-cache".into()),
            sccache: true,
            buildkit: true,
            ..Default::default()
        };
        assert!(cfg.validate().is_ok());
        let env = cfg.env_vars();
        assert_eq!(
            env.get("RUSTC_WRAPPER").map(String::as_str),
            Some("sccache")
        );
        assert_eq!(
            env.get("SCCACHE_BUCKET").map(String::as_str),
            Some("ic-build-cache")
        );
        assert_eq!(env.get("DOCKER_BUILDKIT").map(String::as_str), Some("1"));
    }

    #[test]
    fn rejects_insecure_remote_cache_endpoint() {
        let cfg = CacheConfig {
            backend: CacheBackend::S3,
            endpoint: Some("http://insecure.local".into()),
            bucket: Some("my-bucket".into()),
            ..Default::default()
        };
        assert!(cfg.validate().is_err());
    }
}
