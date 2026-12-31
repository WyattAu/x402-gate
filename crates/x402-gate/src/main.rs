//! `x402-gate` — the deployable binary.
//!
//! Subcommands:
//! - `serve` — run the gate behind traefik (services01 stack, REQ-11).
//! - `verify-chain` — nightly ledger hash-chain walk; exits non-zero on a
//!   break (REQ-8) so the systemd timer's failure pages the fleet channel.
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
use x402_gate_core::GateSettings;
use x402_gate_core::InMemoryLedger;
use x402_gate_core::KeysDir;
use x402_gate_core::RateLimiter;
use x402_gate_core::Secrets;
use x402_gate_core::SystemClock;
use x402_gate_core::WeeklyRecorder;
use x402_gate_core::WeeklySettlements;
use x402_gate_core::facilitator::Facilitator;
use x402_gate_core::pg::PgLedgerSink;
use x402_gate_core::{Catalog, Clock, Gate, Product, ProductId};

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
    /// Write the seed catalog envelope (deployment step; refuses to
    /// overwrite without `--force`).
    InitCatalog {
        /// Overwrite an existing catalog.
        #[arg(long)]
        force: bool,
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

/// Seed products for `init-catalog`. The feed product consumes
/// `artifacts/needradar/public-feed.json` — published by
/// `deploy/publish-feed.sh` from need-radar's daily run (the diarista
/// fulfilment report is NOT sellable: promised free in sent outreach).
fn seed_products() -> Result<Vec<Product>, String> {
    Ok(vec![
        Product {
            id: ProductId::parse("needradar.daily-feed").map_err(|e| e.to_string())?,
            title: "WyattAu demand radar — daily ranked need feed".to_string(),
            price_minor: 2_500_000, // $2.50 per call (USDC 6 dp)
            artifact_path: "needradar/public-feed.json".to_string(),
            preview: Some(
                "Ranked real-world needs: UK public tenders, vendor tracker signals, \
                 complaint clusters. Evidence quotes verbatim from public sources."
                    .to_string(),
            ),
        },
        // The same feed aimed at its natural second buyer: staffing firms
        // recruiting embedded/robotics engineers pay per-lead prices for
        // verbatim hiring signals refreshed daily.
        Product {
            id: ProductId::parse("needradar.embedded-hiring").map_err(|e| e.to_string())?,
            title: "Embedded & robotics hiring signals — daily digest".to_string(),
            price_minor: 7_500_000, // $7.50 per call (USDC 6 dp)
            artifact_path: "needradar/public-feed.json".to_string(),
            preview: Some(
                "Companies actively hiring embedded/robotics engineers (UK, EU, US) \
                 with verbatim posting evidence — refreshed daily."
                    .to_string(),
            ),
        },
    ])
}

/// `init-catalog`: write the seed catalog envelope. Refuses to overwrite
/// an existing catalog without `--force` (money-adjacent state is never
/// clobbered by accident).
fn init_catalog(settings: &GateSettings, force: bool) -> Result<(), String> {
    let path = &settings.catalog_path;
    if path.exists() && !force {
        return Err(format!(
            "catalog {} already exists; --force to overwrite",
            path.display()
        ));
    }
    let products: std::collections::BTreeMap<_, _> = seed_products()?
        .into_iter()
        .map(|p| (p.id.clone(), p))
        .collect();
    let catalog = Catalog::new(products).map_err(|e| e.to_string())?;
    let stamp = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    catalog
        .save_with_stamp(path, &stamp)
        .map_err(|e| e.to_string())?;
    println!("catalog written: {} (1 product)", path.display());
    Ok(())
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

    // Ledger sink: ledger-pg (REQ-8) when a pg DSN is configured; the
    // in-memory sink otherwise, loudly — a dry-run never routes paid traffic.
    let sink: Arc<dyn x402_gate_core::LedgerSink> = if let Some(dsn) = &secrets.pg_dsn {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(5)
            .connect(dsn)
            .await
            .map_err(|err| format!("ledger pool connect failed: {err}"))?;
        ledger_pg::ensure_schema(&pool)
            .await
            .map_err(|err| format!("ledger schema failed: {err}"))?;
        let ledger = ledger_pg::PgLedger::connect(pool, settings.tenant.clone())
            .await
            .map_err(|err| format!("ledger connect failed: {err}"))?;
        tracing::info!(tenant = %settings.tenant, "ledger sink: ledger-pg (REQ-8)");
        Arc::new(PgLedgerSink::new(ledger))
    } else {
        tracing::warn!(
            "ledger sink is in-memory: postings are NOT durable — configure the pg-dsn key file for production"
        );
        Arc::new(InMemoryLedger::new())
    };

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
    let health = Arc::new(RwLock::new(snapshot));
    spawn_health_updater(&settings, gate.catalog().hash(), Arc::clone(&health));
    let digest_path = settings.artifact_root.join("needradar/digest.html");
    let state = x402_gate_http::AppState {
        gate,
        health,
        digest_path,
    };
    let app = x402_gate_http::router(state);
    tracing::info!(addr = %settings.listen_addr, "x402-gate listening");
    axum_stack::server::serve(app, &settings.listen_addr)
        .await
        .map_err(|err| err.to_string())
}

/// Closes `inc-x402-health-never-written`: the snapshot was initialized
/// once and never written again, so `/healthz` returned permanent 503 and
/// the fleet watchdog restart-looped the stack (wiping the in-memory
/// limiter each cycle). The updater rewrites the snapshot every 60s:
/// facilitator reachability via the Roundhouse client's own `health()`
/// probe, ledger chain via a real pg walk when the pg-dsn key exists.
/// A dry-run (no pg-dsn) stays Unknown → non-green: it never fakes green,
/// by the same rule that keeps dry-runs off paid traffic.
fn spawn_health_updater(
    settings: &GateSettings,
    catalog_hash: String,
    health: Arc<RwLock<x402_gate_core::HealthSnapshot>>,
) {
    let secrets = load_secrets(settings);
    let (credential, pg_dsn) = match secrets {
        Ok(s) => (s.facilitator_credential, s.pg_dsn),
        Err(_) => (None, None),
    };
    let facilitator_url = settings.facilitator_url.clone();
    let tenant = settings.tenant.clone();
    tokio::spawn(async move {
        let facilitator: Option<Arc<dyn Facilitator>> =
            x402_gate_core::facilitator_roundhouse::RoundhouseFacilitator::new(
                facilitator_url,
                credential,
            )
            .map(|f| Arc::new(f) as Arc<dyn Facilitator>)
            .map_err(|err| tracing::warn!("facilitator health client init failed: {err}"))
            .ok();
        loop {
            let facilitator = match &facilitator {
                Some(f) => f.health().await,
                None => x402_gate_core::FacilitatorStatus::Unreachable {
                    detail: "facilitator client init failed".to_string(),
                },
            };
            let chain = match &pg_dsn {
                Some(dsn) => chain_status(dsn, &tenant)
                    .await
                    .unwrap_or_else(|detail| x402_gate_core::ChainStatus::Broken { detail }),
                None => x402_gate_core::ChainStatus::Unknown,
            };
            let snap = x402_gate_core::HealthSnapshot {
                catalog_hash: catalog_hash.clone(),
                chain,
                facilitator,
            };
            if let Ok(mut guard) = health.write() {
                *guard = snap;
            }
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        }
    });
}

/// Walks the live ledger chain and renders the verdict as a health status.
async fn chain_status(dsn: &str, tenant: &str) -> Result<x402_gate_core::ChainStatus, String> {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect(dsn)
        .await
        .map_err(|err| format!("pool connect failed: {err}"))?;
    ledger_pg::ensure_schema(&pool)
        .await
        .map_err(|err| format!("ledger schema failed: {err}"))?;
    let ledger = ledger_pg::PgLedger::connect(pool, tenant.to_string())
        .await
        .map_err(|err| format!("ledger connect failed: {err}"))?;
    let verification = ledger_pg::verify_chain(&ledger)
        .await
        .map_err(|err| format!("chain walk failed: {err}"))?;
    let chained = x402_gate_core::pg::chain_verdict(&verification)?;
    Ok(x402_gate_core::ChainStatus::Verified {
        chained,
        checked_at: chrono::Utc::now().to_rfc3339(),
    })
}

async fn verify_chain(settings: &GateSettings) -> Result<(), String> {
    let secrets = load_secrets(settings)?;
    let Some(dsn) = secrets.pg_dsn else {
        return Err("verify-chain requires the pg-dsn key file".to_string());
    };
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect(&dsn)
        .await
        .map_err(|err| format!("pool connect failed: {err}"))?;
    ledger_pg::ensure_schema(&pool)
        .await
        .map_err(|err| format!("ledger schema failed: {err}"))?;
    let ledger = ledger_pg::PgLedger::connect(pool, settings.tenant.clone())
        .await
        .map_err(|err| format!("ledger connect failed: {err}"))?;
    let verification = ledger_pg::verify_chain(&ledger)
        .await
        .map_err(|err| format!("chain walk failed: {err}"))?;
    // T3: a silent break is worse than downtime — the Err verdict exits
    // non-zero so the systemd timer's failure pages the fleet sys-check
    // channel (REQ-8). The verdict itself is unit-tested against fixtures.
    let chained = x402_gate_core::pg::chain_verdict(&verification).inspect_err(|detail| {
        tracing::error!("{detail}");
    })?;
    tracing::info!(chained, "ledger chain verified");
    Ok(())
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
        Command::VerifyChain => verify_chain(&settings).await,
        Command::RenderReport { week } => render_report(&settings, week),
        Command::InitCatalog { force } => init_catalog(&settings, force),
    };
    if let Err(err) = result {
        eprintln!("x402-gate: {err}");
        std::process::exit(1);
    }
}
