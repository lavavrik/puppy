//! What the window shows for a download: pure functions from the daemon's snapshots.

use std::collections::VecDeque;

use puppy_core::sftp::hostkey::Verdict;
use puppy_core::types::{EngineDetail, MirrorState, MirrorView};
use puppy_proto::{
    DownloadSnapshot, EngineKindTag, Totals, UpdateStatus, Verification, WireAttention, WireState,
};
use puppy_tui::app::forms::{SeedForm, ratio_text};
use puppy_tui::app::picker::Check as Checked;
use puppy_tui::app::{Action, App, Picker};
use puppy_tui::format::{self, bytes, display_safe, rate_input, speed};
use slint::SharedString;

use crate::cli::{Browser, BrowserHost};
use crate::{BrowserRow, Can, Cell, Check, Detail, Field, PickRow, Row, Tone};

/// Cells a torrent's piece map is drawn with.
const PIECE_CELLS: u32 = 96;

/// Fraction done and its text (floored: never `100%` before the end).
fn progress(d: &DownloadSnapshot) -> (Option<f64>, String) {
    let ratio = match d.state {
        WireState::Completed | WireState::Seeding { .. } => Some(1.0),
        _ => format::percent(d.done_bytes, d.total_bytes),
    };
    let text = ratio.map_or(String::new(), |r| {
        format!("{}%", (r * 100.0).floor() as u32)
    });
    (ratio, text)
}

fn size(d: &DownloadSnapshot) -> String {
    match (d.total_bytes, &d.state) {
        (Some(t), WireState::Completed | WireState::Seeding { .. }) => bytes(t),
        (Some(t), _) => format!("{} of {}", bytes(d.done_bytes.min(t)), bytes(t)),
        (None, _) => bytes(d.done_bytes),
    }
}

pub fn tone(state: &WireState) -> Tone {
    match state {
        WireState::Active | WireState::Starting | WireState::Verifying => Tone::Busy,
        WireState::Completed | WireState::Seeding { .. } => Tone::Good,
        WireState::ChoosingFiles
        | WireState::NeedsAttention { .. }
        | WireState::Failed {
            transient: true, ..
        } => Tone::Warn,
        WireState::Failed { .. } => Tone::Bad,
        WireState::Paused | WireState::Queued | WireState::Unknown => Tone::Muted,
    }
}

fn state_name(state: &WireState) -> &'static str {
    match state {
        WireState::Queued => "Queued",
        WireState::Starting => "Starting",
        WireState::Active => "Downloading",
        WireState::Verifying => "Checking",
        WireState::Paused => "Paused",
        WireState::Completed => "Completed",
        WireState::Failed {
            transient: true, ..
        } => "Will retry",
        WireState::Failed { .. } => "Failed",
        WireState::NeedsAttention { .. } => "Needs attention",
        WireState::ChoosingFiles => "Waiting for a file choice",
        WireState::Seeding { .. } => "Seeding",
        WireState::Unknown => "Unknown state",
    }
}

/// Why a download is stuck, if it is.
fn problem(state: &WireState) -> Option<String> {
    match state {
        WireState::Failed { reason, .. } => Some(reason.clone()),
        WireState::NeedsAttention { reason } => Some(match reason {
            WireAttention::RemoteChanged => {
                "The file changed on the server. Start over to download the new one.".into()
            }
            WireAttention::NotResumable => {
                "The server can't resume this download. Start over to download it again.".into()
            }
            WireAttention::ValidationFailed { detail } => format!("Validation failed: {detail}"),
            WireAttention::Unknown => "This download needs attention.".into(),
        }),
        _ => None,
    }
}

/// The line under a download's bar.
fn status(d: &DownloadSnapshot, now_unix: u64) -> String {
    let mut parts = Vec::new();
    match &d.state {
        WireState::Active => {
            parts.push(if d.down_bps > 0 {
                speed(d.down_bps)
            } else {
                "Downloading".into()
            });
            if let Some(eta) = d.eta_secs {
                parts.push(format!("{} left", format::eta(Some(eta))));
            }
        }
        WireState::Failed {
            transient: true, ..
        } => parts.push(match d.next_retry_unix {
            Some(at) => format!(
                "Retrying in {}",
                format::eta(Some(at.saturating_sub(now_unix)))
            ),
            None => "Retrying".into(),
        }),
        WireState::Seeding { ratio, .. } => {
            parts.push(format!("Seeding at {}", speed(d.up_bps)));
            parts.push(format!("ratio {ratio:.2}"));
        }
        state => parts.push(state_name(state).into()),
    }
    match problem(&d.state) {
        Some(p) => parts.push(p),
        None => parts.push(size(d)),
    }
    if let (Some(n), WireState::Active | WireState::Seeding { .. }) = (d.peers, &d.state) {
        parts.push(format!("{n} peers"));
    }
    parts.join(" · ")
}

pub fn safe(s: &str) -> SharedString {
    display_safe(s).as_ref().into()
}

/// [`safe`], but keeps line breaks.
pub fn safe_lines(s: &str) -> SharedString {
    let lines: Vec<_> = s.lines().map(display_safe).collect();
    lines.join("\n").into()
}

pub fn row(d: &DownloadSnapshot, now_unix: u64) -> Row {
    let (ratio, percent) = progress(d);
    Row {
        id: d.id.to_string().into(),
        name: safe(&d.name),
        status: safe(&status(d, now_unix)),
        percent: percent.into(),
        progress: ratio.unwrap_or(-1.0) as f32,
        tone: tone(&d.state),
    }
}

pub fn detail(d: &DownloadSnapshot, peak_bps: u64) -> Detail {
    let (ratio, percent) = progress(d);
    let seed = SeedForm::new(d);
    Detail {
        id: d.id.to_string().into(),
        name: safe(&d.name),
        state: state_name(&d.state).into(),
        tone: tone(&d.state),
        percent: percent.into(),
        progress: ratio.unwrap_or(-1.0) as f32,
        problem: safe(&problem(&d.state).or(d.note.clone()).unwrap_or_default()),
        speed: format!("{} · peak {}", speed(d.down_bps), speed(peak_bps)).into(),
        limit_input: d.limit.map(rate_input).unwrap_or_default().into(),
        seed_ratio: seed.ratio.value.into(),
        seed_time: seed.time.value.into(),
        seed_ratio_default: seed.ratio_default.into(),
        seed_time_default: seed.time_default.into(),
    }
}

/// `rules`: holds all the downloads; what each allows is up to [`App::can`], so both
/// clients allow the same. Without a connection only local things are possible.
pub fn can(d: &DownloadSnapshot, rules: &App, connected: bool) -> Can {
    let can = |action| connected && rules.can(action, d);
    Can {
        any: true,
        pause: can(Action::Pause),
        resume: can(Action::Resume),
        restart: can(Action::Restart),
        remove: can(Action::Delete),
        limit: can(Action::Limit),
        seed: can(Action::Seed),
        move_up: can(Action::MoveUp),
        move_down: can(Action::MoveDown),
        open: d.path.is_some()
            && matches!(d.state, WireState::Completed | WireState::Seeding { .. }),
        files: connected && d.kind == EngineKindTag::Torrent,
        choose: can(Action::ChooseFiles),
    }
}

/// The details pane's labelled values; what is unknown is left out.
pub fn fields(d: &DownloadSnapshot, engine: Option<&EngineDetail>) -> Vec<Field> {
    let mut out = Vec::new();
    let mut push = |label: &str, value: String| {
        out.push(Field {
            label: label.into(),
            value: safe_lines(&value),
        });
    };
    let time = |secs| format::eta(Some(secs));
    push("Size", size(d));
    if let Some(at) = d.queue_position {
        push("In the queue", format!("number {}", at + 1));
    }
    if d.state == WireState::Active {
        push("Time left", format::eta(d.eta_secs));
        if let Some(n) = d.connections {
            push("Connections", n.to_string());
        }
    }
    if let WireState::Seeding {
        uploaded,
        ratio,
        seeded_secs,
        ratio_target,
        time_target_secs,
    } = &d.state
    {
        push("Uploaded", bytes(*uploaded));
        push(
            "Seeding ratio",
            match ratio_target {
                Some(t) => format!("{ratio:.2}, stops at {}", ratio_text(*t)),
                None => format!("{ratio:.2}, no limit"),
            },
        );
        push(
            "Seeding for",
            match time_target_secs {
                Some(t) => format!("{}, stops at {}", time(*seeded_secs), time(*t)),
                None => format!("{}, no limit", time(*seeded_secs)),
            },
        );
    }
    match engine {
        Some(EngineDetail::Torrent {
            piece_count,
            have,
            peers,
            seeds,
            leechers,
            ratio,
        }) => {
            let got: u32 = have.iter().map(|b| b.count_ones()).sum();
            push("Pieces", format!("{got} of {piece_count}"));
            push(
                "Peers",
                format!("{peers} ({seeds} seeds, {leechers} leechers)"),
            );
            if !matches!(d.state, WireState::Seeding { .. }) {
                push("Upload ratio", format!("{ratio:.2}"));
            }
        }
        Some(EngineDetail::Http { resumable, .. }) => push(
            "Can be resumed",
            if *resumable { "yes" } else { "no" }.into(),
        ),
        _ => {}
    }
    if let Some(limit) = d.limit {
        push("Speed limit", speed(limit));
    }
    if let (Some(c), Some(v)) = (&d.checksum, d.verification()) {
        let v = match v {
            Verification::Verified => "matches",
            Verification::Verifying => "being checked",
            Verification::Mismatch => "does not match",
            Verification::Pending => "not checked yet",
        };
        push("Checksum", format!("{}={}\n{v}", c.algo.name(), c.hex));
    }
    if let Some(p) = &d.path {
        push("Saved to", p.display().to_string());
    }
    push(
        if d.kind == EngineKindTag::Torrent {
            "Torrent"
        } else {
            "Address"
        },
        d.source.clone(),
    );
    match engine {
        // How each is used, while it runs.
        Some(EngineDetail::Http { mirrors, .. }) if !mirrors.is_empty() => {
            let all: Vec<_> = mirrors.iter().map(mirror).collect();
            push("Mirrors", all.join("\n"));
        }
        _ if !d.mirrors.is_empty() => push("Mirrors", d.mirrors.join("\n")),
        _ => {}
    }
    push("Number", d.id.to_string());
    out
}

/// A mirror's address and how it is used.
fn mirror(m: &MirrorView) -> String {
    let how = match &m.state {
        MirrorState::InUse if m.connections > 0 => {
            format!("in use, {} connections, {}", m.connections, speed(m.bps))
        }
        MirrorState::InUse => "in use".into(),
        MirrorState::Benched {
            reason,
            retry_in_secs,
        } => format!("retried in {retry_in_secs} s: {reason}"),
        MirrorState::Dropped { reason } => format!("not used: {reason}"),
        MirrorState::Unknown => "unknown state".into(),
    };
    let got = match m.done_bytes {
        0 => String::new(),
        n => format!(", {} from it", bytes(n)),
    };
    format!("{} ({how}{got})", m.url)
}

/// Whether the list's state filter lets `state` through; `only` is an index into its
/// choices (`ui/list.slint`).
pub fn in_state(state: &WireState, only: i32) -> bool {
    let is_retry = matches!(
        state,
        WireState::Failed {
            transient: true,
            ..
        }
    );
    match only {
        1 => matches!(
            state,
            WireState::Active | WireState::Starting | WireState::Verifying
        ),
        2 => *state == WireState::Queued,
        3 => *state == WireState::Paused,
        // Also while it seeds: the download itself is done.
        4 => matches!(state, WireState::Completed | WireState::Seeding { .. }),
        5 => matches!(state, WireState::Seeding { .. }),
        6 => matches!(state, WireState::Failed { .. }) && !is_retry,
        7 => is_retry,
        8 => *state == WireState::ChoosingFiles,
        9 => matches!(state, WireState::NeedsAttention { .. }),
        _ => true,
    }
}

pub fn browser(b: &Browser) -> BrowserRow {
    let name = match b.browser.as_str() {
        "edge" => "Edge".into(),
        n => n[..1].to_uppercase() + &n[1..],
    };
    let (status, tone) = match &b.host {
        BrowserHost::Ok => ("connected".into(), Tone::Good),
        BrowserHost::Missing if b.found => ("not connected".into(), Tone::Muted),
        BrowserHost::Missing => ("not found on this computer".into(), Tone::Muted),
        BrowserHost::StalePath { found } => (
            format!("connected to another puppy: {}", found.display()),
            Tone::Warn,
        ),
        BrowserHost::WrongOrigin => ("connected to another extension".into(), Tone::Warn),
        BrowserHost::Unreadable { error } => (error.clone(), Tone::Warn),
    };
    BrowserRow {
        id: b.browser.as_str().into(),
        name: name.into(),
        status: safe(&status),
        tone,
        found: b.found,
        registered: b.host != BrowserHost::Missing,
    }
}

/// What to say about the key a server presented, how alarming it is, and whether it may
/// be trusted from here. Never one that contradicts a key already known.
pub fn host_key(server: &str, key: &str, verdict: &Verdict) -> (String, Tone, bool) {
    match verdict {
        Verdict::Trusted => (
            format!("{server} is already trusted.\n{key}"),
            Tone::Good,
            false,
        ),
        Verdict::Unknown { other_types: false } => (
            format!("{server} presents this key:\n{key}"),
            Tone::Muted,
            true,
        ),
        Verdict::Unknown { other_types: true } => (
            format!(
                "{server} is known with another type of key, but now presents only this \
                 one:\n{key}\nThis can be an attack. Trust it only if the administrator \
                 confirms the change."
            ),
            Tone::Bad,
            true,
        ),
        Verdict::Changed { file, line } => (
            format!(
                "The key of {server} has changed. It now presents:\n{key}\nSomeone may be \
                 intercepting the connection, or the server got a new key. If the change is \
                 expected, remove the old key first: {}, line {line}.",
                file.display()
            ),
            Tone::Bad,
            false,
        ),
        Verdict::Revoked { file, line } => (
            format!(
                "The key of {server} is marked as revoked: {}, line {line}.\n{key}",
                file.display()
            ),
            Tone::Bad,
            false,
        ),
    }
}

/// Where updating stands, and the version that can be installed from here.
pub fn update(status: &UpdateStatus) -> (String, Option<&str>) {
    match status {
        UpdateStatus::NotChecked | UpdateStatus::Unknown => (String::new(), None),
        UpdateStatus::UpToDate => ("puppy is up to date.".into(), None),
        UpdateStatus::Available {
            version,
            can_install: true,
            ..
        } => (
            format!("puppy {version} is available: see Help, About and updates."),
            Some(version),
        ),
        UpdateStatus::Available {
            version, reason, ..
        } => (
            format!(
                "puppy {version} is available, but it can't be installed from here: {}",
                reason
                    .as_deref()
                    .unwrap_or("this is not one of puppy's own builds")
            ),
            None,
        ),
        UpdateStatus::Installing { version } => (format!("Installing puppy {version}…"), None),
        UpdateStatus::Installed { version } => (format!("puppy was updated to {version}."), None),
        UpdateStatus::Failed { error, .. } => (format!("Updating failed: {error}"), None),
    }
}

/// The map of what is downloaded: a cell per segment, or a torrent's pieces in
/// [`PIECE_CELLS`] groups. Empty when there is nothing to draw.
pub fn cells(engine: &EngineDetail, total: Option<u64>) -> Vec<Cell> {
    match engine {
        EngineDetail::Http { segments, .. } => {
            let Some(total) = total.filter(|t| *t > 0) else {
                return Vec::new();
            };
            let total = total as f64;
            segments
                .iter()
                .filter(|s| s.end > s.start)
                .map(|s| {
                    let len = (s.end - s.start) as f64;
                    Cell {
                        x: (s.start as f64 / total) as f32,
                        width: (len / total) as f32,
                        fill: (s.done as f64 / len).min(1.0) as f32,
                        active: s.active,
                    }
                })
                .collect()
        }
        EngineDetail::Torrent {
            piece_count, have, ..
        } => {
            let pieces = *piece_count;
            let n = pieces.min(PIECE_CELLS);
            // u64: `pieces * n` may not fit in 32 bits.
            let edge = |i: u32| (u64::from(pieces) * u64::from(i) / u64::from(n)) as u32;
            let has = |p: u32| {
                have.get(p as usize / 8)
                    .is_some_and(|b| b & (0x80 >> (p % 8)) != 0)
            };
            (0..n)
                .map(|i| {
                    let (from, to) = (edge(i), edge(i + 1));
                    let got = (from..to).filter(|p| has(*p)).count();
                    Cell {
                        x: from as f32 / pieces as f32,
                        width: (to - from) as f32 / pieces as f32,
                        fill: got as f32 / (to - from) as f32,
                        active: false,
                    }
                })
                .collect()
        }
        EngineDetail::Unknown => Vec::new(),
    }
}

/// The speed graph: the peak, and each sample as a fraction of it. No bars while
/// nothing was ever downloaded.
pub fn graph(samples: Option<&VecDeque<u64>>) -> (u64, Vec<f32>) {
    let peak = samples.and_then(|s| s.iter().max().copied()).unwrap_or(0);
    let bars = match samples {
        Some(s) if peak > 0 => s.iter().map(|v| (*v as f64 / peak as f64) as f32).collect(),
        _ => Vec::new(),
    };
    (peak, bars)
}

/// `2 active · 1 queued`, leaving out the zeros.
pub fn summary(t: &Totals) -> String {
    let parts: Vec<String> = [
        (t.active, "active"),
        (t.queued, "queued"),
        (t.paused, "paused"),
        (t.completed, "completed"),
        (t.failed, "failed"),
    ]
    .iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, what)| format!("{n} {what}"))
    .collect();
    parts.join(" · ")
}

/// The picker's visible lines.
pub fn picks(p: &Picker) -> Vec<PickRow> {
    let matching = p.matches();
    // A filter shows every folder open.
    let filtered = !p.filter.value.trim().is_empty();
    p.rows()
        .into_iter()
        .map(|i| {
            let n = &p.nodes[i];
            PickRow {
                name: safe(&n.name),
                size: bytes(n.size).into(),
                depth: n.depth as i32,
                folder: n.is_folder(),
                folded: !filtered && p.collapsed.contains(&i),
                check: match p.check_with(i, &matching) {
                    Checked::All => Check::On,
                    Checked::Some => Check::Some,
                    Checked::None => Check::Off,
                },
            }
        })
        .collect()
}

/// `2 of 3 files · 1.0 GiB of 1.5 GiB`.
pub fn pick_summary(p: &Picker) -> String {
    let (n, files, size, total) = p.totals();
    format!("{n} of {files} files · {} of {}", bytes(size), bytes(total))
}

/// Folds or unfolds the folder at `row`; nothing if it already is, or is a file.
pub fn fold(p: &mut Picker, row: usize, fold: bool) {
    if let Some(node) = p.rows().get(row)
        && p.collapsed.contains(node) != fold
    {
        p.toggle_fold(row);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use puppy_core::types::{SegmentView, TorrentFile};
    use puppy_tui::theme::{Theme, ThemeChoice};

    fn rules() -> App {
        App::new(Theme::detect(ThemeChoice::Dark, &|_| None))
    }

    fn snap(state: WireState) -> DownloadSnapshot {
        DownloadSnapshot {
            id: 7,
            kind: EngineKindTag::Http,
            source: "http://x/f".into(),
            name: "f\u{202e}gpj.exe".into(),
            path: Some("/tmp/f".into()),
            state,
            total_bytes: Some(1000),
            done_bytes: 999,
            down_bps: 2048,
            up_bps: 0,
            eta_secs: Some(61),
            limit: None,
            queue_position: None,
            connections: Some(4),
            peers: None,
            next_retry_unix: None,
            note: None,
            seed: None,
            checksum: None,
            mirrors: Vec::new(),
            expected_size: None,
        }
    }

    #[test]
    fn active_row() {
        let r = row(&snap(WireState::Active), 0);
        assert_eq!(r.id, "7");
        assert_eq!(r.percent, "99%", "not 100% before the end");
        assert_eq!(r.status, "2.0 KiB/s · 1:01 left · 999 B of 1000 B");
        assert_eq!(
            r.name, "f gpj.exe",
            "bidi overrides must not disguise a name"
        );
    }

    #[test]
    fn unknown_size_has_no_progress() {
        let mut d = snap(WireState::Active);
        d.total_bytes = None;
        let r = row(&d, 0);
        assert_eq!((r.progress, r.percent.as_str()), (-1.0, ""));
    }

    #[test]
    fn retry_counts_down_and_says_why() {
        let mut d = snap(WireState::Failed {
            reason: "timed out".into(),
            transient: true,
        });
        d.next_retry_unix = Some(130);
        assert_eq!(row(&d, 100).status, "Retrying in 0:30 · timed out");
        // A clock past the retry time does not wrap around.
        assert_eq!(row(&d, 200).status, "Retrying in 0:00 · timed out");
    }

    #[test]
    fn a_download_allows_what_its_state_does() {
        let failed = WireState::Failed {
            reason: "x".into(),
            transient: false,
        };
        let of = |s: &WireState| can(&snap(s.clone()), &rules(), true);
        let c = of(&WireState::Active);
        assert!(c.pause && !c.resume && !c.restart && !c.open && c.limit && !c.seed && !c.files);
        let c = of(&WireState::Completed);
        assert!(!c.pause && !c.resume && c.open && !c.limit);
        let c = of(&failed);
        assert!(c.resume && c.restart && c.remove);
        assert_eq!(detail(&snap(failed.clone()), 0).problem, "x");

        let offline = can(&snap(WireState::Completed), &rules(), false);
        let local = Can {
            any: true,
            open: true,
            ..Can::default()
        };
        assert_eq!(offline, local, "only what needs no daemon");
    }

    #[test]
    fn every_state_is_in_the_filter_once() {
        let failed = |transient| WireState::Failed {
            reason: "x".into(),
            transient,
        };
        let seeding = WireState::Seeding {
            uploaded: 0,
            ratio: 0.0,
            seeded_secs: 0,
            ratio_target: None,
            time_target_secs: None,
        };
        for (state, want) in [
            (WireState::Active, vec![1]),
            (WireState::Starting, vec![1]),
            (WireState::Verifying, vec![1]),
            (WireState::Queued, vec![2]),
            (WireState::Paused, vec![3]),
            (WireState::Completed, vec![4]),
            (seeding, vec![4, 5]),
            (failed(false), vec![6]),
            (failed(true), vec![7]),
            (WireState::ChoosingFiles, vec![8]),
            (
                WireState::NeedsAttention {
                    reason: WireAttention::NotResumable,
                },
                vec![9],
            ),
        ] {
            let got: Vec<i32> = (1..10).filter(|&n| in_state(&state, n)).collect();
            assert_eq!(got, want, "{state:?}");
            assert!(in_state(&state, 0));
        }
    }

    #[test]
    fn only_a_new_server_key_can_be_trusted() {
        let (file, line) = (std::path::PathBuf::from("known_hosts"), 3);
        for (verdict, tone, ask) in [
            (Verdict::Trusted, Tone::Good, false),
            (Verdict::Unknown { other_types: false }, Tone::Muted, true),
            (Verdict::Unknown { other_types: true }, Tone::Bad, true),
            (
                Verdict::Changed {
                    file: file.clone(),
                    line,
                },
                Tone::Bad,
                false,
            ),
            (Verdict::Revoked { file, line }, Tone::Bad, false),
        ] {
            let (text, t, a) = host_key("h", "SHA256:x", &verdict);
            assert_eq!((t, a), (tone, ask), "{verdict:?}");
            assert!(text.contains("SHA256:x"), "{text}");
        }
    }

    #[test]
    fn segments_become_fractions() {
        let seg = |start, end, done| SegmentView {
            start,
            end,
            done,
            bps: 0,
            active: true,
        };
        let http = EngineDetail::Http {
            segments: vec![seg(0, 500, 250), seg(500, 1000, 500), seg(1000, 1000, 0)],
            connections: 2,
            resumable: true,
            mirrors: Vec::new(),
        };
        let c = cells(&http, Some(1000));
        assert_eq!(c.len(), 2, "an empty segment is not drawn");
        assert_eq!((c[0].x, c[0].width, c[0].fill), (0.0, 0.5, 0.5));
        assert_eq!((c[1].x, c[1].width, c[1].fill), (0.5, 0.5, 1.0));
        assert!(cells(&http, None).is_empty());
        assert!(cells(&http, Some(0)).is_empty());
    }

    #[test]
    fn pieces_are_grouped() {
        let torrent = |piece_count, have: &[u8]| EngineDetail::Torrent {
            piece_count,
            have: have.to_vec(),
            peers: 0,
            seeds: 0,
            leechers: 0,
            ratio: 0.0,
        };
        assert!(cells(&torrent(0, &[]), None).is_empty());
        let c = cells(&torrent(4, &[0b1010_0000]), None);
        let fill: Vec<f32> = c.iter().map(|c| c.fill).collect();
        assert_eq!(fill, [1.0, 0.0, 1.0, 0.0]);
        // Many pieces, and a bitfield shorter than it should be.
        let c = cells(&torrent(1_000_000, &[0xff; 62_500]), None);
        assert_eq!(c.len(), PIECE_CELLS as usize);
        assert_eq!((c[0].fill, c[95].fill), (1.0, 0.0));
    }

    #[test]
    fn graph_scales_to_its_peak() {
        assert_eq!(graph(None), (0, Vec::new()));
        assert_eq!(graph(Some(&VecDeque::from([0, 0]))), (0, Vec::new()));
        assert_eq!(
            graph(Some(&VecDeque::from([0, 50, 100]))),
            (100, vec![0.0, 0.5, 1.0])
        );
    }

    #[test]
    fn picker_rows_follow_folding_filter_and_choice() {
        let file = |index, path: &str| TorrentFile {
            index,
            path: path.into(),
            size: 1024,
        };
        let mut p = Picker::with_files(
            1,
            "Show",
            vec![
                file(0, "Show/s1/e1.mkv"),
                file(1, "Show/s1/e2.mkv"),
                file(2, "Show/readme.txt"),
            ],
        );
        let lines = |p: &Picker| -> Vec<(String, i32, bool, Check)> {
            picks(p)
                .into_iter()
                .map(|r| (r.name.to_string(), r.depth, r.folded, r.check))
                .collect()
        };
        let line = |name: &str, depth, folded, check| (name.to_string(), depth, folded, check);
        assert_eq!(pick_summary(&p), "3 of 3 files · 3.0 KiB of 3.0 KiB");

        p.toggle_row(1);
        assert_eq!(
            lines(&p),
            [
                line("s1", 0, false, Check::Some),
                line("e1.mkv", 1, false, Check::Off),
                line("e2.mkv", 1, false, Check::On),
                line("readme.txt", 0, false, Check::On),
            ]
        );
        assert_eq!(pick_summary(&p), "2 of 3 files · 2.0 KiB of 3.0 KiB");

        fold(&mut p, 0, true);
        fold(&mut p, 0, true);
        assert_eq!(
            lines(&p),
            [
                line("s1", 0, true, Check::Some),
                line("readme.txt", 0, false, Check::On),
            ],
            "folding twice stays folded"
        );
        // Files do not fold.
        fold(&mut p, 1, true);
        assert_eq!(lines(&p).len(), 2);

        // The filter looks into folded folders, and shows them open.
        p.filter = puppy_tui::app::TextInput::with_value("E2");
        assert_eq!(
            lines(&p),
            [
                line("s1", 0, false, Check::On),
                line("e2.mkv", 1, false, Check::On),
            ]
        );
    }

    #[test]
    fn summary_leaves_out_zeros() {
        assert_eq!(summary(&Totals::default()), "");
        let t = Totals {
            active: 2,
            failed: 1,
            ..Totals::default()
        };
        assert_eq!(summary(&t), "2 active · 1 failed");
    }
}
