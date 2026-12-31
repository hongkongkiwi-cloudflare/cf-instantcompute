use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use rsa::{
    RsaPrivateKey,
    pkcs1::DecodeRsaPrivateKey,
    pkcs1v15::SigningKey,
    signature::{SignatureEncoding, Signer},
};
use sha2::Sha256;

fn invalid() -> Error {
    Error::RustError("invalid GitHub App configuration".into())
}
fn jwt(env: &Env) -> Result<String> {
    let id = env
        .secret("GH_APP_ID")?
        .to_string()
        .parse::<u64>()
        .map_err(|_| invalid())?;
    let key = RsaPrivateKey::from_pkcs1_pem(&env.secret("GH_APP_KEY")?.to_string())
        .map_err(|_| invalid())?;
    let claims = json!({"iat":now()-60,"exp":now()+480,"iss":id});
    let data = format!(
        "{}.{}",
        B64.encode(br#"{"alg":"RS256","typ":"JWT"}"#),
        B64.encode(claims.to_string())
    );
    let signature = SigningKey::<Sha256>::new(key)
        .try_sign(data.as_bytes())
        .map_err(|_| invalid())?;
    Ok(format!("{data}.{}", B64.encode(signature.to_bytes())))
}
async fn post(path: &str, token: &str, body: Value) -> Result<Value> {
    send(path, token, Some(body)).await
}
pub(super) async fn get(path: &str, token: &str) -> Result<Value> {
    send(path, token, None).await
}
pub(super) async fn reader(env: &Env, repo: &str, target: &Value) -> Result<(u64, String)> {
    let id = target["id"].as_u64().ok_or_else(invalid)?;
    let installation = get(&format!("repos/{repo}/installation"), &jwt(env)?).await?;
    let install = installation["id"].as_u64().ok_or_else(invalid)?;
    let response = post(
        &format!("app/installations/{install}/access_tokens"),
        &jwt(env)?,
        json!({"repository_ids":[id],"permissions":{"actions":"read"}}),
    )
    .await?;
    Ok((
        install,
        response["token"].as_str().ok_or_else(invalid)?.to_owned(),
    ))
}
async fn send(path: &str, token: &str, body: Option<Value>) -> Result<Value> {
    let headers = Headers::new();
    headers.set("Authorization", &format!("Bearer {token}"))?;
    headers.set("Content-Type", "application/json")?;
    headers.set("User-Agent", "cf-instantcompute")?;
    let mut init = RequestInit::new();
    if let Some(body) = body {
        init.with_method(Method::Post)
            .with_body(Some(body.to_string().into()));
    }
    init.with_headers(headers)
        .with_redirect(RequestRedirect::Manual);
    let mut res = Fetch::Request(Request::new_with_init(
        &format!("https://api.github.com/{path}"),
        &init,
    )?)
    .send()
    .await?;
    if !(200..300).contains(&res.status_code()) {
        return Err(Error::RustError(format!(
            "GitHub HTTP {}",
            res.status_code()
        )));
    }
    res.json().await
}
pub async fn request(env: &Env, j: &Value, path: &str, body: Value) -> Result<Value> {
    let token = if let Some(id) = j["installation"].as_u64() {
        let repo = j["repo_id"].as_u64().ok_or_else(invalid)?;
        let res = post(
            &format!("app/installations/{id}/access_tokens"),
            &jwt(env)?,
            json!({"repository_ids":[repo]}),
        )
        .await?;
        res["token"].as_str().ok_or_else(invalid)?.to_owned()
    } else {
        env.secret("RUNNER_TOKEN")?.to_string()
    };
    post(path, &token, body).await
}
pub async fn failure(env: &Env, j: &Value, reason: &str) {
    if !j["installation"].is_u64() {
        return;
    }
    let Some(sha) = j["sha"].as_str() else { return };
    let repo = j["repo"].as_str().unwrap_or_default();
    let body = json!({"name":"InstantCompute provisioning","head_sha":sha,"status":"completed","conclusion":"failure","output":{"title":reason,"summary":"Check provider capacity and runner configuration. Cancel and rerun the queued job after resolving the issue."}});
    if request(env, j, &format!("repos/{repo}/check-runs"), body)
        .await
        .is_err()
    {
        console_error!("unable to report provisioning failure")
    }
}
