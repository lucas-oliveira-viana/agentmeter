use std::path::PathBuf;
use std::sync::Mutex;

use serde_json::Value;

use crate::http;
use crate::model::{ProviderError, ProviderId, ProviderStatus, Usage, UsageProvider, UsageWindow};
use crate::util::{now_secs, parse_iso8601, window_label};

const OK_TTL: u64 = 300;
const ERR_TTL: u64 = 120;

struct Cache {
    at: u64,
    result: Option<Result<Usage, ProviderError>>,
}

pub struct Claude {
    root: PathBuf,
    cache: Mutex<Cache>,
}

impl Claude {
    pub fn new(root: PathBuf) -> Self {
        Self { root, cache: Mutex::new(Cache { at: 0, result: None }) }
    }

    fn creds_path(&self) -> PathBuf {
        self.root.join(".credentials.json")
    }

    fn fetch(&self) -> Result<Usage, ProviderError> {
        let raw = std::fs::read_to_string(self.creds_path()).map_err(|e| ProviderError::Io(e.to_string()))?;
        let v: Value = serde_json::from_str(&raw).map_err(|e| ProviderError::Parse(e.to_string()))?;
        drop(raw);
        let oauth = v.get("claudeAiOauth").ok_or_else(|| ProviderError::Unavailable("sessão do Claude Code não encontrada".into()))?;
        let token = oauth
            .get("accessToken")
            .and_then(|t| t.as_str())
            .ok_or_else(|| ProviderError::Unavailable("sessão do Claude Code sem token".into()))?;
        let expires_ms = oauth.get("expiresAt").and_then(|e| e.as_u64()).unwrap_or(u64::MAX);
        if expires_ms / 1000 <= now_secs() {
            return Err(ProviderError::Unavailable("sessão expirada; abra o Claude Code para renová-la".into()));
        }
        let plan = oauth.get("subscriptionType").and_then(|p| p.as_str()).map(str::to_string);

        let resp = http::get(
            "api.anthropic.com",
            "/api/oauth/usage",
            &[
                ("Authorization", format!("Bearer {token}")),
                ("anthropic-beta", "oauth-2025-04-20".to_string()),
                ("Accept", "application/json".to_string()),
            ],
        )
        .map_err(ProviderError::Io)?;

        match resp.status {
            200 => {}
            401 | 403 => return Err(ProviderError::Unavailable("sessão rejeitada; abra o Claude Code para renová-la".into())),
            429 => return Err(ProviderError::Io("limite de consultas atingido, aguardando".into())),
            s => return Err(ProviderError::Io(format!("HTTP {s}"))),
        }

        let body: Value = serde_json::from_slice(&resp.body).map_err(|e| ProviderError::Parse(e.to_string()))?;
        let mut windows = Vec::new();
        for (key, minutes) in [("five_hour", 300u64), ("seven_day", 10080u64)] {
            let Some(w) = body.get(key).filter(|w| !w.is_null()) else { continue };
            let Some(used) = w.get("utilization").and_then(|u| u.as_f64()) else { continue };
            windows.push(UsageWindow {
                label: window_label(minutes),
                used_percent: used,
                window_minutes: minutes,
                resets_at: w.get("resets_at").and_then(|r| r.as_str()).and_then(parse_iso8601),
                group: None,
            });
        }
        if windows.is_empty() {
            return Err(ProviderError::Parse("resposta sem janelas de uso".into()));
        }
        Ok(Usage {
            provider: ProviderId::ClaudeCode,
            plan,
            windows,
            source: "api.anthropic.com/api/oauth/usage".into(),
            observed_at: now_secs(),
        })
    }
}

impl UsageProvider for Claude {
    fn id(&self) -> ProviderId {
        ProviderId::ClaudeCode
    }

    fn detect(&self) -> ProviderStatus {
        if !self.root.exists() {
            return ProviderStatus::NotInstalled;
        }
        if !self.creds_path().exists() {
            return ProviderStatus::NotAuthenticated;
        }
        ProviderStatus::Available
    }

    fn usage(&self) -> Result<Usage, ProviderError> {
        let now = now_secs();
        let mut c = self.cache.lock().map_err(|_| ProviderError::Io("lock".into()))?;
        if let Some(r) = &c.result {
            let ttl = if r.is_ok() { OK_TTL } else { ERR_TTL };
            if now < c.at + ttl {
                return r.clone();
            }
        }
        let r = self.fetch();
        c.at = now;
        c.result = Some(r.clone());
        r
    }
}
