//! Read a single provider page. A missing resource never authorizes a retry or deletion.
use super::*;
use std::collections::BTreeSet;

fn visible(a: &Source, client: &Client) -> Result<BTreeSet<String>> {
    let Some(var) = &a.key_env else {
        let apple = a.provider == "apple";
        let out = if apple {
            local::command("apple")
                .args(["ls", "-a", "--format", "json"])
                .output()?
        } else {
            local::command(&a.provider)
                .args([
                    "ps",
                    "-a",
                    "--filter",
                    "label=ic.job",
                    "--format",
                    r#"{{.Names}} {{.Label "ic.job"}}"#,
                ])
                .output()?
        };
        ensure!(out.status.success(), "engine unavailable");
        let mut ids = BTreeSet::new();
        if apple {
            for row in serde_json::from_slice::<Vec<Value>>(&out.stdout)? {
                let c = &row["configuration"];
                if let Some(id) = c["labels"]["ic.job"].as_str()
                    && c["id"] == format!("ic-runner-{id}")
                {
                    ids.insert(id.to_owned());
                }
            }
        } else {
            for line in std::str::from_utf8(&out.stdout)?.lines() {
                let (name, id) = line.split_once(' ').context("invalid guest")?;
                if name == format!("ic-runner-{id}") {
                    ids.insert(id.into());
                }
            }
        }
        return Ok(ids);
    };
    let token = env::var(var)?;
    ensure!(!token.trim().is_empty(), "empty key");
    let (request, field, key) = match a.provider.as_str() {
        "instabox" => (
            client
                .get(Provider::Instabox.endpoint("machines"))
                .header("X-API-Key", token),
            "machines",
            "id",
        ),
        "daytona" => (
            client
                .get("https://app.daytona.io/api/sandbox")
                .bearer_auth(token),
            "items",
            "id",
        ),
        "boat" => (
            client
                .get("https://boat.dev/api/v1/sandboxes")
                .bearer_auth(token),
            "sandboxes",
            "id",
        ),
        "e2b" => (
            client
                .get("https://api.e2b.app/v2/sandboxes")
                .header("X-API-Key", token),
            "sandboxes",
            "sandboxID",
        ),
        _ => anyhow::bail!("unsupported inventory"),
    };
    let v: Value = request.send()?.error_for_status()?.json()?;
    let rows = v
        .get(field)
        .unwrap_or(&v)
        .as_array()
        .context("invalid inventory")?;
    rows.iter()
        .map(|r| r[key].as_str().map(str::to_owned).context("missing id"))
        .collect()
}
pub fn inventory(path: &Path, client: &Client) -> Result<()> {
    let cfg: Config = serde_json::from_slice(&fs::read(path)?)?;
    let hosts = cfg.hosts()?;
    let mut ok = true;
    for a in &cfg.accounts {
        let mut tracked = BTreeSet::new();
        let mut pending = 0;
        for h in hosts.iter().filter(|h| h.account == a.name) {
            let state: State = read(&path.with_extension(format!("{}.runner-state.json", h.name)))?;
            pending += usize::from(state.pending);
            if a.key_env.is_none() {
                tracked.extend(state.jobs.into_values().map(|j| j.id));
                for slot in 0..h.shared.as_ref().context("missing slots")?.slots {
                    let marker =
                        path.with_extension(format!("{}.runner-state.slot-{slot}.json", h.name));
                    if marker.try_exists()? {
                        let v: Value = read(&marker)?;
                        ensure!(v["engine"] == h.provider, "slot engine changed");
                        tracked.insert(v["id"].as_str().context("invalid slot marker")?.to_owned());
                    }
                }
            } else if let Some(id) = state.machine {
                tracked.insert(id);
            }
        }
        match visible(a, client) {
            Ok(ids) => {
                let missing = tracked.difference(&ids).count();
                ok &= missing == 0 && pending == 0;
                println!(
                    "{}",
                    json!({"account":a.name,"provider":a.provider,"visible":ids.len(),"tracked":tracked.len(),"not_visible":missing,"pending":pending,"scope":if a.key_env.is_some(){"first_page"}else{"labelled_guests"}})
                );
            }
            Err(_) => {
                ok = false;
                println!(
                    "{}",
                    json!({"account":a.name,"provider":a.provider,"error":"inventory unavailable"})
                );
            }
        }
    }
    ensure!(ok, "inspect unavailable or unresolved inventory");
    Ok(())
}
