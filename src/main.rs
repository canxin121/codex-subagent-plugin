use anyhow::{anyhow, bail, Context, Result};
use clap::{ArgAction, Args, Parser, Subcommand, ValueEnum};
use serde::Serialize;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{Mutex, Semaphore};
use tokio::task::JoinSet;
use toml_edit::DocumentMut;

const SKILL_NAME: &str = "codex-subagent-plugin";
const BIN_NAME: &str = "codex-subagent-plugin";
const SKILL_MD: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/skill/codex-subagent-plugin/SKILL.md"
));
const SAFE_CONFIG_NAME: &str = "config.toml";
const GRACEFUL_SHUTDOWN_DELAY_MS: u64 = 300;
const DEFAULT_HEARTBEAT_SECS: u64 = 30;

#[derive(Parser, Debug)]
#[command(name = "codex-subagent-plugin")]
#[command(about = "Spawn Codex subagents with two simple modes", long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Start new Codex subagents
    Run(RunArgs),
    /// Resume existing Codex sessions
    Resume(ResumeArgs),
    /// Install the skill and seed a safe config
    Install(InstallArgs),
    /// Remove an installed skill
    Uninstall(UninstallArgs),
}

#[derive(Args, Debug, Clone)]
struct RunArgs {
    /// Task text. Repeat for multiple tasks.
    #[arg(short = 't', long = "task", action = ArgAction::Append)]
    tasks: Vec<String>,
    /// Per-task sandbox (order matches tasks). Optional; defaults to read-only.
    #[arg(short = 'T', long = "task-sandbox-mode", value_enum, action = ArgAction::Append)]
    task_sandbox_modes: Vec<Mode>,
    /// Per-task working directory (order matches tasks). Required for each task.
    #[arg(short = 'd', long = "task-cd", action = ArgAction::Append)]
    task_cds: Vec<PathBuf>,
    /// Max parallel subagents. Defaults to task count.
    #[arg(short = 'p', long = "parallel")]
    parallel: Option<usize>,
    /// Heartbeat interval in seconds (stderr). Set 0 to disable.
    #[arg(long = "heartbeat-secs", default_value_t = DEFAULT_HEARTBEAT_SECS)]
    heartbeat_secs: u64,
}

#[derive(Args, Debug, Clone)]
struct ResumeArgs {
    /// Task text. Repeat for multiple tasks.
    #[arg(short = 't', long = "task", action = ArgAction::Append)]
    tasks: Vec<String>,
    /// Per-task sandbox (order matches tasks). Optional; defaults to read-only.
    #[arg(short = 'T', long = "task-sandbox-mode", value_enum, action = ArgAction::Append)]
    task_sandbox_modes: Vec<Mode>,
    /// Session id(s) to resume. Repeat for multiple tasks.
    #[arg(short = 's', long = "session", action = ArgAction::Append)]
    sessions: Vec<String>,
    /// Max parallel subagents. Defaults to task count.
    #[arg(short = 'p', long = "parallel")]
    parallel: Option<usize>,
    /// Heartbeat interval in seconds (stderr). Set 0 to disable.
    #[arg(long = "heartbeat-secs", default_value_t = DEFAULT_HEARTBEAT_SECS)]
    heartbeat_secs: u64,
}

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Mode {
    #[value(name = "read-only")]
    ReadOnly,
    #[value(name = "workspace-write")]
    WorkspaceWrite,
}

impl Mode {
    fn sandbox(self) -> &'static str {
        match self {
            Mode::ReadOnly => "read-only",
            Mode::WorkspaceWrite => "workspace-write",
        }
    }
}

#[derive(ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
enum InstallScope {
    User,
    Project,
}

#[derive(Args, Debug, Clone)]
struct InstallArgs {
    /// Installation scope (default: user)
    #[arg(short = 's', long, value_enum, default_value_t = InstallScope::User)]
    scope: InstallScope,
    /// Custom skills root (overrides scope defaults)
    #[arg(short = 't', long)]
    target: Option<PathBuf>,
}

#[derive(Args, Debug, Clone)]
struct UninstallArgs {
    /// Installation scope (default: user)
    #[arg(short = 's', long, value_enum, default_value_t = InstallScope::User)]
    scope: InstallScope,
    /// Custom skills root (overrides scope defaults)
    #[arg(short = 't', long)]
    target: Option<PathBuf>,
}

#[derive(Clone)]
struct TaskSpec {
    task: String,
    session: Option<String>,
    cd: Option<PathBuf>,
    mode: Mode,
    codex_home: PathBuf,
}

#[derive(Serialize)]
struct Output {
    success: bool,
    results: Vec<TaskOutput>,
}

#[derive(Serialize)]
struct TaskOutput {
    task: String,
    success: bool,
    #[serde(rename = "SESSION_ID", skip_serializing_if = "Option::is_none")]
    session_id: Option<String>,
    agent_messages: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Commands::Run(args) => run_command(args).await,
        Commands::Resume(args) => resume_command(args).await,
        Commands::Install(args) => install_skill(args),
        Commands::Uninstall(args) => uninstall_skill(args),
    }
}

async fn run_command(args: RunArgs) -> Result<()> {
    let tasks = collect_tasks(&args.tasks)?;
    if tasks.is_empty() {
        bail!("no tasks provided");
    }

    let sessions = vec![None; tasks.len()];
    let task_modes = map_task_modes(&tasks, &args.task_sandbox_modes)?;
    let task_cds = map_task_cds(&tasks, &args.task_cds, None)?;

    let parallel = args.parallel.unwrap_or(tasks.len().max(1));
    if parallel == 0 {
        bail!("--parallel must be at least 1");
    }

    let codex_home = CodexHomeFactory::new()?.home()?;

    let semaphore = Arc::new(Semaphore::new(parallel));
    let mut join_set = JoinSet::new();
    let total_tasks = task_modes.len();

    for (idx, task) in tasks.into_iter().enumerate() {
        let permit = semaphore.clone().acquire_owned().await?;
        let spec = TaskSpec {
            task,
            session: sessions[idx].clone(),
            cd: Some(task_cds[idx].clone()),
            mode: task_modes[idx],
            codex_home: codex_home.clone(),
        };

        join_set.spawn(async move {
            let _permit = permit;
            let result = run_task(spec).await;
            (idx, result)
        });
    }

    let final_results =
        collect_results_with_heartbeat(join_set, total_tasks, args.heartbeat_secs).await?;

    let success = final_results.iter().all(|r| r.success);
    let output = Output {
        success,
        results: final_results,
    };

    let json = serde_json::to_string_pretty(&output).context("serialize output")?;
    println!("{json}");
    Ok(())
}

async fn resume_command(args: ResumeArgs) -> Result<()> {
    let tasks = collect_tasks(&args.tasks)?;
    if tasks.is_empty() {
        bail!("no tasks provided");
    }

    let sessions = map_sessions(&tasks, &args.sessions, true)?;
    let task_modes = map_task_modes(&tasks, &args.task_sandbox_modes)?;

    let parallel = args.parallel.unwrap_or(tasks.len().max(1));
    if parallel == 0 {
        bail!("--parallel must be at least 1");
    }

    let codex_home = CodexHomeFactory::new()?.home()?;

    let semaphore = Arc::new(Semaphore::new(parallel));
    let mut join_set = JoinSet::new();
    let total_tasks = task_modes.len();

    for (idx, task) in tasks.into_iter().enumerate() {
        let permit = semaphore.clone().acquire_owned().await?;
        let spec = TaskSpec {
            task,
            session: sessions[idx].clone(),
            cd: None,
            mode: task_modes[idx],
            codex_home: codex_home.clone(),
        };

        join_set.spawn(async move {
            let _permit = permit;
            let result = run_task(spec).await;
            (idx, result)
        });
    }

    let final_results =
        collect_results_with_heartbeat(join_set, total_tasks, args.heartbeat_secs).await?;

    let success = final_results.iter().all(|r| r.success);
    let output = Output {
        success,
        results: final_results,
    };

    let json = serde_json::to_string_pretty(&output).context("serialize output")?;
    println!("{json}");
    Ok(())
}

fn collect_tasks(raw_tasks: &[String]) -> Result<Vec<String>> {
    let mut tasks: Vec<String> = Vec::new();
    for task in raw_tasks {
        let trimmed = task.trim();
        if !trimmed.is_empty() {
            tasks.push(trimmed.to_string());
        }
    }

    Ok(tasks)
}

fn map_sessions(
    tasks: &[String],
    sessions: &[String],
    require_sessions: bool,
) -> Result<Vec<Option<String>>> {
    if sessions.is_empty() {
        if require_sessions {
            bail!("resume requires --session for each task");
        }
        return Ok(vec![None; tasks.len()]);
    }

    if sessions.len() != tasks.len() {
        bail!("--session count must match --task count when provided");
    }

    Ok(sessions.iter().cloned().map(Some).collect())
}

fn map_task_modes(tasks: &[String], modes: &[Mode]) -> Result<Vec<Mode>> {
    if modes.is_empty() {
        return Ok(vec![Mode::ReadOnly; tasks.len()]);
    }

    if modes.len() != tasks.len() {
        bail!("--task-sandbox-mode count must match --task count when provided");
    }

    Ok(modes.to_vec())
}

fn map_task_cds(
    tasks: &[String],
    cds: &[PathBuf],
    default_cd: Option<&PathBuf>,
) -> Result<Vec<PathBuf>> {
    if cds.is_empty() {
        if let Some(default) = default_cd {
            return Ok(vec![default.clone(); tasks.len()]);
        }
        bail!("--task-cd is required for each task");
    }

    if cds.len() != tasks.len() {
        bail!("--task-cd count must match --task count when provided");
    }

    let mut result = Vec::with_capacity(cds.len());
    for cd in cds {
        if !cd.is_absolute() {
            bail!("--task-cd must be an absolute path: {}", cd.display());
        }
        result.push(cd.clone());
    }
    Ok(result)
}

async fn collect_results_with_heartbeat(
    mut join_set: JoinSet<(usize, TaskOutput)>,
    total_tasks: usize,
    heartbeat_secs: u64,
) -> Result<Vec<TaskOutput>> {
    let mut results: Vec<Option<TaskOutput>> = (0..total_tasks).map(|_| None).collect();
    let mut completed = 0usize;
    let start = Instant::now();
    let mut interval = if heartbeat_secs == 0 {
        None
    } else {
        Some(tokio::time::interval(Duration::from_secs(heartbeat_secs)))
    };

    while completed < total_tasks {
        tokio::select! {
            maybe = join_set.join_next() => {
                match maybe {
                    Some(joined) => {
                        let (idx, result) = joined.context("subagent task join failed")?;
                        results[idx] = Some(result);
                        completed += 1;
                    }
                    None => bail!("subagent task join set ended unexpectedly"),
                }
            }
            _ = async {
                if let Some(interval) = &mut interval {
                    interval.tick().await;
                }
            }, if interval.is_some() => {
                let elapsed = start.elapsed().as_secs();
                let remaining = total_tasks - completed;
                eprintln!(
                    "[{elapsed}s] heartbeat: {completed}/{total_tasks} tasks finished; {remaining} running..."
                );
            }
        }
    }

    let final_results: Vec<TaskOutput> = results
        .into_iter()
        .map(|r| r.expect("missing task result"))
        .collect();

    Ok(final_results)
}

async fn run_task(spec: TaskSpec) -> TaskOutput {
    let mut cmd = Command::new("codex");

    cmd.env("CODEX_HOME", &spec.codex_home);
    cmd.arg("exec")
        .arg("--sandbox")
        .arg(spec.mode.sandbox())
        .arg("--skip-git-repo-check")
        .arg("--json");

    if let Some(cd) = &spec.cd {
        cmd.arg("--cd").arg(cd);
    }

    if let Some(session) = &spec.session {
        cmd.arg("resume").arg(session);
    }

    cmd.arg("--").arg(&spec.task);

    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            return TaskOutput {
                task: spec.task,
                success: false,
                session_id: None,
                agent_messages: String::new(),
                error: Some(format!("failed to spawn codex: {err}")),
            };
        }
    };

    let stdout = match child.stdout.take() {
        Some(stdout) => stdout,
        None => {
            return TaskOutput {
                task: spec.task,
                success: false,
                session_id: None,
                agent_messages: String::new(),
                error: Some("failed to capture stdout".to_string()),
            };
        }
    };

    let stderr = match child.stderr.take() {
        Some(stderr) => stderr,
        None => {
            return TaskOutput {
                task: spec.task,
                success: false,
                session_id: None,
                agent_messages: String::new(),
                error: Some("failed to capture stderr".to_string()),
            };
        }
    };

    let child = Arc::new(Mutex::new(child));
    let mut stdout_lines = BufReader::new(stdout).lines();
    let mut stderr_lines = BufReader::new(stderr).lines();

    let mut session_id: Option<String> = None;
    let mut agent_messages = String::new();
    let mut errors: Vec<String> = Vec::new();
    let mut success = true;
    let mut kill_scheduled = false;

    let mut stdout_done = false;
    let mut stderr_done = false;

    while !stdout_done || !stderr_done {
        tokio::select! {
            line = stdout_lines.next_line(), if !stdout_done => {
                match line {
                    Ok(Some(line)) => {
                        handle_stdout_line(
                            &line,
                            &child,
                            &mut kill_scheduled,
                            &mut session_id,
                            &mut agent_messages,
                            &mut errors,
                            &mut success,
                        ).await;
                    }
                    Ok(None) => { stdout_done = true; }
                    Err(err) => {
                        errors.push(format!("[stdout read error] {err}"));
                        stdout_done = true;
                    }
                }
            }
            line = stderr_lines.next_line(), if !stderr_done => {
                match line {
                    Ok(Some(line)) => {
                        if !line.trim().is_empty() {
                            errors.push(format!("[stderr] {line}"));
                        }
                    }
                    Ok(None) => { stderr_done = true; }
                    Err(err) => {
                        errors.push(format!("[stderr read error] {err}"));
                        stderr_done = true;
                    }
                }
            }
        }
    }

    let mut child = child.lock().await;
    let _ = child.wait().await;

    if session_id.is_none() {
        success = false;
        errors.push("Failed to get SESSION_ID from the codex session.".to_string());
    }

    if agent_messages.is_empty() {
        success = false;
        errors.push("Failed to get agent_messages from the codex session.".to_string());
    }

    let error = if success {
        None
    } else if errors.is_empty() {
        Some("codex execution failed".to_string())
    } else {
        Some(errors.join("\n\n"))
    };

    TaskOutput {
        task: spec.task,
        success,
        session_id,
        agent_messages,
        error,
    }
}

async fn handle_stdout_line(
    line: &str,
    child: &Arc<Mutex<Child>>,
    kill_scheduled: &mut bool,
    session_id: &mut Option<String>,
    agent_messages: &mut String,
    errors: &mut Vec<String>,
    success: &mut bool,
) {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return;
    }

    let parsed: Value = match serde_json::from_str(trimmed) {
        Ok(value) => value,
        Err(err) => {
            errors.push(format!("[json decode error] {err}: {trimmed}"));
            return;
        }
    };

    if let Some(id) = parsed.get("thread_id").and_then(|v| v.as_str()) {
        *session_id = Some(id.to_string());
    }

    if let Some(item) = parsed.get("item") {
        if item.get("type").and_then(|v| v.as_str()) == Some("agent_message") {
            if let Some(text) = item.get("text").and_then(|v| v.as_str()) {
                agent_messages.push_str(text);
            }
        }
    }

    if let Some(event_type) = parsed.get("type").and_then(|v| v.as_str()) {
        if event_type == "turn.completed" && !*kill_scheduled {
            *kill_scheduled = true;
            let child = Arc::clone(child);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(GRACEFUL_SHUTDOWN_DELAY_MS)).await;
                let mut child = child.lock().await;
                let _ = child.kill().await;
            });
        }

        if event_type.contains("fail") {
            if agent_messages.is_empty() {
                *success = false;
            }
            let message = parsed
                .get("error")
                .and_then(|v| v.get("message"))
                .and_then(|v| v.as_str())
                .unwrap_or("codex failure");
            errors.push(format!("[codex error] {message}"));
        }

        if event_type.contains("error") {
            let message = parsed.get("message").and_then(|v| v.as_str()).unwrap_or("");
            if !message.is_empty() && !is_reconnecting(message) {
                if agent_messages.is_empty() {
                    *success = false;
                }
                errors.push(format!("[codex error] {message}"));
            }
        }
    }
}

fn is_reconnecting(message: &str) -> bool {
    let prefix = "Reconnecting...";
    if !message.starts_with(prefix) {
        return false;
    }
    let rest = message[prefix.len()..].trim();
    let mut parts = rest.split('/');
    let left = parts.next().map(str::trim);
    let right = parts.next().map(str::trim);
    match (left, right) {
        (Some(left), Some(right)) => left.parse::<u64>().is_ok() && right.parse::<u64>().is_ok(),
        _ => false,
    }
}

fn install_skill(args: InstallArgs) -> Result<()> {
    let target_root = resolve_target_root(args.scope, args.target)?;
    let dest = target_root.join(SKILL_NAME);

    let preserved_config =
        {
            let config_path = dest.join(".codex").join(SAFE_CONFIG_NAME);
            if config_path.exists() {
                Some(fs::read_to_string(&config_path).with_context(|| {
                    format!("failed to read existing {}", config_path.display())
                })?)
            } else {
                None
            }
        };

    if dest.exists() {
        fs::remove_dir_all(&dest)
            .with_context(|| format!("failed to remove existing {}", dest.display()))?;
    }

    fs::create_dir_all(dest.join("bin"))
        .with_context(|| format!("failed to create {}", dest.display()))?;

    let exe = std::env::current_exe().context("failed to locate current executable")?;
    let bin_dest = dest.join("bin").join(BIN_NAME);
    fs::copy(&exe, &bin_dest)
        .with_context(|| format!("failed to copy binary to {}", bin_dest.display()))?;

    set_executable(&bin_dest)?;
    let skill_md = SKILL_MD.replace("__BINARY_PATH__", bin_dest.to_string_lossy().as_ref());
    fs::write(dest.join("SKILL.md"), skill_md)
        .with_context(|| format!("failed to write SKILL.md in {}", dest.display()))?;
    match preserved_config {
        Some(cfg) => {
            let codex_dir = dest.join(".codex");
            fs::create_dir_all(&codex_dir)
                .with_context(|| format!("failed to create {}", codex_dir.display()))?;
            fs::write(codex_dir.join(SAFE_CONFIG_NAME), cfg)
                .with_context(|| format!("failed to restore {}", SAFE_CONFIG_NAME))?;
        }
        None => {
            write_base_config(&dest).context("failed to write safe config")?;
        }
    }

    eprintln!("Installed skill to {}", dest.display());
    Ok(())
}

fn uninstall_skill(args: UninstallArgs) -> Result<()> {
    let target_root = resolve_target_root(args.scope, args.target)?;
    let dest = target_root.join(SKILL_NAME);

    if !dest.exists() {
        eprintln!("Skill not found at {}, skipping", dest.display());
        return Ok(());
    }

    fs::remove_dir_all(&dest).with_context(|| format!("failed to remove {}", dest.display()))?;
    eprintln!("Removed skill from {}", dest.display());
    Ok(())
}

fn resolve_target_root(scope: InstallScope, target: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(path) = target {
        return Ok(path);
    }

    match scope {
        InstallScope::User => {
            let home = dirs::home_dir().context("unable to determine home directory")?;
            Ok(home.join(".codex").join("skills"))
        }
        InstallScope::Project => {
            let cwd = std::env::current_dir().context("unable to determine current directory")?;
            Ok(cwd.join(".codex").join("skills"))
        }
    }
}

fn set_executable(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(path)
            .with_context(|| format!("failed to read permissions for {}", path.display()))?
            .permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms)
            .with_context(|| format!("failed to set permissions for {}", path.display()))?;
    }
    Ok(())
}

struct CodexHomeFactory {
    skill_root: PathBuf,
}

impl CodexHomeFactory {
    fn new() -> Result<Self> {
        let skill_root = locate_skill_root()?;
        ensure_base_config(&skill_root)?;
        Ok(Self { skill_root })
    }

    fn home(&self) -> Result<PathBuf> {
        Ok(self.skill_root.join(".codex"))
    }
}

fn locate_skill_root() -> Result<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(candidate) = exe.parent().and_then(|p| p.parent()) {
            let candidate = candidate.to_path_buf();
            if candidate.join("SKILL.md").exists() {
                return Ok(candidate);
            }
        }
    }

    Err(anyhow!(
        "unable to locate skill root; run from installed skill/bin location"
    ))
}

fn write_base_config(skill_root: &Path) -> Result<()> {
    let codex_dir = skill_root.join(".codex");
    fs::create_dir_all(&codex_dir)
        .with_context(|| format!("failed to create {}", codex_dir.display()))?;
    let source = resolve_source_config()?;
    let raw = fs::read_to_string(&source)
        .with_context(|| format!("failed to read source config {}", source.display()))?;
    let doc = sanitize_base_config(&raw).context("sanitize config.toml")?;
    let dest = codex_dir.join(SAFE_CONFIG_NAME);
    fs::write(&dest, doc.to_string())
        .with_context(|| format!("failed to write {}", dest.display()))?;
    Ok(())
}

fn ensure_base_config(skill_root: &Path) -> Result<()> {
    let codex_dir = skill_root.join(".codex");
    fs::create_dir_all(&codex_dir)
        .with_context(|| format!("failed to create {}", codex_dir.display()))?;
    let config_path = codex_dir.join(SAFE_CONFIG_NAME);
    if !config_path.exists() {
        write_base_config(skill_root)?;
    }
    Ok(())
}

fn sanitize_base_config(raw: &str) -> Result<DocumentMut> {
    let mut doc: DocumentMut = raw.parse().context("parse config.toml")?;
    doc.as_table_mut().remove("mcp_servers");
    doc.as_table_mut().remove("stop_hooks");
    doc.as_table_mut().remove("approval_policy");
    Ok(doc)
}

fn resolve_source_config() -> Result<PathBuf> {
    let codex_home = std::env::var("CODEX_HOME")
        .ok()
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|p| p.join(".codex")))
        .ok_or_else(|| anyhow!("unable to determine CODEX_HOME"))?;
    let candidate = codex_home.join("config.toml");
    if candidate.exists() {
        return Ok(candidate);
    }
    Err(anyhow!(
        "source config not found at {}; create ~/.codex/config.toml first",
        candidate.display()
    ))
}
