//! Local Kata Firecracker guests. Never use the containerd default runtime.
use super::*;
pub const ENGINE: &str = "firecracker";
pub(super) const RUNTIME: &str = "io.containerd.run.kata-fc.v2";

pub fn command() -> Command {
    let mut cmd = Command::new("nerdctl");
    cmd.args([
        "--namespace",
        "instantcompute",
        "--snapshotter",
        "devmapper",
    ]);
    cmd
}

pub fn launch(cmd: &mut Command, args: &[&str]) {
    cmd.args(["run", "--runtime", RUNTIME]).args(&args[1..]);
}

pub fn check() -> Result<()> {
    ensure!(
        cfg!(target_os = "linux"),
        "Firecracker requires a Linux KVM host"
    );
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/kvm")
        .context("KVM unavailable")?;
    let plugins = Command::new("ctr").args(["plugins", "ls"]).output()?;
    ensure!(
        plugins.status.success() && ready(&String::from_utf8_lossy(&plugins.stdout)),
        "devmapper snapshotter unavailable"
    );
    ensure!(
        env::split_paths(&env::var_os("PATH").unwrap_or_default())
            .any(|p| p.join("containerd-shim-kata-fc-v2").is_file()),
        "missing Kata Firecracker shim"
    );
    Ok(())
}
fn ready(plugins: &str) -> bool {
    plugins.lines().any(|s| {
        let mut columns = s.split_whitespace();
        columns.next() == Some("io.containerd.snapshotter.v1")
            && columns.next() == Some("devmapper")
            && columns.next_back() == Some("ok")
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn requires_healthy_snapshotter() {
        assert!(ready(
            "io.containerd.snapshotter.v1 devmapper linux/amd64 ok"
        ));
        assert!(!ready(
            "io.containerd.snapshotter.v1 devmapper linux/amd64 error\nio.containerd.snapshotter.v1 overlayfs linux/amd64 ok"
        ));
    }
    #[test]
    fn isolated_lifecycle() {
        for args in [
            vec!["run", "--pull=never", "sha256:abc"],
            vec!["exec", "guest", "true"],
            vec!["rm", "-f", "guest"],
        ] {
            let mut cmd = local::command(ENGINE);
            if args[0] == "run" {
                launch(&mut cmd, &args);
            } else {
                cmd.args(&args);
            }
            let argv: Vec<_> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
            assert_eq!(
                &argv[..4],
                [
                    "--namespace",
                    "instantcompute",
                    "--snapshotter",
                    "devmapper"
                ]
            );
            assert_eq!(argv.contains(&RUNTIME), args[0] == "run");
            assert_eq!(argv.last(), args.last());
        }
    }
}
