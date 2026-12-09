use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;

use crate::model::{ProviderError, ProviderId, ProviderStatus, Usage, UsageProvider, UsageWindow};
use crate::util::{now_secs, window_label};

const TAIL_BYTES: u64 = 512 * 1024;
const MAX_FILES: usize = 6;

const OK_TTL: u64 = 180;
const ERR_TTL: u64 = 120;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const STEP_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Default)]
struct Shared {
    result: Option<Result<Usage, ProviderError>>,
    at: u64,
    in_flight: bool,
}

pub struct Codex {
    root: PathBuf,
    exe: Option<PathBuf>,
    shared: Arc<Mutex<Shared>>,
}

fn find_exe(local: PathBuf) -> Option<PathBuf> {
    let p = local.join("Programs").join("OpenAI").join("Codex").join("bin").join("codex.exe");
    if p.exists() {
        return Some(p);
    }
    std::env::var_os("PATH").and_then(|paths| std::env::split_paths(&paths).map(|d| d.join("codex.exe")).find(|c| c.exists()))
}

fn wait_for(rx: &mpsc::Receiver<String>, id: u8) -> Result<String, ProviderError> {
    let needle = format!("\"id\":{id}");
    loop {
        let line = rx.recv_timeout(STEP_TIMEOUT).map_err(|_| ProviderError::Io("app-server do Codex não respondeu".into()))?;
        if line.contains(&needle) && !line.contains("\"method\"") {
            return Ok(line);
        }
    }
}

fn live(exe: &Path) -> Result<Usage, ProviderError> {
    let mut child = Command::new(exe)
        .arg("app-server")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| ProviderError::Io(e.to_string()))?;
    let result = (|| {
        let mut stdin = child.stdin.take().ok_or_else(|| ProviderError::Io("stdin".into()))?;
        let stdout = child.stdout.take().ok_or_else(|| ProviderError::Io("stdout".into()))?;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut w = |s: &str| stdin.write_all(s.as_bytes()).and_then(|_| stdin.flush()).map_err(|e| ProviderError::Io(e.to_string()));
        w("\n{\"id\":1,\"method\":\"initialize\",\"params\":{\"clientInfo\":{\"name\":\"agentmeter\",\"version\":\"0.1\"}}}\n")?;
        wait_for(&rx, 1)?;
        w("{\"method\":\"initialized\"}\n{\"id\":2,\"method\":\"account/rateLimits/read\"}\n")?;
        let line = wait_for(&rx, 2)?;
        let v: Value = serde_json::from_str(&line).map_err(|e| ProviderError::Parse(e.to_string()))?;
        let rl = v
            .pointer("/result/rateLimits")
            .ok_or_else(|| ProviderError::Unavailable("o Codex não retornou limites (sessão não autenticada?)".into()))?;
        let windows: Vec<UsageWindow> = ["primary", "secondary"]
            .iter()
            .filter_map(|k| rl.get(*k).filter(|x| !x.is_null()))
            .filter_map(|x| {
                let minutes = x.get("windowDurationMins")?.as_u64()?;
                Some(UsageWindow {
                    label: window_label(minutes),
                    used_percent: x.get("usedPercent")?.as_f64()?,
                    window_minutes: minutes,
                    resets_at: x.get("resetsAt").and_then(|r| r.as_u64()),
                    group: None,
                })
            })
            .collect();
        if windows.is_empty() {
            return Err(ProviderError::Parse("sem janelas de uso".into()));
        }
        Ok(Usage {
            provider: ProviderId::Codex,
            plan: rl.get("planType").and_then(|p| p.as_str()).map(str::to_string),
            windows,
            source: "codex app-server (ao vivo)".into(),
            observed_at: now_secs(),
        })
    })();
    let _ = child.kill();
    let _ = child.wait();
    result
}

impl Codex {
    pub fn new(root: PathBuf, local_appdata: PathBuf) -> Self {
        Self { root, exe: find_exe(local_appdata), shared: Arc::new(Mutex::new(Shared::default())) }
    }

    fn sorted_dirs(dir: &Path) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = fs::read_dir(dir)
            .map(|r| r.filter_map(|e| e.ok()).map(|e| e.path()).collect())
            .unwrap_or_default();
        v.sort();
        v.reverse();
        v
    }

    fn recent_rollouts(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for y in Self::sorted_dirs(&self.root.join("sessions")) {
            for m in Self::sorted_dirs(&y) {
                for d in Self::sorted_dirs(&m) {
                    for f in Self::sorted_dirs(&d) {
                        if f.extension().is_some_and(|e| e == "jsonl") {
                            out.push(f);
                            if out.len() >= MAX_FILES {
                                return out;
                            }
                        }
                    }
                }
            }
        }
        out
    }

    fn tail(path: &Path) -> std::io::Result<String> {
        let mut f = File::open(path)?;
        let len = f.metadata()?.len();
        let start = len.saturating_sub(TAIL_BYTES);
        f.seek(SeekFrom::Start(start))?;
        let mut buf = Vec::new();
        f.read_to_end(&mut buf)?;
        Ok(String::from_utf8_lossy(&buf).into_owned())
    }

    fn parse_window(v: &Value) -> Option<UsageWindow> {
        let used = v.get("used_percent")?.as_f64()?;
        let minutes = v.get("window_minutes")?.as_u64()?;
        Some(UsageWindow {
            label: window_label(minutes),
            used_percent: used,
            window_minutes: minutes,
            resets_at: v.get("resets_at").and_then(|x| x.as_u64()),
            group: None,
        })
    }

    fn extract(path: &Path) -> Result<Option<Usage>, ProviderError> {
        let text = Self::tail(path).map_err(|e| ProviderError::Io(e.to_string()))?;
        let observed = fs::metadata(path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        for line in text.lines().rev() {
            if !line.contains("\"rate_limits\"") {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
            let Some(rl) = v.get("payload").and_then(|p| p.get("rate_limits")) else { continue };
            let windows: Vec<UsageWindow> = ["primary", "secondary"]
                .iter()
                .filter_map(|k| rl.get(*k))
                .filter_map(Self::parse_window)
                .collect();
            if windows.is_empty() {
                continue;
            }
            return Ok(Some(Usage {
                provider: ProviderId::Codex,
                plan: rl.get("plan_type").and_then(|p| p.as_str()).map(str::to_string),
                windows,
                source: path.display().to_string(),
                observed_at: observed,
            }));
        }
        Ok(None)
    }
}

impl UsageProvider for Codex {
    fn id(&self) -> ProviderId {
        ProviderId::Codex
    }

    fn detect(&self) -> ProviderStatus {
        if !self.root.exists() {
            return ProviderStatus::NotInstalled;
        }
        if !self.root.join("auth.json").exists() && self.recent_rollouts().is_empty() {
            return ProviderStatus::NotAuthenticated;
        }
        ProviderStatus::Available
    }

    fn usage(&self) -> Result<Usage, ProviderError> {
        if let Some(exe) = self.exe.clone() {
            let now = now_secs();
            if let Ok(mut s) = self.shared.lock() {
                let fresh = s.result.as_ref().map(|r| now < s.at + if r.is_ok() { OK_TTL } else { ERR_TTL }).unwrap_or(false);
                if !fresh && !s.in_flight {
                    s.in_flight = true;
                    let shared = Arc::clone(&self.shared);
                    std::thread::spawn(move || {
                        let r = live(&exe);
                        if let Ok(mut s) = shared.lock() {
                            s.result = Some(r);
                            s.at = now_secs();
                            s.in_flight = false;
                        }
                    });
                }
                match &s.result {
                    Some(Ok(u)) => return Ok(u.clone()),
                    None => return Err(ProviderError::Pending),
                    Some(Err(_)) => {}
                }
            }
        }
        self.from_rollouts()
    }
}

impl Codex {
    fn from_rollouts(&self) -> Result<Usage, ProviderError> {
        for path in self.recent_rollouts() {
            if let Some(u) = Self::extract(&path)? {
                return Ok(u);
            }
        }
        Err(ProviderError::Unavailable(
            "nenhum evento de rate limit nas sessões recentes do Codex".to_string(),
        ))
    }
}
