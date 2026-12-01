//! "Open folder": shows a download in the system file manager.
//!
//! Used by the dashboard (`o`), `puppy open` and the "Open folder" button on desktop
//! notifications. Two steps, kept apart so the decisions are testable without
//! launching anything:
//!
//! 1. [`resolve`] decides *what* to show from a download's path: the file itself
//!    (selected in its folder), its `.part` while it is still downloading, a folder
//!    (a multi-file torrent's own folder), or, when nothing is on disk yet, the
//!    nearest folder that exists.
//! 2. [`plan`] turns that into the commands for one OS, tried in order:
//!    - macOS: `open -R <file>` / `open <folder>`;
//!    - Windows: `explorer /select,"<file>"` / `explorer <folder>`;
//!    - elsewhere: the `org.freedesktop.FileManager1.ShowItems` D-Bus call (via
//!      `dbus-send`; Nautilus, Dolphin, Nemo, Thunar, … select the file), falling back
//!      to `xdg-open <its folder>`.
//!
//! [`reveal`] runs the plan. It may block for up to a couple of seconds (the D-Bus
//! call), so async callers run it on a blocking thread. The file manager itself is
//! never waited for.
//!
//! "Open file" ([`open_file`]: dashboard `O`, `puppy open --file`) hands a finished
//! file to its default app (`open`, `explorer`, `xdg-open`). Opening a program or
//! script that way would *run* it, so [`could_run`] files are refused: installers,
//! executables, scripts, shortcuts, and on Unix anything with an execute bit. The
//! check is a seatbelt, not a sandbox: a document can still exploit its viewer.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// What to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A file, selected in its folder.
    File(PathBuf),
    /// A folder, opened.
    Folder(PathBuf),
}

/// Picks what to show for a download at `path` (`None`: not known yet), falling back
/// to `fallback` (the download folder). Errors when nothing of either exists.
pub fn resolve(path: Option<&Path>, fallback: Option<&Path>) -> io::Result<Target> {
    if let Some(p) = path {
        if p.is_dir() {
            return Ok(Target::Folder(p.to_path_buf()));
        }
        if p.is_file() {
            return Ok(Target::File(p.to_path_buf()));
        }
        // Still downloading: the bytes are in `<name>.part` (see `fsutil`).
        let mut part = p.as_os_str().to_owned();
        part.push(".part");
        let part = PathBuf::from(part);
        if part.is_file() {
            return Ok(Target::File(part));
        }
        if let Some(dir) = p.ancestors().skip(1).find(|a| a.is_dir()) {
            // `ancestors` ends with "" for a relative path; never open the cwd by accident.
            if !dir.as_os_str().is_empty() {
                return Ok(Target::Folder(dir.to_path_buf()));
            }
        }
    }
    match fallback {
        Some(dir) if dir.is_dir() => Ok(Target::Folder(dir.to_path_buf())),
        Some(dir) => Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("{} does not exist", dir.display()),
        )),
        None => Err(io::Error::new(
            io::ErrorKind::NotFound,
            "the download has no file on disk yet",
        )),
    }
}

/// The OS family a plan is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    MacOs,
    Windows,
    /// Linux, the BSDs: freedesktop conventions.
    Other,
}

impl Os {
    pub const CURRENT: Os = if cfg!(target_os = "macos") {
        Os::MacOs
    } else if cfg!(windows) {
        Os::Windows
    } else {
        Os::Other
    };
}

/// One command of a [`plan`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub program: &'static str,
    pub args: Vec<OsString>,
    /// Passed verbatim after `args` (Windows only): `explorer` wants `/select,"<path>"`,
    /// which the standard argument quoting would mangle.
    pub raw: Option<OsString>,
    /// Wait for it and go on to the next step when it fails (a D-Bus call answers at
    /// once); otherwise starting it is success.
    pub check: bool,
}

impl Step {
    fn new(program: &'static str, args: impl IntoIterator<Item = impl Into<OsString>>) -> Self {
        Step {
            program,
            args: args.into_iter().map(Into::into).collect(),
            raw: None,
            check: false,
        }
    }
}

/// The commands that show `target` on `os`, in the order to try them.
pub fn plan(target: &Target, os: Os) -> Vec<Step> {
    match (os, target) {
        (Os::MacOs, Target::File(f)) => vec![Step::new("open", [OsString::from("-R"), f.into()])],
        (Os::MacOs, Target::Folder(d)) => vec![Step::new("open", [d])],
        (Os::Windows, Target::File(f)) => {
            let mut raw = OsString::from("/select,\"");
            raw.push(f);
            raw.push("\"");
            vec![Step {
                raw: Some(raw),
                ..Step::new("explorer", Vec::<OsString>::new())
            }]
        }
        (Os::Windows, Target::Folder(d)) => vec![Step::new("explorer", [d])],
        (Os::Other, Target::File(f)) => {
            let mut steps = Vec::new();
            if let Some(uri) = show_items_uri(f) {
                steps.push(Step {
                    check: true,
                    ..Step::new(
                        "dbus-send",
                        [
                            "--session".to_string(),
                            "--print-reply".into(),
                            "--reply-timeout=2000".into(),
                            "--dest=org.freedesktop.FileManager1".into(),
                            "/org/freedesktop/FileManager1".into(),
                            "org.freedesktop.FileManager1.ShowItems".into(),
                            format!("array:string:{uri}"),
                            "string:".into(),
                        ],
                    )
                });
            }
            let dir = f.parent().unwrap_or(Path::new("/"));
            steps.push(Step::new("xdg-open", [dir]));
            steps
        }
        (Os::Other, Target::Folder(d)) => vec![Step::new("xdg-open", [d])],
    }
}

/// Extensions whose default "open" runs code (lowercase, without the dot). Archives
/// and disk images are not here: opening them extracts or mounts, it runs nothing.
const RUNS_CODE: &[&str] = &[
    // Windows
    "exe",
    "msi",
    "msix",
    "appx",
    "bat",
    "cmd",
    "com",
    "scr",
    "pif",
    "cpl",
    "msc",
    "ps1",
    "psm1",
    "vbs",
    "vbe",
    "js",
    "jse",
    "wsf",
    "wsh",
    "hta",
    "lnk",
    "url",
    "reg",
    "inf",
    "application",
    "gadget",
    // macOS
    "app",
    "pkg",
    "mpkg",
    "command",
    "tool",
    "workflow",
    "scpt",
    "terminal",
    // Linux and the like
    "desktop",
    "appimage",
    "run",
    "deb",
    "rpm",
    "flatpakref",
    "snap",
    "sh",
    "bash",
    "zsh",
    "fish",
    "csh",
    "ksh",
    // Interpreters a desktop may be set up to run
    "jar",
    "py",
    "pyw",
    "pl",
    "rb",
    "php",
];

/// Whether opening `path` with its default app could run it as a program (see the
/// module docs). Unreadable metadata counts as "could".
pub fn could_run(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    ext.is_some_and(|e| RUNS_CODE.contains(&e.as_str())) || has_exec_bit(path)
}

/// Unix: an execute bit on a file (unreadable metadata counts as set).
#[cfg(unix)]
fn has_exec_bit(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    match std::fs::metadata(path) {
        Ok(m) => m.is_file() && m.permissions().mode() & 0o111 != 0,
        Err(_) => true,
    }
}

/// Windows has no execute bit: the extension list decides.
#[cfg(not(unix))]
fn has_exec_bit(_: &Path) -> bool {
    false
}

/// The command that opens `path` with its default app on `os`.
pub fn open_plan(path: &Path, os: Os) -> Step {
    match os {
        Os::MacOs => Step::new("open", [path]),
        Os::Windows => Step::new("explorer", [path]),
        Os::Other => Step::new("xdg-open", [path]),
    }
}

/// Opens finished download `path` with its default app (a folder: in the file
/// manager). Refuses what [`could_run`] (`PermissionDenied`) and what is not there
/// (`NotFound`).
pub fn open_file(path: &Path) -> io::Result<()> {
    if !path.exists() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("{} does not exist", path.display()),
        ));
    }
    if path.is_dir() && !could_run(path) {
        return reveal(&Target::Folder(path.to_path_buf()));
    }
    if could_run(path) {
        let name = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy();
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{name} could run as a program, so puppy won't open it; show it in its folder instead"
            ),
        ));
    }
    let step = open_plan(path, Os::CURRENT);
    run(&step).map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", step.program)))
}

/// The `file://` URI `ShowItems` takes, unless `dbus-send` cannot carry it: it splits
/// array elements on commas, with no escape.
fn show_items_uri(f: &Path) -> Option<String> {
    let uri = url::Url::from_file_path(f).ok()?.to_string();
    (!uri.contains(',')).then_some(uri)
}

/// Shows `target` in the file manager. Errors only when every step failed.
pub fn reveal(target: &Target) -> io::Result<()> {
    let mut last = None;
    for step in plan(target, Os::CURRENT) {
        match run(&step) {
            Ok(()) => return Ok(()),
            Err(e) => last = Some(io::Error::new(e.kind(), format!("{}: {e}", step.program))),
        }
    }
    Err(last.unwrap_or_else(|| io::Error::other("no way to open a file manager here")))
}

fn run(step: &Step) -> io::Result<()> {
    let mut cmd = Command::new(step.program);
    cmd.args(&step.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    if let Some(raw) = &step.raw {
        use std::os::windows::process::CommandExt;
        cmd.raw_arg(raw);
    }
    if step.check {
        let status = cmd.status()?;
        return if status.success() {
            Ok(())
        } else {
            Err(io::Error::other(format!("exited with {status}")))
        };
    }
    let mut child = cmd.spawn()?;
    // Reaped in the background (no zombie while the dashboard runs). `explorer` exits
    // 1 even when it worked, so the status means nothing here.
    std::thread::Builder::new()
        .name("puppy-reveal".into())
        .spawn(move || {
            let _ = child.wait();
        })
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_prefers_what_exists() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.iso");
        let fallback = dir.path().join("downloads");

        // Nothing yet: the nearest existing folder.
        assert_eq!(
            resolve(Some(&file), None).unwrap(),
            Target::Folder(dir.path().into())
        );
        // Downloading: its .part.
        std::fs::write(dir.path().join("a.iso.part"), b"x").unwrap();
        assert_eq!(
            resolve(Some(&file), None).unwrap(),
            Target::File(dir.path().join("a.iso.part"))
        );
        // Done: the file.
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(resolve(Some(&file), None).unwrap(), Target::File(file));
        // A torrent's folder is opened, not selected.
        let folder = dir.path().join("show");
        std::fs::create_dir(&folder).unwrap();
        assert_eq!(
            resolve(Some(&folder), None).unwrap(),
            Target::Folder(folder)
        );
        // No path: the download folder, if it exists.
        assert!(resolve(None, Some(&fallback)).is_err());
        assert!(resolve(None, None).is_err());
        std::fs::create_dir(&fallback).unwrap();
        assert_eq!(
            resolve(None, Some(&fallback)).unwrap(),
            Target::Folder(fallback)
        );
        // A relative path with nothing on disk never opens the working directory.
        assert!(resolve(Some(Path::new("missing/x")), None).is_err());
    }

    fn programs(steps: &[Step]) -> Vec<&str> {
        steps.iter().map(|s| s.program).collect()
    }

    #[test]
    fn plans_per_os() {
        let file = Target::File("/d/a b.iso".into());
        let dir = Target::Folder("/d".into());

        let mac = plan(&file, Os::MacOs);
        assert_eq!(mac[0].args, ["-R", "/d/a b.iso"]);
        assert_eq!(plan(&dir, Os::MacOs)[0].args, ["/d"]);

        let win = plan(&Target::File(r"C:\d\a b.iso".into()), Os::Windows);
        assert_eq!(programs(&win), ["explorer"]);
        assert_eq!(
            win[0].raw.as_deref(),
            Some(r#"/select,"C:\d\a b.iso""#.as_ref())
        );
        assert_eq!(programs(&plan(&dir, Os::Other)), ["xdg-open"]);
    }

    /// The freedesktop plan needs a Unix absolute path for its `file://` URI (on
    /// Windows `/d/…` is not absolute, and that plan never runs there).
    #[cfg(unix)]
    #[test]
    fn freedesktop_plan_selects_via_dbus() {
        let linux = plan(&Target::File("/d/a b.iso".into()), Os::Other);
        assert_eq!(programs(&linux), ["dbus-send", "xdg-open"]);
        assert!(linux[0].check && !linux[1].check);
        assert!(
            linux[0]
                .args
                .contains(&"array:string:file:///d/a%20b.iso".into())
        );
        assert_eq!(linux[1].args, ["/d"]);
    }

    #[test]
    fn could_run_blocks_programs_not_documents() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str| {
            let p = dir.path().join(name);
            std::fs::write(&p, b"x").unwrap();
            p
        };
        for name in [
            "setup.EXE",
            "install.sh",
            "a.desktop",
            "b.AppImage",
            "c.lnk",
        ] {
            assert!(could_run(&file(name)), "{name}");
        }
        for name in ["a.iso", "b.pdf", "c.tar.gz", "d.mkv", "noext"] {
            assert!(!could_run(&file(name)), "{name}");
        }
        // An `.app` bundle is a folder, and still refused.
        let app = dir.path().join("X.app");
        std::fs::create_dir(&app).unwrap();
        assert!(could_run(&app));
        assert_eq!(
            open_file(&app).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            open_file(&dir.path().join("gone.pdf")).unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let bin = file("tool");
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert!(could_run(&bin));
        }
    }

    #[test]
    fn open_plans() {
        let p = Path::new("/d/a.pdf");
        assert_eq!(open_plan(p, Os::MacOs).program, "open");
        assert_eq!(open_plan(p, Os::Windows).program, "explorer");
        assert_eq!(open_plan(p, Os::Other).args, ["/d/a.pdf"]);
    }

    #[cfg(unix)]
    #[test]
    fn comma_in_path_skips_dbus() {
        let steps = plan(&Target::File("/d/a,b.iso".into()), Os::Other);
        assert_eq!(programs(&steps), ["xdg-open"]);
    }
}
