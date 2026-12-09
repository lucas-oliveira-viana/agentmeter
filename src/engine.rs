use std::collections::HashMap;

use crate::model::{ProviderError, ProviderId, ProviderStatus, Usage, UsageProvider};
use crate::util::now_secs;

pub struct Snapshot {
    pub id: ProviderId,
    pub status: ProviderStatus,
    pub usage: Option<Usage>,
    pub stale: bool,
    pub error: Option<ProviderError>,
}

#[derive(Default)]
struct Slot {
    last: Option<Usage>,
    error: Option<ProviderError>,
    failures: u32,
    next_try: u64,
    status: Option<ProviderStatus>,
}

pub struct Engine {
    providers: Vec<Box<dyn UsageProvider>>,
    slots: HashMap<ProviderId, Slot>,
    interval: u64,
}

impl Engine {
    pub fn new(providers: Vec<Box<dyn UsageProvider>>, interval_secs: u64) -> Self {
        Self { providers, slots: HashMap::new(), interval: interval_secs }
    }

    pub fn refresh(&mut self) {
        let now = now_secs();
        for p in &self.providers {
            let slot = self.slots.entry(p.id()).or_default();
            if now < slot.next_try {
                continue;
            }
            let status = p.detect();
            slot.status = Some(status);
            if status == ProviderStatus::NotInstalled {
                slot.last = None;
                slot.error = None;
                slot.next_try = now + self.interval * 6;
                continue;
            }
            match p.usage() {
                Ok(u) => {
                    slot.last = Some(u);
                    slot.error = None;
                    slot.failures = 0;
                    slot.next_try = now + self.interval;
                }
                Err(ProviderError::Pending) => {
                    slot.next_try = now + 2;
                }
                Err(e) => {
                    slot.failures = slot.failures.saturating_add(1);
                    let backoff = (self.interval << slot.failures.min(6)).min(900);
                    slot.error = Some(e);
                    slot.next_try = now + backoff;
                }
            }
        }
    }

    pub fn snapshots(&self) -> Vec<Snapshot> {
        self.providers
            .iter()
            .filter_map(|p| {
                let slot = self.slots.get(&p.id())?;
                let status = slot.status?;
                if status == ProviderStatus::NotInstalled {
                    return None;
                }
                Some(Snapshot {
                    id: p.id(),
                    status,
                    usage: slot.last.clone(),
                    stale: slot.last.is_some() && slot.error.is_some(),
                    error: slot.error.clone(),
                })
            })
            .collect()
    }
}
