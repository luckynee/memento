use std::{
    fs::{File, OpenOptions},
    io::Write,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use axum::{
    extract::{Request, State},
    middleware::{self, Next},
    response::Response,
};
use clap::{Parser, Subcommand};
use mementod::{
    calibrate::{CalibrateOptions, calibrate, render_text},
    config::{Config, cache_dir, validate_store_selection},
    embed::{CandleEmbedder, PreparedEmbeddingModel},
    routes::{AppState, RouterState, backfill_activity, router_with_state, run_stale_sweep},
    store::Store,
};

#[derive(Parser)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Serve,
    Warmup,
    Reembed,
    Calibrate {
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        json: bool,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    validate_embedder_selection(std::env::var("MEMENTO_EMBEDDER"))?;
    let cache = cache_dir()?;
    unsafe { std::env::set_var("FASTEMBED_CACHE_DIR", &cache) };
    let model_cache = std::env::var_os("HF_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or(cache);
    let embedding_model = PreparedEmbeddingModel::from_env(&model_cache)?;
    if let Some(staged_cache) = embedding_model.staged_cache_path() {
        let staged_cache = staged_cache
            .to_str()
            .context("staged embedding cache path must be valid UTF-8")?;
        unsafe { std::env::set_var("HF_HOME", staged_cache) };
    }
    let threads = match std::env::var("MEMENTO_EMBED_THREADS") {
        Ok(value) => {
            let threads = value
                .parse::<usize>()
                .context("invalid MEMENTO_EMBED_THREADS")?;
            anyhow::ensure!(threads > 0, "MEMENTO_EMBED_THREADS must be positive");
            threads
        }
        Err(std::env::VarError::NotPresent) => std::thread::available_parallelism()
            .map(|threads| threads.get().min(4))
            .unwrap_or(1),
        Err(error) => return Err(error).context("reading MEMENTO_EMBED_THREADS"),
    };
    unsafe {
        std::env::set_var("RAYON_NUM_THREADS", threads.to_string());
        std::env::set_var("CANDLE_NUM_THREADS", threads.to_string());
    }
    tokio::runtime::Runtime::new()
        .context("creating async runtime")?
        .block_on(run(cli, embedding_model))
}

fn validate_embedder_selection(selection: Result<String, std::env::VarError>) -> Result<()> {
    match selection {
        Ok(value) if value == "candle" => Ok(()),
        Ok(value) if value == "onnx" => {
            anyhow::bail!("ONNX embedder was removed; unset MEMENTO_EMBEDDER or set it to candle")
        }
        Ok(value) => anyhow::bail!("invalid MEMENTO_EMBEDDER: {value}"),
        Err(std::env::VarError::NotPresent) => Ok(()),
        Err(error) => Err(error).context("reading MEMENTO_EMBEDDER"),
    }
}

async fn run(cli: Cli, embedding_model: PreparedEmbeddingModel) -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    if matches!(cli.command, Command::Serve | Command::Reembed) {
        validate_store_selection()?;
    }
    let config = Config::from_env()?;
    if let Command::Calibrate { project, json } = &cli.command {
        return run_calibrate(&config, embedding_model.model_id(), project.clone(), *json);
    }
    let has_lock_path = config.lock_path.is_some();
    let lock = acquire_command_lock(&cli.command, &config)?;
    if lock.is_none() && matches!(cli.command, Command::Serve) && has_lock_path {
        return Ok(());
    }
    let _lock = lock;
    let embedder = Arc::new(CandleEmbedder::new(embedding_model).await?);
    if matches!(cli.command, Command::Warmup) {
        return Ok(());
    }
    let store = Store::sqlite(config.sqlite_path.clone(), embedder).await?;
    store
        .ensure_schema()
        .await
        .context("ensuring store schema")?;
    if matches!(cli.command, Command::Reembed) {
        run_reembed(&store).await?;
        return Ok(());
    }
    backfill_activity(&store, chrono::Utc::now())
        .await
        .context("backfilling session activity")?;
    let store = Arc::new(store);
    let state = RouterState::new(AppState {
        store: store.clone(),
        config: config.clone(),
        policy: Default::default(),
        rerank: Default::default(),
    });
    let listener = tokio::net::TcpListener::bind(config.bind)
        .await
        .context("binding HTTP listener")?;
    let (sweep_shutdown, receiver) = tokio::sync::oneshot::channel();
    let sweep_handle = if config.stale_secs > 0 {
        let handle = tokio::spawn(run_stale_sweep(state.clone(), receiver));
        Some(handle)
    } else {
        None
    };
    let activity = Arc::new(Mutex::new(Activity {
        last_finished: Instant::now(),
        in_flight: 0,
    }));
    let reembed_activity = activity.clone();
    let reembed_handle = tokio::spawn(async move {
        let initial_backoff = Duration::from_secs(5);
        let maximum_backoff = Duration::from_secs(300);
        let mut backoff = initial_backoff;
        loop {
            let busy = reembed_activity
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .in_flight
                > 0;
            if busy {
                tokio::time::sleep(Duration::from_millis(250)).await;
                continue;
            }
            match store.reembed_batch(4).await {
                Ok(count) => match store.reembed_pending().await {
                    Ok(pending) => {
                        backoff = initial_backoff;
                        tracing::info!(converted = count, pending, "background re-embedding");
                        if pending == 0 {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(250)).await;
                    }
                    Err(_) => {
                        tracing::error!(
                            retry_seconds = backoff.as_secs(),
                            "counting background re-embedding failed"
                        );
                        tokio::time::sleep(backoff).await;
                        backoff = (backoff * 2).min(maximum_backoff);
                    }
                },
                Err(_) => {
                    tracing::error!(
                        retry_seconds = backoff.as_secs(),
                        "background re-embedding failed"
                    );
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(maximum_backoff);
                }
            }
        }
    });
    serve_daemon(
        listener,
        state,
        config,
        activity,
        sweep_shutdown,
        sweep_handle,
        reembed_handle,
    )
    .await?;
    Ok(())
}

async fn serve_daemon(
    listener: tokio::net::TcpListener,
    state: RouterState,
    config: Config,
    activity: Arc<Mutex<Activity>>,
    sweep_shutdown: tokio::sync::oneshot::Sender<()>,
    sweep_handle: Option<tokio::task::JoinHandle<()>>,
    reembed_handle: tokio::task::JoinHandle<()>,
) -> Result<()> {
    let router = router_with_state(state.clone()).layer(middleware::from_fn_with_state(
        activity.clone(),
        track_activity,
    ));
    tracing::info!(address = %config.bind, "serving HTTP");
    let server_result = axum::serve(
        listener,
        router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        tokio::select! {
            _ = shutdown() => {},
            _ = idle_shutdown(activity, config.idle_exit_secs) => {},
            _ = state.shutdown_requested() => {},
        }
        drop(sweep_shutdown);
    })
    .await;
    reembed_handle.abort();
    let _ = reembed_handle.await;
    if let Some(handle) = sweep_handle {
        handle.await.context("joining background stale sweep")?;
    }
    server_result.context("serving HTTP")
}

fn acquire_command_lock(command: &Command, config: &Config) -> Result<Option<File>> {
    if !matches!(command, Command::Serve | Command::Reembed) {
        return Ok(None);
    }
    match config.lock_path.as_deref().map(acquire_lock).transpose()? {
        Some(Some(lock)) => Ok(Some(lock)),
        Some(None) if matches!(command, Command::Serve) => {
            tracing::info!("already running");
            Ok(None)
        }
        Some(None) => anyhow::bail!("daemon already running; stop it before re-embedding"),
        None => Ok(None),
    }
}

async fn run_reembed(store: &Store) -> Result<()> {
    let started = Instant::now();
    let initial = store.reembed_pending().await?;
    let mut converted = 0usize;
    loop {
        let count = store.reembed_batch(64).await?;
        converted += count;
        let pending = store.reembed_pending().await?;
        if pending == 0 {
            break;
        }
        anyhow::ensure!(
            count > 0,
            "re-embedding made no progress with {pending} segments pending"
        );
    }
    println!("pending at start: {initial}");
    println!("re-embedded: {converted}");
    println!("pending: {}", store.reembed_pending().await?);
    println!("elapsed: {:.3}s", started.elapsed().as_secs_f64());
    Ok(())
}

fn run_calibrate(config: &Config, model: &str, project: Option<String>, json: bool) -> Result<()> {
    let options = CalibrateOptions {
        model: model.to_owned(),
        project,
        possible_previous_threshold: config.possible_previous_threshold,
        duplicate_cosine_threshold: config.duplicate_cosine_threshold,
    };
    let report = calibrate(&config.sqlite_path, &options)?;
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).context("serializing calibration report")?
        );
    } else {
        print!("{}", render_text(&report));
    }
    Ok(())
}

fn acquire_lock(path: &Path) -> Result<Option<File>> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating lock directory {}", parent.display()))?;
    }
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .with_context(|| format!("opening lock {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("locking {}", path.display())),
    }
    file.set_len(0)
        .with_context(|| format!("truncating lock {}", path.display()))?;
    writeln!(file, "{}", std::process::id())
        .with_context(|| format!("writing lock {}", path.display()))?;
    Ok(Some(file))
}

struct Activity {
    last_finished: Instant,
    in_flight: usize,
}

struct ActiveRequest(Arc<Mutex<Activity>>);

impl Drop for ActiveRequest {
    fn drop(&mut self) {
        let mut activity = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        activity.in_flight -= 1;
        activity.last_finished = Instant::now();
    }
}

async fn track_activity(
    State(activity): State<Arc<Mutex<Activity>>>,
    request: Request,
    next: Next,
) -> Response {
    {
        let mut state = activity
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.in_flight += 1;
    }
    let _request = ActiveRequest(activity);
    next.run(request).await
}

async fn idle_shutdown(activity: Arc<Mutex<Activity>>, seconds: u64) {
    if seconds == 0 {
        std::future::pending::<()>().await;
    }
    let timeout = Duration::from_secs(seconds);
    loop {
        tokio::time::sleep(timeout.min(Duration::from_secs(1))).await;
        let idle = {
            let state = activity
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.in_flight == 0 && state.last_finished.elapsed() >= timeout
        };
        if idle {
            tracing::info!("exiting after idle timeout");
            return;
        }
    }
}

async fn shutdown() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(error) => tracing::error!(%error, "installing SIGTERM handler"),
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! { _ = ctrl_c => {}, _ = terminate => {} }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedder_selection_accepts_candle_and_rejects_onnx() {
        assert!(validate_embedder_selection(Err(std::env::VarError::NotPresent)).is_ok());
        assert!(validate_embedder_selection(Ok("candle".into())).is_ok());
        let error = validate_embedder_selection(Ok("onnx".into())).unwrap_err();
        assert!(error.to_string().contains("ONNX embedder was removed"));
        assert!(validate_embedder_selection(Ok("other".into())).is_err());
    }

    #[test]
    fn lock_contention_does_not_overwrite_owner() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("mementod.lock");
        let lock = acquire_lock(&path).unwrap().unwrap();
        assert!(acquire_lock(&path).unwrap().is_none());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap().trim(),
            std::process::id().to_string()
        );
        drop(lock);
        assert!(acquire_lock(&path).unwrap().is_some());
    }

    #[tokio::test]
    async fn idle_waits_for_inflight_request_and_then_exits() {
        let activity = Arc::new(Mutex::new(Activity {
            last_finished: Instant::now().checked_sub(Duration::from_secs(2)).unwrap(),
            in_flight: 1,
        }));
        let task = tokio::spawn(idle_shutdown(activity.clone(), 1));
        tokio::time::sleep(Duration::from_millis(1100)).await;
        assert!(!task.is_finished());
        {
            let mut state = activity.lock().unwrap();
            state.in_flight = 0;
            state.last_finished = Instant::now().checked_sub(Duration::from_secs(2)).unwrap();
        }
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap();
    }
}
