mod agent_routes;
mod ai_routes;
mod auth;
mod component_routes;
mod config;
mod config_routes;
mod content;
mod cors;
mod entity_routes;
mod error;
mod extension_ingress;
mod extension_v2_routes;
mod health;
mod knowledge_routes;
mod lexical_routes;
mod mcp;
mod observation_routes;
mod openapi;
mod organization_routes;
mod peer_routes;
mod retrieval_routes;
mod routes;
mod semantic_routes;
mod sink_routes;
mod source_routes;
mod telemetry_middleware;
mod telemetry_routes;
mod twitter_session;

use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use clap::Parser;
use inkcre_core::{
    Core,
    cron::CronScheduler,
    extension::ExtensionHost,
    source::SourceRuntime,
    worker::{JobRegistry, Worker, WorkerConfig},
};
use serde_json::{Value, json};
use tokio::{net::TcpListener, sync::watch};

use config::{Cli, Command, ServeArgs};

#[tokio::main]
async fn main() -> std::process::ExitCode {
    if let Err(error) = run().await {
        eprintln!("{error}");
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}

async fn run() -> Result<(), String> {
    config::load_env()?;
    let cli = Cli::parse();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,sqlx=warn".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    match cli.command {
        Command::Token(args) => {
            println!("{}", auth::issue(&args.jwt_secret, args.lifetime_seconds)?);
            Ok(())
        }
        Command::DbCheck(args) => {
            let core = Core::connect(&args.database_url, args.max_connections)
                .await
                .map_err(|error| error.to_string())?;
            let admission = core.admission().await.map_err(|error| error.to_string())?;
            println!(
                "{}",
                serde_json::to_string(&admission).map_err(|_| "无法序列化准入结果")?
            );
            core.close().await;
            Ok(())
        }
        Command::ExtensionManifest(args) => {
            let manifest =
                inkcre_core::extension::local_manifest(args.name, &args.version, &args.executable)
                    .await
                    .map_err(|error| error.to_string())?;
            println!(
                "{}",
                serde_json::to_string_pretty(&manifest).map_err(|_| "无法序列化 manifest")?
            );
            Ok(())
        }
        Command::Serve(args) => serve(args).await,
    }
}

async fn serve(args: ServeArgs) -> Result<(), String> {
    config::validate_secret(&args.jwt_secret)?;
    let lease_seconds = args.lease_seconds;
    let automatic_lease = lease_seconds != 0;
    if automatic_lease && !(3..=3600).contains(&lease_seconds) {
        return Err("Peer 租约时长须为 0 或 3–3600 秒".to_owned());
    }
    if args.request_timeout_seconds == 0 {
        return Err("HTTP 超时必须为正整数秒".to_owned());
    }
    let peer_id = config::stable_peer_id(&args)?;
    let catalog = trusted_catalog(&args.extension_manifest)?;
    let listener = TcpListener::bind(args.bind)
        .await
        .map_err(|_| "无法监听 HTTP 地址")?;
    let core = Core::connect(&args.database.database_url, args.database.max_connections)
        .await
        .map_err(|error| error.to_string())?;
    if let Some(directory) = &args.media_tools_dir {
        let tools = inkcre_core::knowledge::MediaTools::from_directory(directory)
            .map_err(|error| error.to_string())?;
        tools.verify().await.map_err(|error| error.to_string())?;
        tools.register(&core).map_err(|error| error.to_string())?;
    }
    let sources = SourceRuntime::new(core.clone());
    let source_registry = sources.registry().clone();
    let mut agents = inkcre_core::agent::Runtime::new(core.clone());
    inkcre_core::agent::register_builtin_tools(&mut agents, core.clone())
        .map_err(|error| error.to_string())?;
    inkcre_core::organization::register_tools(&mut agents, &core)
        .map_err(|error| error.to_string())?;
    inkcre_core::sink::register_tools(&mut agents).map_err(|error| error.to_string())?;
    core.publish_sink_types()
        .await
        .map_err(|error| error.to_string())?;
    let jobs = JobRegistry::new();
    jobs.register(Arc::new(inkcre_core::sink::AgentQueryHandler {
        agents: agents.clone(),
        peer: peer_id,
    }))
    .map_err(|error| error.to_string())?;
    for handler in sources
        .job_handlers()
        .into_iter()
        .chain(inkcre_core::lexical::job_handlers())
        .chain(inkcre_core::semantic::job_handlers())
        .chain(inkcre_core::organization::job_handlers(agents.clone()))
    {
        jobs.register(handler).map_err(|error| error.to_string())?;
    }
    jobs.publish_catalog(&core)
        .await
        .map_err(|error| error.to_string())?;
    let worker = if args.no_worker {
        None
    } else {
        Some(
            Worker::new(
                core.clone(),
                jobs.clone(),
                WorkerConfig {
                    concurrency: args.worker_concurrency,
                    discover_pending: !args.no_worker_discovery,
                    ..Default::default()
                },
            )
            .map_err(|error| error.to_string())?,
        )
    };
    let cron = if args.no_cron {
        None
    } else {
        Some(
            CronScheduler::new(core.clone(), Duration::from_secs(10))
                .map_err(|error| error.to_string())?,
        )
    };
    core.peer_register(
        peer_id,
        &args.peer_name,
        env!("CARGO_PKG_VERSION"),
        &json!({
            "type":"object","additionalProperties":false,"properties":{
                "http_public_base_url":{"type":["string","null"],"default":null},
                "extension_registry_url":{"type":["string","null"],"default":null}
            }
        }),
    )
    .await
    .map_err(|error| error.to_string())?;
    let mut inbounds = retrieval_routes::inbounds();
    inbounds.push(inkcre_core::peer::HttpCapability {
        id: extension_v2_routes::CAPABILITY.into(),
        method: "POST".into(),
        path: extension_v2_routes::INBOUND.into(),
    });
    inbounds.push(inkcre_core::peer::HttpCapability {
        id: inkcre_core::organization::RUMINATION_CAPABILITY.into(),
        method: "POST".into(),
        path: "/organization/ruminate".into(),
    });
    inbounds.push(inkcre_core::peer::HttpCapability {
        id: "core.observability.v1".into(),
        method: "POST".into(),
        path: "/observability".into(),
    });
    core.peer_publish_http(peer_id, &inbounds)
        .await
        .map_err(|error| error.to_string())?;
    if automatic_lease {
        core.peer_renew_lease(peer_id, lease_seconds as i32)
            .await
            .map_err(|error| error.to_string())?;
    }
    let host = ExtensionHost::new(core.clone(), peer_id, args.state_dir.join("extensions"))
        .with_database_url(args.database.database_url.clone())
        .with_jobs(jobs)
        .with_sources(sources)
        .with_reserved_http_mounts(extension_ingress::RESERVED_MOUNTS);
    let host = match args.twitter_twikit_runtime {
        Some(path) => host
            .with_twitter_twikit_runtime(path)
            .map_err(|error| error.to_string())?,
        None => host,
    };
    // A Peer that opts out of leasing remains ready to serve direct requests.
    let lease_valid = Arc::new(AtomicBool::new(true));
    let (stop_tx, mut stop_rx) = watch::channel(false);
    let mut reconcile_stop = stop_rx.clone();
    let mut runtime_stop = stop_rx.clone();
    let reconcile_host = host.clone();
    let reconcile_task = tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(5));
        interval.tick().await;
        loop {
            tokio::select! {
                _=reconcile_stop.changed()=>break,
                _=interval.tick()=> {
                    let result=tokio::select! {
                        _=reconcile_stop.changed()=>break,
                        result=reconcile_host.reconcile()=>result,
                    };
                    if result.is_err() {tracing::warn!("Extension reconciliation failed");}
                }
            }
        }
    });
    let lease_core = core.clone();
    let lease_host = host.clone();
    let lease_alive = lease_valid.clone();
    let lease_task = automatic_lease.then(|| {
        tokio::spawn(async move {
            let mut interval =
                tokio::time::interval(Duration::from_secs(u64::from(lease_seconds / 3)));
            interval.tick().await;
            loop {
                tokio::select! {
                    _=stop_rx.changed()=>break,
                    _=interval.tick()=> {
                        let valid=tokio::select! {
                            _=stop_rx.changed()=>break,
                            result=async {
                                let mut advertised = inbounds.clone();
                                advertised.extend(lease_host.http_inbounds().await);
                                lease_core.peer_publish_http(peer_id, &advertised).await?;
                                lease_core.peer_renew_lease(peer_id,lease_seconds as i32).await
                            }=>result.is_ok(),
                        };
                        lease_alive.store(valid,Ordering::Relaxed);
                        if !valid {tracing::warn!("Peer lease renewal failed");}
                    }
                }
            }
        })
    });
    // 扩展的初始化可能等待外部 I/O；恢复期间也要续租并允许正常退出。
    let restored = tokio::select! {
        result=host.restore()=>Some(result),
        _=shutdown_signal()=>None,
    };
    match restored {
        Some(Ok(status)) => {
            tracing::info!(peer_id=%peer_id,restored=status.len(),"Peer extensions restored")
        }
        stopped => {
            let _ = stop_tx.send(true);
            if let Some(lease_task) = lease_task {
                let _ = lease_task.await;
            }
            let _ = reconcile_task.await;
            host.shutdown().await;
            if automatic_lease {
                let _ = core.peer_clear_lease(peer_id).await;
            }
            core.close().await;
            return if stopped.is_none() {
                Ok(())
            } else {
                Err("扩展恢复失败；请检查数据库与本地产物".to_owned())
            };
        }
    }
    let observation_options = telemetry_routes::local_options();
    let observations = inkcre_core::observability::Runtime::start_with_options(
        core.clone(),
        peer_id,
        observation_options.clone(),
    )
    .await;
    let telemetry = inkcre_core::observability::Relay::start(&core, &observation_options).await;
    observations
        .start_telemetry(telemetry.clone(), env!("CARGO_PKG_VERSION"))
        .await;
    let worker = worker.map(Worker::start);
    let notifier = worker.as_ref().map(|handle| handle.notifier());
    let cron = cron.map(CronScheduler::start);
    let runtime_task = tokio::spawn(async move {
        let _ = runtime_stop.changed().await;
        // 同时撤回 Cron 生产与 Job admission，待执行收尾后再由外层停止插件。
        tokio::join!(
            async move {
                if let Some(cron) = cron
                    && cron.shutdown().await.is_err()
                {
                    tracing::warn!("Cron runtime shutdown failed");
                }
            },
            async move {
                if let Some(worker) = worker
                    && worker.shutdown().await.is_err()
                {
                    tracing::warn!("Job worker shutdown failed");
                }
            }
        );
    });
    let mut configs = inkcre_core::deployment_config::ConfigRegistry::default();
    inkcre_core::extension::register_registry_config(&mut configs)
        .map_err(|error| error.to_string())?;
    inkcre_core::organization::register_configs(&mut configs).map_err(|error| error.to_string())?;
    inkcre_core::knowledge::materialization::register_configs(&mut configs)
        .map_err(|error| error.to_string())?;
    inkcre_core::observability::register_config(&mut configs).map_err(|error| error.to_string())?;
    let state = routes::AppState {
        extension_http: Arc::new(tokio::sync::Semaphore::new(4)),
        core: core.clone(),
        observations: observations.clone(),
        telemetry: telemetry.clone(),
        source_registry,
        agents,
        configs,
        host: host.clone(),
        peer_id,
        secret: Arc::from(args.jwt_secret),
        twitter_session_lifetime: args.twitter_x_monkey_jwt_lifetime_seconds,
        lease_valid: lease_valid.clone(),
        catalog: Arc::new(catalog),
        timeout: Duration::from_secs(args.request_timeout_seconds),
        worker: notifier,
    };
    tracing::info!(address=%args.bind,peer_id=%peer_id,"HTTP Peer listening");
    let signal_tx = stop_tx.clone();
    let result = axum::serve(listener, routes::router(state))
        .with_graceful_shutdown(async move {
            shutdown_signal().await;
            let _ = signal_tx.send(true);
        })
        .await;
    let _ = stop_tx.send(true);
    lease_valid.store(false, Ordering::Relaxed);
    if let Some(lease_task) = lease_task {
        let _ = lease_task.await;
    }
    let _ = reconcile_task.await;
    let _ = runtime_task.await;
    host.shutdown().await;
    observations.shutdown_telemetry().await;
    telemetry.shutdown();
    observations.shutdown().await;
    if automatic_lease && core.peer_clear_lease(peer_id).await.is_err() {
        tracing::warn!("Peer lease cleanup failed; lease will expire");
    }
    core.close().await;
    result.map_err(|_| "HTTP server 已停止并返回错误".to_owned())
}

fn trusted_catalog(paths: &[PathBuf]) -> Result<BTreeMap<(String, String), PathBuf>, String> {
    let mut catalog = BTreeMap::new();
    for path in paths {
        let absolute = path
            .canonicalize()
            .map_err(|_| "无法读取可信扩展 manifest")?;
        let bytes = std::fs::read(&absolute).map_err(|_| "无法读取可信扩展 manifest")?;
        let value: Value =
            serde_json::from_slice(&bytes).map_err(|_| "可信扩展 manifest 不是有效 JSON")?;
        let name = value
            .get("name")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .ok_or("扩展 manifest 缺少 name")?;
        let version = value
            .get("version")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .ok_or("扩展 manifest 缺少 version")?;
        if catalog
            .insert((name.to_owned(), version.to_owned()), absolute)
            .is_some()
        {
            return Err("可信扩展清单有重复的 name/version".to_owned());
        }
    }
    Ok(catalog)
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let Ok(mut terminate) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        else {
            let _ = tokio::signal::ctrl_c().await;
            return;
        };
        tokio::select! {_=tokio::signal::ctrl_c()=>{},_=terminate.recv()=>{}}
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
