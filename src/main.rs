#![cfg_attr(windows, windows_subsystem = "windows")]

use std::sync::Arc;

mod autostart;
mod config;
mod conversion;
mod error;
mod gateway;
mod protocols;
mod routing;
mod storage;
mod tray;
mod ui;

fn main() {
    if let Err(error) = app_main() {
        eprintln!("ayy-claude-gateway failed: {error:#}");
        std::process::exit(1);
    }
}

fn app_main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let config_path = argument_value(&args, "--config")
        .map(std::path::PathBuf::from)
        .unwrap_or(config::Config::path()?);
    let foreground = args.iter().any(|arg| arg == "--foreground");
    let mut config = config::Config::load(&config_path)?;
    config.validate()?;
    if config.runtime.auto_start
        && let Ok(executable) = std::env::current_exe()
        && let Err(error) = autostart::set_enabled(&executable, &config_path, true)
    {
        eprintln!("无法启用开机自启: {error:#}");
    }

    let filter = tracing_subscriber::EnvFilter::try_new(config.runtime.log_level.clone())
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn"));
    let log_dir = config::Config::logs_dir()?;
    std::fs::create_dir_all(&log_dir)?;
    let file_appender = tracing_appender::rolling::daily(log_dir, "gateway.log");
    let (non_blocking, guard) = tracing_appender::non_blocking(file_appender);
    Box::leak(Box::new(guard));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_writer(non_blocking)
        .init();

    let secrets = config::RuntimeSecrets::load(&config);
    if std::env::var("AYY_CLAUDE_GATEWAY_API_KEY").is_err()
        && config.credentials.gateway_api_key.trim().is_empty()
    {
        config.credentials.gateway_api_key = secrets.client_api_key.clone();
        config.save(&config_path)?;
    }
    if std::env::var("AYY_CLAUDE_GATEWAY_UPSTREAM_API_KEY").is_err()
        && std::env::var("OPENAI_API_KEY").is_err()
        && config.credentials.upstream_api_key.trim().is_empty()
    {
        config.credentials.upstream_api_key = secrets.upstream_api_key.clone();
        config.save(&config_path)?;
    }
    let storage = Arc::new(storage::Storage::open(&config::Config::database_path()?)?);
    if storage.list_keys()?.is_empty() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_secs() as i64)
            .unwrap_or_default();
        storage.upsert_key(
            "local-desktop",
            "Local Desktop",
            &secrets.client_api_key,
            &[],
            now,
        )?;
    }
    let runtime = tokio::runtime::Runtime::new()?;
    let server = runtime.block_on(gateway::start_server_with_storage(
        config.clone(),
        secrets.clone(),
        Some(storage.clone()),
    ))?;
    let controller = tray::AppController::new(
        config_path,
        config,
        secrets,
        storage,
        server,
        runtime,
        foreground,
    )?;
    controller.run()
}

fn argument_value(args: &[String], name: &str) -> Option<String> {
    args.windows(2)
        .find_map(|pair| (pair[0] == name).then(|| pair[1].clone()))
}
