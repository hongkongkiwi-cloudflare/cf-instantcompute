//! Linux sandbox providers. Control-plane keys never go to the guest endpoint.
use super::*;
use reqwest::{Method, blocking::RequestBuilder};
pub(super) enum Sandbox {
    Boat,
    E2b,
}
impl Controller<'_> {
    pub(super) fn sandbox(&self) -> Option<Sandbox> {
        match self.host.provider.as_str() {
            "boat" => Some(Sandbox::Boat),
            "e2b" => Some(Sandbox::E2b),
            _ => None,
        }
    }
}
impl Sandbox {
    pub(super) fn api(
        &self,
        c: &Controller<'_>,
        method: Method,
        path: &str,
    ) -> Result<RequestBuilder> {
        let token = c.sandbox_token()?;
        #[cfg(test)]
        if let Some(url) = c.fixture(path) {
            return Ok(c.client.request(method, url));
        }
        Ok(match self {
            Self::Boat => c
                .client
                .request(method, format!("https://boat.dev/api/v1{path}"))
                .bearer_auth(token),
            Self::E2b => c
                .client
                .request(method, format!("https://api.e2b.app{path}"))
                .header("X-API-Key", token),
        })
    }
    fn payload(&self, snapshot: &str, name: &str, owner: &str) -> Value {
        let tags = json!({"ic_owner":owner,"ic_job":name});
        match self {
            Self::Boat => json!({"from":snapshot,"ttlSeconds":3900,"labels":tags,"noEnv":true}),
            Self::E2b => {
                json!({"templateID":snapshot,"timeout":3600,"secure":true,"autoPause":false,"metadata":tags})
            }
        }
    }
    pub fn create(&self, c: &Controller<'_>, name: &str, owner: &str) -> Result<(String, String)> {
        let mut req = self.api(c, Method::POST, "/sandboxes")?;
        if matches!(self, Self::Boat) {
            req = req.header("Idempotency-Key", owner)
        }
        let mut payload = self.payload(
            c.host.snapshot.as_deref().context("missing snapshot")?,
            name,
            owner,
        );
        if matches!(self, Self::Boat) && c.host.shared.is_some() {
            payload["ttlSeconds"] = json!(7200);
        }
        let data: Value = req.json(&payload).send()?.error_for_status()?.json()?;
        let id = match self {
            Self::Boat => &data["sandbox"]["id"],
            Self::E2b => &data["sandboxID"],
        }
        .as_str()
        .filter(|s| safe_id(s))
        .context("missing sandbox ID")?;
        Ok((id.into(), id.into()))
    }
    pub fn recover(&self, c: &Controller<'_>, name: &str, owner: &str) -> Result<String> {
        let (route, filter, tags, key) = match self {
            Self::Boat => ("/sandboxes", "label", "labels", "id"),
            Self::E2b => ("/v2/sandboxes", "metadata", "metadata", "sandboxID"),
        };
        let req = self
            .api(c, Method::GET, route)?
            .query(&[(filter, format!("ic_owner={owner}"))]);
        let data = inventory::pages(req, &c.host.provider, "sandboxes")?;
        let rows = data.as_array().context("invalid inventory")?;
        let mut found = rows
            .iter()
            .filter(|m| m[tags]["ic_owner"] == owner && m[tags]["ic_job"] == name);
        let id = found
            .next()
            .and_then(|r| r[key].as_str())
            .filter(|s| safe_id(s))
            .context("missing owned sandbox")?;
        ensure!(found.next().is_none(), "ambiguous sandbox");
        Ok(id.into())
    }
    fn info(&self, c: &Controller<'_>, id: &str) -> Result<Value> {
        ensure!(safe_id(id), "invalid sandbox");
        Ok(self
            .api(c, Method::GET, &format!("/sandboxes/{id}"))?
            .send()?
            .error_for_status()?
            .json()?)
    }
    pub fn wait(&self, c: &Controller<'_>, id: &str) -> Result<()> {
        for _ in 0..40 {
            let data = self.info(c, id)?;
            let s = data.get("sandbox").unwrap_or(&data);
            match s["status"].as_str().or(s["state"].as_str()) {
                Some("ready" | "idle" | "running") => return Ok(()),
                Some("error" | "archived" | "paused") => anyhow::bail!("sandbox unavailable"),
                _ => std::thread::sleep(Duration::from_secs(3)),
            }
        }
        anyhow::bail!("sandbox startup timeout")
    }
    pub fn delete(&self, c: &Controller<'_>, id: &str) -> Result<()> {
        let mut req = self.api(c, Method::DELETE, &format!("/sandboxes/{id}"))?;
        if matches!(self, Self::Boat) {
            req = req.header("X-Ascii-Confirm-Delete", id)
        }
        let r = req.send()?;
        if r.status() != reqwest::StatusCode::NOT_FOUND {
            r.error_for_status()?;
            guest::confirm_absent(self.api(c, Method::GET, &format!("/sandboxes/{id}"))?)?;
        }
        Ok(())
    }
    pub fn boat_status(&self, c: &Controller<'_>, id: &str, cmd: &str, input: &str) -> Result<i64> {
        ensure!(matches!(self, Self::Boat), "expected Boat");
        let r: Value = self
            .api(c, Method::POST, &format!("/sandboxes/{id}/commands"))?
            .json(&json!({"command":cmd,"stdin":input,"timeoutSeconds":180}))
            .send()?
            .error_for_status()?
            .json()?;
        ensure!(r["timedOut"] != true, "Boat command timeout");
        r["exitCode"].as_i64().context("missing Boat exit code")
    }
    pub fn exec(&self, c: &Controller<'_>, id: &str, cmd: &str, input: &str) -> Result<()> {
        match self {
            Self::Boat => {
                ensure!(
                    self.boat_status(c, id, cmd, input)? == 0,
                    "Boat command failed"
                );
                Ok(())
            }
            Self::E2b => {
                let info = self.info(c, id)?;
                let token = info["envdAccessToken"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .context("secure E2B template required")?;
                let domain = info["domain"].as_str().unwrap_or("e2b.app");
                ensure!(
                    domain == "e2b.app"
                        || domain.ends_with(".e2b.app")
                            && domain
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b)),
                    "unexpected E2B domain"
                );
                let payload = serde_json::to_vec(
                    &json!({"process":{"cmd":"/bin/bash","args":["-c",format!("(\n{cmd}\n) <<'IC_INPUT'\n{input}\nIC_INPUT")]},"stdin":false}),
                )?;
                let mut frame = vec![0];
                frame.extend((payload.len() as u32).to_be_bytes());
                frame.extend(payload);
                let url = format!("https://49983-{id}.{domain}/process.Process/Start");
                #[cfg(test)]
                let url = c
                    .fixture("/process.Process/Start")
                    .map(String::from)
                    .unwrap_or(url);
                let response = c
                    .client
                    .post(url)
                    .basic_auth("user", Some(""))
                    .header("X-Access-Token", token)
                    .header("Content-Type", "application/connect+json")
                    .header("Connect-Protocol-Version", "1")
                    .header("Connect-Timeout-Ms", "180000")
                    .body(frame)
                    .send()?
                    .error_for_status()?;
                let mut bytes = vec![];
                use std::io::Read;
                response.take(4_194_304).read_to_end(&mut bytes)?;
                exit_status(&bytes)
            }
        }
    }
}
fn exit_status(mut bytes: &[u8]) -> Result<()> {
    let mut success = false;
    while !bytes.is_empty() {
        ensure!(bytes.len() >= 5, "truncated event");
        let len = u32::from_be_bytes(bytes[1..5].try_into()?) as usize;
        let (data, rest) = bytes[5..]
            .split_at_checked(len)
            .context("truncated payload")?;
        let msg: Value = serde_json::from_slice(data)?;
        ensure!(
            matches!(bytes[0], 0 | 2) && msg["error"].is_null(),
            "process stream failed"
        );
        if let Some(end) = msg.pointer("/event/end").filter(|v| v.is_object()) {
            success = end["exitCode"].as_i64().unwrap_or(0) == 0 && end["exited"] != false;
        }
        bytes = rest;
    }
    ensure!(success, "process failed or missing exit event");
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sandbox_requests() {
        let b = Sandbox::Boat.payload("runner", "ic-1", "marker");
        assert_eq!(b["noEnv"], true);
        assert_eq!(b["labels"]["ic_owner"], "marker");
        let e = Sandbox::E2b.payload("runner", "ic-1", "marker");
        assert_eq!(e["secure"], true);
        assert_eq!(e["metadata"]["ic_job"], "ic-1");
    }
    #[test]
    fn stream_requires_success() {
        for code in [0, 3] {
            let v = json!({"event":{"end":{"exitCode":code}}}).to_string();
            let mut buf = vec![0];
            buf.extend((v.len() as u32).to_be_bytes());
            buf.extend(v.as_bytes());
            assert_eq!(exit_status(&buf).is_ok(), code == 0);
            buf.pop();
            assert!(exit_status(&buf).is_err());
        }
    }
}
