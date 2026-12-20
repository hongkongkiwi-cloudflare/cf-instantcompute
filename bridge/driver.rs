// Compiled inside an isolated PandaCode source snapshot, never in the Worker.
use crate::cloud::{self, sandbox};
use serde_json::{json, Value};
pub fn run() -> crate::Result<()> {
    let args: Vec<_> = std::env::args().collect();
    if args.len() == 1 || args[1] == "providers" {
        eprintln!("This is a fork of PandaCode https://github.com/aicodeking/pandacode");
        println!("{}", json!(sandbox::AGENT_PROVIDERS));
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
            "delete" => {
                api.power(id, "delete")?;
                json!(true)
            }
            "exec" => {
                let cmd: Value =
                    serde_json::from_reader(std::io::stdin()).map_err(|e| e.to_string())?;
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
