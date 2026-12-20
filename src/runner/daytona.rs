//! Dedicated Linux snapshots only. No shared Docker engine inside a sandbox.
use super::*;
use reqwest::{Method, blocking::RequestBuilder};

fn toolbox(proxy: &str, id: &str) -> Result<String> {
    let url = reqwest::Url::parse(proxy)?;
    ensure!(
        safe_id(id)
            && url.scheme() == "https"
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url
                .host_str()
                .is_some_and(|s| s == "app.daytona.io" || s.ends_with(".daytona.io")),
        "untrusted toolbox URL"
    );
    Ok(format!(
        "{}/{id}/process/execute",
        proxy.trim_end_matches('/')
    ))
}
impl Controller<'_> {
    pub(super) fn daytona(&self, m: Method, path: &str) -> Result<RequestBuilder> {
        let url = format!("https://app.daytona.io/api/sandbox{path}");
        #[cfg(test)]
        let url = self
            .fixture(&format!("/sandbox{path}"))
            .map(String::from)
            .unwrap_or(url);
        Ok(self
            .client
            .request(m, url)
            .bearer_auth(self.sandbox_token()?))
    }
    pub(super) fn dt_create(&self, id: &str, owner: &str) -> Result<(String, String)> {
        let v:Value=self.daytona(Method::POST,"")?.json(&json!({"name":id,"snapshot":self.host.snapshot,"labels":{"ic_owner":owner},"autoStopInterval":65,"autoDeleteInterval":0})).send()?.error_for_status()?.json()?;
        let native = v["id"]
            .as_str()
            .filter(|s| safe_id(s))
            .context("missing sandbox ID")?;
        Ok((native.into(), native.into()))
    }
    pub(super) fn dt_wait(&self, id: &str) -> Result<()> {
        for _ in 0..60 {
            let v: Value = self
                .daytona(Method::GET, &format!("/{id}"))?
                .send()?
                .error_for_status()?
                .json()?;
            if v["state"] == "started" {
                return Ok(());
            }
            std::thread::sleep(Duration::from_secs(3));
        }
        anyhow::bail!("Daytona startup timed out")
    }
    pub(super) fn dt_delete(&self, id: &str) -> Result<()> {
        let r = self.daytona(Method::DELETE, &format!("/{id}"))?.send()?;
        if r.status() != reqwest::StatusCode::NOT_FOUND {
            r.error_for_status()?;
            guest::confirm_absent(self.daytona(Method::GET, &format!("/{id}"))?)?;
        }
        Ok(())
    }
    pub(super) fn dt_exec(&self, id: &str, script: &str, input: &str) -> Result<()> {
        let v: Value = self
            .daytona(Method::GET, &format!("/{id}"))?
            .send()?
            .error_for_status()?
            .json()?;
        let url = toolbox(
            v["toolboxProxyUrl"].as_str().context("missing toolbox")?,
            id,
        )?;
        #[cfg(test)]
        let url = self
            .fixture("/process/execute")
            .map(String::from)
            .unwrap_or(url);
        let cmd = format!(
            "sh -c '{}' <<'IC_END'\n{input}\nIC_END",
            script.replace('\'', "'\"'\"'")
        );
        let r: Value = self
            .client
            .post(url)
            .bearer_auth(self.sandbox_token()?)
            .json(&json!({"command":cmd,"timeout":180}))
            .send()?
            .error_for_status()?
            .json()?;
        ensure!(r["exitCode"] == 0, "Daytona command failed");
        Ok(())
    }
    pub(super) fn dt_find(&self, owner: &str) -> Result<Value> {
        let req = self
            .daytona(Method::GET, "")?
            .query(&[("labels", json!({"ic_owner":owner}).to_string())]);
        inventory::pages(req, "daytona", "items")
    }
}
#[test]
fn restricted_toolbox() {
    assert!(toolbox("https://app.daytona.io/toolbox", "sb1").is_ok());
    assert!(toolbox("https://app.daytona.io.example.org", "sb1").is_err());
    assert!(toolbox("http://app.daytona.io", "sb1").is_err());
}
