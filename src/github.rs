use super::*;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    process::Stdio,
    time::Instant,
};

#[derive(Subcommand)]
pub enum Github {
    /// Create an App via a localhost callback and provision an existing Worker
    Setup {
        /// GitHub organization owning the App. Omit for your personal account
        #[arg(long)]
        org: Option<String>,
        /// Allow other accounts to install the App. Repository allowlist still applies
        #[arg(long)]
        public: bool,
        /// Private OWNER/REPO, repeat for additional trusted repositories
        #[arg(long, required = true)]
        repo: Vec<String>,
        /// Private Wrangler configuration for the deployed Worker
        #[arg(long)]
        wrangler_config: PathBuf,
        /// Use a restricted organization runner group instead of repository registration
        #[arg(long)]
        group: Option<u64>,
    },
    /// Replace the set of private repositories permitted to launch runners
    Allow {
        #[arg(long, required = true)]
        repo: Vec<String>,
        #[arg(long)]
        wrangler_config: PathBuf,
        #[arg(long)]
        group: Option<u64>,
    },
}
fn valid(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}
fn targets(repos: &[String], group: Option<u64>) -> Result<String> {
    let mut targets = json!({});
    for repo in repos {
        let parts: Vec<_> = repo.split('/').collect();
        ensure!(
            parts.len() == 2 && parts.iter().all(|s| valid(s)),
            "expected OWNER/REPO"
        );
        let out = Command::new("gh")
            .args(["api", &format!("repos/{repo}")])
            .output()?;
        ensure!(out.status.success(), "cannot access {repo} with gh");
        let v: Value = serde_json::from_slice(&out.stdout)?;
        ensure!(
            v["private"] == true && v["full_name"] == *repo && v["id"].is_u64(),
            "use the exact name of a private repository"
        );
        if group.is_some() {
            ensure!(
                v["owner"]["type"] == "Organization" && group != Some(0),
                "runner groups need an organization and a positive ID"
            )
        }
        targets[repo] = json!({"id":v["id"],"group":group});
    }
    Ok(targets.to_string())
}
fn store(config: &Path, values: Value) -> Result<()> {
    let mut child = Command::new("wrangler")
        .args(["secret", "bulk", "--config"])
        .arg(config)
        .stdin(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(values.to_string().as_bytes())?;
    ensure!(
        child.wait()?.success(),
        "Wrangler could not save credentials"
    );
    Ok(())
}
fn open(url: &str) {
    let cmd = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    if !Command::new(cmd)
        .arg(url)
        .status()
        .is_ok_and(|s| s.success())
    {
        eprintln!("Open {url} in your browser");
    }
}
fn callback(url: &reqwest::Url, state: &str) -> Option<String> {
    if url.path() != "/callback" || !url.query_pairs().any(|(k, v)| k == "state" && v == state) {
        return None;
    }
    url.query_pairs()
        .find(|(k, v)| k == "code" && valid(v))
        .map(|(_, v)| v.into_owned())
}
pub fn run(cmd: &Github, coordinator: Option<&str>, client: &Client) -> Result<()> {
    let Github::Setup {
        org,
        public,
        repo,
        wrangler_config,
        group,
    } = cmd
    else {
        let Github::Allow {
            repo,
            wrangler_config,
            group,
        } = cmd
        else {
            unreachable!()
        };
        return store(wrangler_config, json!({"GH_TARGETS":targets(repo,*group)?}));
    };
    let url = reqwest::Url::parse(coordinator.context("set IC_COORDINATOR")?)?;
    ensure!(
        url.scheme() == "https"
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none()
            && url.username().is_empty()
            && url.password().is_none(),
        "expected HTTPS coordinator origin"
    );
    ensure!(wrangler_config.is_file(), "missing Wrangler configuration");
    let allow = targets(repo, *group)?;
    let base = if let Some(owner) = org {
        ensure!(valid(owner), "invalid organization");
        format!("https://github.com/organizations/{owner}/settings/apps/new")
    } else {
        "https://github.com/settings/apps/new".into()
    };
    let mut random = [0u8; 32];
    getrandom::fill(&mut random).map_err(|_| anyhow::anyhow!("randomness unavailable"))?;
    let state: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let local = format!("http://{}", listener.local_addr()?);
    let mut permissions = json!({"actions":"read","checks":"write"});
    permissions[if group.is_some() {
        "organization_self_hosted_runners"
    } else {
        "administration"
    }] = json!("write");
    let manifest = json!({"name":format!("InstantCompute-{}",&state[..8]),"url":"https://github.com/hongkongkiwi-cloudflare/cf-instantcompute","hook_attributes":{"url":url.join("github")?.as_str(),"active":true},"redirect_url":format!("{local}/callback"),"public":public,"default_permissions":permissions,"default_events":["workflow_job"]});
    let encoded = manifest
        .to_string()
        .replace('&', "&amp;")
        .replace('\'', "&#39;")
        .replace('<', "&lt;");
    let form = format!(
        "<title>InstantCompute</title><h1>InstantCompute</h1><form method=post action='{base}?state={state}'><input type=hidden name=manifest value='{encoded}'><button>Continue to GitHub to create the App</button></form>"
    );
    open(&format!("{local}/{state}"));
    let start = Instant::now();
    let code = loop {
        ensure!(
            start.elapsed() < Duration::from_secs(900),
            "registration timed out"
        );
        let (mut stream, _) = match listener.accept() {
            Ok(v) => v,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        stream.set_read_timeout(Some(Duration::from_secs(3)))?;
        let mut line = String::new();
        if BufReader::new((&stream).take(8192))
            .read_line(&mut line)
            .is_err()
        {
            continue;
        }
        let Some(path) = line
            .strip_prefix("GET ")
            .and_then(|s| s.split_whitespace().next())
        else {
            continue;
        };
        let Ok(request) = reqwest::Url::parse(&format!("{local}{path}")) else {
            continue;
        };
        let code = callback(&request, &state);
        let body = if request.path() == format!("/{state}") {
            &form
        } else if code.is_some() {
            "Registration received. Check your terminal for deployment status."
        } else {
            "Invalid request"
        };
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'; frame-ancestors 'none'; form-action https://github.com\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        if let Some(code) = code {
            break code;
        }
    };
    let app: Value = client
        .post(format!(
            "https://api.github.com/app-manifests/{code}/conversions"
        ))
        .header("User-Agent", "cf-instantcompute")
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| e.without_url())?
        .json()
        .map_err(|e| e.without_url())?;
    let slug = app["slug"]
        .as_str()
        .filter(|s| valid(s))
        .context("invalid app slug")?;
    let id = app["id"].as_u64().context("missing app ID")?;
    for k in ["pem", "webhook_secret"] {
        ensure!(
            app[k].as_str().is_some_and(|s| !s.is_empty()),
            "missing {k}"
        )
    }
    store(
        wrangler_config,
        json!({"GH_APP_ID":id.to_string(),"GH_APP_KEY":app["pem"],"WEBHOOK_SECRET":app["webhook_secret"],"GH_TARGETS":allow}),
    )?;
    println!("App configured. Install only on trusted repositories.");
    open(&format!("https://github.com/apps/{slug}/installations/new"));
    Ok(())
}
#[test]
fn callback_requires_matching_state() {
    let url = reqwest::Url::parse("http://127.0.0.1/callback?code=abc&state=xyz").unwrap();
    assert_eq!(callback(&url, "xyz").as_deref(), Some("abc"));
    assert!(callback(&url, "bad").is_none());
}
