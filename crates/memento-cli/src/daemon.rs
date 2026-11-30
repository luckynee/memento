use serde_json::{Map, Value};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use clap::{Args, Subcommand, ValueEnum};
use serde::Deserialize;

use crate::assets;
use crate::{Cli, CliError};

#[derive(Debug, Args)]
pub(super) struct DaemonArgs {
    #[command(subcommand)]
    command: DaemonCommand,
}

#[derive(Debug, Subcommand)]
enum DaemonCommand {
    #[command(about = "Start the managed daemon and wait for health")]
    Up,
    #[command(about = "Stop the managed daemon")]
    Down,
    #[command(about = "Show managed daemon containers and health")]
    Status,
    #[command(about = "Show managed daemon logs")]
    Logs {
        #[arg(short, long, help = "Follow log output")]
        follow: bool,
    },
    #[command(about = "Pull managed daemon images")]
    Pull,
    #[command(about = "Start a native daemon if needed")]
    Ensure,
    #[command(about = "Migrate Docker memories to native storage")]
    Migrate {
        #[arg(long, help = "Migrate without prompting")]
        yes: bool,
        #[arg(long, help = "Keep Qdrant running after migration")]
        keep_docker_running: bool,
        #[arg(long, help = "Back up and replace existing native data")]
        force: bool,
    },
    #[command(about = "Delete the old Docker stack and volume after migration")]
    PruneDocker {
        #[arg(long, help = "Delete without prompting")]
        yes: bool,
        #[arg(long, help = "Allow pruning when the saved daemon mode is external")]
        force: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(super) enum DaemonMode {
    Docker,
    Native,
    External,
}

impl DaemonMode {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Docker => "docker",
            Self::Native => "native",
            Self::External => "external",
        }
    }
}

pub(super) fn saved_mode(setup: Option<&Map<String, Value>>) -> Result<DaemonMode, CliError> {
    match setup
        .and_then(|setup| setup.get("daemon_mode"))
        .and_then(Value::as_str)
    {
        Some("docker") => Ok(DaemonMode::Docker),
        Some("native") => Ok(DaemonMode::Native),
        Some("external") => Ok(DaemonMode::External),
        Some(mode) => Err(CliError::other(format!(
            "invalid saved daemon mode: {mode}"
        ))),
        None if setup.and_then(|setup| setup.get("daemon_mode")).is_some() => {
            Err(CliError::other("saved daemon mode must be a string"))
        }
        None => Ok(
            if setup
                .and_then(|setup| setup.get("managed_daemon"))
                .and_then(Value::as_bool)
                == Some(true)
            {
                DaemonMode::Docker
            } else {
                DaemonMode::External
            },
        ),
    }
}

pub(super) fn current_setup() -> Result<Map<String, Value>, CliError> {
    let receipt = crate::receipt::read()
        .map_err(|error| CliError::other(format!("cannot read install receipt: {error}")))?;
    Ok(receipt
        .get("setup")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default())
}

pub(super) fn state_dir() -> Result<PathBuf, CliError> {
    let root = match std::env::var_os("XDG_STATE_HOME").filter(|value| !value.is_empty()) {
        Some(path) => PathBuf::from(path),
        None => PathBuf::from(
            std::env::var_os("HOME")
                .ok_or_else(|| CliError::other("HOME is required for daemon state"))?,
        )
        .join(".local/state"),
    };
    Ok(root.join("memento"))
}

pub(super) fn native_binary() -> Result<PathBuf, CliError> {
    let current = std::env::current_exe()
        .map_err(|error| CliError::other(format!("cannot find current executable: {error}")))?;
    discover_binary(
        std::env::var_os("MEMENTO_DAEMON_BIN").map(PathBuf::from),
        &current,
        &std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).collect::<Vec<_>>(),
    )
}

fn discover_binary(
    override_path: Option<PathBuf>,
    current: &Path,
    path: &[PathBuf],
) -> Result<PathBuf, CliError> {
    if let Some(path) = override_path {
        return executable_path(path);
    }
    let sibling = current.with_file_name("mementod");
    if sibling.is_file() {
        return executable_path(sibling);
    }
    for directory in path {
        let candidate = directory.join("mementod");
        if candidate.is_file() {
            return executable_path(candidate);
        }
    }
    Err(CliError::other(
        "cannot find mementod; install it beside memento or set MEMENTO_DAEMON_BIN",
    ))
}

fn executable_path(path: PathBuf) -> Result<PathBuf, CliError> {
    #[cfg(unix)]
    let executable = {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(&path)
            .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
    };
    #[cfg(not(unix))]
    let executable = path.is_file();
    if executable {
        Ok(path)
    } else {
        Err(CliError::other(format!(
            "mementod binary not found: {}",
            path.display()
        )))
    }
}

pub(super) fn idle_seconds(setup: &Map<String, Value>) -> u64 {
    setup
        .get("native_idle_exit_secs")
        .and_then(Value::as_u64)
        .unwrap_or(1800)
}

fn native_bind_url(value: &str) -> Result<String, CliError> {
    let url = reqwest::Url::parse(value)
        .map_err(|error| CliError::other(format!("invalid daemon URL: {error}")))?;
    if url.scheme() != "http"
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(CliError::other(
            "native daemon URL must be a plain HTTP origin",
        ));
    }
    let host = url
        .host_str()
        .ok_or_else(|| CliError::other("native daemon URL has no host"))?;
    let port = url
        .port_or_known_default()
        .ok_or_else(|| CliError::other("native daemon URL has no port"))?;
    let address = format!("{host}:{port}")
        .parse::<std::net::SocketAddr>()
        .map_err(|error| {
            CliError::other(format!("native daemon URL must use an IP address: {error}"))
        })?;
    if !address.ip().is_loopback() {
        return Err(CliError::other(
            "native daemon URL must use a loopback address",
        ));
    }
    Ok(address.to_string())
}

fn native_bind(cli: &Cli) -> Result<String, CliError> {
    native_bind_url(&cli.url)
}

fn configured_native_url(setup: &Map<String, Value>) -> Result<&str, CliError> {
    match setup.get("daemon_url") {
        Some(Value::String(url)) => Ok(url),
        Some(_) => Err(CliError::other("saved daemon URL must be a string")),
        None => Ok("http://127.0.0.1:7377"),
    }
}

pub(super) fn require_configured_native_url(
    cli: &Cli,
    setup: &Map<String, Value>,
) -> Result<(), CliError> {
    let configured = configured_native_url(setup)?;
    if native_bind_url(&cli.url).ok() != Some(native_bind_url(configured)?) {
        return Err(CliError::other(format!(
            "no memento daemon at {}; not auto-starting because it is not the configured native daemon",
            cli.url
        )));
    }
    Ok(())
}

pub(super) fn warmup() -> Result<(), CliError> {
    let binary = native_binary()?;
    eprintln!("Preparing the native embedding model (about 133 MB on first download)...");
    let status = Command::new(&binary)
        .arg("warmup")
        .env("MEMENTO_STORE", "sqlite")
        .env("MEMENTO_EMBEDDER", "candle")
        .status()
        .map_err(|error| {
            CliError::other(format!("cannot run {} warmup: {error}", binary.display()))
        })?;
    if !status.success() {
        return Err(CliError::other(format!(
            "{} warmup failed: {status}",
            binary.display()
        )));
    }
    Ok(())
}

fn native_start(
    cli: &Cli,
    setup: &Map<String, Value>,
    quiet: bool,
    timeout: Duration,
) -> Result<(), CliError> {
    require_configured_native_url(cli, setup)?;
    let lock = state_dir()?.join("mementod.lock");
    if health(cli)?.is_some() {
        return if running_pid(&lock)?.is_some() {
            Ok(())
        } else {
            Err(CliError::other(
                "daemon URL is already serving another process; native mementod was not started",
            ))
        };
    }
    let binary = native_binary()?;
    let state = state_dir()?;
    fs::create_dir_all(&state)
        .map_err(|error| CliError::other(format!("cannot create {}: {error}", state.display())))?;
    let log_path = state.join("mementod.log");
    let log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|error| CliError::other(format!("cannot open {}: {error}", log_path.display())))?;
    let stderr = log
        .try_clone()
        .map_err(|error| CliError::other(format!("cannot clone log handle: {error}")))?;
    let mut command = Command::new(&binary);
    command
        .arg("serve")
        .env("MEMENTO_STORE", "sqlite")
        .env("MEMENTO_EMBEDDER", "candle")
        .env("MEMENTO_IDLE_EXIT_SECS", idle_seconds(setup).to_string())
        .env("MEMENTO_LOCK_PATH", state.join("mementod.lock"))
        .env("MEMENTO_BIND", native_bind(cli)?)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(stderr));
    if let Some(token) = &cli.token {
        command.env("MEMENTO_TOKEN", token);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child =
        Some(command.spawn().map_err(|error| {
            CliError::other(format!("cannot start {}: {error}", binary.display()))
        })?);
    if !quiet {
        eprintln!("Waiting for native mementod to load its model...");
    }
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if health(cli)?.is_some() && running_pid(&lock)?.is_some() {
            if !quiet {
                println!("mementod is healthy");
            }
            return Ok(());
        }
        if let Some(status) = child
            .as_mut()
            .map(|child| child.try_wait())
            .transpose()
            .map_err(|error| {
                CliError::other(format!("cannot inspect native daemon startup: {error}"))
            })?
            .flatten()
        {
            child = None;
            if !status.success() && running_pid(&lock)?.is_none() {
                return Err(CliError::other(format!(
                    "native mementod exited during startup ({status}); see {}",
                    log_path.display()
                )));
            }
        }
        thread::sleep(Duration::from_millis(200));
    }
    Err(CliError::other(format!(
        "native mementod did not become healthy within {} seconds; see {}",
        timeout.as_secs(),
        log_path.display()
    )))
}

pub(super) fn ensure(cli: &Cli, timeout: Duration) -> Result<(), CliError> {
    let setup = current_setup()?;
    if health(cli)?.is_none() {
        require_configured_native_url(cli, &setup)?;
    }
    if saved_mode(Some(&setup))? == DaemonMode::Native {
        native_start(cli, &setup, true, timeout)
    } else {
        if health(cli)?.is_none() {
            eprintln!(
                "daemon unavailable; mode {} is not auto-started",
                saved_mode(Some(&setup))?.name()
            );
        }
        Ok(())
    }
}

pub(super) fn start_native(cli: &Cli, idle: u64) -> Result<(), CliError> {
    let setup = serde_json::json!({"native_idle_exit_secs": idle, "daemon_url": cli.url});
    native_start(
        cli,
        setup.as_object().unwrap(),
        false,
        Duration::from_secs(120),
    )
}

pub(super) fn restart_native(cli: &Cli, setup: &Map<String, Value>) -> Result<(), CliError> {
    require_configured_native_url(cli, setup)?;
    native_down(cli)?;
    native_start(cli, setup, false, Duration::from_secs(120))
}

fn lock_file(path: &Path) -> Result<Option<File>, CliError> {
    match OpenOptions::new().read(true).write(true).open(path) {
        Ok(file) => Ok(Some(file)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(CliError::other(format!(
            "cannot open {}: {error}",
            path.display()
        ))),
    }
}

pub(super) fn running_pid(path: &Path) -> Result<Option<u32>, CliError> {
    let Some(file) = lock_file(path)? else {
        return Ok(None);
    };
    match file.try_lock() {
        Ok(()) => Ok(None),
        Err(std::fs::TryLockError::WouldBlock) => {
            let text = fs::read_to_string(path).map_err(|error| {
                CliError::other(format!("cannot read {}: {error}", path.display()))
            })?;
            let pid = text.trim().parse::<u32>().map_err(|error| {
                CliError::other(format!("invalid pid in {}: {error}", path.display()))
            })?;
            Ok(Some(pid))
        }
        Err(error) => Err(CliError::other(format!(
            "cannot inspect {}: {error}",
            path.display()
        ))),
    }
}

fn native_down(cli: &Cli) -> Result<(), CliError> {
    native_bind(cli)?;
    let lock = state_dir()?.join("mementod.lock");
    if running_pid(&lock)?.is_none() {
        println!("mementod is not running");
        return Ok(());
    }
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(3))
        .no_proxy()
        .build()
        .map_err(|error| CliError::other(format!("cannot create shutdown client: {error}")))?;
    let mut request = client.post(crate::endpoint(&cli.url, &["admin", "shutdown"])?);
    if let Some(token) = &cli.token {
        request = request.bearer_auth(token);
    }
    let response = match request.send() {
        Ok(response) => response,
        Err(error) if error.is_connect() => {
            return Err(CliError::other(
                "native daemon lock is held but the shutdown endpoint is unavailable",
            ));
        }
        Err(error) => return Err(CliError::request(error, &cli.url)),
    };
    if !response.status().is_success() {
        return Err(CliError::other(format!(
            "daemon shutdown failed: HTTP {}",
            response.status()
        )));
    }
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if running_pid(&lock)?.is_none() {
            println!("mementod stopped");
            return Ok(());
        }
        thread::sleep(Duration::from_millis(100));
    }
    Err(CliError::other("mementod did not stop within 30 seconds"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RefreshStep {
    Pull,
    Up,
}

pub(super) fn managed_refresh_steps(setup: Option<&Map<String, Value>>) -> Vec<RefreshStep> {
    match saved_mode(setup) {
        Ok(DaemonMode::Docker) => vec![RefreshStep::Pull, RefreshStep::Up],
        _ => Vec::new(),
    }
}

#[derive(Debug, Deserialize)]
struct Health {
    ok: bool,
    version: Option<String>,
}

fn compose_path() -> Result<std::path::PathBuf, CliError> {
    let path = assets::data_dir()?.join("compose.yaml");
    guard_legacy_docker_storage(&path)?;
    let parent = path.parent().unwrap();
    fs::create_dir_all(parent)
        .map_err(|error| CliError::other(format!("cannot create {}: {error}", parent.display())))?;
    let image = std::env::var("MEMENTO_DAEMON_IMAGE").ok();
    fs::write(&path, assets::render_compose(image.as_deref()))
        .map_err(|error| CliError::other(format!("cannot write {}: {error}", path.display())))?;
    Ok(path)
}

fn compose_is_legacy(contents: &str) -> bool {
    compose_has_legacy_qdrant(contents)
}

fn compose_has_legacy_qdrant(contents: &str) -> bool {
    let has_legacy_service =
        contents.contains("qdrant/qdrant") || contents.contains("MEMENTO_QDRANT_URL");
    contents.contains("qdrant_storage") || has_legacy_service
}

fn sqlite_compose_or_volume_present(compose: Option<&str>, volumes: &[String]) -> bool {
    compose.is_some_and(compose_is_sqlite_managed)
        || volumes
            .iter()
            .any(|volume| volume.ends_with("_sqlite_storage"))
}

fn contains_qdrant_volume_label(output: &str) -> bool {
    output.lines().any(|line| {
        let mut fields = line.split('\t');
        let name = fields.next().is_some_and(|name| !name.trim().is_empty());
        let labels = fields.next().is_some_and(|labels| {
            labels
                .split(',')
                .any(|label| label == "com.docker.compose.volume=qdrant_storage")
        });
        name && labels
    })
}

fn legacy_volume_names(project: &str) -> Result<Vec<String>, CliError> {
    let output = Command::new("docker")
        .args([
            "volume",
            "ls",
            "--filter",
            &format!("label=com.docker.compose.project={project}"),
            "--format",
            "{{.Name}}\t{{.Labels}}",
        ])
        .output()
        .map_err(|error| CliError::other(format!("cannot inspect Docker volumes: {error}")))?;
    if !output.status.success() {
        return Err(CliError::other(format!(
            "cannot inspect Docker volumes: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(configured_volume_names_from_labels(
        &String::from_utf8_lossy(&output.stdout),
        project,
        "qdrant_storage",
    ))
}

fn compose_is_sqlite_managed(contents: &str) -> bool {
    contents.contains("sqlite_storage")
        && contents.contains("MEMENTO_STORE: sqlite")
        && contents.contains("MEMENTO_SQLITE_PATH")
}

fn compose_uses_custom_storage(contents: &str) -> bool {
    contents.contains("MEMENTO_SQLITE_PATH")
        && !contents.contains("MEMENTO_SQLITE_PATH: /var/lib/memento/memento.db")
}

fn configured_sqlite_volume_names(project: &str, contents: &str) -> Result<Vec<String>, CliError> {
    if !compose_is_sqlite_managed(contents) {
        return Err(CliError::other(
            "SQLite volume removal requires a recognized managed SQLite compose",
        ));
    }
    let output = Command::new("docker")
        .args([
            "volume",
            "ls",
            "--filter",
            &format!("label=com.docker.compose.project={project}"),
            "--format",
            "{{.Name}}\t{{.Labels}}",
        ])
        .output()
        .map_err(|error| CliError::other(format!("cannot inspect Docker volumes: {error}")))?;
    if !output.status.success() {
        return Err(CliError::other(format!(
            "cannot inspect Docker volumes: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let expected = contents
        .lines()
        .find_map(|line| {
            let value = line.trim().strip_prefix("- sqlite_storage:")?;
            let source = value.split(':').next().unwrap_or("").trim();
            Some(if source.is_empty() {
                format!("{project}_sqlite_storage")
            } else {
                source.trim_matches('"').trim_matches('\'').to_string()
            })
        })
        .or_else(|| {
            contents
                .lines()
                .find_map(|line| line.trim().strip_prefix("sqlite_storage:"))
                .map(|_| format!("{project}_sqlite_storage"))
        })
        .ok_or_else(|| {
            CliError::other("managed SQLite compose has no recognizable sqlite_storage mapping")
        })?;
    if expected.starts_with("${") {
        return Err(CliError::other(
            "SQLite volume source is environment-derived; refusing to infer a volume name",
        ));
    }
    let volumes = configured_volume_names_from_labels(
        &String::from_utf8_lossy(&output.stdout),
        project,
        "sqlite_storage",
    )
    .into_iter()
    .filter(|name| name == &expected)
    .collect();
    Ok(volumes)
}

fn guard_legacy_docker_storage(compose: &Path) -> Result<(), CliError> {
    let compose_contents = match fs::read_to_string(compose) {
        Ok(contents) => Some(contents),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(CliError::other(format!(
                "cannot inspect managed compose {}: {error}",
                compose.display()
            )));
        }
    };
    let legacy_compose = compose_contents.as_deref().is_some_and(compose_is_legacy);
    let legacy_volume = docker_memory_exists()?;
    if legacy_compose || legacy_volume {
        return Err(CliError::other(format!(
            "legacy Docker Qdrant storage may contain memories; refusing to replace or start managed Docker configuration. Migrate first with: memento daemon migrate. Compose: {}",
            compose.display()
        )));
    }
    if compose_contents
        .as_deref()
        .is_some_and(compose_uses_custom_storage)
    {
        return Err(CliError::other(format!(
            "managed compose uses a custom SQLite path; refusing to overwrite it. Inspect {} and migrate or back up the data manually.",
            compose.display()
        )));
    }
    if compose_contents
        .as_deref()
        .is_some_and(|contents| !compose_is_sqlite_managed(contents))
    {
        return Err(CliError::other(format!(
            "managed compose exists but its storage mode is not recognized; refusing to overwrite it. Inspect {} and migrate or back up data manually.",
            compose.display()
        )));
    }
    if compose_contents.is_none() {
        let project = compose_project()?;
        let stack = docker_stack(&project, compose)?;
        if !stack.is_empty() {
            return Err(CliError::other(format!(
                "managed Docker resources exist without an inspectable compose file; refusing to create a new SQLite stack. Inspect project {project} and migrate legacy memories first if applicable."
            )));
        }
    }
    Ok(())
}

pub(super) fn legacy_docker_guard(setup: &Map<String, Value>) -> Result<bool, CliError> {
    let compose = assets::data_dir()?.join("compose.yaml");
    let compose_legacy = match fs::read_to_string(&compose) {
        Ok(contents) => compose_is_legacy(&contents),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => {
            return Err(CliError::other(format!(
                "cannot inspect managed compose {}: {error}",
                compose.display()
            )));
        }
    };
    let has_legacy = compose_legacy || docker_memory_exists()?;
    if has_legacy {
        return match saved_mode(Some(setup))? {
            DaemonMode::Docker => Ok(true),
            DaemonMode::Native => Ok(false),
            DaemonMode::External => Err(CliError::other(
                "legacy Docker Qdrant memory exists alongside an external daemon; refusing mutation. Inspect the compose file and Docker project before changing setup.",
            )),
        };
    }
    Ok(false)
}

fn docker(compose: &std::path::Path, args: &[&str], inherit: bool) -> Result<(), CliError> {
    let output = Command::new("docker")
        .arg("compose")
        .arg("-p")
        .arg(compose_project()?)
        .arg("-f")
        .arg(compose)
        .args(args)
        .stdin(Stdio::null())
        .stdout(if inherit {
            Stdio::inherit()
        } else {
            Stdio::piped()
        })
        .stderr(if inherit {
            Stdio::inherit()
        } else {
            Stdio::piped()
        })
        .output()
        .map_err(|error| {
            CliError::other(format!(
                "cannot run docker compose: {error}; install Docker with the Compose plugin"
            ))
        })?;
    if !output.status.success() {
        let details = String::from_utf8_lossy(&output.stderr).trim().to_string();
        if details.contains("docker: 'compose' is not a docker command")
            || details.contains("unknown command: docker compose")
        {
            return Err(CliError::other(
                "Docker Compose is unavailable; install Docker Compose v2",
            ));
        }
        return Err(CliError::other(format!(
            "docker compose {} failed: {}",
            args.join(" "),
            details
        )));
    }
    if !inherit {
        print!("{}", String::from_utf8_lossy(&output.stdout));
    }
    Ok(())
}

fn docker_purge_plan() -> Result<(PathBuf, Vec<String>), CliError> {
    let compose = assets::data_dir()?.join("compose.yaml");
    let contents = fs::read_to_string(&compose).map_err(|error| {
        CliError::other(format!(
            "cannot inspect managed compose {}: {error}",
            compose.display()
        ))
    })?;
    if compose_is_legacy(&contents) {
        return Err(CliError::other(
            "refusing implicit legacy Qdrant deletion; migrate first, then use memento daemon prune-docker",
        ));
    }
    if !compose_is_sqlite_managed(&contents) || compose_uses_custom_storage(&contents) {
        return Err(CliError::other(format!(
            "refusing to purge custom or unrecognized managed compose {}; inspect it first",
            compose.display()
        )));
    }
    let volumes = configured_sqlite_volume_names(&compose_project()?, &contents)?;
    Ok((compose, volumes))
}

pub(super) fn purge(cli: &Cli, mode: DaemonMode) -> Result<(), CliError> {
    let docker_plan = match mode {
        DaemonMode::Native => None,
        DaemonMode::Docker => Some(docker_purge_plan()?),
        DaemonMode::External => return Err(CliError::other("purge requires a managed daemon")),
    };
    native_down(cli)?;
    if running_pid(&state_dir()?.join("mementod.lock"))?.is_some() {
        return Err(CliError::other("native daemon is still running"));
    }
    if let Some((compose, volumes)) = docker_plan {
        docker(&compose, &["down"], true)?;
        for arguments in volume_removal_commands(&volumes) {
            let output = Command::new("docker")
                .args(&arguments)
                .output()
                .map_err(|error| CliError::other(format!("cannot run docker: {error}")))?;
            if !output.status.success() {
                return Err(CliError::other(format!(
                    "cannot remove configured Docker SQLite volume: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                )));
            }
        }
        fs::remove_file(&compose).map_err(|error| {
            CliError::other(format!("cannot remove {}: {error}", compose.display()))
        })?;
    }
    for path in native_purge_paths()? {
        remove_purge_path(&path)?;
    }
    Ok(())
}

fn health(cli: &Cli) -> Result<Option<Health>, CliError> {
    let url = crate::endpoint(&cli.url, &["health"])?;
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(3))
        .no_proxy()
        .build()
        .map_err(|error| CliError::other(format!("cannot create health client: {error}")))?;
    let mut request = client.get(url);
    if let Some(token) = &cli.token {
        request = request.bearer_auth(token);
    }
    let response = match request.send() {
        Ok(response) if response.status().is_success() => response,
        _ => return Ok(None),
    };
    let health = response
        .json::<Health>()
        .map_err(|error| CliError::other(format!("cannot parse daemon health: {error}")))?;
    Ok(health.ok.then_some(health))
}

pub(super) fn docker_available() -> bool {
    Command::new("docker")
        .args(["compose", "version"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

pub(super) fn start(cli: &Cli) -> Result<(), CliError> {
    let compose = compose_path()?;
    docker(&compose, &["up", "-d"], true)?;
    let deadline = Instant::now() + Duration::from_secs(120);
    while Instant::now() < deadline {
        if let Some(status) = health(cli)? {
            println!(
                "mementod is healthy{}",
                status
                    .version
                    .map(|version| format!(" (version {version})"))
                    .unwrap_or_default()
            );
            return Ok(());
        }
        thread::sleep(Duration::from_secs(2));
    }
    Err(CliError::other(
        "mementod did not become healthy within 120 seconds",
    ))
}

pub(super) fn pull() -> Result<(), CliError> {
    let compose = compose_path()?;
    docker(&compose, &["pull"], true)
}

pub(super) fn run(cli: &Cli, args: &DaemonArgs) -> Result<(), CliError> {
    if let DaemonCommand::Migrate {
        yes,
        keep_docker_running,
        force,
    } = &args.command
    {
        return migrate(cli, *yes, *keep_docker_running, *force);
    }
    if let DaemonCommand::PruneDocker { yes, force } = &args.command {
        return prune_docker(*yes, *force);
    }
    let setup = current_setup()?;
    let mode = saved_mode(Some(&setup))?;
    if let DaemonCommand::Ensure = &args.command {
        return ensure(cli, Duration::from_secs(120));
    }
    if mode == DaemonMode::Native {
        return match &args.command {
            DaemonCommand::Up => native_start(cli, &setup, false, Duration::from_secs(120)),
            DaemonCommand::Down => native_down(cli),
            DaemonCommand::Status => {
                let state = state_dir()?;
                match running_pid(&state.join("mementod.lock"))? {
                    Some(pid) => println!("native: running (pid {pid})"),
                    None => println!("native: stopped"),
                }
                println!(
                    "health: {}",
                    if health(cli)?.is_some() {
                        "ok"
                    } else {
                        "unavailable"
                    }
                );
                println!("idle exit: {} seconds", idle_seconds(&setup));
                Ok(())
            }
            DaemonCommand::Logs { follow } => {
                let path = state_dir()?.join("mementod.log");
                let mut command = Command::new("tail");
                if *follow {
                    command.arg("-f");
                }
                let status = command.arg(&path).status().map_err(|error| {
                    CliError::other(format!("cannot read {}: {error}", path.display()))
                })?;
                if status.success() {
                    Ok(())
                } else {
                    Err(CliError::other(format!("tail failed: {status}")))
                }
            }
            DaemonCommand::Pull => Err(CliError::other(
                "native daemon binaries are updated with memento update",
            )),
            DaemonCommand::Ensure => unreachable!(),
            DaemonCommand::Migrate { .. } | DaemonCommand::PruneDocker { .. } => unreachable!(),
        };
    }
    if mode == DaemonMode::External {
        return match &args.command {
            DaemonCommand::Status => {
                println!(
                    "external daemon health: {}",
                    if health(cli)?.is_some() {
                        "ok"
                    } else {
                        "unavailable"
                    }
                );
                Ok(())
            }
            _ => Err(CliError::other("external daemon is not managed by memento")),
        };
    }
    let compose = compose_path()?;
    match &args.command {
        DaemonCommand::Up => start(cli),
        DaemonCommand::Down => docker(&compose, &["down"], true),
        DaemonCommand::Status => {
            docker(&compose, &["ps"], true)?;
            match health(cli)? {
                Some(status) => println!(
                    "health: ok{}",
                    status
                        .version
                        .map(|version| format!(" (version {version})"))
                        .unwrap_or_default()
                ),
                None => println!("health: unavailable"),
            }
            Ok(())
        }
        DaemonCommand::Logs { follow } => {
            if *follow {
                docker(&compose, &["logs", "-f"], true)
            } else {
                docker(&compose, &["logs"], true)
            }
        }
        DaemonCommand::Pull => pull(),
        DaemonCommand::Ensure => unreachable!(),
        DaemonCommand::Migrate { .. } | DaemonCommand::PruneDocker { .. } => unreachable!(),
    }
}

pub(super) fn compose_project() -> Result<String, CliError> {
    validated_project(std::env::var("MEMENTO_COMPOSE_PROJECT").unwrap_or_else(|_| "memento".into()))
}

fn validated_project(project: String) -> Result<String, CliError> {
    if project.is_empty()
        || !project
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"_-".contains(&byte))
        || !project.as_bytes()[0].is_ascii_alphanumeric()
    {
        return Err(CliError::other("invalid MEMENTO_COMPOSE_PROJECT"));
    }
    Ok(project)
}

pub(super) fn docker_memory_exists() -> Result<bool, CliError> {
    let project = compose_project()?;
    let output = Command::new("docker")
        .args([
            "volume",
            "ls",
            "--filter",
            &format!("label=com.docker.compose.project={project}"),
            "--format",
            "{{.Name}}\t{{.Labels}}",
        ])
        .output()
        .map_err(|error| CliError::other(format!("cannot inspect Docker volumes: {error}")))?;
    if !output.status.success() {
        return Err(CliError::other(format!(
            "cannot inspect Docker volumes: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(contains_qdrant_volume_label(&String::from_utf8_lossy(
        &output.stdout,
    )))
}

fn docker_volume_description_from_labels(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        let mut fields = line.split('\t');
        let name = fields.next()?.trim();
        let labels = fields.next()?;
        if labels
            .split(',')
            .any(|label| label == "com.docker.compose.volume=sqlite_storage")
        {
            Some(format!("SQLite Docker memory volume {name}"))
        } else if labels
            .split(',')
            .any(|label| label == "com.docker.compose.volume=qdrant_storage")
        {
            Some(format!("legacy Qdrant Docker memory volume {name}"))
        } else {
            None
        }
    })
}

fn stop_legacy_stack(compose: &Path, keep_running: bool) -> Result<(), CliError> {
    if keep_running {
        docker(compose, &["stop", "mementod"], true)?;
    } else {
        docker(compose, &["stop"], true)?;
    }
    for volume in legacy_volume_names(&compose_project()?)? {
        println!("Keeping legacy Docker volume {volume} as the migration backup.");
    }
    Ok(())
}

fn restart_legacy_daemon(compose: &Path) -> Result<(), CliError> {
    docker(compose, &["up", "-d", "mementod"], true)
}

fn model_cache_dir() -> Result<PathBuf, CliError> {
    let root = std::env::var_os("XDG_CACHE_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
        .ok_or_else(|| CliError::other("HOME is required for model cache"))?;
    Ok(root.join("memento/models"))
}

fn database_paths(database: &Path) -> Vec<PathBuf> {
    ["", "-wal", "-shm"]
        .iter()
        .map(|suffix| {
            let mut path = database.as_os_str().to_os_string();
            path.push(suffix);
            PathBuf::from(path)
        })
        .collect()
}

pub(super) fn native_purge_paths() -> Result<Vec<PathBuf>, CliError> {
    Ok(purge_paths_in(
        &assets::data_dir()?,
        &state_dir()?,
        &model_cache_dir()?,
    ))
}

fn remove_purge_path(path: &Path) -> Result<(), CliError> {
    let result = if path.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    };
    match result {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(CliError::other(format!(
            "cannot remove {}: {error}",
            path.display()
        ))),
    }
}

fn purge_paths_in(data: &Path, state: &Path, model_cache: &Path) -> Vec<PathBuf> {
    let mut paths = database_paths(&data.join("memento.db"));
    if let Ok(entries) = fs::read_dir(data) {
        let mut backups = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("memento.db.bak-"))
            })
            .collect::<Vec<_>>();
        backups.sort();
        paths.extend(backups);
    }
    paths.extend([
        state.join("mementod.lock"),
        state.join("mementod.log"),
        model_cache.to_path_buf(),
    ]);
    paths
}

fn migration_command(project: &str, user: &str, cache: &Path, data: &Path, image: &str) -> Command {
    let mut command = Command::new("docker");
    command
        .args(["run", "--rm", "--network"])
        .arg(format!("{project}_default"))
        .args([
            "--user",
            user,
            "-e",
            "HOME=/tmp",
            "-e",
            "MEMENTO_EMBEDDER=candle",
            "-e",
            "FASTEMBED_CACHE_DIR=/models",
            "-v",
        ])
        .arg(format!("{}:/models", cache.display()))
        .arg("-v")
        .arg(format!("{}:/out", data.display()))
        .arg(image)
        .args([
            "migrate",
            "--qdrant-url",
            "http://qdrant:6334",
            "--to",
            "/out/memento.db",
        ]);
    command
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct DockerStack {
    containers: Vec<String>,
    networks: Vec<String>,
    volumes: Vec<String>,
    compose_file: bool,
}

impl DockerStack {
    fn is_empty(&self) -> bool {
        self.containers.is_empty()
            && self.networks.is_empty()
            && self.volumes.is_empty()
            && !self.compose_file
    }
}

fn volume_removal_commands(volume_names: &[String]) -> Vec<Vec<String>> {
    if volume_names.is_empty() {
        return Vec::new();
    }
    let mut command = vec!["volume".to_string(), "rm".to_string()];
    command.extend(volume_names.iter().cloned());
    vec![command]
}

fn legacy_prune_commands(
    mode: DaemonMode,
    legacy_compose: bool,
    legacy_volumes: Vec<String>,
    sqlite_present: bool,
    ambiguous: bool,
    force: bool,
) -> Result<Vec<Vec<String>>, CliError> {
    let volumes = confirmed_prune_volumes(
        mode,
        legacy_compose,
        legacy_volumes,
        sqlite_present,
        ambiguous,
        force,
    )?;
    Ok(volume_removal_commands(&volumes))
}

fn confirmed_prune_volumes(
    mode: DaemonMode,
    legacy_compose: bool,
    legacy_volumes: Vec<String>,
    sqlite_volume_present: bool,
    other_volumes_present: bool,
    force: bool,
) -> Result<Vec<String>, CliError> {
    if mode == DaemonMode::Docker {
        return Err(CliError::other(
            "the saved daemon mode is docker; prune-docker is legacy-only and unavailable before migration",
        ));
    }
    if sqlite_volume_present {
        return Err(CliError::other(
            "SQLite Docker storage exists; prune-docker never removes SQLite data",
        ));
    }
    if other_volumes_present {
        return Err(CliError::other(
            "Docker project contains ambiguous volumes; refusing to prune",
        ));
    }
    if !legacy_compose || legacy_volumes.is_empty() {
        return Err(CliError::other(
            "no confirmed legacy Qdrant compose and volume; refusing to prune",
        ));
    }
    if legacy_volumes
        .iter()
        .any(|volume| !volume.ends_with("_qdrant_storage"))
    {
        return Err(CliError::other(
            "legacy Qdrant volume has a custom name; refusing automatic removal",
        ));
    }
    if mode == DaemonMode::External && !force {
        return Err(CliError::other(
            "the saved daemon mode is external; use --force only after confirming the legacy volume is not live",
        ));
    }
    Ok(legacy_volumes)
}

fn docker_labeled(args: &[&str], project: &str, format: &str) -> Result<Vec<String>, CliError> {
    let output = Command::new("docker")
        .args(args)
        .arg("--filter")
        .arg(format!("label=com.docker.compose.project={project}"))
        .args(["--format", format])
        .output()
        .map_err(|error| CliError::other(format!("cannot run docker: {error}")))?;
    if !output.status.success() {
        return Err(CliError::other(format!(
            "docker {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(String::from)
        .collect())
}

fn docker_stack(project: &str, compose: &Path) -> Result<DockerStack, CliError> {
    let volume_output = Command::new("docker")
        .args([
            "volume",
            "ls",
            "--filter",
            &format!("label=com.docker.compose.project={project}"),
            "--format",
            "{{.Name}}\t{{.Labels}}",
        ])
        .output()
        .map_err(|error| CliError::other(format!("cannot inspect Docker volumes: {error}")))?;
    if !volume_output.status.success() {
        return Err(CliError::other(format!(
            "cannot inspect Docker volumes: {}",
            String::from_utf8_lossy(&volume_output.stderr).trim()
        )));
    }
    let volumes = String::from_utf8_lossy(&volume_output.stdout)
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let name = fields.next()?.trim();
            let labels = fields.next()?;
            let is_managed = labels
                .split(',')
                .any(|label| label == format!("com.docker.compose.project={project}"));
            (is_managed && !name.is_empty()).then(|| name.to_string())
        })
        .collect();
    Ok(DockerStack {
        containers: docker_labeled(&["ps", "-a"], project, "{{.Names}}")?,
        networks: docker_labeled(&["network", "ls"], project, "{{.Name}}")?,
        volumes,
        compose_file: compose.is_file(),
    })
}

fn configured_volume_names_from_labels(
    output: &str,
    project: &str,
    logical_volume: &str,
) -> Vec<String> {
    output
        .lines()
        .filter_map(|line| {
            let mut fields = line.split('\t');
            let name = fields.next()?.trim();
            let labels = fields.next()?;
            let expected_project = format!("com.docker.compose.project={project}");
            let expected_volume = format!("com.docker.compose.volume={logical_volume}");
            let matching_labels = labels.split(',').any(|label| label == expected_project)
                && labels.split(',').any(|label| label == expected_volume);
            (matching_labels && !name.is_empty()).then(|| name.to_string())
        })
        .collect()
}

#[cfg(test)]
fn volume_size_from_json(output: &str, volume: &str) -> Option<String> {
    let report: Value = serde_json::from_str(output.trim()).ok()?;
    report
        .get("Volumes")?
        .as_array()?
        .iter()
        .find(|entry| entry.get("Name").and_then(Value::as_str) == Some(volume))?
        .get("Size")?
        .as_str()
        .filter(|size| !size.is_empty() && *size != "N/A")
        .map(String::from)
}

fn legacy_volume_preview(volumes: &[String]) -> Vec<String> {
    volumes
        .iter()
        .map(|volume| format!("legacy Qdrant backup volume {volume}"))
        .collect()
}

fn prune_docker(yes: bool, force: bool) -> Result<(), CliError> {
    let setup = current_setup()?;
    let mode = saved_mode(Some(&setup))?;
    if mode == DaemonMode::Docker {
        return Err(CliError::other(
            "the saved daemon mode is docker; prune-docker is unavailable until migration",
        ));
    }
    let project = compose_project()?;
    let compose = assets::data_dir()?.join("compose.yaml");
    let all_project_volumes = docker_stack(&project, &compose)?.volumes;
    let volumes = legacy_volume_names(&project)?;
    let compose_contents = match fs::read_to_string(&compose) {
        Ok(contents) => Some(contents),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(CliError::other(format!(
                "cannot inspect legacy compose {}: {error}",
                compose.display()
            )));
        }
    };
    let legacy_compose = compose_contents
        .as_deref()
        .is_some_and(compose_has_legacy_qdrant)
        && !volumes.is_empty();
    let sqlite_volume_present =
        sqlite_compose_or_volume_present(compose_contents.as_deref(), &all_project_volumes);
    let other_volumes_present = all_project_volumes
        .iter()
        .any(|name| !volumes.contains(name) && !name.ends_with("_sqlite_storage"));
    let legacy_volume_names = volumes.clone();
    let volume_commands = legacy_prune_commands(
        mode,
        legacy_compose,
        volumes,
        sqlite_volume_present,
        other_volumes_present,
        force,
    )?;
    if volume_commands.is_empty() {
        return Err(CliError::other("confirmed legacy prune target is empty"));
    }
    println!(
        "Docker project {project}: remove the legacy Compose stack and its backup (SQLite data is not touched):"
    );
    println!("  file {}", compose.display());
    for line in legacy_volume_preview(&legacy_volume_names) {
        println!("  {line}");
    }
    if !yes {
        if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
            return Err(CliError::other(
                "prune-docker requires confirmation or --yes",
            ));
        }
        if !dialoguer::Confirm::new()
            .with_prompt("Delete the Docker backup?")
            .default(false)
            .interact()
            .map_err(|error| CliError::other(format!("prune prompt failed: {error}")))?
        {
            return Err(CliError::other("prune cancelled"));
        }
    }
    docker(&compose, &["down"], true)?;
    for arguments in volume_commands {
        let output = Command::new("docker")
            .args(&arguments)
            .output()
            .map_err(|error| CliError::other(format!("cannot run docker: {error}")))?;
        if !output.status.success() {
            return Err(CliError::other(format!(
                "docker {} failed: {}",
                arguments.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
    }
    fs::remove_file(&compose).map_err(|error| {
        CliError::other(format!("cannot remove {}: {error}", compose.display()))
    })?;
    println!("Docker backup deleted.");
    Ok(())
}

pub(super) fn native_database_path() -> Result<PathBuf, CliError> {
    Ok(assets::data_dir()?.join("memento.db"))
}

pub(super) fn native_memory_count(cli: &Cli, mode: DaemonMode) -> Option<u64> {
    if mode != DaemonMode::Native || !native_database_path().ok()?.is_file() {
        return None;
    }
    ensure(cli, Duration::from_secs(120)).ok()?;
    stats(cli).ok()
}

pub(super) fn docker_memory_description() -> Result<Option<String>, CliError> {
    let project = compose_project()?;
    let volumes = docker_labeled(&["volume", "ls"], &project, "{{.Name}}\t{{.Labels}}")?;
    Ok(docker_volume_description_from_labels(&volumes.join("\n")))
}

pub(super) fn docker_purge_preview() -> Result<Option<String>, CliError> {
    let (_, volumes) = docker_purge_plan()?;
    Ok((!volumes.is_empty()).then(|| format!("Docker SQLite volume {}", volumes.join(", "))))
}

fn migration_prune_hint() -> &'static str {
    "Delete the Docker backup later with: memento daemon prune-docker"
}

fn identity() -> Result<String, CliError> {
    let get = |flag| -> Result<String, CliError> {
        let output = Command::new("id")
            .arg(flag)
            .output()
            .map_err(|error| CliError::other(format!("cannot determine user identity: {error}")))?;
        if !output.status.success() {
            return Err(CliError::other("cannot determine user identity"));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    };
    Ok(format!("{}:{}", get("-u")?, get("-g")?))
}

fn stats(cli: &Cli) -> Result<u64, CliError> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(10))
        .no_proxy()
        .build()
        .map_err(|error| CliError::other(format!("cannot create stats client: {error}")))?;
    let mut request = client.get(crate::endpoint(&cli.url, &["v1", "stats"])?);
    if let Some(token) = &cli.token {
        request = request.bearer_auth(token);
    }
    let response = request
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .map_err(|error| CliError::request(error, &cli.url))?;
    let value: Value = response
        .json()
        .map_err(|error| CliError::other(format!("cannot parse daemon stats: {error}")))?;
    value
        .get("total")
        .and_then(Value::as_u64)
        .ok_or_else(|| CliError::other("daemon stats has no total"))
}

fn backup_database(database: &Path, force: bool) -> Result<Vec<(PathBuf, PathBuf)>, CliError> {
    let paths = database_paths(database);
    if paths.iter().any(|path| path.exists()) && !force {
        return Err(CliError::other(
            "native database or sidecars already exist; use --force to back them up",
        ));
    }
    let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%S%.fZ");
    let mut backup = Vec::new();
    for (index, original) in paths.iter().enumerate() {
        if !original.exists() {
            continue;
        }
        let mut name = OsString::from(database.as_os_str());
        name.push(format!(".bak-{stamp}"));
        name.push(["", "-wal", "-shm"][index]);
        let destination = PathBuf::from(name);
        if destination.exists() {
            restore_database(&backup)?;
            return Err(CliError::other(format!(
                "backup already exists: {}",
                destination.display()
            )));
        }
        if let Err(error) = fs::rename(original, &destination) {
            restore_database(&backup)?;
            return Err(CliError::other(format!(
                "cannot back up {}: {error}",
                original.display()
            )));
        }
        backup.push((original.clone(), destination));
    }
    Ok(backup)
}

fn restore_database(backup: &[(PathBuf, PathBuf)]) -> Result<(), CliError> {
    for (original, saved) in backup.iter().rev() {
        fs::rename(saved, original).map_err(|error| {
            CliError::other(format!(
                "cannot restore {} from {}: {error}",
                original.display(),
                saved.display()
            ))
        })?;
    }
    Ok(())
}

fn remove_database(database: &Path) -> Result<(), CliError> {
    for path in database_paths(database) {
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(CliError::other(format!(
                    "cannot remove {}: {error}",
                    path.display()
                )));
            }
        }
    }
    Ok(())
}

pub(super) fn offer_migration(cli: &Cli) -> Result<bool, CliError> {
    let setup = current_setup()?;
    if saved_mode(Some(&setup))? == DaemonMode::Native || !docker_memory_exists()? {
        return Ok(false);
    }
    if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        eprintln!("Docker memory found; run memento daemon migrate");
        return Ok(false);
    }
    let count = stats(cli)
        .ok()
        .map(|count| format!("{count} "))
        .unwrap_or_default();
    if dialoguer::Confirm::new()
        .with_prompt(format!(
            "Move your {count}memories from Docker to the native daemon?"
        ))
        .default(true)
        .interact()
        .map_err(|error| CliError::other(format!("migration prompt failed: {error}")))?
    {
        migrate(cli, true, false, false)?;
        return Ok(true);
    }
    Ok(false)
}

fn migrate(cli: &Cli, yes: bool, keep_docker_running: bool, force: bool) -> Result<(), CliError> {
    if !docker_memory_exists()? {
        return Err(CliError::other("no Docker Qdrant volume found"));
    }
    let project = compose_project()?;
    let setup = current_setup()?;
    if setup.is_empty() {
        return Err(CliError::other("migration requires a saved setup"));
    }
    let compose = assets::data_dir()?.join("compose.yaml");
    if !compose.is_file() {
        return Err(CliError::other(format!(
            "compose file missing: {}",
            compose.display()
        )));
    }
    let legacy_compose = fs::read_to_string(&compose).map_err(|error| {
        CliError::other(format!(
            "cannot inspect legacy compose {}: {error}",
            compose.display()
        ))
    })?;
    if !compose_is_legacy(&legacy_compose) {
        return Err(CliError::other(format!(
            "Qdrant volume exists but managed compose is not a recognized legacy stack; refusing migration. Inspect {} and the Docker project before proceeding.",
            compose.display()
        )));
    }
    let database = assets::data_dir()?.join("memento.db");
    if std::env::var_os("MEMENTO_SQLITE_PATH").is_some() {
        return Err(CliError::other(
            "unset MEMENTO_SQLITE_PATH before migration; custom native paths are not supported",
        ));
    }
    if database_paths(&database).iter().any(|path| path.exists()) && !force {
        return Err(CliError::other(
            "native database or sidecars already exist; use --force to back them up",
        ));
    }
    println!("Qdrant volume found in Docker project {project}");
    println!(
        "Migration re-embeds all memories and may take several minutes; the first model download is about 133 MB."
    );
    if !yes {
        if !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
            return Err(CliError::other("migration requires confirmation or --yes"));
        }
        if !dialoguer::Confirm::new()
            .with_prompt("Stop the daemons and migrate?")
            .default(true)
            .interact()
            .map_err(|error| CliError::other(format!("migration prompt failed: {error}")))?
        {
            return Err(CliError::other("migration cancelled"));
        }
    }
    let cache = model_cache_dir()?;
    fs::create_dir_all(&cache)
        .map_err(|error| CliError::other(format!("cannot create {}: {error}", cache.display())))?;
    fs::create_dir_all(database.parent().unwrap())
        .map_err(|error| CliError::other(format!("cannot create data directory: {error}")))?;
    let old_receipt = crate::receipt::read().map_err(CliError::other)?;
    let running_native = running_pid(&state_dir()?.join("mementod.lock"))?.is_some();
    if running_native {
        native_down(cli)?;
    }
    let source_count = if running_native {
        None
    } else {
        stats(cli).ok()
    };
    stop_legacy_stack(&compose, true)?;
    let backup = match backup_database(&database, force) {
        Ok(backup) => backup,
        Err(error) => {
            let _ = restart_legacy_daemon(&compose);
            return Err(error);
        }
    };
    let result = (|| {
        let image_override = std::env::var("MEMENTO_MIGRATION_IMAGE").ok();
        let mut command = migration_command(
            &project,
            &identity()?,
            &cache,
            database.parent().unwrap(),
            assets::migration_image(image_override.as_deref()),
        );
        command.stdout(Stdio::piped());
        let mut child = command
            .spawn()
            .map_err(|error| CliError::other(format!("cannot run migration container: {error}")))?;
        let mut report = String::new();
        use std::io::Read;
        child
            .stdout
            .take()
            .ok_or_else(|| CliError::other("migration output unavailable"))?
            .read_to_string(&mut report)
            .map_err(|error| CliError::other(format!("cannot read migration report: {error}")))?;
        print!("{report}");
        let status = child
            .wait()
            .map_err(|error| CliError::other(format!("cannot wait for migration: {error}")))?;
        if !status.success() {
            return Err(CliError::other(format!(
                "migration container failed: {status}"
            )));
        }
        let reported_count = migration_report_count(&report)?;
        let mut native_setup = setup.clone();
        native_setup.insert("daemon_mode".into(), Value::String("native".into()));
        native_setup.insert("managed_daemon".into(), Value::Bool(false));
        native_start(cli, &native_setup, false, Duration::from_secs(120))?;
        let migrated_count = stats(cli)?;
        if reported_count != migrated_count {
            return Err(CliError::other(format!(
                "segment count mismatch: migrated {reported_count} native {migrated_count}"
            )));
        }
        if source_count.is_some_and(|count| count != migrated_count) {
            return Err(CliError::other(format!(
                "segment count mismatch: source {} native {migrated_count}",
                source_count.unwrap()
            )));
        }
        if !keep_docker_running {
            stop_legacy_stack(&compose, false)?;
        }
        crate::receipt::merge_setup(Value::Object(native_setup.clone()))
            .map_err(CliError::other)?;
        crate::setup::reapply_native_opencode(cli, &native_setup)?;
        println!(
            "Migrated {migrated_count} memories. Qdrant volume {project}_qdrant_storage remains as a backup."
        );
        println!("{}", migration_prune_hint());
        if let Some((_, path)) = backup.first() {
            println!("Previous native database backup: {}", path.display());
        }
        Ok(())
    })();
    if let Err(error) = result {
        let mut rollback_errors = Vec::new();
        if let Err(failure) = native_down(cli) {
            rollback_errors.push(failure.message);
        }
        if running_pid(&state_dir()?.join("mementod.lock"))?.is_none() {
            if let Err(failure) = remove_database(&database) {
                rollback_errors.push(failure.message);
            }
            if let Err(failure) = restore_database(&backup) {
                rollback_errors.push(failure.message);
            }
        } else {
            rollback_errors.push("native lock still held; database backup was not restored".into());
        }
        if let Err(failure) = crate::receipt::write(old_receipt) {
            rollback_errors.push(failure);
        }
        if let Err(failure) = restart_legacy_daemon(&compose) {
            rollback_errors.push(failure.message);
        }
        return Err(CliError::other(format!(
            "migration failed: {}; rollback: {}",
            error.message,
            if rollback_errors.is_empty() {
                "Docker restarted and native data restored".into()
            } else {
                rollback_errors.join("; ")
            }
        )));
    }
    Ok(())
}

fn migration_report_count(report: &str) -> Result<u64, CliError> {
    report
        .lines()
        .find_map(|line| line.trim().strip_prefix("segments:")?.trim().parse().ok())
        .ok_or_else(|| CliError::other("migration report does not contain a segment count"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_autostart_requires_configured_origin() {
        use clap::Parser;

        let default = Map::new();
        let configured = serde_json::json!({"daemon_url": "http://127.0.0.1:17681/"});
        let configured = configured.as_object().unwrap();
        let check = |url: &str, setup: &Map<String, Value>| {
            let cli = Cli::try_parse_from(["memento", "--url", url, "health"]).unwrap();
            require_configured_native_url(&cli, setup).is_ok()
        };
        assert!(check("http://127.0.0.1:7377/", &default));
        assert!(check("http://127.0.0.1:17681", configured));
        assert!(!check("http://127.0.0.1:17681", &default));
        assert!(!check("http://127.0.0.2:17681", configured));
        assert!(!check("http://localhost:17681", configured));
        assert!(!check("https://127.0.0.1:17681", configured));
        assert!(!check("http://127.0.0.1:17681/path", configured));
        assert!(!check(
            "http://127.0.0.1:7377",
            serde_json::json!({"daemon_url": 7}).as_object().unwrap()
        ));
    }

    #[test]
    fn migration_container_arguments_are_exact() {
        let command = migration_command(
            "memento-migtest",
            "123:456",
            Path::new("/cache"),
            Path::new("/data"),
            "image:test",
        );
        let args = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert_eq!(
            args,
            [
                "run",
                "--rm",
                "--network",
                "memento-migtest_default",
                "--user",
                "123:456",
                "-e",
                "HOME=/tmp",
                "-e",
                "MEMENTO_EMBEDDER=candle",
                "-e",
                "FASTEMBED_CACHE_DIR=/models",
                "-v",
                "/cache:/models",
                "-v",
                "/data:/out",
                "image:test",
                "migrate",
                "--qdrant-url",
                "http://qdrant:6334",
                "--to",
                "/out/memento.db"
            ]
        );
    }

    #[test]
    fn migration_uses_released_legacy_image_argument() {
        assert_eq!(
            assets::migration_image(None),
            "ghcr.io/luckynee/mementod:0.5.0"
        );
        let command = migration_command(
            "memento-migtest",
            "123:456",
            Path::new("/cache"),
            Path::new("/data"),
            assets::migration_image(None),
        );
        let args = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert!(args.contains(&"ghcr.io/luckynee/mementod:0.5.0".into()));
    }

    #[test]
    fn prune_refuses_live_sqlite_docker_mode_and_ambiguous_storage() {
        assert!(
            confirmed_prune_volumes(
                DaemonMode::Docker,
                true,
                vec!["memento_qdrant_storage".into()],
                false,
                false,
                true,
            )
            .is_err()
        );
        assert!(
            confirmed_prune_volumes(
                DaemonMode::Native,
                true,
                vec!["memento_qdrant_storage".into()],
                true,
                false,
                true,
            )
            .is_err()
        );
        assert!(
            confirmed_prune_volumes(
                DaemonMode::Native,
                true,
                vec!["memento_qdrant_storage".into()],
                false,
                true,
                true,
            )
            .is_err()
        );
        assert!(
            confirmed_prune_volumes(
                DaemonMode::Native,
                true,
                vec!["custom-legacy-volume".into()],
                false,
                false,
                true,
            )
            .is_err()
        );
        assert!(
            confirmed_prune_volumes(
                DaemonMode::External,
                true,
                vec!["memento_qdrant_storage".into()],
                false,
                false,
                false,
            )
            .is_err()
        );
        assert_eq!(
            confirmed_prune_volumes(
                DaemonMode::External,
                true,
                vec!["memento_qdrant_storage".into()],
                false,
                false,
                true,
            )
            .unwrap(),
            ["memento_qdrant_storage"]
        );
    }

    #[test]
    fn legacy_prune_commands_refuse_sqlite_and_do_not_include_other_project_volumes() {
        assert!(
            legacy_prune_commands(
                DaemonMode::Native,
                true,
                vec!["memento_qdrant_storage".into()],
                true,
                false,
                true,
            )
            .is_err()
        );
        assert_eq!(
            legacy_prune_commands(
                DaemonMode::Native,
                true,
                vec!["memento_qdrant_storage".into()],
                false,
                false,
                false,
            )
            .unwrap(),
            vec![vec![
                "volume".to_string(),
                "rm".to_string(),
                "memento_qdrant_storage".to_string()
            ]]
        );
    }

    #[test]
    fn sqlite_volume_prune_refusal_applies_to_native_and_external_even_with_force() {
        assert!(
            confirmed_prune_volumes(
                DaemonMode::Native,
                true,
                vec!["memento_qdrant_storage".into()],
                true,
                false,
                true,
            )
            .is_err()
        );
        assert!(
            confirmed_prune_volumes(
                DaemonMode::External,
                true,
                vec!["memento_qdrant_storage".into()],
                true,
                false,
                true,
            )
            .is_err()
        );
    }

    #[test]
    fn prune_volume_selection_refuses_sqlite_live_and_unknown_volumes() {
        assert!(
            confirmed_prune_volumes(
                DaemonMode::Native,
                true,
                vec!["memento_qdrant_storage".into()],
                true,
                false,
                true,
            )
            .is_err()
        );
        assert!(
            confirmed_prune_volumes(DaemonMode::Native, false, vec![], false, true, true,).is_err()
        );
        assert!(
            confirmed_prune_volumes(
                DaemonMode::Docker,
                true,
                vec!["memento_qdrant_storage".into()],
                false,
                false,
                true,
            )
            .is_err()
        );
        assert_eq!(
            confirmed_prune_volumes(
                DaemonMode::Native,
                true,
                vec!["memento_qdrant_storage".into()],
                false,
                false,
                false,
            )
            .unwrap(),
            ["memento_qdrant_storage"]
        );
    }

    #[test]
    fn legacy_compose_is_refused_but_current_sqlite_compose_is_not() {
        assert!(compose_is_legacy(
            "services:\n  qdrant:\n    image: qdrant/qdrant:v1.20.2\nvolumes:\n  qdrant_storage:\n"
        ));
        assert!(!compose_is_legacy(
            "services:\n  mementod:\n    environment:\n      MEMENTO_STORE: sqlite\n      MEMENTO_SQLITE_PATH: /var/lib/memento/memento.db\nvolumes:\n  sqlite_storage:\n"
        ));
        assert!(compose_is_sqlite_managed(
            "MEMENTO_STORE: sqlite\nMEMENTO_SQLITE_PATH: /var/lib/memento/memento.db\nsqlite_storage"
        ));
        assert!(compose_uses_custom_storage(
            "MEMENTO_STORE: sqlite\nMEMENTO_SQLITE_PATH: /custom/memento.db\nsqlite_storage"
        ));
        assert_eq!(
            docker_volume_description_from_labels(
                "project-custom\tcom.docker.compose.project=memento,com.docker.compose.volume=sqlite_storage"
            ),
            Some("SQLite Docker memory volume project-custom".into())
        );
        assert!(sqlite_compose_or_volume_present(
            None,
            &["memento_sqlite_storage".into()]
        ));
        assert!(sqlite_compose_or_volume_present(
            Some("MEMENTO_STORE: sqlite\nMEMENTO_SQLITE_PATH: /db\nsqlite_storage"),
            &[]
        ));
        assert!(contains_qdrant_volume_label(
            "named-volume\tcom.docker.compose.project=memento,com.docker.compose.volume=qdrant_storage"
        ));
    }

    #[test]
    fn sqlite_data_preview_is_not_a_filesystem_path() {
        let description = docker_volume_description_from_labels(
            "memento_sqlite_storage\tcom.docker.compose.project=memento,com.docker.compose.volume=sqlite_storage",
        )
        .unwrap();
        assert_eq!(
            description,
            "SQLite Docker memory volume memento_sqlite_storage"
        );
        assert!(Path::new(&description).is_relative());
    }

    #[test]
    fn forced_backup_and_failed_migration_restore_sidecars() {
        let dir = tempfile::tempdir().unwrap();
        let database = dir.path().join("memento.db");
        let paths = database_paths(&database);
        for (index, path) in paths.iter().enumerate() {
            fs::write(path, index.to_string()).unwrap();
        }
        assert!(backup_database(&database, false).is_err());
        let backup = backup_database(&database, true).unwrap();
        assert_eq!(backup.len(), 3);
        fs::write(&database, "partial").unwrap();
        remove_database(&database).unwrap();
        restore_database(&backup).unwrap();
        for (index, path) in paths.iter().enumerate() {
            assert_eq!(fs::read_to_string(path).unwrap(), index.to_string());
        }
    }

    #[test]
    fn compose_project_validation_accepts_override_and_rejects_bad_names() {
        assert_eq!(
            validated_project("memento-migtest".into()).unwrap(),
            "memento-migtest"
        );
        assert!(validated_project("".into()).is_err());
        assert!(validated_project("Bad Name".into()).is_err());
        assert!(validated_project("-lead".into()).is_err());
    }

    #[test]
    fn purge_paths_include_database_sidecars_backups_state_and_model_cache() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("memento.db.bak-20260101T000000Z"), "x").unwrap();
        fs::write(data.join("unrelated.txt"), "x").unwrap();
        let paths = purge_paths_in(&data, &dir.path().join("state"), &dir.path().join("models"));
        let names = paths
            .iter()
            .map(|path| path.strip_prefix(dir.path()).unwrap().display().to_string())
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            [
                "data/memento.db",
                "data/memento.db-wal",
                "data/memento.db-shm",
                "data/memento.db.bak-20260101T000000Z",
                "state/mementod.lock",
                "state/mementod.log",
                "models"
            ]
        );
    }

    #[test]
    fn native_purge_path_selection_has_no_docker_resource_query() {
        let temporary = tempfile::tempdir().unwrap();
        let paths = purge_paths_in(
            &temporary.path().join("data"),
            &temporary.path().join("state"),
            &temporary.path().join("models"),
        );
        assert!(paths.iter().all(|path| {
            !path.to_string_lossy().starts_with("Docker volume ")
                && !path.to_string_lossy().contains("sqlite_storage")
        }));
    }

    #[test]
    fn native_mode_purge_selection_returns_only_local_filesystem_paths() {
        let paths = native_purge_paths().unwrap();
        assert!(paths.iter().all(|path| {
            path.is_absolute()
                && !path.to_string_lossy().contains("Docker volume")
                && !path.to_string_lossy().contains("sqlite_storage")
        }));
    }

    #[test]
    fn empty_stack_has_nothing_to_prune() {
        let stack = DockerStack::default();
        assert!(stack.is_empty());
        assert!(
            !DockerStack {
                compose_file: true,
                ..DockerStack::default()
            }
            .is_empty()
        );
    }

    #[test]
    fn native_purge_path_list_contains_no_docker_volume_descriptors() {
        let temporary = tempfile::tempdir().unwrap();
        let paths = purge_paths_in(
            &temporary.path().join("data"),
            &temporary.path().join("state"),
            &temporary.path().join("models"),
        );
        assert!(paths.iter().all(|path| {
            !path.to_string_lossy().contains("Docker volume")
                && !path.to_string_lossy().contains("_sqlite_storage")
        }));
    }

    #[test]
    fn legacy_prune_preview_names_only_selected_legacy_volume() {
        assert_eq!(
            legacy_volume_preview(&["memento_qdrant_storage".into()]),
            ["legacy Qdrant backup volume memento_qdrant_storage"]
        );
    }

    #[test]
    fn volume_size_matches_exact_name_in_captured_docker_output() {
        let output = r#"{"Volumes":[{"Availability":"N/A","Driver":"local","Group":"N/A","Labels":"com.docker.compose.project=opensuse-build-service,com.docker.compose.volume=obs-build-root","Links":"1","Mountpoint":"/var/lib/docker/volumes/opensuse-build-service_obs-build-root/_data","Name":"opensuse-build-service_obs-build-root","Scope":"local","Size":"12.7GB","Status":"N/A"},{"Availability":"N/A","Driver":"local","Group":"N/A","Labels":"com.docker.compose.project=memento-prunetest,com.docker.compose.volume=qdrant_storage","Links":"1","Mountpoint":"/var/lib/docker/volumes/memento-prunetest_qdrant_storage/_data","Name":"memento-prunetest_qdrant_storage","Scope":"local","Size":"2.472GB","Status":"N/A"}]}"#;
        assert_eq!(
            volume_size_from_json(output, "memento-prunetest_qdrant_storage").as_deref(),
            Some("2.472GB")
        );
        assert_eq!(volume_size_from_json(output, "memento-prunetest"), None);
        assert_eq!(volume_size_from_json("not json", "x"), None);
    }

    #[test]
    fn migration_hint_points_at_prune_docker_not_purge() {
        let hint = migration_prune_hint();
        assert!(hint.ends_with("memento daemon prune-docker"));
        assert!(!hint.contains("purge"));
    }

    #[test]
    fn migration_report_requires_count() {
        assert_eq!(
            migration_report_count("segments: 20\nsessions: 1\n").unwrap(),
            20
        );
        assert!(migration_report_count("sessions: 1").is_err());
    }

    #[test]
    fn refresh_steps_depend_only_on_saved_managed_daemon_choice() {
        let setup = serde_json::json!({"managed_daemon": true});
        assert_eq!(
            managed_refresh_steps(setup.as_object()),
            vec![RefreshStep::Pull, RefreshStep::Up]
        );
        for setup in [
            serde_json::json!({"managed_daemon": false}),
            serde_json::json!({}),
        ] {
            assert!(managed_refresh_steps(setup.as_object()).is_empty());
        }
        assert!(managed_refresh_steps(None).is_empty());
    }

    #[test]
    fn legacy_setup_modes_and_explicit_mode_precedence() {
        for (value, expected) in [
            (
                serde_json::json!({"managed_daemon": true}),
                DaemonMode::Docker,
            ),
            (
                serde_json::json!({"managed_daemon": false}),
                DaemonMode::External,
            ),
            (
                serde_json::json!({"managed_daemon": true, "daemon_mode": "native"}),
                DaemonMode::Native,
            ),
        ] {
            assert_eq!(saved_mode(value.as_object()).unwrap(), expected);
        }
    }

    #[cfg(unix)]
    #[test]
    fn binary_discovery_prefers_override_then_sibling_then_path() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let sibling_dir = temp.path().join("sibling");
        let path_dir = temp.path().join("path");
        fs::create_dir_all(&sibling_dir).unwrap();
        fs::create_dir_all(&path_dir).unwrap();
        let sibling = sibling_dir.join("mementod");
        let from_path = path_dir.join("mementod");
        let override_path = temp.path().join("custom");
        for path in [&sibling, &from_path, &override_path] {
            fs::write(path, "").unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let executable = sibling_dir.join("memento");
        assert_eq!(
            discover_binary(
                Some(override_path.clone()),
                &executable,
                std::slice::from_ref(&path_dir)
            )
            .unwrap(),
            override_path
        );
        assert_eq!(
            discover_binary(None, &executable, std::slice::from_ref(&path_dir)).unwrap(),
            sibling
        );
        fs::remove_file(sibling).unwrap();
        assert_eq!(
            discover_binary(None, &executable, &[path_dir]).unwrap(),
            from_path
        );
    }
}
