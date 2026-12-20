use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use hmac::{Hmac, Mac};
use rsa::{
    BigUint, RsaPublicKey,
    pkcs1v15::{Signature, VerifyingKey},
    signature::Verifier,
};
use sha2::Sha256;
pub fn signed(secret: &str, data: &[u8], header: &str) -> bool {
    let Some(sig) = header
        .strip_prefix("sha256=")
        .and_then(|v| hex::decode(v).ok())
    else {
        return false;
    };
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(data);
    !secret.is_empty() && mac.verify_slice(&sig).is_ok()
}
pub async fn oidc(env: &Env, token: &str) -> Option<()> {
    let expected = env.var("OIDC_SUBJECT").ok()?.to_string();
    let mut parts = token.split('.');
    let (h, p, s) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let header: Value = serde_json::from_slice(&B64.decode(h).ok()?).ok()?;
    if header["alg"] != "RS256" {
        return None;
    }
    let kid = header["kid"].as_str()?;
    let keys: Value = Fetch::Url(
        "https://token.actions.githubusercontent.com/.well-known/jwks"
            .parse()
            .ok()?,
    )
    .send()
    .await
    .ok()?
    .json()
    .await
    .ok()?;
    let k = keys["keys"]
        .as_array()?
        .iter()
        .find(|k| k["kid"] == kid && k["kty"] == "RSA")?;
    let num = |v: &Value| Some(BigUint::from_bytes_be(&B64.decode(v.as_str()?).ok()?));
    let key = RsaPublicKey::new(num(&k["n"])?, num(&k["e"])?).ok()?;
    let sig = Signature::try_from(B64.decode(s).ok()?.as_slice()).ok()?;
    VerifyingKey::<Sha256>::new(key)
        .verify(format!("{h}.{p}").as_bytes(), &sig)
        .ok()?;
    let claims: Value = serde_json::from_slice(&B64.decode(p).ok()?).ok()?;
    (claims["iss"] == "https://token.actions.githubusercontent.com"
        && claims["aud"] == env.var("OIDC_AUDIENCE").ok()?.to_string()
        && claims["sub"] == expected
        && claims["exp"].as_u64()? > now()
        && claims["nbf"].as_u64()? <= now())
    .then_some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn github_signature() {
        let signature = "sha256=757107ea0eb2509fc211221cce984b8a37570b6d7586c22c46f4379c8b043e17";
        assert!(signed(
            "It's a Secret to Everybody",
            b"Hello, World!",
            signature
        ));
        assert!(!signed("It's a Secret to Everybody", b"changed", signature));
        assert!(!signed("wrong", b"Hello, World!", signature));
        assert!(!signed("", b"", ""));
    }
}
