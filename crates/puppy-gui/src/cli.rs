//! What only the `puppy` command does (everything `puppy add` takes, input files, browser
//! registration, updates): run as `puppy --json …`, so that this window and the terminal
//! agree on every detail.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use puppy_core::types::Source;
use puppy_proto::UpdateStatus;
use puppy_tui::app::forms::{expand_tilde, parse_dir, parse_duration, parse_ratio, unquote};
use puppy_tui::app::{AddForm, Cmd};
use puppy_tui::format::parse_rate;
use serde::Deserialize;
use tokio::io::AsyncWriteExt;

/// One `puppy` command: its arguments and what it reads.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Run {
    pub args: Vec<OsString>,
    pub stdin: String,
}

impl Run {
    pub fn new<S: Into<OsString>>(args: impl IntoIterator<Item = S>) -> Self {
        Self {
            args: args.into_iter().map(Into::into).collect(),
            stdin: String::new(),
        }
    }
}

/// How a command ended.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Output {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

pub async fn run(exe: &Path, run: Run) -> Result<Output, String> {
    let mut cmd = tokio::process::Command::new(exe);
    cmd.arg("--json")
        .args(&run.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // No console window flashing up.
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let failed = |e: std::io::Error| format!("cannot run {}: {e}", exe.display());
    let mut child = cmd.spawn().map_err(failed)?;
    if let Some(mut stdin) = child.stdin.take() {
        // It may have ended without reading: its own error tells more.
        let _ = stdin.write_all(run.stdin.as_bytes()).await;
    }
    let out = child.wait_with_output().await.map_err(failed)?;
    Ok(Output {
        ok: out.status.success(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

/// How to treat `.meta4` and `.metalink` sources.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Metalink {
    /// By name and content.
    #[default]
    Detect,
    /// Every source is one.
    Always,
    /// Download the file itself.
    Never,
}

/// The add form, as typed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Add {
    /// One per line.
    pub sources: String,
    pub dir: String,
    pub paused: bool,
    pub limit: String,
    pub name: String,
    pub checksum: String,
    /// One per line.
    pub mirrors: String,
    /// `Name: value`, one per line.
    pub headers: String,
    pub cookie: String,
    pub referer: String,
    pub metalink: Metalink,
    /// Torrents: the files to download, as `puppy files` numbers them, or globs.
    pub files: String,
    pub seed_ratio: String,
    pub seed_time: String,
}

fn lines(s: &str) -> Vec<&str> {
    s.lines().map(str::trim).filter(|l| !l.is_empty()).collect()
}

/// Whether `source` is a torrent; an error if it is nothing puppy can download.
fn is_torrent(source: &str) -> Result<bool, String> {
    let mut form = AddForm::with_source(source);
    match form.submit() {
        Some(Cmd::AddTorrentUrl { .. }) => Ok(true),
        Some(Cmd::Add { request, .. }) => Ok(!matches!(request.source, Source::Http { .. })),
        Some(_) => Ok(false),
        None => Err(form.error.unwrap_or_else(|| "cannot add this".into())),
    }
}

/// The options shared by [`Add::plan`] and [`import`].
fn common(dir: &str, paused: bool, limit: &str) -> Result<Vec<OsString>, String> {
    let mut args = Vec::new();
    if let Some(dir) = parse_dir(dir)? {
        args.push(flag("--output-dir=", dir));
    }
    if paused {
        args.push("--paused".into());
    }
    if parse_rate(limit)?.is_some() {
        args.push(flag("--limit=", limit.trim()));
    }
    Ok(args)
}

/// `--name=value` in one argument: a value may start with `-`.
fn flag(name: &str, value: impl Into<OsString>) -> OsString {
    let mut arg = OsString::from(name);
    arg.push(value.into());
    arg
}

impl Add {
    /// The commands that add this: torrents apart from the rest, since some options only
    /// go with one of them. The error is for the form.
    ///
    /// The sources and what is sent to their servers go through stdin as an input file:
    /// arguments are visible to every user of the computer.
    pub fn plan(&self) -> Result<Vec<Run>, String> {
        let sources: Vec<&str> = lines(&self.sources).into_iter().map(unquote).collect();
        let mut torrents = Vec::new();
        let mut others = Vec::new();
        for s in &sources {
            let torrent = match is_torrent(s) {
                // Any address or file, whatever its name.
                _ if self.metalink == Metalink::Always => false,
                Ok(t) => t,
                Err(e) if sources.len() > 1 => return Err(format!("{s}: {e}")),
                Err(e) => return Err(e),
            };
            if torrent { &mut torrents } else { &mut others }.push(*s);
        }
        if sources.is_empty() {
            return Err(is_torrent("").err().unwrap_or_default());
        }
        let common = common(&self.dir, self.paused, &self.limit)?;

        let mirrors = lines(&self.mirrors);
        let single = [
            ("A file name", self.name.trim()),
            ("A checksum", self.checksum.trim()),
            ("Mirrors", mirrors.first().copied().unwrap_or_default()),
        ];
        if let Some((what, _)) = single.iter().find(|(_, v)| !v.is_empty())
            && sources.len() > 1
        {
            return Err(format!("{what} can only go with one address"));
        }

        let mut options = String::new();
        let mut option = |key: &str, value: &str| {
            let value = value.trim();
            if value.contains(char::is_control) {
                return Err(format!("{key}: must be one line of text"));
            }
            if !value.is_empty() {
                options.push_str(&format!("  {key}={value}\n"));
            }
            Ok(())
        };
        option("out", &self.name)?;
        option("checksum", unquote(&self.checksum))?;
        option("referer", &self.referer)?;
        if !self.cookie.trim().is_empty() {
            option("header", &format!("Cookie: {}", self.cookie.trim()))?;
        }
        for h in lines(&self.headers) {
            if h.split_once(':').is_none_or(|(n, _)| n.trim().is_empty()) {
                return Err(format!("{h}: a header is \"Name: value\""));
            }
            option("header", h)?;
        }

        let mut torrent_args = Vec::new();
        let files = self.files.trim();
        if !files.is_empty() {
            torrent_args.push(flag("--files=", files));
        }
        if parse_ratio(&self.seed_ratio)?.is_some() {
            torrent_args.push(flag("--seed-ratio=", self.seed_ratio.trim()));
        }
        if parse_duration(&self.seed_time)?.is_some() {
            torrent_args.push(flag("--seed-time=", self.seed_time.trim()));
        }
        if torrents.is_empty() && !torrent_args.is_empty() {
            return Err("Files and seeding limits only go with torrents".into());
        }
        if files.is_empty() {
            // The picker asks, once the torrent's contents are known.
            torrent_args.push("--choose".into());
        }

        let run = |sources: &[&str], extra: Vec<OsString>| {
            let mut run = Run::new(["add", "--input-file=-"]);
            run.args.extend(common.iter().cloned().chain(extra));
            for s in sources {
                run.stdin.push_str(s);
                for m in &mirrors {
                    run.stdin.push('\t');
                    run.stdin.push_str(m);
                }
                run.stdin.push('\n');
                run.stdin.push_str(&options);
            }
            run
        };
        let mut runs = Vec::new();
        if !others.is_empty() {
            let metalink = match self.metalink {
                Metalink::Detect => None,
                Metalink::Always => Some("--metalink".into()),
                Metalink::Never => Some("--no-metalink".into()),
            };
            runs.push(run(&others, metalink.into_iter().collect()));
        }
        if !torrents.is_empty() {
            runs.push(run(&torrents, torrent_args));
        }
        Ok(runs)
    }
}

/// Adds the downloads listed in an input file (`puppy add -i`); the other options are
/// defaults for those that set none.
pub fn import(file: &str, dir: &str, paused: bool, limit: &str) -> Result<Run, String> {
    let file = unquote(file);
    if file.is_empty() {
        return Err("Choose a list file".into());
    }
    let mut run = Run::new(["add"]);
    run.args.push(flag("--input-file=", expand_tilde(file)));
    run.args.extend(common(dir, paused, limit)?);
    Ok(run)
}

/// What adding came to.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Added {
    pub count: usize,
    /// What was not added and why, one per line.
    pub failed: String,
    /// Said about downloads that were added.
    pub warnings: String,
}

impl Added {
    pub fn merge(&mut self, other: Added) {
        self.count += other.count;
        for (to, from) in [
            (&mut self.failed, other.failed),
            (&mut self.warnings, other.warnings),
        ] {
            if !to.is_empty() && !from.is_empty() {
                to.push('\n');
            }
            to.push_str(&from);
        }
    }
}

/// The command's messages, without what only makes sense in a terminal.
pub fn messages(stderr: &str) -> String {
    let lines = stderr.lines().map(|l| {
        let l = l.trim().trim_start_matches("puppy: ");
        // Where in the list this window made up; a user's own file keeps its lines.
        l.strip_prefix("stdin: line ")
            .and_then(|r| r.split_once(": "))
            .map_or(l, |(_, rest)| rest)
            .trim_end_matches(" (nothing was added)")
    });
    lines
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn read_added(out: &Output) -> Added {
    #[derive(Deserialize)]
    struct Failed {
        source: String,
        error: String,
    }
    #[derive(Deserialize)]
    struct Reply {
        added: Vec<serde::de::IgnoredAny>,
        failed: Vec<Failed>,
    }
    let messages = messages(&out.stderr);
    let Ok(reply) = serde_json::from_str::<Reply>(&out.stdout) else {
        return Added {
            failed: if messages.is_empty() {
                "puppy did not say why".into()
            } else {
                messages
            },
            ..Added::default()
        };
    };
    let failed: Vec<_> = reply
        .failed
        .iter()
        .map(|f| format!("{}: {}", f.source, f.error))
        .collect();
    let warnings: Vec<_> = messages
        .lines()
        .filter(|l| l.contains("warning: ") || l.contains("ignoring unsupported option"))
        .collect();
    Added {
        count: reply.added.len(),
        failed: failed.join("\n"),
        warnings: warnings.join("\n"),
    }
}

/// A browser puppy can take downloads from.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Browser {
    /// The name `--browser` takes.
    pub browser: String,
    /// It is installed here.
    pub found: bool,
    pub host: BrowserHost,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum BrowserHost {
    Missing,
    Ok,
    StalePath { found: PathBuf },
    WrongOrigin,
    Unreadable { error: String },
}

pub fn read_browsers(out: &Output) -> Result<Vec<Browser>, String> {
    #[derive(Deserialize)]
    struct Reply {
        browsers: Vec<Browser>,
    }
    read::<Reply>(out).map(|r| r.browsers)
}

pub fn read_update(out: &Output) -> Result<UpdateStatus, String> {
    #[derive(Deserialize)]
    struct Reply {
        status: UpdateStatus,
    }
    read::<Reply>(out).map(|r| r.status)
}

fn read<T: serde::de::DeserializeOwned>(out: &Output) -> Result<T, String> {
    if !out.ok {
        return Err(messages(&out.stderr));
    }
    serde_json::from_str(&out.stdout).map_err(|e| format!("unexpected answer from puppy: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(run: &Run) -> Vec<&str> {
        run.args.iter().map(|a| a.to_str().unwrap()).collect()
    }

    fn sources(s: &str) -> Add {
        Add {
            sources: s.into(),
            ..Add::default()
        }
    }

    const MAGNET: &str = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567";

    #[test]
    fn torrents_are_added_apart_and_ask_for_files() {
        let runs = sources(&format!(" http://h/a \n\n{MAGNET}\n\"http://h/b\""))
            .plan()
            .unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!(args(&runs[0]), ["add", "--input-file=-"]);
        assert_eq!(runs[0].stdin, "http://h/a\nhttp://h/b\n");
        assert_eq!(args(&runs[1]), ["add", "--input-file=-", "--choose"]);
        assert_eq!(runs[1].stdin, format!("{MAGNET}\n"));
    }

    #[test]
    fn what_goes_to_the_server_is_not_in_the_arguments() {
        let runs = Add {
            dir: "/data".into(),
            paused: true,
            limit: "2M".into(),
            name: "x.bin".into(),
            checksum: "md5=d41d8cd98f00b204e9800998ecf8427e".into(),
            mirrors: "http://m/1\nhttp://m/2".into(),
            headers: "X-Key: secret".into(),
            cookie: "a=b; c=d".into(),
            referer: "http://r/".into(),
            metalink: Metalink::Never,
            ..sources("http://u:pw@h/a")
        }
        .plan()
        .unwrap();
        let [run] = &runs[..] else { panic!("{runs:?}") };
        let dir = std::path::absolute("/data").unwrap();
        assert_eq!(
            args(run),
            [
                "add",
                "--input-file=-",
                &format!("--output-dir={}", dir.display()),
                "--paused",
                "--limit=2M",
                "--no-metalink"
            ]
        );
        assert_eq!(
            run.stdin,
            "http://u:pw@h/a\thttp://m/1\thttp://m/2\n  out=x.bin\n  \
             checksum=md5=d41d8cd98f00b204e9800998ecf8427e\n  referer=http://r/\n  \
             header=Cookie: a=b; c=d\n  header=X-Key: secret\n"
        );
    }

    #[test]
    fn torrent_options() {
        let add = Add {
            files: "1,3-5".into(),
            seed_ratio: "1.5".into(),
            seed_time: "2h".into(),
            ..sources(MAGNET)
        };
        let runs = add.plan().unwrap();
        assert_eq!(
            args(&runs[0])[2..],
            ["--files=1,3-5", "--seed-ratio=1.5", "--seed-time=2h"]
        );
        let http = Add {
            sources: "http://h/a".into(),
            ..add
        };
        assert!(http.plan().unwrap_err().contains("only go with torrents"));
    }

    #[test]
    fn mistakes_are_told_before_anything_runs() {
        let two = "http://h/a\nhttp://h/b";
        for (add, want) in [
            (sources(" \n"), "enter a URL"),
            (sources("zzz"), "not a URL"),
            (sources("http://h/a\nzzz"), "zzz: not a URL"),
            (
                Add {
                    dir: "x".into(),
                    ..sources("http://h/a")
                },
                "absolute folder",
            ),
            (
                Add {
                    limit: "fast".into(),
                    ..sources("http://h/a")
                },
                "invalid rate",
            ),
            (
                Add {
                    name: "x".into(),
                    ..sources(two)
                },
                "only go with one address",
            ),
            (
                Add {
                    headers: "nope".into(),
                    ..sources("http://h/a")
                },
                "Name: value",
            ),
            (
                Add {
                    referer: "a\n  out=evil".into(),
                    ..sources("http://h/a")
                },
                "one line",
            ),
            (
                Add {
                    seed_time: "long".into(),
                    ..sources(MAGNET)
                },
                "not a duration",
            ),
        ] {
            let got = add.plan().unwrap_err();
            assert!(got.contains(want), "{got:?} lacks {want:?}");
        }
    }

    #[test]
    fn reads_what_adding_came_to() {
        let out = |stdout: &str, stderr: &str| Output {
            ok: false,
            stdout: stdout.into(),
            stderr: stderr.into(),
        };
        assert_eq!(
            read_added(&out(
                "",
                "puppy: stdin: line 1: zzz: not a URL (nothing was added)\n"
            )),
            Added {
                failed: "zzz: not a URL".into(),
                ..Added::default()
            }
        );
        let mut all = read_added(&out(
            r#"{"added":[{"id":29,"source":"http://h/a"}],"failed":[{"source":"b","error":"no","code":1}]}"#,
            "puppy: stdin: line 2: ignoring unsupported option `bogus`\npuppy: b: no\npuppy: 1 of 2 sources could not be added\n",
        ));
        let want = Added {
            count: 1,
            failed: "b: no".into(),
            warnings: "ignoring unsupported option `bogus`".into(),
        };
        assert_eq!(all, want);
        all.merge(want);
        assert_eq!((all.count, all.failed.as_str()), (2, "b: no\nb: no"));
    }

    #[test]
    fn reads_browsers_and_updates() {
        let out = |ok, stdout: &str| Output {
            ok,
            stdout: stdout.into(),
            stderr: "puppy: cannot update: not a release build".into(),
        };
        let browsers = read_browsers(&out(
            true,
            r#"{"browsers":[{"browser":"chrome","found":true,"host":{"state":"stale_path","found":"/x"},"manifest":"/m","registry_key":null}],"extension_id":"x"}"#,
        ));
        assert_eq!(
            browsers.unwrap(),
            [Browser {
                browser: "chrome".into(),
                found: true,
                host: BrowserHost::StalePath { found: "/x".into() },
            }]
        );
        assert_eq!(
            read_update(&out(true, r#"{"status":{"state":"up_to_date"}}"#)),
            Ok(UpdateStatus::UpToDate)
        );
        assert_eq!(
            read_update(&out(false, "")),
            Err("cannot update: not a release build".into())
        );
    }
}
