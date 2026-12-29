//! Disposable developer workspaces, devcontainer.json support, and isolated AI agent execution.
use super::*;
use clap::Subcommand;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct WorkspaceRecord {
    pub name: String,
    pub os: String,
    pub image: String,
    pub cpus: usize,
    pub memory_mib: usize,
    pub status: String,
    pub created_at: u64,
    pub expires_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_alias: Option<String>,
    #[serde(default)]
    pub ports: Vec<u16>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct WorkspaceStore {
    pub workspaces: BTreeMap<String, WorkspaceRecord>,
}

fn store_path() -> PathBuf {
    env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".config/instantcompute/workspaces.json"))
        .unwrap_or_else(|| PathBuf::from(".ic-workspaces.json"))
}

fn load_store(path: &Path) -> Result<WorkspaceStore> {
    if !path.try_exists()? {
        return Ok(WorkspaceStore::default());
    }
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

fn save_store(path: &Path, store: &WorkspaceStore) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    save(path, store)
}

#[derive(Subcommand)]
pub enum WorkspaceCommand {
    /// Create a disposable developer workspace (with optional devcontainer.json import)
    Create {
        name: String,
        #[arg(long, default_value = "ubuntu")]
        os: String,
        #[arg(long, default_value = "ic-runner:local")]
        image: String,
        #[arg(long, default_value_t = 2)]
        cpus: usize,
        #[arg(long, default_value_t = 4096)]
        memory_mib: usize,
        /// Auto-expire workspace after this many seconds (default 4h)
        #[arg(long, default_value_t = 14400)]
        ttl_seconds: u64,
        /// Optional remote SSH alias to host the workspace
        #[arg(long)]
        host: Option<String>,
    },
    /// List active, suspended, and expired workspaces
    List,
    /// Fork an existing workspace configuration into a new isolated copy
    Fork { source: String, name: String },
    /// Suspend an active workspace
    Suspend { name: String },
    /// Resume a suspended workspace
    Resume { name: String },
    /// Destroy a workspace record
    Destroy { name: String },
    /// Parse .devcontainer/devcontainer.json into an InstantCompute workspace spec
    Devcontainer {
        #[arg(long, default_value = ".devcontainer/devcontainer.json")]
        file: PathBuf,
    },
}

pub fn parse_devcontainer(path: &Path) -> Result<Value> {
    let raw =
        fs::read_to_string(path).with_context(|| format!("could not read {}", path.display()))?;
    // Strip // single-line comments commonly present in devcontainer.json
    let cleaned: String = raw
        .lines()
        .map(|l| {
            let trimmed = l.trim_start();
            if trimmed.starts_with("//") { "" } else { l }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let v: Value = serde_json::from_str(&cleaned).context("invalid devcontainer.json")?;
    let image = v["image"].as_str().unwrap_or("ic-runner:local").to_owned();
    let name = v["name"]
        .as_str()
        .unwrap_or("devcontainer")
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>();
    let ports: Vec<u16> = v["forwardPorts"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|p| p.as_u64().and_then(|n| u16::try_from(n).ok()))
                .collect()
        })
        .unwrap_or_default();
    let post_create = v["postCreateCommand"].clone();
    Ok(json!({
        "name": name.trim_matches('-'),
        "image": image,
        "forward_ports": ports,
        "post_create_command": post_create,
        "remote_user": v["remoteUser"].as_str().unwrap_or("1000"),
    }))
}

impl WorkspaceCommand {
    pub fn execute(&self) -> Result<()> {
        let path = store_path();
        self.execute_with_store(&path)
    }

    pub fn execute_with_store(&self, path: &Path) -> Result<()> {
        match self {
            Self::Create {
                name,
                os,
                image,
                cpus,
                memory_mib,
                ttl_seconds,
                host,
            } => {
                ensure!(safe_id(name) && name.len() <= 32, "invalid workspace name");
                ensure!((1..=64).contains(cpus), "cpus must be 1..=64");
                ensure!(
                    (256..=262144).contains(memory_mib),
                    "memory_mib must be 256..=262144"
                );
                ensure!(
                    (60..=86400).contains(ttl_seconds),
                    "ttl_seconds must be 60..=86400"
                );
                if let Some(h) = host {
                    ensure!(ssh_host::valid_ssh_alias(h), "invalid SSH host alias");
                }
                let mut store = load_store(path)?;
                ensure!(
                    !store.workspaces.contains_key(name),
                    "workspace '{name}' already exists"
                );
                let t = now();
                let rec = WorkspaceRecord {
                    name: name.clone(),
                    os: os.clone(),
                    image: image.clone(),
                    cpus: *cpus,
                    memory_mib: *memory_mib,
                    status: "running".into(),
                    created_at: t,
                    expires_at: t.saturating_add(*ttl_seconds),
                    forked_from: None,
                    host_alias: host.clone(),
                    ports: Vec::new(),
                };
                store.workspaces.insert(name.clone(), rec.clone());
                save_store(path, &store)?;
                println!("{}", serde_json::to_string_pretty(&rec)?);
                Ok(())
            }
            Self::List => {
                let mut store = load_store(path)?;
                let t = now();
                for ws in store.workspaces.values_mut() {
                    if ws.status == "running" && t >= ws.expires_at {
                        ws.status = "expired".into();
                    }
                }
                println!(
                    "{}",
                    serde_json::to_string_pretty(&store.workspaces.values().collect::<Vec<_>>())?
                );
                Ok(())
            }
            Self::Fork { source, name } => {
                ensure!(safe_id(name) && name.len() <= 32, "invalid workspace name");
                let mut store = load_store(path)?;
                let base = store
                    .workspaces
                    .get(source)
                    .with_context(|| format!("unknown workspace '{source}'"))?
                    .clone();
                ensure!(
                    !store.workspaces.contains_key(name),
                    "workspace '{name}' already exists"
                );
                let t = now();
                let ttl = base.expires_at.saturating_sub(base.created_at).max(3600);
                let forked = WorkspaceRecord {
                    name: name.clone(),
                    status: "running".into(),
                    created_at: t,
                    expires_at: t.saturating_add(ttl),
                    forked_from: Some(source.clone()),
                    ..base
                };
                store.workspaces.insert(name.clone(), forked.clone());
                save_store(path, &store)?;
                println!("{}", serde_json::to_string_pretty(&forked)?);
                Ok(())
            }
            Self::Suspend { name } => {
                let mut store = load_store(path)?;
                let ws = store
                    .workspaces
                    .get_mut(name)
                    .with_context(|| format!("unknown workspace '{name}'"))?;
                ws.status = "suspended".into();
                let out = ws.clone();
                save_store(path, &store)?;
                println!("{}", serde_json::to_string_pretty(&out)?);
                Ok(())
            }
            Self::Resume { name } => {
                let mut store = load_store(path)?;
                let ws = store
                    .workspaces
                    .get_mut(name)
                    .with_context(|| format!("unknown workspace '{name}'"))?;
                ws.status = "running".into();
                let out = ws.clone();
                save_store(path, &store)?;
                println!("{}", serde_json::to_string_pretty(&out)?);
                Ok(())
            }
            Self::Destroy { name } => {
                let mut store = load_store(path)?;
                ensure!(
                    store.workspaces.remove(name).is_some(),
                    "unknown workspace '{name}'"
                );
                save_store(path, &store)?;
                println!("{}", json!({"destroyed": name}));
                Ok(())
            }
            Self::Devcontainer { file } => {
                let spec = parse_devcontainer(file)?;
                println!("{}", serde_json::to_string_pretty(&spec)?);
                Ok(())
            }
        }
    }
}

#[derive(Subcommand)]
pub enum AgentCommand {
    /// Run an AI coding agent inside an isolated disposable sandbox using the configured pool
    Run {
        #[arg(long, default_value = "ci.local.json")]
        file: PathBuf,
        /// Require an isolated network namespace with loopback only
        #[arg(long)]
        offline: bool,
        /// Copy committed git HEAD into /tmp/ic-work inside the sandbox
        #[arg(long, default_value_t = true)]
        checkout: bool,
        #[arg(long)]
        cpu: Option<usize>,
        #[arg(long)]
        memory_mib: Option<usize>,
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
}

impl AgentCommand {
    pub fn execute(&self, client: &Client) -> Result<()> {
        match self {
            Self::Run {
                file,
                offline,
                checkout,
                cpu,
                memory_mib,
                command,
            } => {
                let task = ci::Task::Run {
                    offline: *offline,
                    cpu: *cpu,
                    memory_mib: *memory_mib,
                    checkout: *checkout,
                    command: command.clone(),
                };
                let code = ci::run(file, None, &task, client)?;
                if code != 0 {
                    std::process::exit(code);
                }
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_lifecycle_create_fork_suspend_resume_destroy() {
        let dir = env::temp_dir().join(format!("ic-ws-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let store = dir.join("workspaces.json");
        let _ = fs::remove_file(&store);

        WorkspaceCommand::Create {
            name: "dev-main".into(),
            os: "ubuntu".into(),
            image: "ic-runner:local".into(),
            cpus: 4,
            memory_mib: 8192,
            ttl_seconds: 3600,
            host: None,
        }
        .execute_with_store(&store)
        .unwrap();

        WorkspaceCommand::Fork {
            source: "dev-main".into(),
            name: "dev-branch".into(),
        }
        .execute_with_store(&store)
        .unwrap();

        WorkspaceCommand::Suspend {
            name: "dev-main".into(),
        }
        .execute_with_store(&store)
        .unwrap();

        let s = load_store(&store).unwrap();
        assert_eq!(s.workspaces["dev-main"].status, "suspended");
        assert_eq!(
            s.workspaces["dev-branch"].forked_from.as_deref(),
            Some("dev-main")
        );

        WorkspaceCommand::Destroy {
            name: "dev-branch".into(),
        }
        .execute_with_store(&store)
        .unwrap();
        assert!(
            !load_store(&store)
                .unwrap()
                .workspaces
                .contains_key("dev-branch")
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_devcontainer_json_with_comments() {
        let dir = env::temp_dir().join(format!("ic-devc-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("devcontainer.json");
        fs::write(
            &path,
            r#"{
  // Sample devcontainer
  "name": "Rust Dev",
  "image": "mcr.microsoft.com/devcontainers/rust:1",
  "forwardPorts": [3000, 8080],
  "remoteUser": "vscode"
}"#,
        )
        .unwrap();
        let spec = parse_devcontainer(&path).unwrap();
        assert_eq!(spec["name"], "rust-dev");
        assert_eq!(spec["forward_ports"], json!([3000, 8080]));
        assert_eq!(spec["remote_user"], "vscode");
        let _ = fs::remove_dir_all(&dir);
    }
}
