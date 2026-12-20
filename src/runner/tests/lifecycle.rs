//! Run the real controller and adapters against a scripted loopback provider.
//! Each tick constructs a new controller from disk, like a process restart.
use super::*;
use std::{
    io::{BufRead, BufReader, Read},
    net::TcpListener,
    time::Instant,
};

struct Exchange {
    request: String,
    code: u16,
    body: Vec<u8>,
}
fn reply(request: &str, code: u16, body: Value) -> Exchange {
    Exchange {
        request: request.into(),
        code,
        body: body.to_string().into_bytes(),
    }
}
fn ok(request: &str, body: Value) -> Exchange {
    reply(request, 200, body)
}
struct Rig {
    host: Host,
    root: PathBuf,
    listener: TcpListener,
}
impl Drop for Rig {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
impl Rig {
    fn new(provider: &str) -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let root = env::temp_dir().join(format!(
            "ic-cert-{}-{}-{provider}",
            std::process::id(),
            listener.local_addr()?.port()
        ));
        fs::create_dir(&root)?;
        let mut host=hosts(json!({"agent":"test","accounts":[{"name":"remote","provider":provider,"key_env":"IC_FIXTURE_ONLY","snapshot":"fixture","daily_limit":1,"pools":[{"name":"linux","label":"instantcompute-linux-x64"}]}]}))?.remove(0);
        host.start_cost_cents = Some(10);
        Ok(Self {
            host,
            root,
            listener,
        })
    }
    fn state(&self) -> Result<State> {
        read(&self.root.join("state.json"))
    }
    fn tick(
        &self,
        drain: bool,
        script: Vec<Exchange>,
        expected: Option<bool>,
    ) -> Result<Vec<Value>> {
        let mut c = controller(&self.host);
        c.client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(3))
            .build()?;
        c.url = reqwest::Url::parse(&format!("http://{}/fleet", self.listener.local_addr()?))?;
        c.journal = self.root.join("state.json");
        c.budget = self.root.join("budget.json");
        c.spending = Some((self.root.join("spend.json"), 10));
        let requests = std::thread::scope(|scope| -> Result<_> {
            let handle = scope.spawn(|| c.step(drain));
            let timeout = Instant::now() + Duration::from_secs(10);
            let mut calls = vec![];
            let mut sequence = script.into_iter();
            loop {
                let (mut stream, _) = match self.listener.accept() {
                    Ok(v) => v,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        if handle.is_finished() {
                            break;
                        }
                        ensure!(Instant::now() < timeout, "fixture timed out");
                        std::thread::sleep(Duration::from_millis(1));
                        continue;
                    }
                    Err(e) => return Err(e.into()),
                };
                stream.set_nonblocking(false)?;
                stream.set_read_timeout(Some(Duration::from_secs(3)))?;
                let mut reader = BufReader::new(&stream);
                let mut first = String::new();
                reader.read_line(&mut first)?;
                let mut len = 0;
                for line in reader.by_ref().lines() {
                    let line = line?.to_ascii_lowercase();
                    if line.is_empty() {
                        break;
                    }
                    if let Some(s) = line.strip_prefix("content-length: ") {
                        len = s.parse()?
                    }
                }
                let mut data = vec![0; len];
                reader.read_exact(&mut data)?;
                let parsed: Value = serde_json::from_slice(&data).unwrap_or(Value::Null);
                let route = first
                    .split_whitespace()
                    .take(2)
                    .collect::<Vec<_>>()
                    .join(" ");
                let action = if route == "POST /fleet" {
                    parsed["op"].as_str().unwrap()
                } else {
                    route.split('?').next().unwrap()
                };
                let response = sequence
                    .next()
                    .unwrap_or_else(|| panic!("unexpected {action}"));
                assert_eq!(response.request, action);
                calls.push(parsed);
                if response.code == 0 {
                    continue;
                } // request accepted, connection lost
                write!(
                    stream,
                    "HTTP/1.1 {} Fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    response.code,
                    response.body.len()
                )?;
                stream.write_all(&response.body)?;
            }
            let result = handle.join().unwrap();
            assert_eq!(
                result.as_ref().ok().copied(),
                expected,
                "{} {result:?}",
                self.host.provider
            );
            assert_eq!(sequence.len(), 0, "missing requests");
            Ok(calls)
        })?;
        assert_eq!(read::<Budget>(&c.budget)?.used, 1);
        let spent: BTreeMap<u64, u64> = read(&self.root.join("spend.json"))?;
        assert_eq!(spent.values().sum::<u64>(), 10);
        Ok(requests)
    }
    fn start(&self, lost: bool) -> Vec<Exchange> {
        let mut script = vec![ok("demand", json!({"waiting":true}))];
        if self.host.provider == "instabox" {
            let windows: Vec<_> = ["minute", "hour", "day"]
                .map(|window| json!({"window":window,"used":0,"included":2}))
                .into();
            script.push(ok("GET /usage",json!({"cost":{"starts":{"nextStartUSD":0,"extraStarts":"fail","windows":windows}}})));
        }
        script.push(ok("claim", json!({"id":"ic-17"})));
        let (path, response) = match self.host.provider.as_str() {
            "instabox" => ("POST /machines", json!({"machineId":"guest","id":"boot"})),
            "daytona" => ("POST /sandbox", json!({"id":"guest"})),
            "boat" => ("POST /sandboxes", json!({"sandbox":{"id":"guest"}})),
            _ => ("POST /sandboxes", json!({"sandboxID":"guest"})),
        };
        script.push(reply(path, if lost { 0 } else { 200 }, response));
        script
    }
    fn path(&self) -> &str {
        match self.host.provider.as_str() {
            "instabox" => "/machines/guest",
            "daytona" => "/sandbox/guest",
            _ => "/sandboxes/guest",
        }
    }
    fn running(&self) -> Result<()> {
        let mut script = self.start(false);
        let info = json!({"state":"running","envdAccessToken":"fake","toolboxProxyUrl":"https://app.daytona.io/toolbox"});
        script.push(match self.host.provider.as_str() {
            "instabox" => ok("GET /operations/boot", json!({"state":"succeeded"})),
            "daytona" => ok("GET /sandbox/guest", json!({"state":"started"})),
            _ => ok("GET /sandboxes/guest", info.clone()),
        });
        for launch in [false, true] {
            if launch {
                script.push(ok("ready", json!({"jit":"fakeJit"})))
            }
            let success = json!({"exitCode":0});
            match self.host.provider.as_str() {
                "instabox" => script.push(ok("POST /machines/guest/exec", success)),
                "boat" => script.push(ok("POST /sandboxes/guest/commands", success)),
                "daytona" => script.extend([
                    ok("GET /sandbox/guest", info.clone()),
                    ok("POST /process/execute", success),
                ]),
                _ => {
                    let payload =
                        serde_json::to_vec(&json!({"event":{"end":{"exitCode":0,"exited":true}}}))?;
                    let mut body = vec![0];
                    body.extend((payload.len() as u32).to_be_bytes());
                    body.extend(payload);
                    script.extend([
                        ok("GET /sandboxes/guest", info.clone()),
                        Exchange {
                            request: "POST /process.Process/Start".into(),
                            code: 200,
                            body,
                        },
                    ])
                }
            }
        }
        self.tick(false, script, Some(false))?;
        assert!(self.state()?.jobs[&0].running);
        assert!(!fs::read_to_string(self.root.join("state.json"))?.contains("fakeJit"));
        Ok(())
    }
}
fn certify(provider: &str) -> Result<()> {
    let rig = Rig::new(provider)?;
    let delete = format!("DELETE {}", rig.path());
    let lookup = format!("GET {}", rig.path());
    let released = || ok("status", json!({"release":true}));
    let ack = || ok("deleted", json!({"release":true}));
    rig.running()?;
    rig.tick(
        true,
        vec![ok("status", json!({"release":false}))],
        Some(false),
    )?;
    rig.tick(true, vec![reply("status", 503, json!({}))], None)?;
    rig.tick(true, vec![ok("status", json!({}))], None)?;
    rig.tick(true, vec![released(), reply(&delete, 503, json!({}))], None)?;
    assert_eq!(rig.state()?.machine.as_deref(), Some("guest"));
    assert!(rig.state()?.retiring);
    rig.tick(false, vec![reply(&lookup, 503, json!({}))], None)?;
    rig.tick(false, vec![ok(&lookup, json!({"id":"other"}))], None)?;
    let visible = match provider {
        "boat" => json!({"sandbox":{"id":"guest"}}),
        "e2b" => json!({"sandboxID":"guest"}),
        _ => json!({"id":"guest"}),
    };
    let mut pending = vec![
        ok(&lookup, visible),
        reply(&delete, 202, json!({"id":"remove"})),
    ];
    if provider == "instabox" {
        pending.push(ok("GET /operations/remove", json!({"state":"succeeded"})))
    }
    pending.push(ok(&lookup, json!({"id":"guest"})));
    rig.tick(true, pending, None)?;
    assert_eq!(rig.state()?.machine.as_deref(), Some("guest"));
    rig.tick(
        true,
        vec![
            reply(&lookup, 404, json!({})),
            reply("deleted", 0, json!({})),
        ],
        None,
    )?;
    assert_eq!(rig.state()?.cleaned_slot, Some(0));
    rig.tick(true, vec![ok("deleted", json!({}))], None)?;
    rig.tick(true, vec![ack()], Some(true))?;
    assert!(rig.state()?.jobs.is_empty());

    // Provisioned, but readiness failed before a runner could register.
    let rig = Rig::new(provider)?;
    let mut script = rig.start(false);
    script.push(match provider {
        "instabox" => ok("GET /operations/boot", json!({"state":"failed"})),
        _ => reply(&lookup, 503, json!({})),
    });
    rig.tick(false, script, None)?;
    assert!(!rig.state()?.jobs[&0].running);
    rig.tick(
        true,
        vec![
            reply(&delete, 404, json!({})),
            ok("deleted", json!({"release":false})),
        ],
        Some(true),
    )?;
    assert!(rig.state()?.jobs.is_empty());

    let rig = Rig::new(provider)?;
    rig.running()?;
    let mut state = rig.state()?;
    state.jobs.get_mut(&0).unwrap().deadline = 0;
    save(&rig.root.join("state.json"), &state)?;
    rig.tick(
        true,
        vec![
            ok(&delete, json!({})),
            reply(&lookup, 404, json!({})),
            ack(),
        ],
        Some(true),
    )?;
    assert!(rig.state()?.jobs.is_empty());
    let rig = Rig::new(provider)?;
    let calls = rig.tick(false, rig.start(true), None)?;
    let state = rig.state()?;
    assert!(state.pending);
    let owner = state.owner.unwrap();
    let (list, tags, field) = match provider {
        "instabox" => ("GET /machines", "metadata", "machines"),
        "boat" => ("GET /sandboxes", "labels", "sandboxes"),
        "daytona" => ("GET /sandbox", "labels", "items"),
        _ => ("GET /v2/sandboxes", "metadata", "sandboxes"),
    };
    assert_eq!(calls.last().unwrap()[tags]["ic_owner"], owner);
    let item = json!({"name":"ic-17","id":"guest","sandboxID":"guest",tags:{"ic_owner":owner,"ic_job":"ic-17"}});
    let mut foreign = item.clone();
    foreign[tags]["ic_owner"] = json!("unrelated");
    rig.tick(true, vec![ok(list, json!([foreign]))], None)?;
    rig.tick(true, vec![ok(list, json!([item, item]))], None)?;
    rig.tick(true, vec![reply(list, 429, json!({}))], None)?;
    assert!(rig.state()?.pending);
    rig.tick(
        true,
        vec![
            ok(list, json!({field:[],"nextCursor":"more"})),
            ok(list, json!([item])),
            reply(&delete, 404, json!({})),
            ack(),
        ],
        Some(true),
    )?;
    let state = rig.state()?;
    assert!(!state.pending && state.machine.is_none() && state.jobs.is_empty());
    Ok(())
}
#[test]
fn instabox() -> Result<()> {
    certify("instabox")
}
#[test]
fn daytona() -> Result<()> {
    certify("daytona")
}
#[test]
fn boat() -> Result<()> {
    certify("boat")
}
#[test]
fn e2b() -> Result<()> {
    certify("e2b")
}
