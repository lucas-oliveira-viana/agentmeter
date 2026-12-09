use std::path::PathBuf;

use crate::model::{ProviderError, ProviderId, ProviderStatus, Usage, UsageProvider};

pub struct Passive {
    id: ProviderId,
    install: Vec<PathBuf>,
    auth: Vec<PathBuf>,
    reason: &'static str,
}

impl Passive {
    pub fn new(id: ProviderId, install: Vec<PathBuf>, auth: Vec<PathBuf>, reason: &'static str) -> Self {
        Self { id, install, auth, reason }
    }
}

impl UsageProvider for Passive {
    fn id(&self) -> ProviderId {
        self.id
    }

    fn detect(&self) -> ProviderStatus {
        if !self.install.iter().any(|p| p.exists()) {
            return ProviderStatus::NotInstalled;
        }
        if !self.auth.iter().any(|p| p.exists()) {
            return ProviderStatus::NotAuthenticated;
        }
        ProviderStatus::Unsupported
    }

    fn usage(&self) -> Result<Usage, ProviderError> {
        Err(ProviderError::Unavailable(self.reason.to_string()))
    }
}
