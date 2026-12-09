use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use serde_json::Value;

use crate::model::{ProviderError, ProviderId, ProviderStatus, Usage, UsageProvider, UsageWindow};
use crate::util::{now_secs, parse_iso8601, window_label};

const OK_TTL: u64 = 300;
const ERR_TTL: u64 = 120;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Default)]
struct Shared {
    result: Option<Result<Usage, ProviderError>>,
    at: u64,
    in_flight: bool,
}

pub struct Agy {
    exe: Option<PathBuf>,
    state_dir: PathBuf,
    shared: Arc<Mutex<Shared>>,
}

fn find_exe(local: PathBuf) -> Option<PathBuf> {
    let p = local.join("agy").join("bin").join("agy.exe");
    if p.exists() {
        return Some(p);
    }
    std::env::var_os("PATH").and_then(|paths| std::env::split_paths(&paths).map(|d| d.join("agy.exe")).find(|c| c.exists()))
}

impl Agy {
    pub fn new(local_appdata: PathBuf, state_dir: PathBuf) -> Self {
        Self { exe: find_exe(local_appdata), state_dir, shared: Arc::new(Mutex::new(Shared::default())) }
    }
}

fn fetch(exe: &PathBuf) -> Result<Usage, ProviderError> {
    let out = Command::new(exe)
        .args(["usage", "--json"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| ProviderError::Io(e.to_string()))?;
    if !out.status.success() {
        return Err(ProviderError::Io("agy usage falhou; abra o Antigravity e autentique".into()));
    }
    let v: Value = serde_json::from_slice(&out.stdout).map_err(|e| ProviderError::Parse(e.to_string()))?;
    if v.get("status").and_then(|s| s.as_str()) != Some("SUCCESS") {
        return Err(ProviderError::Unavailable("agy usage não retornou sucesso".into()));
    }
    let groups = v
        .pointer("/command/data/groups")
        .and_then(|g| g.as_array())
        .ok_or_else(|| ProviderError::Parse("sem grupos de cota".into()))?;
    let mut windows = Vec::new();
    for g in groups {
        let name = g.get("name").and_then(|n| n.as_str()).map(str::to_string);
        let mut ws: Vec<UsageWindow> = g
            .get("buckets")
            .and_then(|b| b.as_array())
            .map(|bs| {
                bs.iter()
                    .filter_map(|b| {
                        let minutes = match b.get("window")?.as_str()? {
                            "5h" => 300u64,
                            "weekly" => 10080u64,
                            _ => return None,
                        };
                        let remaining = b.get("remaining_fraction")?.as_f64()?;
                        Some(UsageWindow {
                            label: window_label(minutes),
                            used_percent: ((1.0 - remaining) * 100.0).clamp(0.0, 100.0),
                            window_minutes: minutes,
                            resets_at: b.get("reset_time").and_then(|r| r.as_str()).and_then(parse_iso8601),
                            group: name.clone(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        ws.sort_by_key(|w| w.window_minutes);
        windows.extend(ws);
    }
    if windows.is_empty() {
        return Err(ProviderError::Parse("sem janelas de uso".into()));
    }
    Ok(Usage {
        provider: ProviderId::Antigravity,
        plan: None,
        windows,
        source: "agy usage --json".into(),
        observed_at: now_secs(),
    })
}

impl UsageProvider for Agy {
    fn id(&self) -> ProviderId {
        ProviderId::Antigravity
    }

    fn detect(&self) -> ProviderStatus {
        if self.exe.is_none() || !self.state_dir.exists() {
            return ProviderStatus::NotInstalled;
        }
        if !self.state_dir.join("installation_id").exists() {
            return ProviderStatus::NotAuthenticated;
        }
        ProviderStatus::Available
    }

    fn usage(&self) -> Result<Usage, ProviderError> {
        let Some(exe) = self.exe.clone() else {
            return Err(ProviderError::Unavailable("agy.exe não encontrado".into()));
        };
        let now = now_secs();
        let mut s = self.shared.lock().map_err(|_| ProviderError::Io("lock".into()))?;
        let fresh = s.result.as_ref().map(|r| now < s.at + if r.is_ok() { OK_TTL } else { ERR_TTL }).unwrap_or(false);
        if !fresh && !s.in_flight {
            s.in_flight = true;
            let shared = Arc::clone(&self.shared);
            std::thread::spawn(move || {
                let r = fetch(&exe);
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
