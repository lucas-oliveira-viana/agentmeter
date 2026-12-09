use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderId {
    ClaudeCode,
    Codex,
    Antigravity,
    Cursor,
    GeminiCli,
    GithubCopilot,
}

impl ProviderId {
    pub fn label(self) -> &'static str {
        match self {
            ProviderId::ClaudeCode => "Claude Code",
            ProviderId::Codex => "Codex",
            ProviderId::Antigravity => "Antigravity",
            ProviderId::Cursor => "Cursor",
            ProviderId::GeminiCli => "Gemini CLI",
            ProviderId::GithubCopilot => "GitHub Copilot",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderStatus {
    NotInstalled,
    NotAuthenticated,
    Available,
    Unsupported,
}

#[derive(Debug, Clone, Serialize)]
pub struct UsageWindow {
    pub label: String,
    pub used_percent: f64,
    pub window_minutes: u64,
    pub resets_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Usage {
    pub provider: ProviderId,
    pub plan: Option<String>,
    pub windows: Vec<UsageWindow>,
    pub source: String,
    pub observed_at: u64,
}

#[derive(Debug, Clone)]
pub enum ProviderError {
    Unavailable(String),
    Io(String),
    Parse(String),
    Pending,
}

impl std::fmt::Display for ProviderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProviderError::Unavailable(m) => write!(f, "indisponível: {m}"),
            ProviderError::Io(m) => write!(f, "erro de leitura: {m}"),
            ProviderError::Parse(m) => write!(f, "formato inesperado: {m}"),
            ProviderError::Pending => write!(f, "consultando…"),
        }
    }
}

pub trait UsageProvider: Send + Sync {
    fn id(&self) -> ProviderId;
    fn detect(&self) -> ProviderStatus;
    fn usage(&self) -> Result<Usage, ProviderError>;
}
