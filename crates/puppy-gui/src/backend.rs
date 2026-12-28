//! The daemon side: a thread with its own tokio runtime that keeps a connection, runs
//! commands and sends everything it learns to the window as the dashboard's [`Msg`]s.

use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use puppy_tui::api::{ApiError, DaemonApi};
use puppy_tui::app::{Cmd, CmdOutcome, Msg};
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

/// Reconnect backoff: the first delay, doubling up to the last.
const BACKOFF_FIRST: Duration = Duration::from_millis(250);
const BACKOFF_MAX: Duration = Duration::from_secs(5);
/// On exit, commands still running (e.g. an add just submitted) get this long to finish.
const QUIT_GRACE: Duration = Duration::from_millis(500);

pub struct Backend {
    cmds: mpsc::UnboundedSender<Cmd>,
    thread: JoinHandle<()>,
}

impl Backend {
    /// Starts the thread; what it learns arrives on `out`.
    pub fn start(
        api: Arc<dyn DaemonApi>,
        out: mpsc::UnboundedSender<Msg>,
    ) -> std::io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (cmds, rx) = mpsc::unbounded_channel();
        let thread = std::thread::Builder::new()
            .name("daemon".into())
            .spawn(move || runtime.block_on(run(api, rx, out)))?;
        Ok(Self { cmds, thread })
    }

    pub fn sender(&self) -> mpsc::UnboundedSender<Cmd> {
        self.cmds.clone()
    }

    /// Lets running commands finish (briefly) and stops. The daemon keeps running.
    pub fn stop(self) {
        let _ = self.cmds.send(Cmd::Quit);
        let _ = self.thread.join();
    }
}

async fn run(
    api: Arc<dyn DaemonApi>,
    mut cmds: mpsc::UnboundedReceiver<Cmd>,
    out: mpsc::UnboundedSender<Msg>,
) {
    let reconnect = Arc::new(Notify::new());
    let connection = tokio::spawn(connection(api.clone(), out.clone(), reconnect.clone()));
    let mut tasks = JoinSet::new();
    loop {
        tokio::select! {
            cmd = cmds.recv() => match cmd {
                None | Some(Cmd::Quit) => break,
                Some(cmd) => {
                    tasks.spawn(exec(api.clone(), cmd, out.clone(), reconnect.clone()));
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

async fn exec(
    api: Arc<dyn DaemonApi>,
    cmd: Cmd,
    out: mpsc::UnboundedSender<Msg>,
    reconnect: Arc<Notify>,
) {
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
    let result = api.exec(cmd).await;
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
    let _ = out.send(msg);
}

/// What a command attempted, for its error: "Could not … : reason".
fn label(cmd: &Cmd) -> &'static str {
    match cmd {
        Cmd::Add { .. } | Cmd::AddMetalink { .. } | Cmd::AddTorrentUrl { .. } => "add the download",
        Cmd::Pause(_) => "pause",
        Cmd::Resume(_) => "resume",
        Cmd::Remove { .. } => "remove the download",
        Cmd::Restart(_) => "start over",
        Cmd::RestartDaemon => "restart puppy",
        Cmd::Reveal { .. } => "show the folder",
        Cmd::OpenFile(_) => "open the file",
        _ => "do that",
    }
}

/// Connects, forwards events until the connection ends, then waits and starts again.
async fn connection(
    api: Arc<dyn DaemonApi>,
    out: mpsc::UnboundedSender<Msg>,
    reconnect: Arc<Notify>,
) {
    let mut delay = BACKOFF_FIRST;
    loop {
        match api.connect().await {
            Ok((version, settings, downloads)) => {
                delay = BACKOFF_FIRST;
                let _ = out.send(Msg::Connected {
                    version,
                    settings,
                    downloads,
                });
                while let Some(event) = api.next_event().await {
                    let _ = out.send(Msg::Daemon(event));
                }
                let _ = out.send(Msg::Disconnected);
            }
            Err(e) => {
                let _ = out.send(match e {
                    ApiError::Incompatible(s) => Msg::Incompatible(s),
                    ApiError::NoDaemon(s) => Msg::NoDaemon(s),
                    ApiError::Other(s) => Msg::ConnectError(s),
                });
            }
        }
        tokio::select! {
            _ = sleep(delay) => delay = (delay * 2).min(BACKOFF_MAX),
            _ = reconnect.notified() => delay = BACKOFF_FIRST,
        }
    }
}
