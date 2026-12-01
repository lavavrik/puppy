//! `puppy open [ID]`: shows a download in the file manager (selected in its folder), or
//! the download folder without an id. What is shown is decided by
//! [`puppy_core::reveal::resolve`]: the file, its `.part` while downloading, a torrent's
//! folder, or the nearest folder that exists. `--print` prints that path instead of
//! opening anything (over SSH, or `cd "$(dirname "$(puppy open 3 --print)")"`).
//!
//! `--file` opens a finished download with its default app instead
//! ([`puppy_core::reveal::open_file`]); anything that could run as a program is
//! refused (exit 1), and so is a download that has not finished.

use super::control::parse_id_arg;
use super::output::{json, out};
use super::{CliError, ClientError, Ctx};
use puppy_core::reveal::{self, Target};
use puppy_proto::{DownloadSnapshot, ErrorCode, ReplyData, Request, WireState};
use serde::Serialize;
use std::path::PathBuf;

#[derive(Serialize)]
struct Shown {
    /// `file` (selected in its folder) or `folder` (opened).
    kind: &'static str,
    path: PathBuf,
    /// False with `--print`.
    opened: bool,
    /// Opened with its default app (`--file`), not shown in the file manager.
    app: bool,
}

pub async fn run(ctx: &Ctx, id: Option<&str>, print: bool, file: bool) -> Result<(), CliError> {
    let id = id.map(parse_id_arg).transpose()?;
    let client = ctx.client().await?;
    let download = match id {
        None => None,
        Some(id) => match client.call(Request::Get { id }).await {
            Ok(ReplyData::Download { download, .. }) => Some(download),
            Ok(other) => {
                return Err(CliError::Other(anyhow::anyhow!(
                    "unexpected reply from the daemon: {other:?}"
                )));
            }
            Err(ClientError::Daemon {
                code: ErrorCode::NotFound,
                ..
            }) => return Err(CliError::UnknownId(format!("no download with id {id}"))),
            Err(e) => return Err(e.into()),
        },
    };
    if file {
        // clap makes `--file` require an id.
        let d = download.expect("--file requires an id");
        return open_with_app(ctx, d, print).await;
    }
    let path = download.and_then(|d| d.path);
    let fallback = match client.call(Request::GetSettings).await? {
        ReplyData::Settings { settings } => settings.download_dir,
        other => {
            return Err(CliError::Other(anyhow::anyhow!(
                "unexpected reply to get_settings: {other:?}"
            )));
        }
    };
    let target = reveal::resolve(path.as_deref(), Some(&fallback))
        .map_err(|e| CliError::Other(anyhow::anyhow!("nothing to open: {e}")))?;
    if !print {
        // Blocking (a D-Bus call on Linux): off the runtime.
        let t = target.clone();
        tokio::task::spawn_blocking(move || reveal::reveal(&t))
            .await
            .map_err(|e| CliError::Other(e.into()))?
            .map_err(|e| CliError::Other(anyhow::anyhow!("cannot open the file manager: {e}")))?;
    }
    let (kind, path) = match target {
        Target::File(p) => ("file", p),
        Target::Folder(p) => ("folder", p),
    };
    if ctx.json {
        json(&Shown {
            kind,
            path,
            opened: !print,
            app: false,
        });
    } else if print {
        out(path.display());
    }
    Ok(())
}

async fn open_with_app(ctx: &Ctx, d: DownloadSnapshot, print: bool) -> Result<(), CliError> {
    let finished = matches!(d.state, WireState::Completed | WireState::Seeding { .. });
    let path = match d.path {
        Some(p) if finished => p,
        _ => {
            return Err(CliError::Other(anyhow::anyhow!(
                "download {} has not finished (`puppy open {}` shows its folder)",
                d.id,
                d.id
            )));
        }
    };
    if !print {
        let p = path.clone();
        tokio::task::spawn_blocking(move || reveal::open_file(&p))
            .await
            .map_err(|e| CliError::Other(e.into()))?
            .map_err(|e| CliError::Other(anyhow::anyhow!("cannot open: {e}")))?;
    }
    if ctx.json {
        json(&Shown {
            kind: if path.is_dir() { "folder" } else { "file" },
            path,
            opened: !print,
            app: true,
        });
    } else if print {
        out(path.display());
    }
    Ok(())
}
