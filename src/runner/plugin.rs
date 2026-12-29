//! Generic external executable provider plugin protocol (JSON over stdin/stdout).
use super::*;
use clap::Subcommand;

pub const PROTOCOL_VERSION: u32 = 1;

pub const LIFECYCLE_OPS: &[&str] = &[
    "discover",
    "capabilities",
    "authenticate",
    "quotas",
    "images",
    "create",
    "inspect",
    "exec",
    "transfer",
    "suspend",
    "resume",
    "snapshot",
    "destroy",
    "verify_cleanup",
];

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PluginRequest {
    pub protocol: u32,
    pub op: String,
    #[serde(default)]
    pub payload: Value,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PluginResponse {
    pub ok: bool,
    #[serde(default)]
    pub data: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Subcommand)]
pub enum PluginCommand {
    /// List installed external provider plugins
    List,
    /// Validate a plugin binary by running discover and capabilities
    Check { name: String },
    /// Scaffold a new executable provider plugin template
    Init {
        name: String,
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// Invoke a lifecycle operation on a provider plugin
    Call {
        name: String,
        op: String,
        #[arg(long, default_value = "{}")]
        input: String,
    },
}

pub fn plugin_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(d) = env::var("IC_PLUGIN_DIR")
        && !d.trim().is_empty()
    {
        dirs.push(PathBuf::from(d));
    }
    if let Some(home) = env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join(".config/instantcompute/plugins"));
    }
    dirs.push(PathBuf::from("plugins"));
    dirs
}

pub fn valid_plugin_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name.as_bytes()[0].is_ascii_lowercase()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub fn resolve_plugin(name: &str) -> Result<PathBuf> {
    ensure!(valid_plugin_name(name), "invalid plugin name '{name}'");
    let binary = format!("ic-provider-{name}");
    for dir in plugin_dirs() {
        let candidate = dir.join(&binary);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    anyhow::bail!("provider plugin '{binary}' not found in plugin directories")
}

pub fn invoke_plugin(path: &Path, op: &str, payload: Value) -> Result<PluginResponse> {
    ensure!(
        LIFECYCLE_OPS.contains(&op),
        "unsupported plugin operation '{op}'"
    );
    let req = PluginRequest {
        protocol: PROTOCOL_VERSION,
        op: op.to_owned(),
        payload,
    };
    let mut child = Command::new(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("failed to launch plugin {}", path.display()))?;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&req)?)?;
    let output = child.wait_with_output()?;
    ensure!(
        output.status.success(),
        "plugin exited with {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    );
    let resp: PluginResponse =
        serde_json::from_slice(&output.stdout).context("invalid JSON response from plugin")?;
    ensure!(
        resp.ok,
        "plugin error: {}",
        resp.error.as_deref().unwrap_or("unknown failure")
    );
    Ok(resp)
}

pub fn list_plugins() -> Result<Vec<(String, PathBuf)>> {
    let mut found = BTreeMap::new();
    for dir in plugin_dirs() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            if let Some(name) = path
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_prefix("ic-provider-"))
                && valid_plugin_name(name)
            {
                found.entry(name.to_owned()).or_insert(path);
            }
        }
    }
    Ok(found.into_iter().collect())
}

pub fn scaffold_plugin(name: &str, dir: Option<&Path>) -> Result<PathBuf> {
    ensure!(valid_plugin_name(name), "invalid plugin name '{name}'");
    let target_dir = match dir {
        Some(d) => d.to_path_buf(),
        None => plugin_dirs()
            .into_iter()
            .next()
            .unwrap_or_else(|| PathBuf::from("plugins")),
    };
    fs::create_dir_all(&target_dir)?;
    let path = target_dir.join(format!("ic-provider-{name}"));
    ensure!(
        !path.exists(),
        "plugin already exists at {}",
        path.display()
    );
    let script = format!(
        r#"#!/usr/bin/env sh
set -eu
REQ=$(cat)
OP=$(printf '%s' "$REQ" | sed -n 's/.*"op"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p')
case "$OP" in
  discover)
    printf '{{"ok":true,"data":{{"name":"{name}","protocol":{PROTOCOL_VERSION},"kind":"external"}}}}\n'
    ;;
  capabilities)
    printf '{{"ok":true,"data":{{"isolation":["vm","container"],"supports_snapshots":true,"supports_suspend":false,"supports_exec":true,"supports_transfer":true,"platforms":["linux-x64"]}}}}\n'
    ;;
  authenticate|quotas|images|create|inspect|exec|transfer|suspend|resume|snapshot|destroy|verify_cleanup)
    printf '{{"ok":true,"data":{{"op":"%s","status":"stub"}}}}\n' "$OP"
    ;;
  *)
    printf '{{"ok":false,"error":"unsupported op"}}\n'
    exit 1
    ;;
esac
"#
    );
    fs::write(&path, script)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
    }
    Ok(path)
}

impl PluginCommand {
    pub fn execute(&self) -> Result<()> {
        match self {
            Self::List => {
                let plugins = list_plugins()?;
                println!(
                    "{}",
                    json!({
                        "protocol": PROTOCOL_VERSION,
                        "plugins": plugins.iter().map(|(n, p)| json!({"name": n, "path": p})).collect::<Vec<_>>()
                    })
                );
                Ok(())
            }
            Self::Check { name } => {
                let path = resolve_plugin(name)?;
                let disc = invoke_plugin(&path, "discover", json!({}))?;
                let caps = invoke_plugin(&path, "capabilities", json!({}))?;
                println!(
                    "{}",
                    json!({"name": name, "path": path, "discover": disc.data, "capabilities": caps.data})
                );
                Ok(())
            }
            Self::Init { name, dir } => {
                let path = scaffold_plugin(name, dir.as_deref())?;
                println!("{}", json!({"created": path, "name": name}));
                Ok(())
            }
            Self::Call { name, op, input } => {
                let path = resolve_plugin(name)?;
                let payload: Value = serde_json::from_str(input).context("invalid --input JSON")?;
                let resp = invoke_plugin(&path, op, payload)?;
                println!("{}", serde_json::to_string_pretty(&resp)?);
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_scaffold_and_invoke_roundtrip() {
        let dir = env::temp_dir().join(format!("ic-plugin-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = scaffold_plugin("demo-cloud", Some(&dir)).unwrap();
        let disc = invoke_plugin(&path, "discover", json!({})).unwrap();
        assert!(disc.ok);
        assert_eq!(disc.data["name"], "demo-cloud");
        let caps = invoke_plugin(&path, "capabilities", json!({})).unwrap();
        assert_eq!(caps.data["supports_exec"], true);
        assert!(invoke_plugin(&path, "not_an_op", json!({})).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_invalid_plugin_names() {
        assert!(valid_plugin_name("proxmox-custom"));
        assert!(!valid_plugin_name("../evil"));
        assert!(!valid_plugin_name("Upper"));
        assert!(!valid_plugin_name(""));
    }
}
