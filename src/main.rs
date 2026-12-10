use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::Utc;
use clap::{Parser, Subcommand};
use tokio::process::Command;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

use agent_kernel::cloud_bridge::CloudContextPacker;
use agent_kernel::domain::{
    ApprovalKind, ApprovalRecord, CandidateArtifact, EffectIntent, EffectState, EvidenceStatus,
    KernelError, Result, SourcedClaim, TaskStage, VerificationMode,
};
use agent_kernel::effect_broker::{
    BrokerCredentials, CrashFaultHook, EffectBroker, ExternalTarget, RemoteStatus,
};
use agent_kernel::fact_bus::{FactBus, FactEvent};
use agent_kernel::git_workspace::GitWorkspaceManager;
use agent_kernel::live_ui::{
    build_round_digest, is_zh_locale, run_watch, send_os_notification, start_dual_port_servers,
    LiveEventWriter, LiveSubtaskState,
};
use agent_kernel::quota::{QuotaLedger, SlotClass, SlotSnapshot};
use agent_kernel::quota_sync::sync_live_quotas_for_slots;
use agent_kernel::router::{
    CapabilityRouter, FailoverExecutor, FailoverMode, ProvidersConfig, RoutingRequest,
};
use agent_kernel::scaffold::{
    export_markdown_reports, export_markdown_reports_with_models, scaffold_project,
};
use agent_kernel::scheduler::SwarmScheduler;
use agent_kernel::setup::{
    detect_default_test_cmd, register_project, resolve_runtime_assets, resolve_slot_adapter_paths,
    run_setup,
};
use agent_kernel::store::sqlite::{GateStatus, SqliteStore};
use agent_kernel::store::KernelStore;
use agent_kernel::swarm_runner::{
    filter_incomplete_subtasks, load_swarm_plan, role_key_for_kind, RoutedSwarmWorker,
};
use agent_kernel::telemetry::{
    analyze_flight_dir, bundle_flight_reports, export_evolution_plan, propose_evolutions,
    write_flight_report, FlightReport, SlotQuotaSummary, SubtaskFlightStats,
};
use agent_kernel::verifier::{AntiGamingConfig, IndependentVerifier, OracleSpec};
use agent_kernel::worker::{
    compose_repo_context, AgentWorker, SubtaskKind, SubtaskSpec, WorkerContext, WorkerOutput,
};

#[derive(Parser)]
#[command(
    name = "agent-kernel",
    about = "Zero-ceiling Critical-Path Swarm microkernel"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Initialize a SQLite database with the kernel schema
    Init {
        #[arg(long, default_value = "sqlite://agent_kernel.db")]
        db: String,
    },
    /// Show task status from the store
    Status {
        #[arg(long, default_value = "sqlite://agent_kernel.db")]
        db: String,
        #[arg(long)]
        task_id: String,
    },
    /// Print the full HandoffBundle JSON for Agent B takeover
    Handoff {
        #[arg(long, default_value = "sqlite://agent_kernel.db")]
        db: String,
        #[arg(long)]
        task_id: String,
    },
    /// Show live multi-provider, multi-account slot snapshots and quota headroom
    Quota {
        #[arg(long, default_value = "sqlite://agent_kernel.db")]
        db: String,
        #[arg(long, default_value_t = false)]
        sync: bool,
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// Scaffold the minimal Two-Tier .md standard (AGENTS.md, docs/repository-map.md, contracts/, roles/)
    InitProject {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long, default_value_t = false)]
        force: bool,
    },
    /// Render deterministic HANDOFF.md and AUDIT_REPORT.md from DB truth
    ExportReport {
        #[arg(long, default_value = "sqlite://agent_kernel.db")]
        db: String,
        #[arg(long)]
        task_id: String,
        #[arg(long, default_value = "impl")]
        subtask_id: String,
        #[arg(long, default_value = ".agent-kernel/reports")]
        out: PathBuf,
    },
    /// Detect locally installed CLIs (agy, codex, gemini, claude, git) and cloud API env presence
    Detect,
    /// Initialize portable global config, adapters, and policies in ~/.config/agent-kernel
    Setup {
        #[arg(long)]
        dir: Option<PathBuf>,
        #[arg(long, default_value_t = false)]
        force: bool,
    },
    /// Run a real live linkage test against a configured slot (default: codex-local) in an isolated temp repo
    SmokeLive {
        #[arg(long, default_value = "codex-local")]
        slot: String,
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// Run a persistent multi-platform workflow (Implement -> Independent Test -> Semantic Review -> Delivery Branch)
    RunLive {
        #[arg(long)]
        repo: PathBuf,
        #[arg(long)]
        goal: String,
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long, default_value = "codex-local")]
        impl_slot: String,
        #[arg(long, default_value = "antigravity-local")]
        review_slot: String,
        #[arg(long)]
        test_cmd: Option<String>,
        #[arg(long)]
        scope: Vec<String>,
        #[arg(long = "must-have")]
        must_haves: Vec<String>,
        #[arg(long = "ref-image")]
        ref_images: Vec<PathBuf>,
        #[arg(long = "anti-pattern")]
        anti_patterns: Vec<String>,
        #[arg(long, default_value_t = 1)]
        max_rounds: u32,
        #[arg(long, default_value_t = false)]
        land_main: bool,
        #[arg(long, default_value_t = false)]
        auto_approve_intent: bool,
        #[arg(long, default_value_t = false)]
        wait_for_approval: bool,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        reasoning_effort: Option<String>,
        #[arg(long)]
        offline_wait_secs: Option<u64>,
    },
    /// Run a zero-ceiling parallel DAG swarm across all healthy slots (Investigate + Parallel Slices -> Combiner -> Independent Verifier -> Semantic Review)
    RunSwarm {
        #[arg(long)]
        repo: PathBuf,
        #[arg(long)]
        goal: String,
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long)]
        plan: Option<PathBuf>,
        #[arg(long = "slice")]
        slices: Vec<String>,
        #[arg(long, default_value_t = false)]
        no_investigate: bool,
        #[arg(long, default_value_t = false)]
        include_ambiguity: bool,
        #[arg(long)]
        impl_slot: Option<String>,
        #[arg(long)]
        review_slot: Option<String>,
        #[arg(long)]
        test_cmd: Option<String>,
        #[arg(long)]
        scope: Vec<String>,
        #[arg(long = "must-have")]
        must_haves: Vec<String>,
        #[arg(long = "ref-image")]
        ref_images: Vec<PathBuf>,
        #[arg(long = "anti-pattern")]
        anti_patterns: Vec<String>,
        #[arg(long, default_value_t = 1)]
        max_rounds: u32,
        #[arg(long, default_value_t = false)]
        land_main: bool,
        #[arg(long, default_value_t = false)]
        auto_approve_intent: bool,
        #[arg(long, default_value_t = false)]
        wait_for_approval: bool,
        #[arg(long)]
        resume_task: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        reasoning_effort: Option<String>,
        #[arg(long)]
        offline_wait_secs: Option<u64>,
    },
    /// Resume a suspended, gate-approved, or NetworkOffline task without repeating completed sibling slices
    Resume {
        #[arg(long)]
        repo: PathBuf,
        #[arg(long = "task")]
        task_id: String,
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long)]
        plan: Option<PathBuf>,
        #[arg(long = "slice")]
        slices: Vec<String>,
        #[arg(long)]
        goal: Option<String>,
        #[arg(long)]
        test_cmd: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        reasoning_effort: Option<String>,
        #[arg(long)]
        offline_wait_secs: Option<u64>,
        #[arg(long, default_value_t = false)]
        auto_approve_intent: bool,
        #[arg(long, default_value_t = false)]
        wait_for_approval: bool,
    },
    /// Watch live task progress, Round Digest, previewable artifacts, and real 5h/weekly quotas
    Watch {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long, default_value_t = false)]
        once: bool,
    },
    /// Launch origin-isolated dual-port Mission Control UI + Read-Only Artifact Preview servers
    Ui {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long, default_value_t = 17420)]
        control_port: u16,
        #[arg(long, default_value_t = 17421)]
        preview_port: u16,
        #[arg(long)]
        preview_ref: Option<String>,
    },
    /// Enqueue a human control command (`pause`, `resume`, `cancel`, `inject_note`, `accept_current`, `approve_gate`, `reject_gate`)
    Control {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long)]
        task_id: String,
        #[arg(long)]
        action: String,
        #[arg(long)]
        note: Option<String>,
    },
    /// Approve a pending human approval gate (`intent`, `visual`, etc.) so blocked coding slices can proceed
    ApproveGate {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long)]
        task_id: String,
        #[arg(long, default_value = "intent")]
        gate: String,
        #[arg(long)]
        note: Option<String>,
    },
    /// Reject a pending human approval gate (`intent`, `visual`, etc.)
    RejectGate {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long)]
        task_id: String,
        #[arg(long, default_value = "intent")]
        gate: String,
        #[arg(long)]
        note: Option<String>,
    },
    /// Package scrubbed recent flight blackbox diagnostics into a single <20KB JSON bundle
    BundleReport {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
    /// Cluster flight blackbox telemetry by friction code frequency & wasted wall time
    EvolveAnalyze {
        #[arg(long)]
        dir: PathBuf,
    },
    /// Generate ranked, human-gated evolution proposals from flight blackbox telemetry
    EvolvePropose {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long, default_value_t = false)]
        apply_swarm: bool,
        #[arg(long)]
        kernel_repo: Option<PathBuf>,
    },
    /// Diagnose environment CLIs, config/DB drift, stale worktrees, and live upstream 5h/weekly quotas
    Doctor {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long, default_value_t = false)]
        fix: bool,
    },
    /// Run a complete end-to-end demo (parallel swarm, FactBus pruning, Agent A->B handoff, fault injection)
    Demo,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    match cli.command {
        Commands::Init { db } => {
            let store = SqliteStore::connect(&db).await?;
            store.migrate().await?;
            println!("Initialized store at {db}");
        }
        Commands::Status { db, task_id } => {
            let store = SqliteStore::connect(&db).await?;
            let task = store.get_task(&task_id).await?;
            println!("{}", serde_json::to_string_pretty(&task)?);
        }
        Commands::Handoff { db, task_id } => {
            let store = SqliteStore::connect(&db).await?;
            let bundle = store.build_handoff_bundle(&task_id).await?;
            println!("{}", serde_json::to_string_pretty(&bundle)?);
        }
        Commands::Quota { db, sync, config } => {
            let store = Arc::new(SqliteStore::connect(&db).await?);
            store.migrate().await?;
            if sync {
                let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
                if let Ok(assets) = resolve_runtime_assets(config.as_deref(), &cwd) {
                    if let Ok(cfg) = ProvidersConfig::from_file(&assets.config_path) {
                        if let Ok(mut cfg_slots) = cfg.to_provider_slots() {
                            resolve_slot_adapter_paths(&mut cfg_slots, &assets);
                            for slot in &cfg_slots {
                                let _ = store.sync_slot_config(slot).await;
                            }
                        }
                    }
                }
                let current_slots: Vec<_> = store
                    .list_slot_snapshots()
                    .await?
                    .into_iter()
                    .map(|s| s.slot)
                    .collect();
                let synced = sync_live_quotas_for_slots(store.as_ref(), &current_slots).await;
                println!("Synced live upstream quota for {} slot(s):", synced.len());
                for t in &synced {
                    println!(
                        "  - {} [{}]: 5h={:?}%, weekly={:?}%, resets_5h={:?}, resets_wk={:?}",
                        t.slot_id,
                        t.source,
                        t.primary_remaining_pct,
                        t.secondary_remaining_pct,
                        t.primary_resets_at,
                        t.secondary_resets_at
                    );
                }
            }
            let snapshots = store.list_slot_snapshots().await?;
            println!("{}", serde_json::to_string_pretty(&snapshots)?);
        }
        Commands::InitProject { repo, force } => {
            let written = scaffold_project(&repo, force)?;
            if written.is_empty() {
                println!(
                    "All standard .md files already exist in {} (pass --force to overwrite)",
                    repo.display()
                );
            } else {
                for p in written {
                    println!("Created {}", p.display());
                }
            }
        }
        Commands::ExportReport {
            db,
            task_id,
            subtask_id,
            out,
        } => {
            let store = SqliteStore::connect(&db).await?;
            let bundle = store.build_handoff_bundle(&task_id).await?;
            let audits = store.list_handoff_audits(&task_id, &subtask_id).await?;
            let (handoff_p, audit_p) = export_markdown_reports(&bundle, &audits, &out)?;
            println!(
                "Exported:\n  {}\n  {}",
                handoff_p.display(),
                audit_p.display()
            );
        }
        Commands::Detect => detect_environment().await,
        Commands::Setup { dir, force } => {
            let report = run_setup(dir, force)?;
            println!("Setup home       : {}", report.home_dir.display());
            println!("Providers config : {}", report.providers_path.display());
            println!("Detected slots   : {:?}", report.detected_slots);
            if report.gemini_cli_detected
                && !report.detected_slots.iter().any(|s| s == "gemini-cloud")
            {
                println!(
                    "Gemini CLI note  : `gemini` CLI detected; export GEMINI_API_KEY=... or configure ~/.gemini/settings.json to enable Gemini slots"
                );
            }
            if report.written_files.is_empty() {
                println!("All setup assets already exist (pass --force to overwrite).");
            } else {
                println!("Written files    : {}", report.written_files.len());
                for p in report.written_files {
                    println!("  - {}", p.display());
                }
            }
        }
        Commands::SmokeLive { slot, config } => run_smoke_live(&slot, config.as_deref()).await?,
        Commands::RunLive {
            repo,
            goal,
            config,
            impl_slot,
            review_slot,
            test_cmd,
            scope,
            must_haves,
            ref_images,
            anti_patterns,
            max_rounds,
            land_main,
            auto_approve_intent,
            wait_for_approval,
            model,
            reasoning_effort,
            offline_wait_secs,
        } => {
            run_live_multi_platform(
                repo,
                goal,
                config,
                impl_slot,
                review_slot,
                test_cmd,
                scope,
                must_haves,
                ref_images,
                anti_patterns,
                max_rounds,
                land_main,
                auto_approve_intent,
                wait_for_approval,
                model,
                reasoning_effort,
                offline_wait_secs,
            )
            .await?;
        }
        Commands::RunSwarm {
            repo,
            goal,
            config,
            plan,
            slices,
            no_investigate,
            include_ambiguity,
            impl_slot,
            review_slot,
            test_cmd,
            scope,
            must_haves,
            ref_images,
            anti_patterns,
            max_rounds,
            land_main,
            auto_approve_intent,
            wait_for_approval,
            resume_task,
            model,
            reasoning_effort,
            offline_wait_secs,
        } => {
            run_swarm_live(
                repo,
                goal,
                config,
                plan,
                slices,
                no_investigate,
                include_ambiguity,
                impl_slot,
                review_slot,
                test_cmd,
                scope,
                must_haves,
                ref_images,
                anti_patterns,
                max_rounds,
                land_main,
                auto_approve_intent,
                wait_for_approval,
                resume_task,
                model,
                reasoning_effort,
                offline_wait_secs,
            )
            .await?;
        }
        Commands::Resume {
            repo,
            task_id,
            config,
            plan,
            slices,
            goal,
            test_cmd,
            model,
            reasoning_effort,
            offline_wait_secs,
            auto_approve_intent,
            wait_for_approval,
        } => {
            let db_url = format!(
                "sqlite://{}",
                repo.join(".agent-kernel/kernel.db").display()
            );
            let store = SqliteStore::connect(&db_url).await?;
            store.migrate().await?;
            let bundle = store.build_handoff_bundle(&task_id).await?;
            let resolved_goal = goal.unwrap_or_else(|| bundle.latest_spec.raw_user_prompt.clone());
            drop(store);
            run_swarm_live(
                repo,
                resolved_goal,
                config,
                plan,
                slices,
                false,
                false,
                None,
                None,
                test_cmd,
                bundle.latest_spec.allowed_scope,
                vec![],
                vec![],
                vec![],
                1,
                false,
                auto_approve_intent,
                wait_for_approval,
                Some(task_id),
                model,
                reasoning_effort,
                offline_wait_secs,
            )
            .await?;
        }
        Commands::Watch { repo, once } => {
            let db_url = format!(
                "sqlite://{}",
                repo.join(".agent-kernel/kernel.db").display()
            );
            run_watch(&repo, &db_url, once).await?;
        }
        Commands::Ui {
            repo,
            control_port,
            preview_port,
            preview_ref,
        } => {
            register_project(&repo);
            let db_url = format!(
                "sqlite://{}",
                repo.join(".agent-kernel/kernel.db").display()
            );
            let mut handle =
                start_dual_port_servers(repo, db_url, preview_ref, control_port, preview_port)
                    .await?;
            println!(
                "Mission Control UI (Authenticated) : {}/",
                handle.control_origin
            );
            println!(
                "Artifact Preview   (Isolated CSP)  : {}/",
                handle.preview_origin
            );
            println!(
                "Control Token (same-origin writes) : {}",
                handle.control_token
            );
            println!("Tip: Open in browser (PWA installable) or launch `agent-kernel-hud` tray companion.");
            println!("Press Ctrl+C to stop.");
            tokio::signal::ctrl_c().await?;
            handle.shutdown();
        }
        Commands::Control {
            repo,
            task_id,
            action,
            note,
        } => {
            let db_url = format!(
                "sqlite://{}",
                repo.join(".agent-kernel/kernel.db").display()
            );
            let store = SqliteStore::connect(&db_url).await?;
            store.migrate().await?;
            let rec = store
                .enqueue_control_command(&task_id, &action, note.as_deref())
                .await?;
            println!("{}", serde_json::to_string_pretty(&rec)?);
        }
        Commands::ApproveGate {
            repo,
            task_id,
            gate,
            note,
        } => {
            let db_url = format!(
                "sqlite://{}",
                repo.join(".agent-kernel/kernel.db").display()
            );
            let store = SqliteStore::connect(&db_url).await?;
            store.migrate().await?;
            let rec = store
                .set_task_gate(&task_id, &gate, GateStatus::Approved, 1, note.as_deref())
                .await?;
            let _ = store
                .enqueue_control_command(&task_id, "approve_gate", Some(&gate))
                .await;
            println!("Gate '{gate}' APPROVED for task {task_id}:");
            println!("{}", serde_json::to_string_pretty(&rec)?);
        }
        Commands::RejectGate {
            repo,
            task_id,
            gate,
            note,
        } => {
            let db_url = format!(
                "sqlite://{}",
                repo.join(".agent-kernel/kernel.db").display()
            );
            let store = SqliteStore::connect(&db_url).await?;
            store.migrate().await?;
            let rec = store
                .set_task_gate(&task_id, &gate, GateStatus::Rejected, 1, note.as_deref())
                .await?;
            let _ = store
                .enqueue_control_command(&task_id, "reject_gate", Some(&gate))
                .await;
            println!("Gate '{gate}' REJECTED for task {task_id}:");
            println!("{}", serde_json::to_string_pretty(&rec)?);
        }
        Commands::BundleReport { repo, out, limit } => {
            let target = out.unwrap_or_else(|| {
                repo.join(".agent-kernel")
                    .join("telemetry")
                    .join("agent-kernel-flight-bundle.json")
            });
            let (path, count, bytes) = bundle_flight_reports(&repo, &target, limit)?;
            println!(
                "Exported scrubbed flight bundle ({count} reports, {bytes} bytes): {}",
                path.display()
            );
        }
        Commands::EvolveAnalyze { dir } => {
            let ranked = analyze_flight_dir(&dir)?;
            if ranked.is_empty() {
                println!("No flight reports found in {}", dir.display());
            } else {
                println!("Top friction hotspots in {}:", dir.display());
                for (code, cnt, ms) in ranked {
                    println!("  - {code}: count={cnt}, total_wall_ms={ms}");
                }
            }
        }
        Commands::EvolvePropose {
            repo,
            apply_swarm,
            kernel_repo,
        } => {
            let tel_dir = repo.join(".agent-kernel").join("telemetry");
            let proposals = propose_evolutions(&tel_dir)?;
            let (md_path, json_path) = export_evolution_plan(&repo, &proposals)?;
            if proposals.is_empty() {
                println!(
                    "No friction hotspots recorded in {}; exported empty template to {}",
                    tel_dir.display(),
                    md_path.display()
                );
            } else {
                println!(
                    "Generated {} evolution proposal(s) from {}:",
                    proposals.len(),
                    tel_dir.display()
                );
                for (idx, p) in proposals.iter().enumerate() {
                    println!(
                        "  {}. [{}] {} (count={}, wall_ms={}) — {} / {}",
                        idx + 1,
                        p.priority,
                        p.friction_code,
                        p.occurrences,
                        p.total_wasted_ms,
                        p.title_en,
                        p.title_zh
                    );
                }
                println!("Exported Plan  : {}", md_path.display());
                println!("Exported JSON  : {}", json_path.display());
                if apply_swarm {
                    let top = &proposals[0];
                    let target_repo = kernel_repo.as_ref().unwrap_or(&repo);
                    println!(
                        "Dispatching human-gated evolution swarm into {} -> goal: {}",
                        target_repo.display(),
                        top.suggested_swarm_goal
                    );
                    let exe =
                        std::env::current_exe().unwrap_or_else(|_| PathBuf::from("agent-kernel"));
                    let status = std::process::Command::new(exe)
                        .args([
                            "run-swarm",
                            "--repo",
                            &target_repo.display().to_string(),
                            "--goal",
                            &top.suggested_swarm_goal,
                        ])
                        .status()?;
                    if !status.success() {
                        anyhow::bail!(
                            "evolution swarm exited with status {}; inspect ak/*-wip or telemetry",
                            status
                        );
                    }
                }
            }
        }
        Commands::Doctor { repo, config, fix } => {
            run_doctor(&repo, config.as_deref(), fix).await?;
        }
        Commands::Demo => run_demo().await?,
    }
    Ok(())
}

struct DemoSwarmWorker;

#[async_trait]
impl AgentWorker for DemoSwarmWorker {
    fn worker_id(&self) -> &str {
        "demo-agent-a"
    }

    async fn execute(&self, ctx: WorkerContext, cancel: CancellationToken) -> Result<WorkerOutput> {
        match ctx.subtask.id.as_str() {
            "investigate-filter" => {
                tokio::time::sleep(Duration::from_millis(30)).await;
                let claim = SourcedClaim {
                    id: "claim-1".into(),
                    claim: "filter state is held in query_params.filter".into(),
                    source_ref: "src/export.py".into(),
                    applicable_sha: ctx.handoff.task.base_sha.clone(),
                    repro_cmd: Some("python3 -m unittest".into()),
                    refuted_by: None,
                };
                ctx.fact_bus
                    .publish(FactEvent::DiscoveryPublished {
                        subtask_id: ctx.subtask.id.clone(),
                        claim: claim.clone(),
                        timestamp: Utc::now(),
                    })
                    .await;
                Ok(WorkerOutput {
                    summary: "Located filter state".into(),
                    candidate_sha: None,
                    claims: vec![claim],
                    proposed_subtasks: vec![],
                })
            }
            "hyp-1-falsy" => {
                tokio::time::sleep(Duration::from_millis(40)).await;
                ctx.fact_bus
                    .publish(FactEvent::HypothesisFalsified {
                        hypothesis_id: "hyp-2".into(),
                        subtask_id: ctx.subtask.id.clone(),
                        evidence_summary: "page_size cap is not the root cause".into(),
                        timestamp: Utc::now(),
                    })
                    .await;
                Ok(WorkerOutput {
                    summary: "Falsified hyp-2".into(),
                    ..Default::default()
                })
            }
            "hyp-2-slow" => {
                tokio::select! {
                    _ = cancel.cancelled() => {
                        Err(KernelError::WorkerError("preempted".into()))
                    }
                    _ = tokio::time::sleep(Duration::from_secs(5)) => {
                        Ok(WorkerOutput::default())
                    }
                }
            }
            "impl-export" => {
                let wt = ctx.worktree_path.as_ref().expect("worktree");
                tokio::fs::write(wt.join("export.txt"), "export=all_filtered_rows\n")
                    .await
                    .map_err(|e| KernelError::WorkerError(e.to_string()))?;
                let sha =
                    GitWorkspaceManager::commit_all(wt, "agent-a: initial export fix").await?;
                Ok(WorkerOutput {
                    summary: "Agent A committed initial candidate".into(),
                    candidate_sha: Some(sha),
                    claims: vec![SourcedClaim {
                        id: "claim-a".into(),
                        claim: "Implemented filtered export in export.txt".into(),
                        source_ref: "export.txt".into(),
                        applicable_sha: ctx.handoff.task.base_sha.clone(),
                        repro_cmd: Some("grep -q all_filtered_rows export.txt".into()),
                        refuted_by: None,
                    }],
                    proposed_subtasks: vec![],
                })
            }
            _ => Ok(WorkerOutput::default()),
        }
    }
}

struct DemoTarget {
    executed: Mutex<HashMap<String, serde_json::Value>>,
    exec_count: Mutex<usize>,
}

#[async_trait]
impl ExternalTarget for DemoTarget {
    async fn query_status(
        &self,
        _creds: &BrokerCredentials,
        idempotency_key: &str,
    ) -> Result<RemoteStatus> {
        let guard = self.executed.lock().await;
        match guard.get(idempotency_key) {
            Some(r) => Ok(RemoteStatus::Executed(r.clone())),
            None => Ok(RemoteStatus::NotFound),
        }
    }

    async fn execute(
        &self,
        _creds: &BrokerCredentials,
        intent: &EffectIntent,
    ) -> Result<serde_json::Value> {
        let mut count = self.exec_count.lock().await;
        *count += 1;
        let receipt = serde_json::json!({
            "deployment_id": format!("dep-{}", *count),
            "target_sha": intent.target_sha,
        });
        self.executed
            .lock()
            .await
            .insert(intent.idempotency_key.clone(), receipt.clone());
        Ok(receipt)
    }
}

struct DemoCrashBeforeReceipt;

#[async_trait]
impl CrashFaultHook for DemoCrashBeforeReceipt {
    async fn after_remote_before_receipt(&self, _intent: &EffectIntent) -> Result<()> {
        Err(KernelError::EffectError(
            "SIMULATED_CRASH: process died before persisting receipt".into(),
        ))
    }
}

async fn resolve_cli_path(bin: &str, fallbacks: &[String]) -> Option<String> {
    if let Ok(out) = Command::new("which").arg(bin).output().await {
        if out.status.success() {
            let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !p.is_empty() {
                return Some(p);
            }
        }
    }
    for cand in fallbacks {
        if std::path::Path::new(cand).is_file() {
            return Some(cand.clone());
        }
    }
    None
}

async fn detect_environment() {
    let home = std::env::var("HOME").unwrap_or_default();
    println!("=== Local Agent CLI Detection ===");
    let checks: [(&str, Vec<String>); 5] = [
        ("git", vec!["/opt/homebrew/bin/git".into()]),
        ("agy", vec![format!("{home}/.local/bin/agy")]),
        ("gemini", vec!["/opt/homebrew/bin/gemini".into()]),
        (
            "codex",
            vec!["/Applications/ChatGPT.app/Contents/Resources/codex-cli/bin/codex".into()],
        ),
        ("claude", vec![format!("{home}/.local/bin/claude")]),
    ];
    for (bin, fallbacks) in checks {
        match resolve_cli_path(bin, &fallbacks).await {
            Some(path) => println!("  [OK] {bin:<8} -> {path}"),
            None => println!("  [--] {bin:<8} -> not found in PATH or known macOS paths"),
        }
    }
    println!("=== Local Auth Profile Directories (contents not read) ===");
    for dir in [
        format!("{home}/.codex"),
        format!("{home}/.gemini/antigravity"),
        format!("{home}/.gemini"),
    ] {
        let exists = std::path::Path::new(&dir).is_dir();
        println!("  [{}] {dir}", if exists { "PRESENT" } else { "MISSING" });
    }
    println!("=== Cloud API Key Presence (values hidden) ===");
    for env_key in [
        "GEMINI_API_KEY",
        "OPENAI_API_KEY",
        "ANTHROPIC_API_KEY",
        "XAI_API_KEY",
    ] {
        let present = std::env::var(env_key)
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false);
        println!("  [{}] {env_key}", if present { "SET" } else { "UNSET" });
    }
    println!("=== Available Models Discovery ===");
    if let Some(agy_bin) = resolve_cli_path("agy", &[format!("{home}/.local/bin/agy")]).await {
        if let Ok(Ok(out)) = tokio::time::timeout(
            Duration::from_secs(4),
            Command::new(&agy_bin).arg("models").output(),
        )
        .await
        {
            if out.status.success() {
                let models: Vec<String> = String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty() && !l.starts_with("Fetching"))
                    .map(ToOwned::to_owned)
                    .collect();
                println!("  agy models ({} total):", models.len());
                for m in models.iter().take(8) {
                    println!("    - {m}");
                }
            }
        }
    }
    let codex_cfg_path = PathBuf::from(&home).join(".codex").join("config.toml");
    if let Ok(raw_cfg) = std::fs::read_to_string(&codex_cfg_path) {
        let mut codex_model: Option<String> = None;
        let mut codex_effort: Option<String> = None;
        for line in raw_cfg.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("model =") {
                if let Some((_, val)) = trimmed.split_once('=') {
                    codex_model = Some(val.trim().trim_matches('"').to_string());
                }
            } else if trimmed.starts_with("model_reasoning_effort =") {
                if let Some((_, val)) = trimmed.split_once('=') {
                    codex_effort = Some(val.trim().trim_matches('"').to_string());
                }
            }
        }
        if codex_model.is_some() || codex_effort.is_some() {
            println!(
                "  codex ~/.codex/config.toml default -> model={:?}, effort={:?}",
                codex_model, codex_effort
            );
        }
    }
}

async fn run_demo() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let repo_path = temp.path().join("repo");
    let wt_root = temp.path().join("worktrees");
    let db_file = temp.path().join("kernel.db");
    tokio::fs::create_dir_all(&repo_path).await?;

    // Init git repo
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.name", "Kernel Demo"],
        vec!["config", "user.email", "demo@kernel.local"],
    ] {
        Command::new("git")
            .args(&args)
            .current_dir(&repo_path)
            .output()
            .await?;
    }
    tokio::fs::write(repo_path.join("export.txt"), "export=current_page_only\n").await?;
    tokio::fs::write(repo_path.join("README.md"), "# Demo App\n").await?;
    let base_sha = GitWorkspaceManager::commit_all(&repo_path, "init repo").await?;

    let db_url = format!("sqlite://{}", db_file.display());
    let store = Arc::new(SqliteStore::connect(&db_url).await?);
    store.migrate().await?;

    let task_id = "task-demo-001";
    let (_, spec1) = store
        .create_task(
            task_id,
            "导出与当前筛选一致",
            &base_sha,
            vec!["export.txt".into()],
            vec!["must export all matching filtered rows".into()],
            serde_json::json!({"format": "csv"}),
            5,
        )
        .await?;
    let lease_a = store
        .acquire_or_takeover_lease(task_id, "agent-a", 300, false)
        .await?;
    println!(
        "[1] Created task {task_id} (spec_rev={}, base_sha={}, lease_epoch={})",
        spec1.spec_rev,
        &base_sha[..7],
        lease_a.epoch
    );

    let bus = FactBus::new(64);
    let policies_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("policies");
    let scheduler = SwarmScheduler::new(
        store.clone(),
        bus,
        Arc::new(DemoSwarmWorker),
        Some(policies_dir),
    );

    let subtasks = vec![
        SubtaskSpec {
            id: "investigate-filter".into(),
            kind: SubtaskKind::Investigate,
            description: "Inspect filter logic".into(),
            depends_on: vec![],
            hypothesis_id: None,
            race_group: None,
            needs_worktree: false,
            worker_override: None,
        },
        SubtaskSpec {
            id: "hyp-1-falsy".into(),
            kind: SubtaskKind::Repro,
            description: "Check pagination hypothesis".into(),
            depends_on: vec![],
            hypothesis_id: Some("hyp-1".into()),
            race_group: None,
            needs_worktree: false,
            worker_override: None,
        },
        SubtaskSpec {
            id: "hyp-2-slow".into(),
            kind: SubtaskKind::Implement,
            description: "Slow branch bound to hyp-2".into(),
            depends_on: vec![],
            hypothesis_id: Some("hyp-2".into()),
            race_group: None,
            needs_worktree: false,
            worker_override: None,
        },
        SubtaskSpec {
            id: "impl-export".into(),
            kind: SubtaskKind::Implement,
            description: "Implement filtered export".into(),
            depends_on: vec!["investigate-filter".into()],
            hypothesis_id: None,
            race_group: None,
            needs_worktree: true,
            worker_override: None,
        },
    ];

    let report = scheduler
        .run_dag(
            task_id,
            lease_a.epoch,
            repo_path.clone(),
            wt_root.clone(),
            subtasks,
        )
        .await?;
    println!(
        "[2] t=0 Parallel Swarm finished in {}ms (max_concurrent={}, pruned_branches={}, candidate={:?})",
        report.metrics.wall_time_ms,
        report.metrics.max_concurrent_agents,
        report.metrics.pruned_branches,
        report.candidate_shas.first().map(|s| &s[..7])
    );

    // Simulate spec revision + main advancing before Agent B takes over.
    let spec2 = store
        .revise_spec(
            task_id,
            lease_a.epoch,
            Some("导出与当前筛选一致（含权限过滤）".into()),
            vec!["export.txt".into()],
            vec![
                "must export all matching filtered rows".into(),
                "must enforce permission filter".into(),
            ],
            serde_json::json!({"format": "csv", "auth": "enforce"}),
        )
        .await?;
    tokio::fs::write(repo_path.join("README.md"), "# Demo App v2\n").await?;
    let new_base = GitWorkspaceManager::commit_all(&repo_path, "main: update README").await?;
    let lease_b = store
        .acquire_or_takeover_lease(task_id, "agent-b", 300, true)
        .await?;
    store
        .update_base_sha(task_id, lease_b.epoch, &new_base)
        .await?;
    let bundle = store.build_handoff_bundle(task_id).await?;
    println!(
        "[3] Agent B took over (lease_epoch={}, spec_rev={}, new_base={}, stale_evidences={})",
        lease_b.epoch,
        bundle.latest_spec.spec_rev,
        &new_base[..7],
        bundle.stale_verifications.len()
    );

    // Agent B builds updated candidate on new_base, Combiner builds exact combined tree, Verifier verifies it.
    let wt_b = wt_root.join("agent-b");
    GitWorkspaceManager::create_worktree(&repo_path, &wt_b, &new_base, Some("kernel/agent-b"))
        .await?;
    tokio::fs::write(
        wt_b.join("export.txt"),
        "export=all_filtered_rows\nauth=enforced\n",
    )
    .await?;
    let cand_b_sha = GitWorkspaceManager::commit_all(&wt_b, "agent-b: filtered + auth").await?;
    let combined = GitWorkspaceManager::combine_candidates_onto_base(
        &repo_path,
        &wt_root.join("combine"),
        &new_base,
        &[cand_b_sha],
    )
    .await?;

    let verifier = IndependentVerifier::new(store.clone());
    let oracles = vec![OracleSpec {
        oracle_id: "export-auth-check".into(),
        oracle_hash: "v1".into(),
        command: vec![
            "sh".into(),
            "-c".into(),
            "grep -q all_filtered_rows export.txt && grep -q auth=enforced export.txt".into(),
        ],
        is_release_gate: true,
        hermetic: true,
        mode: VerificationMode::NewCapabilityContract,
        observed_target: "combined_worktree".into(),
        preconditions: "clean tree".into(),
        skip_unverified_reason: None,
    }];
    verifier
        .verify_combined_tree(
            task_id,
            spec2.spec_rev,
            &combined.combined_sha,
            &new_base,
            "env-lock-v1",
            &combined.combined_worktree_path,
            &oracles,
        )
        .await?;

    let gate = verifier
        .evaluate_release_gate(
            task_id,
            spec2.spec_rev,
            &new_base,
            &combined.combined_sha,
            &["export-auth-check".into()],
        )
        .await?;
    println!(
        "[4] Combined tree {} verified: gate.passed={}",
        &combined.combined_sha[..7],
        gate.passed
    );

    GitWorkspaceManager::fast_forward_cas(&repo_path, "main", &new_base, &combined.combined_sha)
        .await?;
    store
        .transition_stage(task_id, spec2.spec_rev, lease_b.epoch, TaskStage::Merged)
        .await?;

    // Approval + EffectBroker crash-before-receipt reconciliation demo.
    let approval_id = "app-deploy-1".to_string();
    let effect_id = "eff-deploy-1".to_string();
    store
        .record_approval(ApprovalRecord {
            id: approval_id.clone(),
            task_id: task_id.into(),
            approval_kind: ApprovalKind::ExternalEffect,
            bound_spec_rev: spec2.spec_rev,
            bound_target_sha: Some(combined.combined_sha.clone()),
            bound_effect_id: Some(effect_id.clone()),
            approver: "human-lead".into(),
            approved_at: Utc::now(),
            invalidated_reason: None,
        })
        .await?;

    let target = DemoTarget {
        executed: Mutex::new(HashMap::new()),
        exec_count: Mutex::new(0),
    };
    let broker = EffectBroker::new(
        store.clone(),
        BrokerCredentials {
            service_name: "prod-deployer".into(),
            bearer_token: "broker-only-secret".into(),
        },
    );
    let intent = EffectIntent {
        effect_id: effect_id.clone(),
        task_id: task_id.into(),
        spec_rev: spec2.spec_rev,
        target_sha: combined.combined_sha.clone(),
        target_system: "prod-deployer".into(),
        action_type: "deploy".into(),
        idempotency_key: format!(
            "{task_id}:rev{}:{}",
            spec2.spec_rev,
            &combined.combined_sha[..7]
        ),
        supports_idempotent_retry: false,
        supports_reconcile_query: true,
        state: EffectState::IntentPersisted,
        approval_id: Some(approval_id),
        created_at: Utc::now(),
        updated_at: Utc::now(),
    };

    let crash_res = broker
        .execute_effect(
            intent,
            lease_b.epoch,
            &["export-auth-check".into()],
            &target,
            Some(&DemoCrashBeforeReceipt),
        )
        .await;
    println!("[5] Fault-injected deploy result: {:?}", crash_res.err());

    let reconciled = broker
        .reconcile_effect(&effect_id, lease_b.epoch, &target)
        .await?;
    let total_remote_calls = *target.exec_count.lock().await;
    println!(
        "[6] Reconciled effect state: {:?}, remote execution count = {} (zero duplicates!)",
        reconciled.state, total_remote_calls
    );

    Ok(())
}

async fn run_smoke_live(
    slot_id: &str,
    explicit_config: Option<&std::path::Path>,
) -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let repo_path = temp.path().join("repo");
    let wt_root = temp.path().join("worktrees");
    let db_file = temp.path().join("smoke_live.db");
    tokio::fs::create_dir_all(&repo_path).await?;
    let assets = resolve_runtime_assets(explicit_config, &repo_path)?;

    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.name", "Kernel Live Smoke"],
        vec!["config", "user.email", "smoke@kernel.local"],
    ] {
        let out = Command::new("git")
            .args(&args)
            .current_dir(&repo_path)
            .output()
            .await?;
        anyhow::ensure!(out.status.success(), "git {:?} failed", args);
    }

    tokio::fs::write(
        repo_path.join("calc.py"),
        "def add(a, b):\n    return a - b\n",
    )
    .await?;
    tokio::fs::write(
        repo_path.join("test_calc.py"),
        "from calc import add\nassert add(2, 3) == 5, f\"expected 5, got {add(2, 3)}\"\nprint(\"ALL_TESTS_PASSED\")\n",
    )
    .await?;
    scaffold_project(&repo_path, false)?;
    let base_sha = GitWorkspaceManager::commit_all(&repo_path, "init buggy calc").await?;

    let db_url = format!("sqlite://{}", db_file.display());
    let store = Arc::new(SqliteStore::connect(&db_url).await?);
    store.migrate().await?;

    let cfg = ProvidersConfig::from_file(&assets.config_path)?;
    let mut slots = cfg.to_provider_slots()?;
    resolve_slot_adapter_paths(&mut slots, &assets);
    for slot in &mut slots {
        store.upsert_slot(slot).await?;
    }

    let task_id = "task-live-smoke";
    let raw_prompt =
        "Fix add(a, b) in calc.py so it returns a + b. Only edit calc.py and do NOT modify test_calc.py or any other file.";
    store
        .create_task(
            task_id,
            raw_prompt,
            &base_sha,
            vec!["calc.py".into()],
            vec!["add(2, 3) must equal 5".into()],
            serde_json::json!({}),
            3,
        )
        .await?;
    let lease = store
        .acquire_or_takeover_lease(task_id, "live-smoke-runner", 300, false)
        .await?;
    let handoff = store.build_handoff_bundle(task_id).await?;

    let wt_path = wt_root.join("live-smoke-impl");
    GitWorkspaceManager::create_worktree(
        &repo_path,
        &wt_path,
        &base_sha,
        Some("kernel/live-smoke"),
    )
    .await?;

    let subtask = SubtaskSpec {
        id: "impl".into(),
        kind: SubtaskKind::Implement,
        description: "Fix calc.py add()".into(),
        depends_on: vec![],
        hypothesis_id: None,
        race_group: None,
        needs_worktree: true,
        worker_override: None,
    };
    let policy_text = compose_repo_context(&repo_path, Some(&assets.policies_dir), subtask.kind);
    let ctx = WorkerContext {
        task_id: task_id.into(),
        spec_rev: 1,
        raw_user_prompt: raw_prompt.into(),
        subtask,
        repo_path: repo_path.clone(),
        worktree_path: Some(wt_path.clone()),
        handoff,
        policy_text,
        fact_bus: FactBus::new(16),
    };

    let mut req = RoutingRequest::for_subtask(task_id, "impl", SubtaskKind::Implement);
    req.pin_slot_or_vendor = Some(slot_id.into());
    req.failover_mode = FailoverMode::StrictWait;

    println!(
        "[1] Dispatching live subtask to slot '{slot_id}' (worktree={})...",
        wt_path.display()
    );
    let exec = FailoverExecutor::new(store.clone(), store.clone(), cfg.router);
    let report = exec
        .run_with_failover(
            &ctx,
            req,
            lease.epoch,
            &temp.path().join("logs"),
            CancellationToken::new(),
        )
        .await?;

    let cand_sha = report
        .output
        .candidate_sha
        .clone()
        .ok_or_else(|| anyhow::anyhow!("adapter finished without producing candidate_sha"))?;
    println!(
        "[2] Slot '{}' finished: candidate_sha={}, handoffs_used={}, tokens={}, cached={}",
        report.final_slot_id,
        &cand_sha[..7],
        report.handoffs_used,
        report.total_tokens_spent,
        report.total_cached_tokens
    );

    let combined = GitWorkspaceManager::combine_candidates_onto_base(
        &repo_path,
        &wt_root.join("combine"),
        &base_sha,
        &[cand_sha],
    )
    .await?;

    let verifier = IndependentVerifier::new(store.clone());
    let anti_gaming = verifier
        .check_diff_anti_gaming(
            task_id,
            1,
            &repo_path,
            &base_sha,
            &combined.combined_sha,
            "live-env",
            &AntiGamingConfig {
                allowed_scope: vec!["calc.py".into()],
                allow_existing_test_edits: false,
                protected_gate_prefixes: vec!["contracts/".into()],
            },
        )
        .await?;

    let unit_oracle = OracleSpec {
        oracle_id: "python-unit-test".into(),
        oracle_hash: "v1".into(),
        command: vec!["python3".into(), "test_calc.py".into()],
        is_release_gate: true,
        hermetic: true,
        mode: VerificationMode::NewCapabilityContract,
        observed_target: "combined_worktree".into(),
        preconditions: "clean combined tree".into(),
        skip_unverified_reason: None,
    };
    let unit_evs = verifier
        .verify_combined_tree(
            task_id,
            1,
            &combined.combined_sha,
            &base_sha,
            "live-env",
            &combined.combined_worktree_path,
            &[unit_oracle],
        )
        .await?;

    let gate = verifier
        .evaluate_release_gate(
            task_id,
            1,
            &base_sha,
            &combined.combined_sha,
            &["anti-gaming-diff-gate".into(), "python-unit-test".into()],
        )
        .await?;

    println!(
        "[3] Combined tree {} verification: anti_gaming={:?}, unit_test={:?}, gate.passed={}",
        &combined.combined_sha[..7],
        anti_gaming.status,
        unit_evs[0].status,
        gate.passed
    );
    anyhow::ensure!(gate.passed, "release gate failed: {:?}", gate.reasons);

    GitWorkspaceManager::fast_forward_cas(&repo_path, "main", &base_sha, &combined.combined_sha)
        .await?;
    store
        .transition_stage(task_id, 1, lease.epoch, TaskStage::Merged)
        .await?;

    let final_bundle = store.build_handoff_bundle(task_id).await?;
    let audits = store.list_handoff_audits(task_id, "impl").await?;
    let (h_path, a_path) =
        export_markdown_reports(&final_bundle, &audits, &temp.path().join("reports"))?;
    let snaps = store.list_slot_snapshots().await?;
    let used_snap = snaps
        .into_iter()
        .find(|s| s.slot.slot_id == report.final_slot_id);
    println!(
        "[4] CAS landed on main! Exported reports: {}, {}",
        h_path.display(),
        a_path.display()
    );
    if let Some(s) = used_snap {
        println!(
            "[5] QuotaLedger snapshot for '{}': tokens_used_in_window={}, headroom={}%, health={:?}",
            s.slot.slot_id, s.slot.tokens_used_in_window, s.headroom_pct, s.effective_health
        );
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn run_live_multi_platform(
    repo: PathBuf,
    goal: String,
    explicit_config: Option<PathBuf>,
    impl_slot: String,
    review_slot: String,
    explicit_test_cmd: Option<String>,
    scope: Vec<String>,
    must_haves: Vec<String>,
    ref_images: Vec<PathBuf>,
    anti_patterns: Vec<String>,
    max_rounds: u32,
    land_main: bool,
    auto_approve_intent: bool,
    wait_for_approval: bool,
    model_override: Option<String>,
    effort_override: Option<String>,
    offline_wait_secs: Option<u64>,
) -> anyhow::Result<()> {
    let run_t0 = Instant::now();
    anyhow::ensure!(
        repo.is_dir(),
        "repo path does not exist: {}",
        repo.display()
    );
    register_project(&repo);
    let assets = resolve_runtime_assets(explicit_config.as_deref(), &repo)?;
    let test_cmd = explicit_test_cmd
        .or_else(|| detect_default_test_cmd(&repo))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "could not auto-detect project test command in {}; pass --test-cmd <cmd>",
                repo.display()
            )
        })?;
    let intent_note = build_intent_anchors_note(&must_haves, &ref_images, &anti_patterns);
    let full_goal = format!("{goal}{intent_note}");

    // Verify clean git repo (prevents silent loss of dirty working tree edits)
    let dirty = Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(&repo)
        .output()
        .await?;
    anyhow::ensure!(
        dirty.status.success(),
        "not a valid git repository: {}",
        repo.display()
    );
    let dirty_str = String::from_utf8_lossy(&dirty.stdout).trim().to_string();
    anyhow::ensure!(
        dirty_str.is_empty(),
        "working tree is dirty in {}; commit or stash uncommitted changes first:\n{}",
        repo.display(),
        dirty_str
    );

    // Auto-scaffold AGENTS.md and docs/ if missing, and commit cleanly to baseline
    let written = scaffold_project(&repo, false)?;
    if !written.is_empty() {
        GitWorkspaceManager::commit_all(&repo, "chore: scaffold agent-kernel standard docs")
            .await?;
    }

    let base_sha = GitWorkspaceManager::head_sha(&repo).await?;
    let branch_out = Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(&repo)
        .output()
        .await?;
    let orig_branch = String::from_utf8_lossy(&branch_out.stdout)
        .trim()
        .to_string();

    let ak_dir = repo.join(".agent-kernel");
    let wt_root = ak_dir.join("worktrees");
    let reports_dir = ak_dir.join("reports");
    let db_file = ak_dir.join("kernel.db");
    tokio::fs::create_dir_all(&ak_dir).await?;

    let db_url = format!("sqlite://{}", db_file.display());
    let store = Arc::new(SqliteStore::connect(&db_url).await?);
    store.migrate().await?;

    let mut cfg = ProvidersConfig::from_file(&assets.config_path)?;
    if let Some(secs) = offline_wait_secs {
        cfg.router.offline_wait_secs = secs;
    }
    let slot_models = cfg.slot_model_map();
    let mut slots = cfg.to_provider_slots()?;
    resolve_slot_adapter_paths(&mut slots, &assets);
    for slot in &mut slots {
        store.sync_slot_config(slot).await?;
    }
    let _ = sync_live_quotas_for_slots(store.as_ref(), &slots).await;

    let short_id = &uuid::Uuid::new_v4().to_string()[..8];
    let task_id = format!("task-{short_id}");
    let log_dir = ak_dir.join("logs").join(&task_id);
    tokio::fs::create_dir_all(&log_dir).await?;
    let mut live_writer = LiveEventWriter::start(&repo, &task_id, "run-live", &goal)?;

    store
        .create_task(
            &task_id,
            &full_goal,
            &base_sha,
            scope.clone(),
            vec![
                "Respect allowed scope; independent verifier + semantic reviewer gate release"
                    .into(),
            ],
            serde_json::json!({
                "test_cmd": test_cmd,
                "impl_slot": impl_slot,
                "review_slot": review_slot,
                "must_haves": must_haves,
                "max_rounds": max_rounds,
            }),
            3,
        )
        .await?;
    let intent_status = if auto_approve_intent {
        GateStatus::Approved
    } else {
        GateStatus::Pending
    };
    let _ = store
        .set_task_gate(&task_id, "intent", intent_status, 1, None)
        .await;
    if !ref_images.is_empty() {
        let _ = store
            .set_task_gate(
                &task_id,
                "visual",
                GateStatus::Pending,
                1,
                Some("ref-image provided"),
            )
            .await;
    } else {
        let _ = store
            .set_task_gate(&task_id, "visual", GateStatus::NotApplicable, 1, None)
            .await;
    }
    let lease = store
        .acquire_or_takeover_lease(&task_id, "run-live-coordinator", 600, false)
        .await?;
    if !auto_approve_intent {
        let empty_outputs = HashMap::new();
        let blocked = vec!["impl".to_string()];
        let (brief_abs, brief_rel) = write_gate_brief(
            &repo,
            &task_id,
            "intent",
            &goal,
            &must_haves,
            &ref_images,
            &anti_patterns,
            &empty_outputs,
            &blocked,
        )?;
        live_writer.state.pending_gate = Some("intent".to_string());
        live_writer.state.review_dossier_path = Some(brief_rel.clone());
        let _ = live_writer.set_stage(
            "awaiting_gate",
            &format!("Gate 1 (intent) pending human approval -> {brief_rel}"),
        );
        send_os_notification(
            "agent-kernel Gate 1 Pending",
            &format!("Task {task_id} awaiting approval: {brief_rel}"),
        );
        println!(
            "[GATE 1 PENDING] Task {task_id} paused BEFORE coding slice `impl`.\n  Brief   : {}\n  Approve : agent-kernel approve-gate --repo {} --task-id {} --gate intent\n  Or open : agent-kernel ui --repo {} (click Approve Gate)",
            brief_abs.display(),
            repo.display(),
            task_id,
            repo.display()
        );
        if wait_for_approval {
            println!("[GATE] Waiting for approval (--wait-for-approval)...");
            if !wait_for_gate_resolution(store.as_ref(), &task_id, "intent").await? {
                anyhow::bail!("Task {task_id} rejected or cancelled at Gate 1 (intent)");
            }
            live_writer.state.pending_gate = None;
            let _ = live_writer.set_stage("running", "Gate 1 (intent) approved");
        } else {
            return Ok(());
        }
    }

    let impl_wt = wt_root.join(format!("{task_id}-impl"));
    GitWorkspaceManager::create_worktree(&repo, &impl_wt, &base_sha, None).await?;

    println!(
        "[1] Task {} started on {}@{} (impl_slot={}, review_slot={})",
        task_id,
        orig_branch,
        &base_sha[..7],
        impl_slot,
        review_slot
    );

    let impl_subtask = SubtaskSpec {
        id: "impl".into(),
        kind: SubtaskKind::Implement,
        description: goal.clone(),
        depends_on: vec![],
        hypothesis_id: None,
        race_group: None,
        needs_worktree: true,
        worker_override: None,
    };
    let impl_ctx = WorkerContext {
        task_id: task_id.clone(),
        spec_rev: 1,
        raw_user_prompt: goal.clone(),
        subtask: impl_subtask,
        repo_path: repo.clone(),
        worktree_path: Some(impl_wt.clone()),
        handoff: store.build_handoff_bundle(&task_id).await?,
        policy_text: compose_repo_context(
            &repo,
            Some(&assets.policies_dir),
            SubtaskKind::Implement,
        ),
        fact_bus: FactBus::new(16),
    };

    let mut impl_req = RoutingRequest::for_subtask(&task_id, "impl", SubtaskKind::Implement);
    impl_req.pin_slot_or_vendor = Some(impl_slot.clone());
    impl_req.failover_mode = FailoverMode::PeerTierFailover;
    impl_req.requested_model = model_override.clone();
    impl_req.reasoning_effort = effort_override.clone();

    let exec = FailoverExecutor::new(store.clone(), store.clone(), cfg.router.clone())
        .with_slot_models(slot_models);
    let impl_report = exec
        .run_with_failover(
            &impl_ctx,
            impl_req,
            lease.epoch,
            &log_dir,
            CancellationToken::new(),
        )
        .await?;

    let cand_sha =
        impl_report.output.candidate_sha.clone().ok_or_else(|| {
            anyhow::anyhow!("implementer finished without producing candidate_sha")
        })?;

    let combine_wt = wt_root.join(format!("{task_id}-combine"));
    let combined = GitWorkspaceManager::combine_candidates_onto_base(
        &repo,
        &combine_wt,
        &base_sha,
        std::slice::from_ref(&cand_sha),
    )
    .await?;

    store
        .submit_candidate(
            CandidateArtifact {
                id: uuid::Uuid::new_v4().to_string(),
                task_id: task_id.clone(),
                spec_rev: 1,
                subtask_id: "impl".into(),
                worker_id: impl_report.final_slot_id.clone(),
                base_sha: base_sha.clone(),
                candidate_sha: cand_sha.clone(),
                combined_tree_sha: Some(combined.combined_sha.clone()),
                claims: impl_report.output.claims.clone(),
                created_at: Utc::now(),
            },
            lease.epoch,
        )
        .await?;

    println!(
        "[2] Impl '{}' finished: candidate={}, combined={}, handoffs={}, tokens={}, cached={}",
        impl_report.final_slot_id,
        &cand_sha[..7],
        &combined.combined_sha[..7],
        impl_report.handoffs_used,
        impl_report.total_tokens_spent,
        impl_report.total_cached_tokens
    );

    let verifier = IndependentVerifier::new(store.clone());
    let anti_gaming = verifier
        .check_diff_anti_gaming(
            &task_id,
            1,
            &repo,
            &base_sha,
            &combined.combined_sha,
            "live-env",
            &AntiGamingConfig {
                allowed_scope: scope.clone(),
                allow_existing_test_edits: false,
                protected_gate_prefixes: vec![".github/workflows/".into(), "contracts/".into()],
            },
        )
        .await?;

    let test_oracle = OracleSpec {
        oracle_id: "local-test".into(),
        oracle_hash: format!("sh-c:{test_cmd}"),
        command: vec!["sh".into(), "-c".into(), test_cmd.clone()],
        is_release_gate: true,
        hermetic: true,
        mode: VerificationMode::NewCapabilityContract,
        observed_target: "combined_worktree".into(),
        preconditions: "clean combined tree".into(),
        skip_unverified_reason: None,
    };
    let test_evs = verifier
        .verify_combined_tree(
            &task_id,
            1,
            &combined.combined_sha,
            &base_sha,
            "live-env",
            &combined.combined_worktree_path,
            &[test_oracle],
        )
        .await?;

    println!(
        "[3] Combiner checks: anti_gaming={:?}, local_test={:?} (`{}`)",
        anti_gaming.status, test_evs[0].status, test_cmd
    );

    // Pack review bundle from DB truth + git diff for isolated Semantic Reviewer
    let pre_review_bundle = store.build_handoff_bundle(&task_id).await?;
    let review_pkg = CloudContextPacker::pack_review_bundle(
        &repo,
        &pre_review_bundle,
        &base_sha,
        &combined.combined_sha,
    )
    .await?;
    let review_desc = format!(
        "Perform an independent semantic review of the candidate diff and verification summaries below.\n\
        Reply with ONLY a single valid JSON object matching this exact schema (no markdown fences, no extra prose):\n\
        {{\"verdict\":\"pass|fail|uncertain\",\"score\":0.95,\"blocking_issues\":[],\"non_blocking_issues\":[],\"evidence_checked\":[\"...\"],\"recommended_next_step\":\"accept|revise|human_review\"}}\n\n\
        REVIEW PACKAGE JSON:\n{}",
        serde_json::to_string_pretty(&review_pkg)?
    );

    let review_subtask = SubtaskSpec {
        id: "semantic-review".into(),
        kind: SubtaskKind::SemanticReview,
        description: review_desc,
        depends_on: vec!["impl".into()],
        hypothesis_id: None,
        race_group: None,
        needs_worktree: false,
        worker_override: None,
    };
    let review_ctx = WorkerContext {
        task_id: task_id.clone(),
        spec_rev: 1,
        raw_user_prompt: goal.clone(),
        subtask: review_subtask,
        repo_path: repo.clone(),
        worktree_path: Some(combined.combined_worktree_path.clone()),
        handoff: pre_review_bundle,
        policy_text: compose_repo_context(
            &repo,
            Some(&assets.policies_dir),
            SubtaskKind::SemanticReview,
        ),
        fact_bus: FactBus::new(16),
    };

    let mut review_req =
        RoutingRequest::for_subtask(&task_id, "semantic-review", SubtaskKind::SemanticReview);
    review_req.pin_slot_or_vendor = Some(review_slot.clone());
    review_req.failover_mode = FailoverMode::StrictWait;

    println!("[4] Dispatching SemanticReview to slot '{review_slot}'...");
    let review_report = exec
        .run_with_failover(
            &review_ctx,
            review_req,
            lease.epoch,
            &log_dir,
            CancellationToken::new(),
        )
        .await?;

    let (parsed_review, review_ev) = verifier
        .record_semantic_review(
            &task_id,
            1,
            &combined.combined_sha,
            &base_sha,
            "live-env",
            &review_report.final_slot_id,
            &review_report.output.summary,
        )
        .await?;
    println!(
        "    Reviewer '{}' verdict={:?}, score={:.2}, evidence_status={:?}, tokens={}",
        review_report.final_slot_id,
        parsed_review.verdict,
        parsed_review.score,
        review_ev.status,
        review_report.total_tokens_spent
    );

    let gate = verifier
        .evaluate_release_gate(
            &task_id,
            1,
            &base_sha,
            &combined.combined_sha,
            &[
                "anti-gaming-diff-gate".into(),
                "local-test".into(),
                "semantic-review".into(),
            ],
        )
        .await?;

    println!(
        "[5] Release gate evaluated: passed={}, reasons={:?}",
        gate.passed, gate.reasons
    );

    let delivery_branch = if gate.passed {
        format!("ak/{task_id}")
    } else {
        format!("ak/{task_id}-wip")
    };
    let branch_upd = Command::new("git")
        .args(["branch", "-f", &delivery_branch, &combined.combined_sha])
        .current_dir(&repo)
        .output()
        .await?;
    anyhow::ensure!(
        branch_upd.status.success(),
        "failed creating branch {}",
        delivery_branch
    );

    let digest = build_round_digest(&repo, &base_sha, &combined.combined_sha)
        .await
        .ok();
    live_writer.state.delivery_ref = Some(delivery_branch.clone());
    live_writer.state.verdict = Some(format!("{:?}", parsed_review.verdict));
    live_writer.state.score = Some(parsed_review.score);
    live_writer.state.digest = digest.clone();

    if gate.passed && land_main {
        GitWorkspaceManager::fast_forward_cas(
            &repo,
            &orig_branch,
            &base_sha,
            &combined.combined_sha,
        )
        .await?;
        store
            .transition_stage(&task_id, 1, lease.epoch, TaskStage::Merged)
            .await?;
        let _ = live_writer.set_stage("merged", "landed on main");
    } else if gate.passed {
        store
            .transition_stage(&task_id, 1, lease.epoch, TaskStage::CandidateVerified)
            .await?;
        let _ = live_writer.set_stage("candidate_verified", "release gate passed");
    } else {
        let _ = live_writer.set_stage("gate_failed_wip_saved", "saved WIP branch and reports");
    }

    // Cleanup temporary worktrees so the workspace stays spotless
    let _ = GitWorkspaceManager::remove_worktree(&repo, &impl_wt).await;
    let _ = GitWorkspaceManager::remove_worktree(&repo, &combine_wt).await;
    let _ = export_review_markdown_files(&repo, &task_id, &base_sha, &combined.combined_sha).await;
    let _ = GitWorkspaceManager::prune_kernel_slice_branches(&repo, Some(&task_id)).await;
    let _ = sync_live_quotas_for_slots(store.as_ref(), &slots).await;

    let final_bundle = store.build_handoff_bundle(&task_id).await?;
    let mut audits = store.list_handoff_audits(&task_id, "impl").await?;
    let mut rev_audits = store
        .list_handoff_audits(&task_id, "semantic-review")
        .await?;
    audits.append(&mut rev_audits);
    let (h_path, a_path) = export_markdown_reports_with_models(
        &final_bundle,
        &audits,
        &[
            (
                "impl".into(),
                impl_report.final_slot_id.clone(),
                impl_report.model_info.actual_model.clone(),
                impl_report.model_info.reasoning_effort.clone(),
            ),
            (
                "semantic-review".into(),
                review_report.final_slot_id.clone(),
                review_report.model_info.actual_model.clone(),
                review_report.model_info.reasoning_effort.clone(),
            ),
        ],
        &reports_dir,
    )?;

    let snaps = store.list_slot_snapshots().await?;
    let frictions = derive_friction_codes(
        anti_gaming.status == EvidenceStatus::Pass,
        test_evs[0].status == EvidenceStatus::Pass,
        review_ev.status == EvidenceStatus::Pass,
        &gate.reasons,
    );
    let flight_path = write_flight_report(
        &repo,
        &FlightReport {
            schema_version: "1.0".into(),
            kernel_version: env!("CARGO_PKG_VERSION").into(),
            task_id: task_id.clone(),
            mode: "run-live".into(),
            outcome: if gate.passed {
                "pass".into()
            } else {
                "gate_failed".into()
            },
            friction_codes: frictions,
            wall_time_ms: run_t0.elapsed().as_millis(),
            max_concurrent_agents: 1,
            subtasks: vec![
                SubtaskFlightStats {
                    subtask_id: "impl".into(),
                    kind: "implement".into(),
                    slot_id: impl_report.final_slot_id.clone(),
                    vendor: "unknown".into(),
                    tokens: impl_report.total_tokens_spent,
                    cached_tokens: impl_report.total_cached_tokens,
                    handoffs_used: impl_report.handoffs_used,
                    requested_model: impl_report.model_info.requested_model.clone(),
                    actual_model: impl_report.model_info.actual_model.clone(),
                    reasoning_effort: impl_report.model_info.reasoning_effort.clone(),
                },
                SubtaskFlightStats {
                    subtask_id: "semantic-review".into(),
                    kind: "semantic_review".into(),
                    slot_id: review_report.final_slot_id.clone(),
                    vendor: "unknown".into(),
                    tokens: review_report.total_tokens_spent,
                    cached_tokens: review_report.total_cached_tokens,
                    handoffs_used: review_report.handoffs_used,
                    requested_model: review_report.model_info.requested_model.clone(),
                    actual_model: review_report.model_info.actual_model.clone(),
                    reasoning_effort: review_report.model_info.reasoning_effort.clone(),
                },
            ],
            verdict: Some(format!("{:?}", parsed_review.verdict)),
            score: Some(parsed_review.score),
            gate_passed: gate.passed,
            quota_summary: snaps
                .iter()
                .map(|s| SlotQuotaSummary {
                    slot_id: s.slot.slot_id.clone(),
                    vendor: s.slot.vendor.clone(),
                    primary_remaining_pct: s
                        .live_quota
                        .as_ref()
                        .and_then(|q| q.primary_remaining_pct),
                    secondary_remaining_pct: s
                        .live_quota
                        .as_ref()
                        .and_then(|q| q.secondary_remaining_pct),
                    headroom_pct: s.headroom_pct,
                })
                .collect(),
            created_at: Utc::now(),
        },
    )?;

    println!("[6] Persisted artifacts & reports:");
    println!(
        "    - Branch          : {delivery_branch} ({})",
        &combined.combined_sha[..7]
    );
    println!("    - Kernel DB       : {}", db_file.display());
    println!("    - Handoff Report  : {}", h_path.display());
    println!("    - Audit Report    : {}", a_path.display());
    println!("    - Flight Blackbox : {}", flight_path.display());
    println!("    - Adapter Logs    : {}", log_dir.display());
    if let Some(ref d) = digest {
        if !d.previewable_files.is_empty() {
            println!("    - Previewables    : {:?}", d.previewable_files);
            println!(
                "    - Launch Preview  : agent-kernel ui --repo {} --preview-ref {delivery_branch}",
                repo.display()
            );
        }
    }
    println!(
        "    - Inspect diff    : git -C {} diff {}..{}",
        repo.display(),
        orig_branch,
        delivery_branch
    );

    print_quota_summary(&snaps);
    notify_run_outcome(
        "run-live",
        &task_id,
        gate.passed,
        parsed_review.score,
        &format!("{:?}", parsed_review.verdict),
        &delivery_branch,
    );
    anyhow::ensure!(gate.passed, "release gate failed: {:?}", gate.reasons);

    Ok(())
}

fn notify_run_outcome(
    mode: &str,
    task_id: &str,
    passed: bool,
    score: f64,
    verdict: &str,
    delivery_branch: &str,
) {
    println!(
        "    - Mission Control : http://127.0.0.1:17420/ (run `agent-kernel ui` or `agent-kernel-hud`)"
    );
    let zh = is_zh_locale();
    let title = match (zh, passed) {
        (true, true) => format!("agent-kernel {mode} 通过 ({task_id})"),
        (true, false) => format!("agent-kernel {mode} 需要人工处理 ({task_id})"),
        (false, true) => format!("agent-kernel {mode} PASS ({task_id})"),
        (false, false) => format!("agent-kernel {mode} ATTENTION ({task_id})"),
    };
    let body = if zh {
        format!("评分={score:.2} · 裁决={verdict} · 分支={delivery_branch}")
    } else {
        format!("score={score:.2} verdict={verdict} branch={delivery_branch}")
    };
    send_os_notification(&title, &body);
}

fn parse_slice_arg(idx: usize, raw: &str) -> (String, String) {
    if let Some((prefix, rest)) = raw.split_once(':') {
        let id = prefix.trim();
        let desc = rest.trim();
        if !id.is_empty()
            && !desc.is_empty()
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return (id.to_string(), desc.to_string());
        }
    }
    (format!("slice-{}", idx + 1), raw.trim().to_string())
}

fn build_intent_anchors_note(
    must_haves: &[String],
    ref_images: &[PathBuf],
    anti_patterns: &[String],
) -> String {
    if must_haves.is_empty() && ref_images.is_empty() && anti_patterns.is_empty() {
        return String::new();
    }
    let mut out = String::from("\n\nLOCKED HUMAN ANCHORS:");
    if !must_haves.is_empty() {
        out.push_str("\nMUST-HAVE ACCEPTANCE ITEMS:");
        for (i, item) in must_haves.iter().enumerate() {
            out.push_str(&format!("\n  {}. {}", i + 1, item));
        }
    }
    if !ref_images.is_empty() {
        out.push_str("\nVISUAL REFERENCE IMAGES (align layout, density, and visual restraint):");
        for p in ref_images {
            out.push_str(&format!("\n  - {}", p.display()));
        }
    }
    if !anti_patterns.is_empty() {
        out.push_str("\nFORBIDDEN ANTI-PATTERNS:");
        for item in anti_patterns {
            out.push_str(&format!("\n  - {item}"));
        }
    }
    out
}

fn derive_friction_codes(
    anti_gaming_ok: bool,
    local_test_ok: bool,
    review_ok: bool,
    gate_reasons: &[String],
) -> Vec<String> {
    let mut codes = Vec::new();
    if !anti_gaming_ok {
        codes.push("ANTI_GAMING_BLOCK".to_string());
    }
    if !local_test_ok {
        codes.push("LOCAL_TEST_FAIL".to_string());
    }
    if !review_ok {
        codes.push("SEMANTIC_REVIEW_REJECT".to_string());
    }
    if gate_reasons
        .iter()
        .any(|r| r.contains("quota") || r.contains("429") || r.contains("reserve"))
    {
        codes.push("QUOTA_PRESSURE".to_string());
    }
    codes
}

fn print_quota_summary(snapshots: &[SlotSnapshot]) {
    for s in snapshots {
        if let Some(ref lq) = s.live_quota {
            println!(
                "    - Quota [{}] : live_5h={:?}%, live_weekly={:?}%, headroom={}%, source={}",
                s.slot.slot_id,
                lq.primary_remaining_pct,
                lq.secondary_remaining_pct,
                s.headroom_pct,
                lq.source
            );
        } else if s.slot.tokens_used_in_window > 0 {
            println!(
                "    - Quota [{}] : tokens_used_in_window={}, headroom={}%, health={:?}",
                s.slot.slot_id, s.slot.tokens_used_in_window, s.headroom_pct, s.effective_health
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn write_gate_brief(
    repo: &Path,
    task_id: &str,
    gate_name: &str,
    goal: &str,
    must_haves: &[String],
    ref_images: &[PathBuf],
    anti_patterns: &[String],
    outputs: &HashMap<String, WorkerOutput>,
    blocked_subtasks: &[String],
) -> anyhow::Result<(PathBuf, String)> {
    let rel = format!(".agent-kernel/review/{task_id}/GATE_BRIEF.md");
    let abs = repo.join(&rel);
    if let Some(parent) = abs.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut md = format!(
        "# Approval Gate Brief: `{task_id}` (Gate: `{gate_name}`)\n\n> 该任务已物理拦截在编码切片执行前。请先审阅下方目标锚点与前期调研发现，确认无误后再放行编程切片，避免盲跑烧毁额度。\n\n## 1. Original Goal / 原始需求\n{goal}\n\n"
    );
    if !must_haves.is_empty() {
        md.push_str("## 2. Locked Must-Haves / 必交验收清单\n");
        for item in must_haves {
            md.push_str(&format!("- [ ] {item}\n"));
        }
        md.push('\n');
    }
    if !ref_images.is_empty() {
        md.push_str("## 3. Visual Reference Images / 视觉参考基线\n");
        for p in ref_images {
            md.push_str(&format!("- `{}`\n", p.display()));
        }
        md.push('\n');
    }
    if !anti_patterns.is_empty() {
        md.push_str("## 4. Forbidden Anti-Patterns / 禁止项\n");
        for item in anti_patterns {
            md.push_str(&format!("- {item}\n"));
        }
        md.push('\n');
    }
    if !outputs.is_empty() {
        md.push_str("## 5. Phase-1 Research & Ambiguity Findings / 前期调研产物\n");
        let mut keys: Vec<&String> = outputs.keys().collect();
        keys.sort();
        for k in keys {
            if let Some(out) = outputs.get(k) {
                let summary_trunc: String = out.summary.chars().take(1500).collect();
                md.push_str(&format!("### Slice `{k}`\n{}\n\n", summary_trunc.trim()));
            }
        }
    }
    md.push_str("## 6. Physically Blocked Coding Slices / 待放行编码切片\n");
    for s in blocked_subtasks {
        md.push_str(&format!("- `{s}`\n"));
    }
    md.push_str(&format!(
        "\n## 7. Next Action / 放行或打回命令\n```bash\n# 1. Approve gate via CLI (or click 'Approve Gate' in Mission Control UI):\nagent-kernel approve-gate --repo \"{}\" --task-id \"{task_id}\" --gate \"{gate_name}\"\n\n# 2. Resume execution from checkpoint:\nagent-kernel run-swarm --repo \"{}\" --resume-task \"{task_id}\" --goal \"{}\" ...\n\n# Or inject feedback & reject:\nagent-kernel reject-gate --repo \"{}\" --task-id \"{task_id}\" --gate \"{gate_name}\" --note \"<revision>\"\n```\n",
        repo.display(),
        repo.display(),
        goal.replace('"', "\\\""),
        repo.display()
    ));
    std::fs::write(&abs, md)?;
    Ok((abs, rel))
}

async fn wait_for_gate_resolution(
    store: &SqliteStore,
    task_id: &str,
    gate_name: &str,
) -> anyhow::Result<bool> {
    loop {
        if let Ok(cmds) = store.consume_control_commands(task_id).await {
            for cmd in cmds {
                match cmd.command_type.as_str() {
                    "approve_gate" => {
                        let target = cmd
                            .payload
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(gate_name);
                        let _ = store
                            .set_task_gate(
                                task_id,
                                target,
                                GateStatus::Approved,
                                1,
                                Some("approved via live control"),
                            )
                            .await;
                    }
                    "reject_gate" => {
                        let target = cmd
                            .payload
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or(gate_name);
                        let _ = store
                            .set_task_gate(
                                task_id,
                                target,
                                GateStatus::Rejected,
                                1,
                                Some("rejected via live control"),
                            )
                            .await;
                    }
                    "cancel" => return Ok(false),
                    _ => {}
                }
            }
        }
        let gates = store.list_task_gates(task_id).await?;
        if let Some(g) = gates.into_iter().find(|g| g.gate_name == gate_name) {
            match g.status {
                GateStatus::Approved | GateStatus::NotApplicable => return Ok(true),
                GateStatus::Rejected => return Ok(false),
                GateStatus::Pending => {}
            }
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

async fn export_review_markdown_files(
    repo: &Path,
    task_id: &str,
    base_sha: &str,
    commit_sha: &str,
) -> anyhow::Result<Vec<PathBuf>> {
    let diff_out = Command::new("git")
        .args(["diff", "--name-only", base_sha, commit_sha])
        .current_dir(repo)
        .output()
        .await?;
    if !diff_out.status.success() {
        return Ok(Vec::new());
    }
    let review_dir = repo.join(".agent-kernel").join("review").join(task_id);
    std::fs::create_dir_all(&review_dir)?;
    let mut exported = Vec::new();
    let mut index_md = format!(
        "# Review Markdown Export: `{task_id}`\n\n- Base SHA: `{base_sha}`\n- Combined/Delivery SHA: `{commit_sha}`\n- Exported Readable Docs:\n"
    );
    for raw_line in String::from_utf8_lossy(&diff_out.stdout).lines() {
        let rel = raw_line.trim();
        if rel.is_empty() || !rel.to_ascii_lowercase().ends_with(".md") {
            continue;
        }
        if !(rel.starts_with("docs/")
            || rel == "README.md"
            || rel == "AGENTS.md"
            || rel.contains("HANDOFF")
            || rel.contains("AUDIT"))
        {
            continue;
        }
        let spec = format!("{commit_sha}:{rel}");
        let show_out = Command::new("git")
            .args(["show", &spec])
            .current_dir(repo)
            .output()
            .await?;
        if !show_out.status.success() {
            continue;
        }
        let dest = review_dir.join(rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&dest, &show_out.stdout)?;
        index_md.push_str(&format!("- [{rel}](./{rel})\n"));
        exported.push(dest);
    }
    std::fs::write(review_dir.join("INDEX.md"), index_md)?;
    Ok(exported)
}

async fn run_doctor(repo: &Path, explicit_config: Option<&Path>, fix: bool) -> anyhow::Result<()> {
    println!("=== agent-kernel doctor ({}) ===", repo.display());
    if repo.is_dir() {
        register_project(repo);
    }
    detect_environment().await;

    let ak_dir = repo.join(".agent-kernel");
    let db_file = ak_dir.join("kernel.db");
    let wt_dir = ak_dir.join("worktrees");

    if wt_dir.is_dir() {
        let mut stale_count = 0usize;
        if let Ok(entries) = std::fs::read_dir(&wt_dir) {
            for e in entries.flatten() {
                if e.path().is_dir() {
                    stale_count += 1;
                    if fix {
                        let _ = GitWorkspaceManager::remove_worktree(repo, &e.path()).await;
                    }
                }
            }
        }
        println!(
            "Worktrees dir: {} entries (fix={})",
            stale_count,
            if fix { "cleaned" } else { "check-only" }
        );
    }
    if fix {
        let pruned_branches = GitWorkspaceManager::prune_kernel_slice_branches(repo, None)
            .await
            .unwrap_or(0);
        println!("Pruned orphan kernel/* slice branches: {pruned_branches}");
    }

    if db_file.exists() {
        let db_url = format!("sqlite://{}", db_file.display());
        let store = Arc::new(SqliteStore::connect(&db_url).await?);
        store.migrate().await?;

        if let Ok(assets) = resolve_runtime_assets(explicit_config, repo) {
            println!("Resolved config: {}", assets.config_path.display());
            if fix {
                if let Ok(cfg) = ProvidersConfig::from_file(&assets.config_path) {
                    if let Ok(mut slots) = cfg.to_provider_slots() {
                        resolve_slot_adapter_paths(&mut slots, &assets);
                        for slot in &slots {
                            let _ = store.sync_slot_config(slot).await;
                        }
                        let synced = sync_live_quotas_for_slots(store.as_ref(), &slots).await;
                        println!(
                            "Doctor --fix hot-synced config & {} live quotas.",
                            synced.len()
                        );
                    }
                }
            }
        }
        let snaps = store.list_slot_snapshots().await?;
        print_quota_summary(&snaps);
    } else {
        println!("No project kernel.db yet at {}", db_file.display());
    }

    let tel_dir = ak_dir.join("telemetry");
    let ranked = analyze_flight_dir(&tel_dir)?;
    if !ranked.is_empty() {
        println!("Historical friction codes:");
        for (code, cnt, ms) in ranked.into_iter().take(5) {
            println!("  - {code}: count={cnt}, wall_ms={ms}");
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn run_swarm_live(
    repo: PathBuf,
    goal: String,
    explicit_config: Option<PathBuf>,
    plan_file: Option<PathBuf>,
    slices: Vec<String>,
    no_investigate: bool,
    include_ambiguity: bool,
    impl_slot: Option<String>,
    review_slot: Option<String>,
    explicit_test_cmd: Option<String>,
    scope: Vec<String>,
    must_haves: Vec<String>,
    ref_images: Vec<PathBuf>,
    anti_patterns: Vec<String>,
    max_rounds: u32,
    land_main: bool,
    auto_approve_intent: bool,
    wait_for_approval: bool,
    resume_task: Option<String>,
    model_override: Option<String>,
    effort_override: Option<String>,
    offline_wait_secs: Option<u64>,
) -> anyhow::Result<()> {
    let run_t0 = Instant::now();
    anyhow::ensure!(
        repo.is_dir(),
        "repo path does not exist: {}",
        repo.display()
    );
    register_project(&repo);
    let assets = resolve_runtime_assets(explicit_config.as_deref(), &repo)?;
    let test_cmd = explicit_test_cmd
        .or_else(|| detect_default_test_cmd(&repo))
        .ok_or_else(|| {
            anyhow::anyhow!(
                "could not auto-detect project test command in {}; pass --test-cmd <cmd>",
                repo.display()
            )
        })?;
    let intent_note = build_intent_anchors_note(&must_haves, &ref_images, &anti_patterns);
    let full_goal = format!("{goal}{intent_note}");

    let dirty = Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(&repo)
        .output()
        .await?;
    anyhow::ensure!(
        dirty.status.success(),
        "not a valid git repository: {}",
        repo.display()
    );
    let dirty_str = String::from_utf8_lossy(&dirty.stdout).trim().to_string();
    anyhow::ensure!(
        dirty_str.is_empty(),
        "working tree is dirty in {}; commit or stash uncommitted changes first:\n{}",
        repo.display(),
        dirty_str
    );

    let written = scaffold_project(&repo, false)?;
    if !written.is_empty() {
        GitWorkspaceManager::commit_all(&repo, "chore: scaffold agent-kernel standard docs")
            .await?;
    }

    let base_sha = GitWorkspaceManager::head_sha(&repo).await?;
    let branch_out = Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(&repo)
        .output()
        .await?;
    let orig_branch = String::from_utf8_lossy(&branch_out.stdout)
        .trim()
        .to_string();

    let ak_dir = repo.join(".agent-kernel");
    let wt_root = ak_dir.join("worktrees");
    let reports_dir = ak_dir.join("reports");
    let db_file = ak_dir.join("kernel.db");
    tokio::fs::create_dir_all(&ak_dir).await?;

    let db_url = format!("sqlite://{}", db_file.display());
    let store = Arc::new(SqliteStore::connect(&db_url).await?);
    store.migrate().await?;

    let mut cfg = ProvidersConfig::from_file(&assets.config_path)?;
    let mut slots = cfg.to_provider_slots()?;
    resolve_slot_adapter_paths(&mut slots, &assets);
    let has_api_payg = slots
        .iter()
        .any(|s| matches!(s.slot_class, SlotClass::ApiPayg));
    for slot in &mut slots {
        store.sync_slot_config(slot).await?;
    }
    let _ = sync_live_quotas_for_slots(store.as_ref(), &slots).await;

    let (initial_subtasks, mut slot_overrides) = if let Some(ref p) = plan_file {
        load_swarm_plan(p)?
    } else {
        let mut subs = Vec::new();
        if !no_investigate {
            subs.push(SubtaskSpec {
                id: "investigate".into(),
                kind: SubtaskKind::Investigate,
                description: format!(
                    "Inspect the codebase and identify key files, constraints, and edge cases relevant to the goal:\n{goal}"
                ),
                depends_on: vec![],
                hypothesis_id: None,
                race_group: None,
                needs_worktree: false,
                worker_override: None,
            });
        }
        if include_ambiguity {
            subs.push(SubtaskSpec {
                id: "ambiguity-hunter".into(),
                kind: SubtaskKind::AmbiguityHunter,
                description: format!(
                    "Hunt for subtle edge cases or behavioral ambiguities in the goal and summarize concrete assumptions:\n{goal}"
                ),
                depends_on: vec![],
                hypothesis_id: None,
                race_group: None,
                needs_worktree: false,
                worker_override: None,
            });
        }
        if slices.is_empty() {
            subs.push(SubtaskSpec {
                id: "impl".into(),
                kind: SubtaskKind::Implement,
                description: goal.clone(),
                depends_on: vec![],
                hypothesis_id: None,
                race_group: None,
                needs_worktree: true,
                worker_override: None,
            });
        } else {
            for (idx, raw) in slices.iter().enumerate() {
                let (sid, desc) = parse_slice_arg(idx, raw);
                subs.push(SubtaskSpec {
                    id: sid,
                    kind: SubtaskKind::Implement,
                    description: desc,
                    depends_on: vec![],
                    hypothesis_id: None,
                    race_group: None,
                    needs_worktree: true,
                    worker_override: None,
                });
            }
        }
        (subs, HashMap::new())
    };

    if let Some(ref slot) = impl_slot {
        if slices.len() <= 1 && plan_file.is_none() {
            slot_overrides.insert("implement".to_string(), slot.clone());
        }
    } else if slices.len() > 1 || plan_file.is_some() {
        // Fan out parallel implementation slices across all healthy Frontier slots.
        if let Some(policy) = cfg.roles.get_mut("implement") {
            policy.mode = "auto".to_string();
            policy.pin = None;
        }
    }

    let (task_id, base_sha, is_resumed, resumed_completed_ids, resumed_candidates) =
        if let Some(ref existing_id) = resume_task {
            let bundle = store.build_handoff_bundle(existing_id).await?;
            let comp: HashSet<String> = bundle
                .valid_candidates
                .iter()
                .map(|c| c.subtask_id.clone())
                .collect();
            let cands: Vec<String> = bundle
                .valid_candidates
                .iter()
                .map(|c| c.candidate_sha.clone())
                .collect();
            (
                existing_id.clone(),
                bundle.task.base_sha.clone(),
                true,
                comp,
                cands,
            )
        } else {
            let short_id = &uuid::Uuid::new_v4().to_string()[..8];
            (
                format!("task-{short_id}"),
                base_sha,
                false,
                HashSet::new(),
                Vec::new(),
            )
        };
    if let Some(secs) = offline_wait_secs {
        cfg.router.offline_wait_secs = secs;
    }
    let slot_models = cfg.slot_model_map();
    let log_dir = ak_dir.join("logs").join(&task_id);
    tokio::fs::create_dir_all(&log_dir).await?;
    let mut live_writer = LiveEventWriter::start(&repo, &task_id, "run-swarm", &goal)?;
    live_writer.state.subtasks = initial_subtasks
        .iter()
        .map(|s| LiveSubtaskState {
            id: s.id.clone(),
            kind: role_key_for_kind(s.kind).to_string(),
            status: if resumed_completed_ids.contains(&s.id) {
                "completed".to_string()
            } else {
                "running".to_string()
            },
            slot_id: None,
            tokens: 0,
            model: None,
            reasoning_effort: None,
        })
        .collect();
    let _ = live_writer.flush_state();

    if !is_resumed {
        store
            .create_task(
                &task_id,
                &full_goal,
                &base_sha,
                scope.clone(),
                vec![
                    "Zero-ceiling parallel DAG execution; respect allowed scope; Combiner + SemanticReview gate release".into(),
                ],
                serde_json::json!({
                    "mode": "run-swarm",
                    "config": assets.config_path,
                    "test_cmd": test_cmd,
                    "subtask_count": initial_subtasks.len(),
                    "must_haves": must_haves,
                    "max_rounds": max_rounds,
                }),
                3,
            )
            .await?;
        let intent_status = if auto_approve_intent {
            GateStatus::Approved
        } else {
            GateStatus::Pending
        };
        let _ = store
            .set_task_gate(&task_id, "intent", intent_status, 1, None)
            .await;
        if !ref_images.is_empty() {
            let _ = store
                .set_task_gate(
                    &task_id,
                    "visual",
                    GateStatus::Pending,
                    1,
                    Some("ref-image provided"),
                )
                .await;
        } else {
            let _ = store
                .set_task_gate(&task_id, "visual", GateStatus::NotApplicable, 1, None)
                .await;
        }
    } else if auto_approve_intent {
        let _ = store
            .set_task_gate(
                &task_id,
                "intent",
                GateStatus::Approved,
                1,
                Some("--auto-approve-intent"),
            )
            .await;
    }
    let lease = store
        .acquire_or_takeover_lease(&task_id, "run-swarm-coordinator", 600, false)
        .await?;

    println!(
        "[1] Swarm task {} {} on {}@{} (subtasks={}, strict_gate={}, config={})",
        task_id,
        if is_resumed { "resumed" } else { "started" },
        orig_branch,
        &base_sha[..7],
        initial_subtasks.len(),
        !auto_approve_intent,
        assets.config_path.display()
    );

    let exec = Arc::new(
        FailoverExecutor::new(store.clone(), store.clone(), cfg.router.clone())
            .with_slot_models(slot_models),
    );
    let worker = Arc::new(
        RoutedSwarmWorker::new(
            exec.clone(),
            store.clone(),
            cfg.roles.clone(),
            has_api_payg,
            lease.epoch,
            log_dir.clone(),
            slot_overrides,
        )
        .with_model_override(model_override.clone(), effort_override.clone()),
    );
    let scheduler = SwarmScheduler::new(
        store.clone(),
        FactBus::new(64),
        worker.clone(),
        Some(assets.policies_dir.clone()),
    )
    .with_control_source(store.clone())
    .with_strict_intent_gate(!auto_approve_intent);

    let mut pending_dag = if is_resumed {
        let filtered = filter_incomplete_subtasks(initial_subtasks.clone(), &resumed_completed_ids);
        if !resumed_completed_ids.is_empty() {
            println!(
                "    Resume checkpoint: skipped {} completed slice(s) {:?}; {} remaining",
                resumed_completed_ids.len(),
                resumed_completed_ids,
                filtered.len()
            );
        }
        filtered
    } else {
        initial_subtasks.clone()
    };
    let mut accumulated_outputs: HashMap<String, WorkerOutput> = HashMap::new();
    let mut accumulated_candidates: Vec<String> = resumed_candidates;
    let mut report = loop {
        let round_report = scheduler
            .run_dag(
                &task_id,
                lease.epoch,
                repo.clone(),
                wt_root.clone(),
                pending_dag.clone(),
            )
            .await?;

        for (k, v) in &round_report.outputs {
            accumulated_outputs.insert(k.clone(), v.clone());
        }
        for sha in &round_report.candidate_shas {
            if !accumulated_candidates.contains(sha) {
                accumulated_candidates.push(sha.clone());
            }
        }

        if round_report.cancelled_by_human {
            let _ = GitWorkspaceManager::prune_kernel_slice_branches(&repo, Some(&task_id)).await;
            let _ = live_writer.set_stage("cancelled", "cancelled by human control");
            println!("[CANCELLED] Task {task_id} stopped cleanly by human command.");
            return Ok(());
        }

        if let Some(ref gate_name) = round_report.blocked_by_gate {
            let (brief_abs, brief_rel) = write_gate_brief(
                &repo,
                &task_id,
                gate_name,
                &goal,
                &must_haves,
                &ref_images,
                &anti_patterns,
                &accumulated_outputs,
                &round_report.blocked_subtasks,
            )?;
            for st in &mut live_writer.state.subtasks {
                if accumulated_outputs.contains_key(&st.id) {
                    st.status = "completed".to_string();
                } else if round_report.blocked_subtasks.contains(&st.id) {
                    st.status = "awaiting_gate".to_string();
                }
            }
            live_writer.state.pending_gate = Some(gate_name.clone());
            live_writer.state.review_dossier_path = Some(brief_rel.clone());
            let _ = live_writer.set_stage(
                "awaiting_gate",
                &format!("Gate '{gate_name}' pending human approval -> {brief_rel}"),
            );
            send_os_notification(
                "agent-kernel Approval Gate Pending",
                &format!("Task {task_id} paused before coding: {brief_rel}"),
            );
            println!(
                "[GATE PENDING] Task {task_id} paused before coding slices {:?}.\n  Brief   : {}\n  Approve : agent-kernel approve-gate --repo {} --task-id {} --gate {}\n  Resume  : agent-kernel run-swarm --repo {} --resume-task {} --goal \"{}\"\n  Or UI   : agent-kernel ui --repo {} (click Approve Gate)",
                round_report.blocked_subtasks,
                brief_abs.display(),
                repo.display(),
                task_id,
                gate_name,
                repo.display(),
                task_id,
                goal.replace('"', "\\\""),
                repo.display()
            );
            if wait_for_approval {
                println!("[GATE] Waiting for human approval (--wait-for-approval)...");
                if !wait_for_gate_resolution(store.as_ref(), &task_id, gate_name).await? {
                    anyhow::bail!("Task {task_id} rejected or cancelled at gate '{gate_name}'");
                }
                live_writer.state.pending_gate = None;
                let _ = live_writer.set_stage("running", "Gate approved; resuming coding slices");
                let done_ids: std::collections::HashSet<String> =
                    accumulated_outputs.keys().cloned().collect();
                pending_dag = initial_subtasks
                    .iter()
                    .filter(|s| !done_ids.contains(&s.id))
                    .cloned()
                    .map(|mut s| {
                        s.depends_on.retain(|dep| !done_ids.contains(dep));
                        s
                    })
                    .collect();
                continue;
            }
            return Ok(());
        }

        break round_report;
    };
    report.candidate_shas = accumulated_candidates;
    report.outputs = accumulated_outputs;

    let telemetry = worker.telemetry_snapshot().await;
    println!(
        "[2] Swarm DAG finished: completed={}, max_concurrent_agents={}, pruned={}, wall_time={}ms",
        report.metrics.tasks_completed,
        report.metrics.max_concurrent_agents,
        report.metrics.pruned_branches,
        report.metrics.wall_time_ms
    );

    let mut primary_impl_vendor: Option<String> = None;
    let mut subtask_flights: Vec<SubtaskFlightStats> = Vec::new();
    let mut report_model_rows: Vec<(String, String, Option<String>, Option<String>)> = Vec::new();
    for sub in &initial_subtasks {
        if let Some(tel) = telemetry.get(&sub.id) {
            println!(
                "    - Subtask '{}' -> slot={} (vendor={}), model={:?} (effort={:?}), tokens={}, cached={}, handoffs={}",
                sub.id,
                tel.slot_id,
                tel.vendor,
                tel.model_info.actual_model,
                tel.model_info.reasoning_effort,
                tel.tokens,
                tel.cached_tokens,
                tel.handoffs_used
            );
            subtask_flights.push(SubtaskFlightStats {
                subtask_id: sub.id.clone(),
                kind: role_key_for_kind(sub.kind).to_string(),
                slot_id: tel.slot_id.clone(),
                vendor: tel.vendor.clone(),
                tokens: tel.tokens,
                cached_tokens: tel.cached_tokens,
                handoffs_used: tel.handoffs_used,
                requested_model: tel.model_info.requested_model.clone(),
                actual_model: tel.model_info.actual_model.clone(),
                reasoning_effort: tel.model_info.reasoning_effort.clone(),
            });
            report_model_rows.push((
                sub.id.clone(),
                tel.slot_id.clone(),
                tel.model_info.actual_model.clone(),
                tel.model_info.reasoning_effort.clone(),
            ));
            if let Some(st) = live_writer
                .state
                .subtasks
                .iter_mut()
                .find(|x| x.id == sub.id)
            {
                st.status = "completed".to_string();
                st.slot_id = Some(tel.slot_id.clone());
                st.tokens = tel.tokens;
                st.model = tel.model_info.actual_model.clone();
                st.reasoning_effort = tel.model_info.reasoning_effort.clone();
            }
            if matches!(
                sub.kind,
                SubtaskKind::Implement | SubtaskKind::RacePrototype
            ) && primary_impl_vendor.is_none()
            {
                primary_impl_vendor = Some(tel.vendor.clone());
            }
        }
    }
    let _ = live_writer.set_stage("combining", "combining parallel candidate commits");

    let mut unique_candidates: Vec<String> = Vec::new();
    for sha in &report.candidate_shas {
        if sha != &base_sha && !unique_candidates.contains(sha) {
            unique_candidates.push(sha.clone());
        }
    }
    anyhow::ensure!(
        !unique_candidates.is_empty(),
        "swarm finished without producing any candidate commits"
    );

    let combine_wt = wt_root.join(format!("{task_id}-combine"));
    let combined = GitWorkspaceManager::combine_candidates_onto_base(
        &repo,
        &combine_wt,
        &base_sha,
        &unique_candidates,
    )
    .await?;

    let verifier = IndependentVerifier::new(store.clone());
    let anti_gaming = verifier
        .check_diff_anti_gaming(
            &task_id,
            1,
            &repo,
            &base_sha,
            &combined.combined_sha,
            "live-env",
            &AntiGamingConfig {
                allowed_scope: scope.clone(),
                allow_existing_test_edits: false,
                protected_gate_prefixes: vec![".github/workflows/".into(), "contracts/".into()],
            },
        )
        .await?;

    let test_oracle = OracleSpec {
        oracle_id: "local-test".into(),
        oracle_hash: format!("sh-c:{test_cmd}"),
        command: vec!["sh".into(), "-c".into(), test_cmd.clone()],
        is_release_gate: true,
        hermetic: true,
        mode: VerificationMode::NewCapabilityContract,
        observed_target: "combined_worktree".into(),
        preconditions: "clean combined tree".into(),
        skip_unverified_reason: None,
    };
    let test_evs = verifier
        .verify_combined_tree(
            &task_id,
            1,
            &combined.combined_sha,
            &base_sha,
            "live-env",
            &combined.combined_worktree_path,
            &[test_oracle],
        )
        .await?;

    println!(
        "[3] Combiner ({} candidates -> {}): anti_gaming={:?}, local_test={:?} (`{}`)",
        unique_candidates.len(),
        &combined.combined_sha[..7],
        anti_gaming.status,
        test_evs[0].status,
        test_cmd
    );

    let pre_review_bundle = store.build_handoff_bundle(&task_id).await?;
    let review_pkg = CloudContextPacker::pack_review_bundle(
        &repo,
        &pre_review_bundle,
        &base_sha,
        &combined.combined_sha,
    )
    .await?;

    let mut context_notes = String::new();
    for sub in &initial_subtasks {
        if !matches!(
            sub.kind,
            SubtaskKind::Implement | SubtaskKind::RacePrototype
        ) {
            if let Some(out) = report.outputs.get(&sub.id) {
                if !out.summary.trim().is_empty() {
                    context_notes.push_str(&format!("\n- [{}] {}\n", sub.id, out.summary.trim()));
                }
            }
        }
    }

    let review_desc = format!(
        "Perform an independent semantic review of the combined candidate diff and verification summaries below.\n\
        Reply with ONLY a single valid JSON object matching this exact schema (no markdown fences, no extra prose):\n\
        {{\"verdict\":\"pass|fail|uncertain\",\"score\":0.95,\"blocking_issues\":[],\"non_blocking_issues\":[],\"evidence_checked\":[\"...\"],\"recommended_next_step\":\"accept|revise|human_review\"}}\n\n\
        PARALLEL SUBTASK NOTES:{}\n\n\
        REVIEW PACKAGE JSON:\n{}",
        if context_notes.is_empty() { " (none)".to_string() } else { context_notes },
        serde_json::to_string_pretty(&review_pkg)?
    );

    let review_subtask = SubtaskSpec {
        id: "semantic-review".into(),
        kind: SubtaskKind::SemanticReview,
        description: review_desc,
        depends_on: initial_subtasks.iter().map(|s| s.id.clone()).collect(),
        hypothesis_id: None,
        race_group: None,
        needs_worktree: false,
        worker_override: None,
    };
    let review_ctx = WorkerContext {
        task_id: task_id.clone(),
        spec_rev: 1,
        raw_user_prompt: goal.clone(),
        subtask: review_subtask,
        repo_path: repo.clone(),
        worktree_path: Some(combined.combined_worktree_path.clone()),
        handoff: pre_review_bundle,
        policy_text: compose_repo_context(
            &repo,
            Some(&assets.policies_dir),
            SubtaskKind::SemanticReview,
        ),
        fact_bus: FactBus::new(16),
    };

    let mut review_req =
        RoutingRequest::for_subtask(&task_id, "semantic-review", SubtaskKind::SemanticReview);
    if !has_api_payg {
        review_req.allow_subscription_slots = true;
    }
    if let Some(ref pinned_rev) = review_slot {
        review_req.pin_slot_or_vendor = Some(pinned_rev.clone());
        review_req.failover_mode = FailoverMode::StrictWait;
        review_req.allow_subscription_slots = true;
        review_req.allow_downgrade = true;
    } else {
        if let Some(policy) = cfg.roles.get("semantic_review") {
            review_req.allow_subscription_slots = policy.allow_subscription_slots || !has_api_payg;
            review_req.allow_downgrade = policy.allow_downgrade;
            if let Some(tier) = policy.required_tier {
                review_req.required_tier = tier;
            }
            review_req.preferred_slots = policy.prefer.clone();
        }
        review_req.avoid_vendor = primary_impl_vendor.clone();
        let snaps_now = store.list_slot_snapshots().await?;
        if CapabilityRouter::select_slot(&snaps_now, &review_req).is_err() {
            // Single-vendor pool fallback: drop avoid_vendor if no distinct vendor exists.
            review_req.avoid_vendor = None;
        }
    }

    println!(
        "[4] Dispatching SemanticReview (avoid_vendor={:?}, pin={:?})...",
        review_req.avoid_vendor, review_req.pin_slot_or_vendor
    );
    let review_report = exec
        .run_with_failover(
            &review_ctx,
            review_req,
            lease.epoch,
            &log_dir,
            CancellationToken::new(),
        )
        .await?;

    let (parsed_review, review_ev) = verifier
        .record_semantic_review(
            &task_id,
            1,
            &combined.combined_sha,
            &base_sha,
            "live-env",
            &review_report.final_slot_id,
            &review_report.output.summary,
        )
        .await?;
    println!(
        "    Reviewer '{}' verdict={:?}, score={:.2}, evidence_status={:?}, tokens={}",
        review_report.final_slot_id,
        parsed_review.verdict,
        parsed_review.score,
        review_ev.status,
        review_report.total_tokens_spent
    );

    let gate = verifier
        .evaluate_release_gate(
            &task_id,
            1,
            &base_sha,
            &combined.combined_sha,
            &[
                "anti-gaming-diff-gate".into(),
                "local-test".into(),
                "semantic-review".into(),
            ],
        )
        .await?;

    println!(
        "[5] Release gate evaluated: passed={}, reasons={:?}",
        gate.passed, gate.reasons
    );

    let delivery_branch = if gate.passed {
        format!("ak/{task_id}")
    } else {
        format!("ak/{task_id}-wip")
    };
    let branch_upd = Command::new("git")
        .args(["branch", "-f", &delivery_branch, &combined.combined_sha])
        .current_dir(&repo)
        .output()
        .await?;
    anyhow::ensure!(
        branch_upd.status.success(),
        "failed creating branch {}",
        delivery_branch
    );

    let digest = build_round_digest(&repo, &base_sha, &combined.combined_sha)
        .await
        .ok();
    live_writer.state.delivery_ref = Some(delivery_branch.clone());
    live_writer.state.verdict = Some(format!("{:?}", parsed_review.verdict));
    live_writer.state.score = Some(parsed_review.score);
    live_writer.state.digest = digest.clone();

    if gate.passed && land_main {
        GitWorkspaceManager::fast_forward_cas(
            &repo,
            &orig_branch,
            &base_sha,
            &combined.combined_sha,
        )
        .await?;
        store
            .transition_stage(&task_id, 1, lease.epoch, TaskStage::Merged)
            .await?;
        let _ = live_writer.set_stage("merged", "landed on main");
    } else if gate.passed {
        store
            .transition_stage(&task_id, 1, lease.epoch, TaskStage::CandidateVerified)
            .await?;
        let _ = live_writer.set_stage("candidate_verified", "release gate passed");
    } else {
        let _ = live_writer.set_stage("gate_failed_wip_saved", "saved WIP branch and reports");
    }

    // Cleanup combiner worktree, export readable review .md docs, and prune temporary `kernel/<task_id>/*` branches.
    let _ = GitWorkspaceManager::remove_worktree(&repo, &combine_wt).await;
    let exported_docs =
        export_review_markdown_files(&repo, &task_id, &base_sha, &combined.combined_sha)
            .await
            .unwrap_or_default();
    if !exported_docs.is_empty() {
        println!(
            "    Exported {} readable markdown review docs under .agent-kernel/review/{task_id}/",
            exported_docs.len()
        );
    }
    let _ = GitWorkspaceManager::prune_kernel_slice_branches(&repo, Some(&task_id)).await;

    let _ = sync_live_quotas_for_slots(store.as_ref(), &slots).await;

    let final_bundle = store.build_handoff_bundle(&task_id).await?;
    let mut audits = Vec::new();
    for sub in &initial_subtasks {
        let mut sub_audits = store.list_handoff_audits(&task_id, &sub.id).await?;
        audits.append(&mut sub_audits);
    }
    let mut rev_audits = store
        .list_handoff_audits(&task_id, "semantic-review")
        .await?;
    audits.append(&mut rev_audits);
    report_model_rows.push((
        "semantic-review".into(),
        review_report.final_slot_id.clone(),
        review_report.model_info.actual_model.clone(),
        review_report.model_info.reasoning_effort.clone(),
    ));
    let (h_path, a_path) = export_markdown_reports_with_models(
        &final_bundle,
        &audits,
        &report_model_rows,
        &reports_dir,
    )?;

    subtask_flights.push(SubtaskFlightStats {
        subtask_id: "semantic-review".into(),
        kind: "semantic_review".into(),
        slot_id: review_report.final_slot_id.clone(),
        vendor: "unknown".into(),
        tokens: review_report.total_tokens_spent,
        cached_tokens: review_report.total_cached_tokens,
        handoffs_used: review_report.handoffs_used,
        requested_model: review_report.model_info.requested_model.clone(),
        actual_model: review_report.model_info.actual_model.clone(),
        reasoning_effort: review_report.model_info.reasoning_effort.clone(),
    });
    let snaps = store.list_slot_snapshots().await?;
    let frictions = derive_friction_codes(
        anti_gaming.status == EvidenceStatus::Pass,
        test_evs[0].status == EvidenceStatus::Pass,
        review_ev.status == EvidenceStatus::Pass,
        &gate.reasons,
    );
    let flight_path = write_flight_report(
        &repo,
        &FlightReport {
            schema_version: "1.0".into(),
            kernel_version: env!("CARGO_PKG_VERSION").into(),
            task_id: task_id.clone(),
            mode: "run-swarm".into(),
            outcome: if gate.passed {
                "pass".into()
            } else {
                "gate_failed".into()
            },
            friction_codes: frictions,
            wall_time_ms: run_t0.elapsed().as_millis(),
            max_concurrent_agents: report.metrics.max_concurrent_agents,
            subtasks: subtask_flights,
            verdict: Some(format!("{:?}", parsed_review.verdict)),
            score: Some(parsed_review.score),
            gate_passed: gate.passed,
            quota_summary: snaps
                .iter()
                .map(|s| SlotQuotaSummary {
                    slot_id: s.slot.slot_id.clone(),
                    vendor: s.slot.vendor.clone(),
                    primary_remaining_pct: s
                        .live_quota
                        .as_ref()
                        .and_then(|q| q.primary_remaining_pct),
                    secondary_remaining_pct: s
                        .live_quota
                        .as_ref()
                        .and_then(|q| q.secondary_remaining_pct),
                    headroom_pct: s.headroom_pct,
                })
                .collect(),
            created_at: Utc::now(),
        },
    )?;

    println!("[6] Persisted artifacts & reports:");
    println!(
        "    - Branch          : {delivery_branch} ({})",
        &combined.combined_sha[..7]
    );
    println!("    - Kernel DB       : {}", db_file.display());
    println!("    - Handoff Report  : {}", h_path.display());
    println!("    - Audit Report    : {}", a_path.display());
    println!("    - Flight Blackbox : {}", flight_path.display());
    println!("    - Adapter Logs    : {}", log_dir.display());
    if let Some(ref d) = digest {
        println!(
            "    - Round Digest    : {} changed files, {} previewable",
            d.changed_files.len(),
            d.previewable_files.len()
        );
        if !d.previewable_files.is_empty() {
            println!(
                "    - Launch Preview  : agent-kernel ui --repo {} --preview-ref {delivery_branch}",
                repo.display()
            );
        }
    }
    println!(
        "    - Inspect diff    : git -C {} diff {}..{}",
        repo.display(),
        orig_branch,
        delivery_branch
    );

    print_quota_summary(&snaps);
    notify_run_outcome(
        "run-swarm",
        &task_id,
        gate.passed,
        parsed_review.score,
        &format!("{:?}", parsed_review.verdict),
        &delivery_branch,
    );
    anyhow::ensure!(gate.passed, "release gate failed: {:?}", gate.reasons);

    Ok(())
}
