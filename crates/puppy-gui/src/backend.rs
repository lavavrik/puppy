//! The daemon side: a thread with its own tokio runtime that keeps a connection, runs
//! the window's jobs and sends back everything it learns.

use std::path::PathBuf;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use puppy_core::config::HttpConfig;
use puppy_core::sftp::hostkey::{self, PublicKey, Verdict};
use puppy_proto::UpdateStatus;
use puppy_tui::api::{ApiError, DaemonApi};
use puppy_tui::app::{Cmd, CmdOutcome, Msg};
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

use crate::cli::{self, Added, Browser, Output, Run};

/// Reconnect backoff: the first delay, doubling up to the last.
const BACKOFF_FIRST: Duration = Duration::from_millis(250);
const BACKOFF_MAX: Duration = Duration::from_secs(5);
/// On exit, jobs still running (e.g. an add just submitted) get this long to finish.
const QUIT_GRACE: Duration = Duration::from_millis(500);

// Jobs are short-lived (one per click), so the inline `Cmd` costs nothing.
#[allow(clippy::large_enum_variant)]
/// What the window asks for.
#[derive(Debug)]
pub enum Job {
    /// Anything the dashboard asks the daemon for too.
    Cmd(Cmd),
    /// Adds downloads; answered with [`Note::Added`] and the same number.
    Add(u32, Vec<Run>),
    /// `pause`, `resume` or `restart` for every download it applies to.
    All(&'static str),
    /// Registers with a browser (`true`) or removes that; then as `Browsers`.
    Register(String, bool),
    /// Answered with [`Note::Browsers`].
    Browsers,
    /// Looks for a newer puppy and, unless `check_only`, installs it.
    Update {
        check_only: bool,
    },
    /// Fetches a server's SSH host key; answered with [`Note::HostKey`].
    FetchKey(String),
    /// Trusts exactly this key; answered with [`Note::Trusted`].
    TrustKey(Box<HostKey>),
    /// Stops the daemon for good: answered with [`Note::Stopped`], or an error.
    Stop,
    Quit,
}

/// What the window hears.
#[derive(Debug)]
pub enum Note {
    Msg(Msg),
    Added(u32, Added),
    Browsers(Result<Vec<Browser>, String>),
    Update(Result<UpdateStatus, String>),
    HostKey(Result<Box<HostKey>, String>),
    Trusted(Result<(), String>),
    Stopped,
    /// `(what, why)`: "Could not `what`: `why`".
    Failed(&'static str, String),
}

/// The key a server presented, and what is known about it.
#[derive(Debug)]
pub struct HostKey {
    pub host: String,
    pub port: u16,
    pub key: PublicKey,
    pub verdict: Verdict,
}

/// What the jobs work with.
pub struct Env {
    pub api: Arc<dyn DaemonApi>,
    /// The `puppy` command.
    pub exe: PathBuf,
    /// With puppy's own `known_hosts` among the trusted ones.
    pub http: HttpConfig,
    pub known_hosts: PathBuf,
}

type Out = mpsc::UnboundedSender<Note>;

pub struct Backend {
    jobs: mpsc::UnboundedSender<Job>,
    thread: JoinHandle<()>,
}

impl Backend {
    /// Starts the thread; what it learns arrives on `out`.
    pub fn start(env: Env, out: Out) -> std::io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (jobs, rx) = mpsc::unbounded_channel();
        let thread = std::thread::Builder::new()
            .name("daemon".into())
            .spawn(move || runtime.block_on(run(Arc::new(env), rx, out)))?;
        Ok(Self { jobs, thread })
    }

    pub fn sender(&self) -> mpsc::UnboundedSender<Job> {
        self.jobs.clone()
    }

    /// Lets running jobs finish (briefly) and stops. The daemon keeps running.
    pub fn stop(self) {
        let _ = self.jobs.send(Job::Quit);
        let _ = self.thread.join();
    }
}

async fn run(env: Arc<Env>, mut jobs: mpsc::UnboundedReceiver<Job>, out: Out) {
    let reconnect = Arc::new(Notify::new());
    let connect = || tokio::spawn(connection(env.api.clone(), out.clone(), reconnect.clone()));
    let mut connection = connect();
    let mut tasks = JoinSet::new();
    loop {
        tokio::select! {
            job = jobs.recv() => match job {
                None | Some(Job::Quit) => break,
                Some(Job::Stop) => {
                    // Reconnecting would start the daemon again.
                    connection.abort();
                    match command(&env, Run::new(["stop"])).await {
                        Ok(_) => {
                            let _ = out.send(Note::Stopped);
                        }
                        Err(e) => {
                            let _ = out.send(Note::Failed("stop puppy", e));
                            connection = connect();
                        }
                    }
                }
                Some(job) => {
                    tasks.spawn(exec(env.clone(), job, out.clone(), reconnect.clone()));
                }
            },
            Some(_) = tasks.join_next(), if !tasks.is_empty() => {}
        }
    }
    connection.abort();
    let _ = timeout(QUIT_GRACE, async {
        while tasks.join_next().await.is_some() {}
    })
    .await;
}

/// Runs a `puppy` command; its messages if it failed.
async fn command(env: &Env, run: Run) -> Result<Output, String> {
    let out = cli::run(&env.exe, run).await?;
    if out.ok {
        Ok(out)
    } else {
        Err(cli::messages(&out.stderr))
    }
}

async fn exec(env: Arc<Env>, job: Job, out: Out, reconnect: Arc<Notify>) {
    let note = match job {
        Job::Cmd(cmd) => return exec_cmd(&env, cmd, &out, &reconnect).await,
        Job::Add(n, runs) => {
            let mut all = Added::default();
            for run in runs {
                all.merge(match cli::run(&env.exe, run).await {
                    Ok(o) => cli::read_added(&o),
                    Err(failed) => Added {
                        failed,
                        ..Added::default()
                    },
                });
            }
            Note::Added(n, all)
        }
        Job::All(what) => match command(&env, Run::new([what, "all"])).await {
            Ok(_) => return,
            Err(e) => Note::Failed(
                match what {
                    "pause" => "pause every download",
                    "resume" => "resume every download",
                    _ => "restart every failed download",
                },
                e,
            ),
        },
        Job::Register(browser, on) => {
            let what = if on { "install" } else { "uninstall" };
            let run = Run::new(["browser", what, "--browser", &browser]);
            match command(&env, run).await {
                Ok(_) => Note::Browsers(browsers(&env).await),
                Err(e) => Note::Browsers(Err(e)),
            }
        }
        Job::Browsers => Note::Browsers(browsers(&env).await),
        Job::Update { check_only } => {
            let mut run = Run::new(["update"]);
            if check_only {
                run.args.push("--check".into());
            }
            Note::Update(
                cli::run(&env.exe, run)
                    .await
                    .and_then(|o| cli::read_update(&o)),
            )
        }
        Job::FetchKey(target) => Note::HostKey(fetch_key(&env, &target).await.map(Box::new)),
        Job::TrustKey(k) => Note::Trusted(
            hostkey::trust(&env.known_hosts, &k.host, k.port, &k.key)
                .map_err(|e| format!("cannot write {}: {e}", env.known_hosts.display())),
        ),
        Job::Stop | Job::Quit => return,
    };
    let _ = out.send(note);
}

async fn browsers(env: &Env) -> Result<Vec<Browser>, String> {
    let out = command(env, Run::new(["browser", "status"])).await?;
    cli::read_browsers(&out)
}

async fn fetch_key(env: &Env, target: &str) -> Result<HostKey, String> {
    let (host, port) = hostkey::parse_target(target)?;
    let (key, verdict) = puppy_core::sftp::fetch_host_key(&host, port, &env.http)
        .await
        .map_err(|e| e.to_string())?;
    Ok(HostKey {
        host,
        port,
        key,
        verdict,
    })
}

async fn exec_cmd(env: &Env, cmd: Cmd, out: &Out, reconnect: &Notify) {
    let label = label(&cmd);
    let detail_of = match cmd {
        Cmd::FetchDetail(id) => Some(id),
        _ => None,
    };
    // The picker hears about its own commands: a refusal shows in it.
    let files_of = match cmd {
        Cmd::FetchFiles(id) => Some(id),
        _ => None,
    };
    let select_of = match cmd {
        Cmd::SelectFiles { id, .. } => Some(id),
        _ => None,
    };
    let restart = cmd == Cmd::RestartDaemon;
    let settings = matches!(cmd, Cmd::SetGlobalLimits { .. } | Cmd::SetMaxActive(_));
    let result = env.api.exec(cmd).await;
    if settings
        && result.is_ok()
        && let Ok(Some(msg)) = env.api.exec(Cmd::FetchSettings).await
    {
        let _ = out.send(Note::Msg(msg));
    }
    if restart {
        reconnect.notify_one();
    }
    let msg = match (result, detail_of, files_of, select_of) {
        (Ok(Some(msg)), ..) => msg,
        // Also when it failed, so the next one is asked for.
        (_, Some(id), ..) => Msg::Detail(id, None),
        (Err(e), _, Some(id), _) => Msg::FilesFailed(id, e),
        (result, _, _, Some(id)) => Msg::Selected(id, result.map(|_| ())),
        (result, ..) => Msg::CmdResult(CmdOutcome {
            label: label.into(),
            result: result.map(|_| ()),
        }),
    };
    let _ = out.send(Note::Msg(msg));
}

/// What a command attempted, for its error: "Could not … : reason".
fn label(cmd: &Cmd) -> &'static str {
    match cmd {
        Cmd::Pause(_) => "pause",
        Cmd::Resume(_) => "resume",
        Cmd::Remove { .. } => "remove the download",
        Cmd::Restart(_) => "start over",
        Cmd::Move { .. } => "move the download",
        Cmd::SetLimit { .. } => "limit the download",
        Cmd::SetSeed { .. } => "change the seeding limits",
        Cmd::SetGlobalLimits { .. } | Cmd::SetMaxActive(_) => "change the settings",
        Cmd::RestartDaemon => "restart puppy",
        Cmd::Reveal { .. } => "show the folder",
        Cmd::OpenFile(_) => "open the file",
        _ => "do that",
    }
}

/// Connects, forwards events until the connection ends, then waits and starts again.
async fn connection(api: Arc<dyn DaemonApi>, out: Out, reconnect: Arc<Notify>) {
    let mut delay = BACKOFF_FIRST;
    loop {
        match api.connect().await {
            Ok((version, settings, downloads)) => {
                delay = BACKOFF_FIRST;
                let _ = out.send(Note::Msg(Msg::Connected {
                    version,
                    settings,
                    downloads,
                }));
                while let Some(event) = api.next_event().await {
                    let _ = out.send(Note::Msg(Msg::Daemon(event)));
                }
                let _ = out.send(Note::Msg(Msg::Disconnected));
            }
            Err(e) => {
                let _ = out.send(Note::Msg(match e {
                    ApiError::Incompatible(s) => Msg::Incompatible(s),
                    ApiError::NoDaemon(s) => Msg::NoDaemon(s),
                    ApiError::Other(s) => Msg::ConnectError(s),
                }));
            }
        }
        tokio::select! {
            _ = sleep(delay) => delay = (delay * 2).min(BACKOFF_MAX),
            _ = reconnect.notified() => delay = BACKOFF_FIRST,
        }
    }
}
