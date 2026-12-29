//! Bring-your-own-server SSH host discovery, remote execution, and file transfer.
use super::*;
use clap::Subcommand;

pub fn valid_ssh_alias(s: &str) -> bool {
    valid_label(s) && s.as_bytes()[0].is_ascii_alphanumeric()
}

pub fn base_ssh_command(alias: &str) -> Result<Command> {
    ensure!(valid_ssh_alias(alias), "invalid SSH host alias '{alias}'");
    let mut c = local::command("ssh");
    c.args([
        "-T",
        "-a",
        "-x",
        "-S",
        "none",
        "-oBatchMode=yes",
        "-oStrictHostKeyChecking=yes",
        "-oForwardAgent=no",
        "-oClearAllForwardings=yes",
        "-oConnectTimeout=10",
        alias,
    ]);
    Ok(c)
}

#[derive(Subcommand)]
pub enum SshCommand {
    /// Discover OS, architecture, CPU, memory, disk and container runtimes on a remote SSH host
    Probe { alias: String },
    /// Execute a command on a remote SSH host
    Exec {
        alias: String,
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// Copy a local file or directory to a remote SSH host (alias:/remote/path) or vice versa
    Cp { source: String, destination: String },
}

pub fn probe_remote(alias: &str) -> Result<Value> {
    let script = r#"
os=$(uname -s 2>/dev/null || echo unknown)
arch=$(uname -m 2>/dev/null || echo unknown)
cpus=$(nproc 2>/dev/null || sysctl -n hw.ncpu 2>/dev/null || echo 0)
mem_kb=$(awk '/MemTotal/ {print $2}' /proc/meminfo 2>/dev/null || sysctl -n hw.memsize 2>/dev/null | awk '{print int($1/1024)}' || echo 0)
runtimes=""
for r in docker podman nerdctl incus virsh qemu-system-x86_64 tart; do
  if command -v "$r" >/dev/null 2>&1; then
    runtimes="${runtimes}${runtimes:+,}\"$r\""
  fi
done
printf '{"os":"%s","arch":"%s","cpus":%s,"memory_mib":%s,"runtimes":[%s]}\n' "$os" "$arch" "$cpus" "$((mem_kb / 1024))" "$runtimes"
"#;
    let output = base_ssh_command(alias)?
        .arg("sh -c")
        .arg(script)
        .stdin(Stdio::null())
        .output()?;
    ensure!(
        output.status.success(),
        "SSH probe failed on '{alias}': {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    let info: Value =
        serde_json::from_slice(&output.stdout).context("invalid JSON from remote SSH probe")?;
    Ok(json!({"alias": alias, "host": info}))
}

pub fn copy_path(source: &str, destination: &str) -> Result<()> {
    let mut c = local::command("scp");
    c.args([
        "-r",
        "-oBatchMode=yes",
        "-oStrictHostKeyChecking=yes",
        "-oForwardAgent=no",
        "-oClearAllForwardings=yes",
        "-oConnectTimeout=10",
        "--",
        source,
        destination,
    ]);
    let status = c.status()?;
    ensure!(status.success(), "file transfer failed");
    Ok(())
}

impl SshCommand {
    pub fn execute(&self) -> Result<()> {
        match self {
            Self::Probe { alias } => {
                let info = probe_remote(alias)?;
                println!("{}", serde_json::to_string_pretty(&info)?);
                Ok(())
            }
            Self::Exec { alias, command } => {
                let mut cmd = base_ssh_command(alias)?;
                let escaped = command
                    .iter()
                    .map(|a| format!("'{}'", a.replace('\'', "'\\''")))
                    .collect::<Vec<_>>()
                    .join(" ");
                let status = cmd.arg(escaped).status()?;
                if !status.success() {
                    std::process::exit(status.code().unwrap_or(1));
                }
                Ok(())
            }
            Self::Cp {
                source,
                destination,
            } => copy_path(source, destination),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_ssh_alias() {
        assert!(valid_ssh_alias("homelab-1"));
        assert!(!valid_ssh_alias("-oProxyCommand=evil"));
        assert!(!valid_ssh_alias("host;rm"));
    }
}
