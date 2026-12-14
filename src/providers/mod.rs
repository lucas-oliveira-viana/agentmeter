mod agy;
mod agy_console;
mod claude;
mod codex;
mod cursor;
mod passive;

use crate::model::{ProviderId, UsageProvider};
use crate::util::{appdata, home, local_appdata};

pub fn all() -> Vec<Box<dyn UsageProvider>> {
    let h = home();
    let a = appdata();
    let local = local_appdata();
    vec![
        Box::new(claude::Claude::new(h.join(".claude"))),
        Box::new(codex::Codex::new(h.join(".codex"), local.clone())),
        Box::new(agy::Agy::new(local.clone(), h.join(".gemini").join("antigravity-cli"))),
        Box::new(cursor::Cursor::new(vec![h.join(".cursor"), a.join("Cursor")], a.join("Cursor").join("auth.dpapi"))),
        Box::new(passive::Passive::new(
            ProviderId::GeminiCli,
            vec![h.join(".gemini").join("settings.json"), h.join(".gemini").join("oauth_creds.json")],
            vec![h.join(".gemini").join("oauth_creds.json")],
            "o Gemini CLI não persiste cota localmente",
        )),
        Box::new(passive::Passive::new(
            ProviderId::GithubCopilot,
            vec![h.join(".copilot"), h.join(".config").join("github-copilot")],
            vec![h.join(".copilot").join("config.json"), h.join(".config").join("github-copilot").join("apps.json")],
            "a cota do Copilot só está disponível via API autenticada",
        )),
    ]
}

pub fn monitored() -> Vec<Box<dyn UsageProvider>> {
    let h = home();
    vec![
        Box::new(codex::Codex::new(h.join(".codex"), local_appdata())),
        Box::new(claude::Claude::new(h.join(".claude"))),
        Box::new(agy::Agy::new(local_appdata(), h.join(".gemini").join("antigravity-cli"))),
        Box::new(cursor::Cursor::new(vec![h.join(".cursor"), appdata().join("Cursor")], appdata().join("Cursor").join("auth.dpapi"))),
    ]
}
