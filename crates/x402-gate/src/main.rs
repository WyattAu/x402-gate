//! `x402-gate` — the deployable binary.
//!
//! Subcommands:
//! - `serve` — run the gate behind traefik (services01 stack, REQ-11).
//! - `verify-chain` — nightly ledger hash-chain walk; exits non-zero on a
//!   break (REQ-8). **Blocked on ledger-pg 0.2.3 publishing** (ADR-0004):
//!   crates.io ledger-pg 0.2.2 pins `double-entry =0.1.1`, which cannot
//!   coexist with the gate's 0.1.2 postings.
//! - `render-report` — the weekly what-paid markdown (REQ-12).
//!
//! Money-path runtime isolation: this binary never runs on a developer
//! workstation; it is a services01 stack artifact (ADR-0001).

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::RwLock;

use clap::Parser;
use clap::Subcommand;
use x402_gate_core::ArtifactError;
use x402_gate_core::ArtifactLoader;
use x402_gate_core::Catalog;
use x402_gate_core::Clock;
use x402_gate_core::Gate;
use x402_gate_core::GateSettings;
use x402_gate_core::InMemoryLedger;
use x402_gate_core::KeysDir;
use x402_gate_core::Product;
use x402_gate_core::RateLimiter;
use x402_gate_core::Secrets;
use x402_gate_core::SystemClock;
use x402_gate_core::WeeklyRecorder;
use x402_gate_core::WeeklySettlements;
use x402_gate_core::facilitator::Facilitator;

/// The artifact loader: resolves a product's `artifact_path` under the
/// settings' artifact root. Runs only after settle+post succeed (REQ-5).
#[derive(Debug, Clone)]
struct FsArtifactLoader {
    root: PathBuf,
}

impl ArtifactLoader for FsArtifactLoader {
    fn load(&self, product: &Product) -> Result<Vec<u8>, ArtifactError> {
        let path = self.root.join(&product.artifact_path);
        std::fs::read(&path)
            .map_err(|err| ArtifactError::Unreadable(format!("{}: {err}", path.display())))
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "x402-gate",
    about = "Paid per-call x402 endpoints for estate artifacts"
)]
struct Cli {
    /// Path to the gate settings TOML.
    #[arg(long, default_value = "gate.toml")]
    config: PathBuf,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Serve the gate (HTTP + health).
    Serve,
    /// Walk the ledger hash chain; exit non-zero on a break (nightly).
    VerifyChain,
    /// Render the weekly what-paid report markdown.
    RenderReport {
        /// ISO week key (`2026-W52`); defaults to the current week.
        #[arg(long)]
        week: Option<String>,
    },
}

fn load_settings(path: &std::path::Path) -> Result<GateSettings, String> {
    GateSettings::load(path).map_err(|err| err.to_string())
}

fn load_secrets(settings: &GateSettings) -> Result<Secrets, String> {
    let keys = KeysDir::at(&settings.keys_dir);
    Secrets::load(&keys, &settings.keys.clone()).map_err(|err| err.to_string())
}

fn load_catalog(settings: &GateSettings) -> Result<Catalog, String> {
    Catalog::load(&settings.catalog_path)
        .map_err(|err| err.to_string())?
        .ok_or_else(|| format!("catalog missing at {}", settings.catalog_path.display()))
}

fn load_weekly(settings: &GateSettings) -> Result<WeeklySettlements, String> {
    let path = settings.state_dir.join("settlements.weekly.json");
    WeeklySettlements::load(&path)
        .map_err(|err| err.to_string())
        .map(Option::unwrap_or_default)
}

async fn build_gate(settings: GateSettings) -> Result<Arc<Gate>, String> {
    let secrets = load_secrets(&settings)?;
    let catalog = load_catalog(&settings)?;
    let weekly_state = load_weekly(&settings)?;
    let weekly_path = settings.state_dir.join("settlements.weekly.json");

    let facilitator: Arc<dyn Facilitator> = Arc::new(
        x402_gate_core::facilitator_roundhouse::RoundhouseFacilitator::new(
            settings.facilitator_url.clone(),
            secrets.facilitator_credential.clone(),
        )
        .map_err(|err| err.to_string())?,
    );

    // Redis-backed idempotency when configured; memory store otherwise.
    let idem: Arc<dyn idempotency_kit::IdempotencyStore> = match &secrets.redis_url {
        Some(url) => {
            let client = redis::Client::open(url.as_str())
                .map_err(|err| format!("redis url rejected: {err}"))?;
            let manager = client
                .get_connection_manager()
                .await
                .map_err(|err| format!("redis connect failed: {err}"))?;
            Arc::new(idempotency_kit::RedisStore::new(manager))
        }
        None => Arc::new(idempotency_kit::MemoryStore::new()),
    };

    // Ledger persistence (REQ-8) is blocked on ledger-pg 0.2.3 publishing —
    // crates.io 0.2.2 pins double-entry =0.1.1, incompatible with the gate's
    // 0.1.2 postings (ADR-0004). Until then postings are loud but not
    // durable; do not route paid traffic at this build.
    tracing::warn!(
        "ledger sink is in-memory: postings are NOT durable (ADR-0004, pending ledger-pg 0.2.3)"
    );
    let sink: Arc<dyn x402_gate_core::LedgerSink> = Arc::new(InMemoryLedger::new());

    let clock: Arc<dyn x402_gate_core::Clock> = Arc::new(SystemClock);
    let limiter = Arc::new(RateLimiter::new(settings.limits, Arc::clone(&clock)));
    let gate = Gate::new(
        catalog,
        secrets.receiver_address.clone(),
        settings.usdc_asset.clone(),
        settings.facilitator_url.clone(),
        facilitator,
        sink,
        idem,
        limiter,
        Arc::new(WeeklyRecorder::new(weekly_state, Some(weekly_path))),
        clock,
        Arc::new(FsArtifactLoader {
            root: settings.artifact_root.clone(),
        }),
        settings.idempotency_ttl_secs,
    );
    gate.prepare_chart()
        .await
        .map_err(|err| format!("chart preparation failed: {err}"))?;
    Ok(Arc::new(gate))
}

async fn serve(settings: GateSettings) -> Result<(), String> {
    let gate = build_gate(settings.clone()).await?;
    let snapshot = x402_gate_core::HealthSnapshot {
        catalog_hash: gate.catalog().hash(),
        chain: x402_gate_core::ChainStatus::Unknown,
        facilitator: x402_gate_core::FacilitatorStatus::Unknown,
    };
    let state = x402_gate_http::AppState {
        gate,
        health: Arc::new(RwLock::new(snapshot)),
    };
    let app = x402_gate_http::router(state);
    tracing::info!(addr = %settings.listen_addr, "x402-gate listening");
    axum_stack::server::serve(app, &settings.listen_addr)
        .await
        .map_err(|err| err.to_string())
}

fn verify_chain(_settings: &GateSettings) -> Result<(), String> {
    Err(
        "verify-chain is blocked on ledger-pg 0.2.3 publishing (ADR-0004): \
         crates.io ledger-pg 0.2.2 pins double-entry =0.1.1 which cannot \
         coexist with the gate's 0.1.2 postings. Unblock: publish ledger-pg \
         0.2.3, restore the pg sink from git history (ADR-0004), wire \
         ledger_pg::verify_chain here."
            .to_string(),
    )
}

fn render_report(settings: &GateSettings, week: Option<String>) -> Result<(), String> {
    let weekly_state = load_weekly(settings)?;
    let week_key = week.map_or_else(
        || x402_gate_core::IsoWeek::containing(SystemClock.now_utc()),
        x402_gate_core::IsoWeek::from_key,
    );
    let Some(markdown) = weekly_state.render_markdown(&week_key) else {
        return Err(format!("no settlements recorded for {week_key}"));
    };
    std::fs::create_dir_all(&settings.report_dir).map_err(|err| err.to_string())?;
    let path = settings.report_dir.join(format!("what-paid-{week_key}.md"));
    std::fs::write(&path, markdown).map_err(|err| err.to_string())?;
    println!("rendered {}", path.display());
    Ok(())
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "x402_gate=info,warn".into()),
        )
        .init();
    let cli = Cli::parse();
    let settings = match load_settings(&cli.config) {
        Ok(settings) => settings,
        Err(err) => {
            eprintln!("x402-gate: {err}");
            std::process::exit(2);
        }
    };
    let result = match cli.command {
        Command::Serve => serve(settings).await,
        Command::VerifyChain => verify_chain(&settings),
        Command::RenderReport { week } => render_report(&settings, week),
    };
    if let Err(err) = result {
        eprintln!("x402-gate: {err}");
        std::process::exit(1);
    }
}
