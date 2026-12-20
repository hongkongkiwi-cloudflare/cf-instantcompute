//! Resolve the engine once at enrollment. Never switch engines under a live journal.
use super::*;
pub(super) const TAG: &str = "ic-runner:local";
pub(super) fn valid_tag(s: &str) -> bool {
    s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".:/_-".contains(&c))
}
pub(super) fn command(engine: &str) -> Command {
    let mut cmd = match engine {
        "apple" => Command::new("container"),
        firecracker::ENGINE => firecracker::command(),
        _ => Command::new(engine),
    };
    cmd.env_remove("IC_FORGEJO_RUNNER_JSON")
        .env_remove("IC_GITEA_RUNNER_JSON")
        .env_remove("IC_WOODPECKER_SECRET")
        .env_remove("IC_VIEWER_TOKEN")
        .env_remove("IC_TOKEN")
        .env_remove("IC_GITLAB_TOKEN")
        .env_remove("IC_AZURE_PAT")
        .env_remove("IC_BUILDKITE_TOKEN")
        .env_remove("IC_JENKINS_SECRET")
        .env_remove("IC_FLEET_TOKEN")
        .env_remove("IC_GITHUB_TOKEN")
        .env_remove("IC_ADMIN_TOKEN");
    cmd
}
pub(super) fn inspect(engine: &str, image: &str) -> Result<(String, String)> {
    if engine == firecracker::ENGINE {
        firecracker::check()?;
    }
    let output = command(engine).args(["image", "inspect", image]).output()?;
    ensure!(output.status.success(), "image unavailable on {engine}");
    let v: Value = serde_json::from_slice(&output.stdout)?;
    metadata(engine, &v[0])
}
fn metadata(engine: &str, row: &Value) -> Result<(String, String)> {
    let os = if engine == "apple" {
        &row["variants"][0]["platform"]["os"]
    } else {
        &row["Os"]
    };
    ensure!(os == "linux", "expected a Linux guest");
    let (id, arch) = if engine == "apple" {
        (
            &row["configuration"]["descriptor"]["digest"],
            &row["variants"][0]["platform"]["architecture"],
        )
    } else {
        (row.get("Id").unwrap_or(&row["ID"]), &row["Architecture"])
    };
    let raw = id.as_str().context("missing image ID")?;
    let hash = raw.strip_prefix("sha256:").unwrap_or(raw);
    ensure!(
        hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid digest"
    );
    let arch = match arch.as_str() {
        Some("arm64") => "arm64",
        Some("amd64") => "x64",
        _ => anyhow::bail!("unsupported image architecture"),
    };
    Ok((format!("sha256:{hash}"), arch.into()))
}
const ENGINES: [&str; 4] = ["apple", "firecracker", "docker", "podman"];
pub fn probe(tag: &str) -> Result<()> {
    ensure!(valid_tag(tag), "invalid local image tag");
    let mut selected = None;
    let mut engines = vec![];
    for name in ENGINES {
        match choose(name, tag) {
            Ok((_, digest, arch)) => {
                selected.get_or_insert(name);
                engines.push(json!({"engine":name,"available":true,"image":digest,"arch":arch}))
            }
            Err(e) => engines.push(json!({"engine":name,"available":false,"reason":e.to_string()})),
        }
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({"selected":selected,"engines":engines}))?
    );
    Ok(())
}
pub(super) fn choose(request: &str, tag: &str) -> Result<(String, String, String)> {
    ensure!(valid_tag(tag), "invalid local image tag");
    if request == firecracker::ENGINE {
        let (id, arch) = inspect(request, tag)?;
        return Ok((request.to_owned(), id, arch));
    }
    let mut errors = vec![];
    for engine in ENGINES {
        if request != "auto" && request != engine {
            continue;
        }
        if engine == "apple" && !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            continue;
        }
        if engine == "apple"
            && !command(engine)
                .args(["system", "status"])
                .output()
                .is_ok_and(|o| {
                    o.status.success()
                        && String::from_utf8_lossy(&o.stdout)
                            .lines()
                            .any(|s| s.split_whitespace().eq(["status", "running"]))
                })
        {
            errors.push("apple unavailable".into());
            continue;
        }
        match inspect(engine, tag) {
            Ok((id, arch)) => return Ok((engine.into(), id, arch)),
            Err(e) => errors.push(format!("{engine}: {e}")),
        }
    }
    anyhow::bail!(
        "build or import {tag} on a running engine ({})",
        errors.join(", ")
    )
}
impl Controller<'_> {
    pub(super) fn apple_start(&self, name: &str, id: &str, image: &str) -> Result<()> {
        self.local_check()?;
        let guest = self.host.shared.as_ref().context("missing guest")?;
        self.docker(
            None,
            &[
                "run",
                "--rm",
                "-d",
                "--name",
                name,
                "--label",
                &format!("ic.job={id}"),
                "--cap-drop",
                "ALL",
                "--ulimit",
                "nproc=512:512",
                "--cpus",
                &guest.cpus().to_string(),
                "--memory",
                &format!("{}m", guest.memory()),
                "--user",
                "1000:1000",
                self.host.snapshot.as_deref().unwrap_or(TAG),
                "sleep",
                "3600",
            ],
            "",
        )?;
        let out = command("apple").args(["inspect", name]).output()?;
        ensure!(out.status.success(), "Apple container inspection failed");
        let v: Value = serde_json::from_slice(&out.stdout)?;
        let c = &v[0]["configuration"];
        ensure!(
            c["image"]["descriptor"]["digest"] == image && c["labels"]["ic.job"] == id,
            "unexpected guest image or job"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_local_metadata() {
        let id = "a".repeat(64);
        let digest = format!("sha256:{id}");
        let mut guest = json!({"configuration":{"descriptor":{"digest":digest}},"variants":[{"platform":{"os":"linux","architecture":"arm64"}}]});
        assert_eq!(
            metadata("apple", &guest).unwrap(),
            (digest.clone(), "arm64".into())
        );
        guest["variants"][0]["platform"]["os"] = json!("windows");
        assert!(metadata("apple", &guest).is_err());
        assert_eq!(
            metadata(
                "podman",
                &json!({"Id":id,"Architecture":"amd64","Os":"linux"})
            )
            .unwrap(),
            (digest, "x64".into())
        );
        assert!(
            metadata(
                "docker",
                &json!({"Id":"tag","Architecture":"amd64","Os":"linux"})
            )
            .is_err()
        );
    }
}
