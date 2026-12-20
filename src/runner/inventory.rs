//! Read bounded provider inventories. A missing resource never authorizes a retry or deletion.
use super::*;
use std::collections::BTreeSet;

fn continuation(v: &Value, header: Option<&str>) -> Result<Option<String>> {
    let mut cursor = None;
    for item in [
        &v["nextCursor"],
        &v["next_cursor"],
        &v["pageInfo"]["nextCursor"],
        &v["pagination"]["nextCursor"],
        &v["nextToken"],
    ] {
        if item.is_null() {
            continue;
        }
        let s = item.as_str().context("invalid continuation")?;
        if !s.is_empty() {
            ensure!(cursor.is_none_or(|old| old == s), "conflicting cursors");
            cursor = Some(s);
        }
    }
    if let Some(token) = header.filter(|s| !s.is_empty()) {
        ensure!(
            cursor.is_none_or(|old| old == token),
            "conflicting continuation"
        );
        cursor = Some(token);
    }
    let more = v["hasMore"] == true
        || v["pageInfo"]["hasMore"] == true
        || v["pagination"]["hasMore"] == true
        || v["totalPages"].as_u64().is_some_and(|n| n > 1);
    ensure!(!more || cursor.is_some(), "incomplete provider page");
    ensure!(cursor.is_none_or(|s| s.len() <= 8192), "oversized cursor");
    Ok(cursor.map(str::to_owned))
}
pub(super) fn pages(
    request: reqwest::blocking::RequestBuilder,
    provider: &str,
    field: &str,
) -> Result<Value> {
    let mut seen = BTreeSet::new();
    let mut rows = Vec::new();
    let param = if provider == "e2b" {
        "nextToken"
    } else {
        "cursor"
    };
    let mut next = None::<String>;
    for _ in 0..100 {
        let mut r = request
            .try_clone()
            .context("cannot repeat inventory request")?;
        if let Some(token) = next.take() {
            r = r.query(&[(param, token)])
        }
        let res = r
            .send()
            .map_err(reqwest::Error::without_url)?
            .error_for_status()
            .map_err(reqwest::Error::without_url)?;
        let header = res
            .headers()
            .get("x-next-token")
            .map(|v| v.to_str().map(str::to_owned))
            .transpose()?;
        let mut v: Value = res.json().map_err(reqwest::Error::without_url)?;
        next = continuation(&v, header.as_deref())?;
        let list = if v.is_array() { &mut v } else { &mut v[field] };
        rows.append(list.as_array_mut().context("missing provider list")?);
        ensure!(rows.len() <= 50000, "inventory row limit exceeded");
        let Some(token) = next.as_ref() else {
            return Ok(Value::Array(rows));
        };
        ensure!(seen.insert(token.clone()), "repeated continuation");
    }
    anyhow::bail!("inventory page limit exceeded")
}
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
    let v = pages(request, &a.provider, field)?;
    let rows = v.as_array().context("invalid inventory")?;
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
                    json!({"account":a.name,"provider":a.provider,"visible":ids.len(),"tracked":tracked.len(),"untracked_visible":ids.difference(&tracked).count(),"not_visible":missing,"pending":pending,"scope":if a.key_env.is_some(){"provider_listing"}else{"labelled_guests"}})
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cursor_contracts() {
        for v in [
            json!({"nextCursor":"a"}),
            json!({"pageInfo":{"hasMore":true,"nextCursor":"a"}}),
            json!({"next_cursor":"a"}),
        ] {
            assert_eq!(continuation(&v, None).unwrap().as_deref(), Some("a"));
        }
        assert_eq!(
            continuation(&json!([]), Some("b")).unwrap().as_deref(),
            Some("b")
        );
        for v in [
            json!({"pageInfo":{"hasMore":true}}),
            json!({"nextCursor":4}),
            json!({"nextCursor":"a","nextToken":"b"}),
        ] {
            assert!(continuation(&v, None).is_err());
        }
    }
    #[test]
    fn follow_pages_and_reject_cycles() {
        use std::io::Read;
        for cycle in [true, false] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/list", listener.local_addr().unwrap());
            let server = std::thread::spawn(move || {
                for i in 0..2 {
                    let (mut socket, _) = listener.accept().unwrap();
                    let mut data = [0; 2048];
                    let n = socket.read(&mut data).unwrap();
                    if i == 1 {
                        assert!(String::from_utf8_lossy(&data[..n]).contains("cursor=a%2Fb"));
                    }
                    let body=json!({"machines":[{"id":i}],"nextCursor":if i==0||cycle{Some("a/b")}else{None}}).to_string();
                    write!(
                        socket,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .unwrap();
                }
            });
            let result = pages(
                Client::builder().no_proxy().build().unwrap().get(url),
                "instabox",
                "machines",
            );
            server.join().unwrap();
            if cycle {
                assert!(result.is_err())
            } else {
                assert_eq!(result.unwrap()[1]["id"], 1)
            }
        }
    }
}
