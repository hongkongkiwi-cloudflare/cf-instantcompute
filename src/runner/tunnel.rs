//! Short-lived private previews via a trusted OpenSSH destination.
use super::*;
use std::time::Instant;

#[derive(clap::Args)]
pub struct Preview {
    /// Loopback port on the service side of the connection
    port: std::num::NonZeroU16,
    /// Trusted SSH host alias. Use a dedicated alias with no extra forwards.
    #[arg(long)]
    via: String,
    /// Expiration in seconds, minutes or hours (maximum 24 hours)
    #[arg(long,default_value="1h",value_parser=duration)]
    expires: Duration,
}

fn duration(s: &str) -> Result<Duration, String> {
    let bad = "expected a duration from 1s to 24h";
    let (n, f) = ['s', 'm', 'h']
        .into_iter()
        .zip([1, 60, 3600])
        .find_map(|(u, f)| s.strip_suffix(u).map(|n| (n, f)))
        .ok_or(bad)?;
    let t = n
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(f))
        .filter(|t| (1..=86400).contains(t))
        .ok_or(bad)?;
    Ok(Duration::from_secs(t))
}

fn ssh(user: Option<&str>) -> Command {
    let mut c = local::command("ssh");
    c.args([
        "-T",
        "-n",
        "-a",
        "-x",
        "-S",
        "none",
        "-oBatchMode=yes",
        "-oStrictHostKeyChecking=yes",
        "-oExitOnForwardFailure=yes",
        "-oConnectTimeout=10",
        "-oServerAliveInterval=15",
        "-oServerAliveCountMax=2",
        "-oForkAfterAuthentication=no",
    ]);
    if let Some(u) = user {
        c.args(["-l", u]);
    }
    c
}
fn alias(s: &str) -> bool {
    valid_label(s) && s.as_bytes()[0].is_ascii_alphanumeric()
}
impl Preview {
    pub fn open(&self, listen: Option<std::num::NonZeroU16>, user: Option<&str>) -> Result<()> {
        ensure!(
            alias(&self.via) && user.is_none_or(alias),
            "invalid SSH alias or user"
        );
        let mut c = ssh(user);
        let ttl = self.expires.as_secs();
        if user.is_some() {
            // Only the remote Unix account and administrators can traverse this directory.
            let mut nonce = [0u8; 16];
            getrandom::fill(&mut nonce).map_err(|_| anyhow::anyhow!("entropy unavailable"))?;
            let dir = format!("/tmp/ic-{:032x}", u128::from_le_bytes(nonce));
            ensure!(
                ssh(user)
                    .args([
                        "-oClearAllForwardings=yes",
                        &self.via,
                        &format!("umask 077 && mkdir -m 700 {dir}")
                    ])
                    .status()?
                    .success(),
                "could not prepare private socket directory"
            );
            let socket = format!("{dir}/preview.sock");
            c.args([
                "-R",
                &format!("{socket}:127.0.0.1:{}", self.port),
                &self.via,
                &format!("trap 'rm -f {socket} && rmdir {dir}' EXIT; sleep {ttl}"),
            ]);
            eprintln!("Requested remote Unix socket {socket} for {ttl}s");
        } else {
            let port = listen.unwrap_or(self.port);
            c.args([
                "-L",
                &format!("127.0.0.1:{port}:127.0.0.1:{}", self.port),
                &self.via,
                &format!("sleep {ttl}"),
            ]);
            eprintln!("Requested local preview at 127.0.0.1:{port} for {ttl}s");
        }
        let deadline = Instant::now() + self.expires;
        let mut child = c.spawn()?;
        loop {
            if let Some(status) = child.try_wait()? {
                ensure!(status.success(), "SSH tunnel failed");
                return Ok(());
            }
            if Instant::now() >= deadline {
                child.kill()?;
                child.wait()?;
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}
#[test]
fn bounded_expiration() {
    for bad in ["0s", "1", "-5m", "25h", "18446744073709551615h"] {
        assert!(duration(bad).is_err())
    }
    assert_eq!(duration("24h").unwrap().as_secs(), 86400);
    assert!(!alias("-oCommand"));
    assert!(!alias("user;exit"));
}
