const { Miniflare, Response } = require("miniflare");
const assert = require("node:assert/strict");
const crypto = require("node:crypto");
const { privateKey, publicKey } = crypto.generateKeyPairSync("rsa", {
  modulusLength: 2048,
});
const key = { ...publicKey.export({ format: "jwk" }), kid: "demo" };
function oidc(aud) {
  const now = Math.floor(Date.now() / 1000);
  const enc = (o) => Buffer.from(JSON.stringify(o)).toString("base64url");
  const payload =
    enc({ alg: "RS256", kid: "demo" }) +
    "." +
    enc({
      nbf: now - 10,
      exp: now + 60,
      sub: "repo:org/repo:ref:refs/heads/main",
      aud,
      iss: "https://token.actions.githubusercontent.com",
    });
  return (
    payload +
    "." +
    crypto
      .sign("RSA-SHA256", Buffer.from(payload), privateKey)
      .toString("base64url")
  );
}
let n = 2;
const seen = [];
const mf = new Miniflare({
  compatibilityDate: "2026-01-01",
  modules: [
    { type: "ESModule", path: "worker/build/index.js" },
    { type: "CompiledWasm", path: "worker/build/index_bg.wasm" },
  ],
  durableObjects: { SCHEDULER: { className: "Scheduler", useSQLite: true } },
  bindings: {
    OIDC_SUBJECT: "repo:org/repo:ref:refs/heads/main",
    OIDC_AUDIENCE: "https://ic",
    POOL: JSON.stringify({
      accounts: [
        { name: "a", key_env: "WORKSPACE", runner: "instabox-medium" },
      ],
    }),
    WORKSPACE: "mock",
    IC_TOKEN: "fake",
    ADMIN_TOKEN: "x".repeat(32),
    FLEET_START_LIMITS: JSON.stringify({"3600":6}),
    FLEET_BUDGET: JSON.stringify({daily_cents:60,labels:{"instantcompute-medium":10,"instantcompute-macos-arm64":10,"instantcompute-windows-x64":10,"instantcompute-shared-linux-x64":10}}),
    VIEWER_TOKEN: "v".repeat(32),
    FLEET_TOKEN: "y".repeat(32),
    GH_TARGETS: JSON.stringify({"org/repo":{id:7}}),
    GH_APP_ID: "123",
    GH_APP_KEY: privateKey.export({type:"pkcs1",format:"pem"}),
    WEBHOOK_SECRET: "mock-secret",
  },
  outboundService: async (req) => {
    const path = new URL(req.url).pathname;
    seen.push(req.method + " " + path);
    if (path === "/.well-known/jwks") return Response.json({ keys: [key] });
    if (path === "/v1/usage")
      return Response.json({
        cost: {
          starts: {
            extraStarts: "fail",
            nextStartUSD: 0,
            windows: ["day", "hour", "minute"].map((window) => ({
              window,
              used: 0,
              included: n,
            })),
          },
        },
      });
    if (path === "/v1/machines")
      return Response.json({ machineId: "m", id: "op" });
    if (path === "/v1/operations/op")
      return Response.json({ state: "succeeded" });
    if (path === "/app/installations/42/access_tokens") {
      const [h,p,s] = req.headers.get("Authorization").slice(7).split(".");
      assert(crypto.verify("RSA-SHA256",Buffer.from(h+"."+p),publicKey,Buffer.from(s,"base64url")));
      assert.equal(JSON.parse(Buffer.from(p,"base64url")).iss,123);
      assert.deepEqual(await req.json(),{repository_ids:[7]});
      return Response.json({token:"short-lived"});
    }
    if (path.endsWith("/generate-jitconfig")) {
      assert.equal(req.headers.get("Authorization"),"Bearer short-lived");
      assert.deepEqual((await req.json()).labels,["instantcompute-medium"]);
      return Response.json({ encoded_jit_config: "mock-config" });
    }
    if (path.endsWith("/exec")) return Response.json({ exitCode: 0 });
    if (req.method === "DELETE") return Response.json({ id: "del" });
    return new Response("", { status: 404 });
  },
});
async function webhook(action,id=7,priv=true,job=123,label="instantcompute-medium") {
  const body = JSON.stringify({
    action,
    installation:{id:42}, repository: { id, full_name: "org/repo", private: priv },
    workflow_job: {
      id: job,
      runner_name: "ic-"+job,
      labels: [label],
    },
  });
  return (
    await mf.dispatchFetch("https://ic/github", {
      method: "POST",
      body,
      headers: {
        "X-GitHub-Event": "workflow_job",
        "X-Hub-Signature-256":
          "sha256=" +
          crypto.createHmac("sha256", "mock-secret").update(body).digest("hex"),
      },
    })
  ).text();
}
async function main() {
  const api = (path,key,body={}) => mf.dispatchFetch("https://ic/"+path,{
    method:"POST", headers:{Authorization:"Bearer "+key},body:JSON.stringify(body)
  });
  assert.equal((await mf.dispatchFetch("https://ic/dashboard")).status,200);
  assert.equal((await api("admin","fake")).status,401);
  assert.equal((await api("fleet","x".repeat(32))).status,401);
  const preview = async (token) =>
    mf.dispatchFetch("https://ic/preview", {
      method: "POST",
      body: "{}",
      headers: { Authorization: "Bearer " + token },
    });
  assert.equal((await preview(oidc("wrong"))).status, 401);
  assert.equal((await preview(oidc("https://ic"))).status, 200);
  const responses = await Promise.all(
    Array.from({ length: 8 }, async () => {
      let r = await mf.dispatchFetch("https://ic/reserve", {
        method: "POST",
        body: "{}",
        headers: { Authorization: "Bearer fake" },
      });
      return await r.text();
    }),
  );
  assert(responses.every((v) => v === "null" || JSON.parse(v).account === "a"));
  assert.equal(
    responses.filter((x) => JSON.parse(x)?.account == "a").length,
    2,
  );
  n = 10;
  assert.equal(await webhook("queued",8),"ignored");
  assert.equal(await webhook("queued",7,false),"ignored");
  assert.equal(await webhook("queued"), "accepted");
  assert.equal(await webhook("queued"), "duplicate");
  await new Promise((r) => setTimeout(r, 12000));
  assert.equal(await webhook("completed"), "accepted");
  await new Promise((r) => setTimeout(r, 4500));
  assert.equal(seen.filter((x) => x === "POST /v1/machines").length, 1);
  assert(seen.includes("POST /v1/machines/m/exec"));
  assert(seen.includes("DELETE /v1/machines/m"));
  n=0;
  assert.equal(await webhook("queued",7,true,124),"accepted");
  await new Promise(r=>setTimeout(r,3500));
  const fleet=(op,agent="agent1")=>api("fleet","y".repeat(32),{op,agent,id:"ic-124",account:"docker1",label:"instantcompute-medium"});
  assert.deepEqual(await (await fleet("claim")).json(),{id:"ic-124"});
  assert.equal(await (await fleet("claim","other")).json(),null);
  assert.equal((await (await fleet("ready","other")).json()).release,true);
  assert.equal((await (await fleet("ready")).json()).jit,"mock-config");
  assert.equal((await fleet("ready")).status,409);
  assert.equal(await webhook("completed",7,true,124),"accepted");
  assert.equal((await (await fleet("status")).json()).release,true);
  assert.equal((await fleet("deleted")).status,200);
  n=10;
  for (const [i,label] of ["instantcompute-macos-arm64","instantcompute-windows-x64","instantcompute-shared-linux-x64"].entries()) {
    assert.equal(await webhook("queued",7,true,200+i,label),"accepted");
    const demand=async()=> (await api("fleet","y".repeat(32),{op:"demand",agent:"slot"+i,label})).json();
    assert.equal((await demand()).waiting,true);
    const claim = async label => (await api("fleet","y".repeat(32),{op:"claim",agent:"slot"+i,account:"test",label})).json();
    assert.equal(await claim("instantcompute-medium"),null);
    assert.deepEqual(await claim(label),{id:"ic-"+(200+i)});
    assert.equal((await demand()).waiting,false);
  }
  const retry=async(op,agent)=>(await api("fleet","y".repeat(32),{op,agent,account:agent==="slot0"?"test":"retry",id:"ic-200",label:"instantcompute-macos-arm64"})).json();
  assert.equal((await api("fleet","y".repeat(32),{op:"deleted",agent:"slot0",account:"wrong",id:"ic-200",label:"instantcompute-macos-arm64"})).status,403);
  await retry("deleted","slot0");
  assert.deepEqual(await retry("claim","replacement"),{id:"ic-200"});
  await retry("deleted","replacement");
  assert.equal((await retry("demand","third")).waiting,false);
  assert.equal(await webhook("queued",7,true,301,"instantcompute-shared-linux-x64"),"accepted");
  const exhausted=await api("fleet","y".repeat(32),{op:"claim",agent:"new",account:"other",label:"instantcompute-shared-linux-x64"});
  assert.equal(await exhausted.json(),null);
  assert.equal((await api("admin","v".repeat(32))).status,200);
  assert.equal((await mf.dispatchFetch("https://ic/admin",{method:"POST",headers:{Authorization:"Bearer "+"v".repeat(32),"X-IC-Action":"pause"}})).status,401);
  const control=action=>mf.dispatchFetch('https://ic/admin',{method:'POST',headers:{Authorization:'Bearer '+'x'.repeat(32),'X-IC-Action':action}});
  assert.deepEqual((await (await control("pause/test")).json()).paused_accounts,["test"]);
  assert.equal((await api("fleet","y".repeat(32),{op:"demand",account:"test",agent:"agent1",metrics:{slots:2,active:1,cpus:4,secret:"never stored"},label:"instantcompute-shared-linux-x64"})).status,200);
  assert.deepEqual((await (await control("resume/test")).json()).paused_accounts,[]);
  assert.equal((await control("invalid")).status,400);
  assert.equal((await (await control("pause")).json()).paused,true);
  assert.equal(await (await preview(oidc("https://ic"))).json(),null);
  assert.equal((await (await control("resume")).json()).paused,false);
  const report=await (await api("admin","x".repeat(32))).json();
  assert.equal(report.hosts["test/agent1"].cpus,4);
  assert.equal(report.hosts["test/agent1"].secret,undefined);
  assert.equal(report.start_windows[0].remaining,0);
  assert.equal(report.spend.timestamps,undefined);
  assert.equal(report.jobs.find(x=>x.id==="ic-124").phase,"done");
  assert(!JSON.stringify(report).includes("mock-config"));
}
main().finally(async () => {
  console.log(seen);
  await mf.dispose();
});
