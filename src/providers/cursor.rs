use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::Value;
use windows::Win32::Foundation::{LocalFree, HLOCAL};
use windows::Win32::Security::Cryptography::{CryptUnprotectData, CRYPT_INTEGER_BLOB};

use crate::http;
use crate::model::{ProviderError, ProviderId, ProviderStatus, Usage, UsageProvider, UsageWindow};
use crate::util::{base64_decode, now_secs};

const OK_TTL: u64 = 600;
const ERR_TTL: u64 = 120;

#[derive(Default)]
struct Shared {
    result: Option<Result<Usage, ProviderError>>,
    at: u64,
    in_flight: bool,
}

pub struct Cursor {
    install: Vec<PathBuf>,
    auth: PathBuf,
    shared: Arc<Mutex<Shared>>,
}

impl Cursor {
    pub fn new(install: Vec<PathBuf>, auth: PathBuf) -> Self {
        Self { install, auth, shared: Arc::new(Mutex::new(Shared::default())) }
    }
}

fn unprotect(blob: &[u8]) -> Option<Vec<u8>> {
    unsafe {
        let input = CRYPT_INTEGER_BLOB { cbData: blob.len() as u32, pbData: blob.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB::default();
        CryptUnprotectData(&input, None, None, None, None, 0, &mut out).ok()?;
        let data = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        std::ptr::write_bytes(out.pbData, 0, out.cbData as usize);
        let _ = LocalFree(Some(HLOCAL(out.pbData as *mut _)));
        Some(data)
    }
}

fn access_token(path: &PathBuf) -> Result<String, ProviderError> {
    let raw = std::fs::read_to_string(path).map_err(|e| ProviderError::Io(e.to_string()))?;
    let wrapper: Value = serde_json::from_str(&raw).map_err(|e| ProviderError::Parse(e.to_string()))?;
    let b64 = wrapper
        .get("dpapi")
        .and_then(|d| d.as_str())
        .ok_or_else(|| ProviderError::Unavailable("sessão do Cursor em formato desconhecido".into()))?;
    let blob = base64_decode(b64).ok_or_else(|| ProviderError::Parse("base64 inválido".into()))?;
    let plain = unprotect(&blob).ok_or_else(|| ProviderError::Unavailable("não foi possível ler a sessão do Cursor".into()))?;
    let v: Value = serde_json::from_slice(&plain).map_err(|e| ProviderError::Parse(e.to_string()))?;
    v.get("accessToken")
        .and_then(|t| t.as_str())
        .map(str::to_string)
        .ok_or_else(|| ProviderError::Unavailable("sessão do Cursor sem token".into()))
}

fn ms(v: &Value, key: &str) -> Option<u64> {
    let x = v.get(key)?;
    x.as_u64().or_else(|| x.as_str().and_then(|s| s.parse().ok()))
}

fn fetch(auth: &PathBuf) -> Result<Usage, ProviderError> {
    let token = access_token(auth)?;
    let resp = http::post_json(
        "api2.cursor.sh",
        "/aiserver.v1.DashboardService/GetCurrentPeriodUsage",
        &[("Authorization", format!("Bearer {token}")), ("Connect-Protocol-Version", "1".to_string())],
        b"{}",
    )
    .map_err(ProviderError::Io)?;
    drop(token);
    match resp.status {
        200 => {}
        401 | 403 => return Err(ProviderError::Unavailable("sessão rejeitada; abra o Cursor para renová-la".into())),
        429 => return Err(ProviderError::Io("limite de consultas atingido, aguardando".into())),
        s => return Err(ProviderError::Io(format!("HTTP {s}"))),
    }
    let v: Value = serde_json::from_slice(&resp.body).map_err(|e| ProviderError::Parse(e.to_string()))?;
    let plan = v.get("planUsage").ok_or_else(|| ProviderError::Parse("sem planUsage".into()))?;
    let total = plan
        .get("totalPercentUsed")
        .and_then(|p| p.as_f64())
        .ok_or_else(|| ProviderError::Parse("sem totalPercentUsed".into()))?;
    let start = ms(&v, "billingCycleStart");
    let end = ms(&v, "billingCycleEnd");
    let minutes = match (start, end) {
        (Some(s), Some(e)) if e > s => (e - s) / 60_000,
        _ => 43_200,
    };
    let mut windows = vec![UsageWindow {
        label: "Mês".into(),
        used_percent: total.clamp(0.0, 100.0),
        window_minutes: minutes,
        resets_at: end.map(|e| e / 1000),
        group: Some("Total".into()),
    }];
    if let Some(api) = plan.get("apiPercentUsed").and_then(|p| p.as_f64()) {
        windows.push(UsageWindow {
            label: "API".into(),
            used_percent: api.clamp(0.0, 100.0),
            window_minutes: minutes,
            resets_at: end.map(|e| e / 1000),
            group: Some("API".into()),
        });
    }
    Ok(Usage {
        provider: ProviderId::Cursor,
        plan: None,
        windows,
        source: "api2.cursor.sh DashboardService".into(),
        observed_at: now_secs(),
    })
}

impl UsageProvider for Cursor {
    fn id(&self) -> ProviderId {
        ProviderId::Cursor
    }

    fn detect(&self) -> ProviderStatus {
        if !self.install.iter().any(|p| p.exists()) {
            return ProviderStatus::NotInstalled;
        }
        if !self.auth.exists() {
            return ProviderStatus::NotAuthenticated;
        }
        ProviderStatus::Available
    }

    fn usage(&self) -> Result<Usage, ProviderError> {
        let now = now_secs();
        let mut s = self.shared.lock().map_err(|_| ProviderError::Io("lock".into()))?;
        let fresh = s.result.as_ref().map(|r| now < s.at + if r.is_ok() { OK_TTL } else { ERR_TTL }).unwrap_or(false);
        if !fresh && !s.in_flight {
            s.in_flight = true;
            let shared = Arc::clone(&self.shared);
            let auth = self.auth.clone();
            std::thread::spawn(move || {
                let r = fetch(&auth);
                if let Ok(mut s) = shared.lock() {
                    s.result = Some(r);
                    s.at = now_secs();
                    s.in_flight = false;
                }
            });
        }
        match &s.result {
            Some(r) => r.clone(),
            None => Err(ProviderError::Pending),
        }
    }
}
