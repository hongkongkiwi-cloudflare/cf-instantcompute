//! Optional Worker module toggles. Core router endpoints stay always-on.
use serde::Serialize;
use worker::Env;

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Features {
    pub router: bool,
    pub dashboard: bool,
    pub config_api: bool,
    pub mcp: bool,
    pub telemetry: bool,
}

fn flag(env: &Env, name: &str) -> bool {
    match env.var(name) {
        Ok(v) => !matches!(
            v.to_string().trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "no" | "off" | "disabled"
        ),
        Err(_) => true,
    }
}

impl Features {
    pub fn from_env(env: &Env) -> Self {
        Self {
            router: true,
            dashboard: flag(env, "DASHBOARD_ENABLED"),
            config_api: flag(env, "CONFIG_API_ENABLED"),
            mcp: flag(env, "MCP_ENABLED"),
            telemetry: flag(env, "TELEMETRY_ENABLED"),
        }
    }
}
