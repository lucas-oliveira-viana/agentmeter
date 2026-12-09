use std::time::Duration;

use agentmeter::engine::{Engine, Snapshot};
use agentmeter::model::ProviderStatus;
use agentmeter::providers;
use agentmeter::util::now_secs;

fn fmt_reset(at: Option<u64>) -> String {
    let Some(at) = at else { return "-".into() };
    let now = now_secs();
    if at <= now {
        return "janela expirada".into();
    }
    let s = at - now;
    let (d, h, m) = (s / 86400, (s % 86400) / 3600, (s % 3600) / 60);
    if d > 0 {
        format!("{d}d {h}h")
    } else {
        format!("{h}h {m}m")
    }
}

fn print(snaps: &[Snapshot]) {
    for s in snaps {
        let status = match s.status {
            ProviderStatus::Available => "disponível",
            ProviderStatus::Unsupported => "sem fonte de consumo",
            ProviderStatus::NotAuthenticated => "não autenticado",
            ProviderStatus::NotInstalled => "não instalado",
        };
        println!("{} [{}]", s.id.label(), status);
        if let Some(u) = &s.usage {
            let age = now_secs().saturating_sub(u.observed_at);
            let tag = if s.stale { " (último dado conhecido)" } else { "" };
            println!("  plano: {}  lido há {}m{}", u.plan.as_deref().unwrap_or("?"), age / 60, tag);
            for w in &u.windows {
                println!("  {:>4}  {:>5.1}%  renova em {}  {}", w.label, w.used_percent, fmt_reset(w.resets_at), w.group.as_deref().unwrap_or(""));
            }
        } else if let Some(e) = &s.error {
            println!("  {e}");
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let watch = args.iter().any(|a| a == "--watch");
    let json = args.iter().any(|a| a == "--json");
    let mut engine = Engine::new(providers::all(), 30);
    loop {
        engine.refresh();
        if !watch {
            std::thread::sleep(Duration::from_secs(6));
            engine.refresh();
        }
        let snaps = engine.snapshots();
        if json {
            let usages: Vec<_> = snaps.iter().filter_map(|s| s.usage.as_ref()).collect();
            println!("{}", serde_json::to_string(&usages).unwrap_or_default());
        } else {
            print(&snaps);
        }
        if !watch {
            break;
        }
        std::thread::sleep(Duration::from_secs(30));
        if !json {
            println!();
        }
    }
}
