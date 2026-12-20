// Compiled inside an isolated PandaCode source snapshot, never in the Worker.
use crate::cloud::{self, sandbox};
use serde_json::{json, Value};
fn can_stop(p: &str) -> bool {
    matches!(
        p,
        "docker"
            | "aws"
            | "gcloud"
            | "boat"
            | "daytona"
            | "runpod"
            | "digitalocean"
            | "vultr"
            | "hetzner"
            | "runloop"
            | "codesandbox"
            | "freestyle"
            | "instabox"
    )
}
fn catalog(p: &str) -> Value {
    json!({"provider":p,"keyLogin":sandbox::KEYED.contains(&p),"stop":can_stop(p),
        "route":match p{"railway"|"agentcore"=>"lifecycle","instabox"=>"native",_=>"fleet"}})
}
pub fn run() -> crate::Result<()> {
    let args: Vec<_> = std::env::args().collect();
    if args.len() == 1 || args[1] == "providers" {
        eprintln!("This is a fork of PandaCode https://github.com/aicodeking/pandacode");
        println!("{}", json!(sandbox::AGENT_PROVIDERS));
        return Ok(());
    }
    if args[1] == "catalog" {
        println!(
            "{}",
            json!(sandbox::AGENT_PROVIDERS
                .iter()
                .map(|(p, _)| catalog(p))
                .collect::<Vec<_>>())
        );
        return Ok(());
    }
    if args.len() < 4 {
        return Err("expected PROFILE_DIR PROVIDER OPERATION [ID]".into());
    }
    let dir = std::path::Path::new(&args[1]);
    if !dir.is_absolute() || !dir.is_dir() {
        return Err("profile directory must exist and be absolute".into());
    }
    crate::secret_store::setup(dir);
    let p = args[2].as_str();
    let op = args[3].as_str();
    let id = args.get(4).map(String::as_str).unwrap_or("");
    if !sandbox::AGENT_PROVIDERS.iter().any(|(name, _)| *name == p) {
        return Err("unknown provider".into());
    }
    if op == "stop" && !can_stop(p) {
        return Err("no verified separate stop operation for this provider".into());
    }
    if op == "ready" {
        println!("{}", sandbox::ready(p));
        return Ok(());
    }
    if matches!(op, "connect" | "disconnect") {
        if !sandbox::KEYED.contains(&p) {
            return Err("configure this provider with its own settings".into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if dir
                .metadata()
                .map_err(|_| "cannot inspect profile")?
                .permissions()
                .mode()
                & 0o077
                != 0
            {
                return Err("profile directory must be private".into());
            }
        }
        if op == "connect" {
            use std::io::Read;
            let input: Value = serde_json::from_reader(std::io::stdin().take(65537))
                .map_err(|_| "expected key and options JSON on stdin")?;
            let key = input["key"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .ok_or("missing key")?;
            let options = input.get("options").cloned().unwrap_or_else(|| json!({}));
            if !options.is_object() {
                return Err("expected options object".into());
            }
            sandbox::connect(p, key, &options).map_err(|_| "provider connection failed")?;
        } else {
            if id != "--yes" {
                return Err("disconnect requires --yes".into());
            }
            sandbox::disconnect(p).map_err(|_| "disconnect failed")?;
        }
        println!("true");
        return Ok(());
    }
    if op == "info" {
        let mut v = catalog(p);
        if !matches!(p, "agentcore" | "railway") {
            let api = sandbox::connected(p)?;
            let info = api.info();
            v["persistent"] = json!(info.persistent);
            v["maxUnattendedMinutes"] = json!(info.max_unattended_minutes);
        }
        println!("{v}");
        return Ok(());
    }
    if !matches!(op, "list" | "check") && !cloud::valid_native(id) {
        return Err("invalid name or ID".into());
    }
    let value = if p == "agentcore" {
        let aws = cloud::aws::Aws::connected()?;
        match op {
            "list" => json!(aws.interpreter_list()?),
            "create" => json!(aws.interpreter_start(id)?),
            "delete" => {
                aws.interpreter_stop(id)?;
                json!(true)
            }
            _ => return Err("lifecycle only".into()),
        }
    } else {
        let api = sandbox::connected(p)?;
        match op {
            "check" if !matches!(p, "railway" | "instabox") => {
                json!(api.info().max_unattended_minutes)
            }
            "list" => json!(api.list()?),
            "create" => json!(api.create(id)?),
            "state" => json!(api.state(id)?),
            "start" | "stop" | "delete" => {
                api.power(id, op)?;
                json!(true)
            }
            "keep-alive" => {
                let minutes = args
                    .get(5)
                    .and_then(|n| n.parse::<u32>().ok())
                    .filter(|n| *n > 0 && *n <= api.info().max_unattended_minutes)
                    .ok_or("invalid lifetime")?;
                api.keep_alive(id, minutes)?;
                json!(true)
            }
            "upload" | "download" => {
                use std::io::{Read, Write};
                let path = args
                    .get(5)
                    .filter(|p| !p.is_empty())
                    .ok_or("missing guest path")?;
                if op == "upload" {
                    let mut bytes = Vec::new();
                    std::io::stdin()
                        .take(16777217)
                        .read_to_end(&mut bytes)
                        .map_err(|e| e.to_string())?;
                    if bytes.len() > 16777216 {
                        return Err("upload exceeds 16 MiB".into());
                    }
                    api.upload(id, path, &bytes, true)?;
                    json!(true)
                } else {
                    let offset = match args.get(6) {
                        Some(s) => s.parse().map_err(|_| "invalid offset")?,
                        None => 0,
                    };
                    if offset > i64::MAX as u64 - 1024 * 1024 {
                        return Err("invalid offset".into());
                    }
                    let mut data = Vec::new();
                    for _ in 0..8 {
                        let chunk =
                            api.download(id, path, offset + data.len() as u64, 128 * 1024)?;
                        let n = chunk.len();
                        if n > 128 * 1024 {
                            return Err("invalid provider chunk".into());
                        }
                        data.extend(chunk);
                        if n < 128 * 1024 {
                            break;
                        }
                    }
                    std::io::stdout()
                        .write_all(&data)
                        .map_err(|e| e.to_string())?;
                    return Ok(());
                }
            }
            "spawn" | "exec" => {
                let cmd: Value =
                    serde_json::from_reader(std::io::stdin()).map_err(|e| e.to_string())?;
                if op == "spawn" {
                    api.spawn(id, cmd.as_str().ok_or("expected JSON string")?)?;
                    println!("true");
                    return Ok(());
                }
                let (code, output) = api.exec(
                    id,
                    cmd.as_str().ok_or("expected JSON string")?,
                    std::time::Duration::from_secs(180),
                )?;
                json!({"exitCode":code,"output":output})
            }
            _ => return Err("unsupported operation".into()),
        }
    };
    println!("{value}");
    Ok(())
}
