//! Proxmox VE provider client for QEMU VMs and LXC containers over the PVE REST API.
use super::*;
use clap::Subcommand;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProxmoxConfig {
    pub endpoint: String,
    pub node: String,
    pub token_id_env: String,
    pub token_secret_env: String,
    #[serde(default)]
    pub kind: ProxmoxKind,
    #[serde(default)]
    pub template_vmid: Option<u32>,
    #[serde(default)]
    pub storage: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum ProxmoxKind {
    #[default]
    Qemu,
    Lxc,
}

impl ProxmoxKind {
    pub fn api_segment(self) -> &'static str {
        match self {
            Self::Qemu => "qemu",
            Self::Lxc => "lxc",
        }
    }
}

impl ProxmoxConfig {
    pub fn validate(&self) -> Result<()> {
        let url = reqwest::Url::parse(&self.endpoint).context("invalid Proxmox endpoint URL")?;
        ensure!(
            url.scheme() == "https" && url.host().is_some(),
            "Proxmox endpoint must use HTTPS"
        );
        ensure!(safe_id(&self.node), "invalid Proxmox node name");
        ensure!(
            safe_id(&self.token_id_env) && safe_id(&self.token_secret_env),
            "invalid Proxmox credential env var names"
        );
        Ok(())
    }

    fn auth_header(&self) -> Result<String> {
        let id =
            env::var(&self.token_id_env).with_context(|| format!("set {}", self.token_id_env))?;
        let secret = env::var(&self.token_secret_env)
            .with_context(|| format!("set {}", self.token_secret_env))?;
        ensure!(
            !id.trim().is_empty() && !secret.trim().is_empty(),
            "empty Proxmox API token credentials"
        );
        Ok(format!("PVEAPIToken={id}={secret}"))
    }

    fn api_url(&self, path: &str) -> String {
        format!(
            "{}/api2/json/{}",
            self.endpoint.trim_end_matches('/'),
            path.trim_start_matches('/')
        )
    }

    pub fn node_status(&self, client: &Client) -> Result<Value> {
        self.validate()?;
        let auth = self.auth_header()?;
        let resp: Value = client
            .get(self.api_url(&format!("nodes/{}/status", self.node)))
            .header("Authorization", auth)
            .send()?
            .error_for_status()?
            .json()?;
        Ok(resp["data"].clone())
    }

    pub fn list_guests(&self, client: &Client) -> Result<Value> {
        self.validate()?;
        let auth = self.auth_header()?;
        let resp: Value = client
            .get(self.api_url(&format!("nodes/{}/{}", self.node, self.kind.api_segment())))
            .header("Authorization", auth)
            .send()?
            .error_for_status()?
            .json()?;
        Ok(resp["data"].clone())
    }

    pub fn clone_guest(
        &self,
        client: &Client,
        template: u32,
        newid: u32,
        name: &str,
    ) -> Result<Value> {
        self.validate()?;
        ensure!(valid_label(name), "invalid guest name");
        ensure!(newid >= 100, "Proxmox VMID must be >= 100");
        let auth = self.auth_header()?;
        let mut form = vec![("newid", newid.to_string()), ("name", name.to_owned())];
        if let Some(s) = &self.storage {
            form.push(("storage", s.clone()));
        }
        let resp: Value = client
            .post(self.api_url(&format!(
                "nodes/{}/{}/{template}/clone",
                self.node,
                self.kind.api_segment()
            )))
            .header("Authorization", auth)
            .form(&form)
            .send()?
            .error_for_status()?
            .json()?;
        Ok(resp["data"].clone())
    }

    pub fn delete_guest(&self, client: &Client, vmid: u32) -> Result<Value> {
        self.validate()?;
        ensure!(vmid >= 100, "Proxmox VMID must be >= 100");
        let auth = self.auth_header()?;
        let resp: Value = client
            .delete(self.api_url(&format!(
                "nodes/{}/{}/{vmid}?purge=1&destroy-unreferenced-disks=1",
                self.node,
                self.kind.api_segment()
            )))
            .header("Authorization", auth)
            .send()?
            .error_for_status()?
            .json()?;
        Ok(resp["data"].clone())
    }
}

#[derive(Subcommand)]
pub enum ProxmoxCommand {
    /// Inspect Proxmox VE node CPU, memory and storage capacity
    Probe {
        #[arg(long)]
        endpoint: String,
        #[arg(long)]
        node: String,
        #[arg(long, default_value = "IC_PROXMOX_TOKEN_ID")]
        token_id_env: String,
        #[arg(long, default_value = "IC_PROXMOX_TOKEN_SECRET")]
        token_secret_env: String,
    },
    /// List QEMU VMs or LXC containers on a Proxmox node
    List {
        #[arg(long)]
        endpoint: String,
        #[arg(long)]
        node: String,
        #[arg(long, value_enum, default_value = "qemu")]
        kind: ProxmoxKind,
        #[arg(long, default_value = "IC_PROXMOX_TOKEN_ID")]
        token_id_env: String,
        #[arg(long, default_value = "IC_PROXMOX_TOKEN_SECRET")]
        token_secret_env: String,
    },
    /// Clone a Proxmox template into a new ephemeral guest
    Clone {
        #[arg(long)]
        endpoint: String,
        #[arg(long)]
        node: String,
        #[arg(long, value_enum, default_value = "qemu")]
        kind: ProxmoxKind,
        #[arg(long)]
        template: u32,
        #[arg(long)]
        vmid: u32,
        #[arg(long)]
        name: String,
        #[arg(long)]
        storage: Option<String>,
        #[arg(long, default_value = "IC_PROXMOX_TOKEN_ID")]
        token_id_env: String,
        #[arg(long, default_value = "IC_PROXMOX_TOKEN_SECRET")]
        token_secret_env: String,
    },
    /// Destroy a Proxmox guest and purge unreferenced disks
    Delete {
        #[arg(long)]
        endpoint: String,
        #[arg(long)]
        node: String,
        #[arg(long, value_enum, default_value = "qemu")]
        kind: ProxmoxKind,
        #[arg(long)]
        vmid: u32,
        #[arg(long, default_value = "IC_PROXMOX_TOKEN_ID")]
        token_id_env: String,
        #[arg(long, default_value = "IC_PROXMOX_TOKEN_SECRET")]
        token_secret_env: String,
    },
}

impl ProxmoxCommand {
    pub fn execute(&self, client: &Client) -> Result<()> {
        match self {
            Self::Probe {
                endpoint,
                node,
                token_id_env,
                token_secret_env,
            } => {
                let cfg = ProxmoxConfig {
                    endpoint: endpoint.clone(),
                    node: node.clone(),
                    token_id_env: token_id_env.clone(),
                    token_secret_env: token_secret_env.clone(),
                    kind: ProxmoxKind::Qemu,
                    template_vmid: None,
                    storage: None,
                };
                let status = cfg.node_status(client)?;
                println!("{}", serde_json::to_string_pretty(&status)?);
                Ok(())
            }
            Self::List {
                endpoint,
                node,
                kind,
                token_id_env,
                token_secret_env,
            } => {
                let cfg = ProxmoxConfig {
                    endpoint: endpoint.clone(),
                    node: node.clone(),
                    token_id_env: token_id_env.clone(),
                    token_secret_env: token_secret_env.clone(),
                    kind: *kind,
                    template_vmid: None,
                    storage: None,
                };
                let guests = cfg.list_guests(client)?;
                println!("{}", serde_json::to_string_pretty(&guests)?);
                Ok(())
            }
            Self::Clone {
                endpoint,
                node,
                kind,
                template,
                vmid,
                name,
                storage,
                token_id_env,
                token_secret_env,
            } => {
                let cfg = ProxmoxConfig {
                    endpoint: endpoint.clone(),
                    node: node.clone(),
                    token_id_env: token_id_env.clone(),
                    token_secret_env: token_secret_env.clone(),
                    kind: *kind,
                    template_vmid: Some(*template),
                    storage: storage.clone(),
                };
                let upid = cfg.clone_guest(client, *template, *vmid, name)?;
                println!("{}", json!({"node": node, "vmid": vmid, "task": upid}));
                Ok(())
            }
            Self::Delete {
                endpoint,
                node,
                kind,
                vmid,
                token_id_env,
                token_secret_env,
            } => {
                let cfg = ProxmoxConfig {
                    endpoint: endpoint.clone(),
                    node: node.clone(),
                    token_id_env: token_id_env.clone(),
                    token_secret_env: token_secret_env.clone(),
                    kind: *kind,
                    template_vmid: None,
                    storage: None,
                };
                let upid = cfg.delete_guest(client, *vmid)?;
                println!(
                    "{}",
                    json!({"node": node, "vmid": vmid, "deleted": true, "task": upid})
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
    fn proxmox_config_requires_https_and_valid_node() {
        let mut cfg = ProxmoxConfig {
            endpoint: "https://pve.internal:8006".into(),
            node: "pve1".into(),
            token_id_env: "IC_PVE_ID".into(),
            token_secret_env: "IC_PVE_SECRET".into(),
            kind: ProxmoxKind::Qemu,
            template_vmid: Some(9000),
            storage: Some("local-lvm".into()),
        };
        assert!(cfg.validate().is_ok());
        assert_eq!(
            cfg.api_url("nodes/pve1/qemu"),
            "https://pve.internal:8006/api2/json/nodes/pve1/qemu"
        );
        cfg.endpoint = "http://pve.internal:8006".into();
        assert!(cfg.validate().is_err());
    }
}
