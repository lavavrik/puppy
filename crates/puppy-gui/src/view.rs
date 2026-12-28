//! What the window shows for a download: pure functions from the daemon's snapshots.

use std::collections::VecDeque;

use puppy_core::types::EngineDetail;
use puppy_proto::{DownloadSnapshot, EngineKindTag, Totals, WireAttention, WireState};
use puppy_tui::app::picker::Check as Checked;
use puppy_tui::app::{Action, App, Picker};
use puppy_tui::format::{self, bytes, display_safe, speed};
use slint::SharedString;

use crate::{Cell, Check, Detail, Field, PickRow, Row, Tone};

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

/// `rules`: any [`App`]; only its [`App::can`] is used, so both clients allow the same.
pub fn detail(d: &DownloadSnapshot, peak_bps: u64, rules: &App) -> Detail {
    let (ratio, percent) = progress(d);
    Detail {
        id: d.id.to_string().into(),
        name: safe(&d.name),
        state: state_name(&d.state).into(),
        tone: tone(&d.state),
        percent: percent.into(),
        progress: ratio.unwrap_or(-1.0) as f32,
        problem: safe(&problem(&d.state).or(d.note.clone()).unwrap_or_default()),
        speed: format!("{} · peak {}", speed(d.down_bps), speed(peak_bps)).into(),
        can_pause: rules.can(Action::Pause, d),
        can_resume: rules.can(Action::Resume, d),
        can_restart: rules.can(Action::Restart, d),
        can_open: d.path.is_some()
            && matches!(d.state, WireState::Completed | WireState::Seeding { .. }),
        choosing: rules.can(Action::ChooseFiles, d),
    }
}

/// The details pane's labelled values; what is unknown is left out.
pub fn fields(d: &DownloadSnapshot, engine: Option<&EngineDetail>) -> Vec<Field> {
    let mut out = Vec::new();
    let mut push = |label: &str, value: String| {
        out.push(Field {
            label: label.into(),
            value: safe(&value),
        });
    };
    push("Size", size(d));
    if d.state == WireState::Active {
        push("Time left", format::eta(d.eta_secs));
        if let Some(n) = d.connections {
            push("Connections", n.to_string());
        }
    }
    if let Some(EngineDetail::Torrent {
        peers,
        seeds,
        ratio,
        ..
    }) = engine
    {
        push("Peers", format!("{peers} ({seeds} seeds)"));
        push("Ratio", format!("{ratio:.2}"));
    }
    if let Some(limit) = d.limit {
        push("Speed limit", speed(limit));
    }
    if let Some(c) = &d.checksum {
        push("Checksum", format!("{}={}", c.algo.name(), c.hex));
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
    if !d.mirrors.is_empty() {
        push("Mirrors", d.mirrors.join("\n"));
    }
    out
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
    fn detail_offers_what_the_state_allows() {
        let d = detail(&snap(WireState::Active), 0, &rules());
        assert!(d.can_pause && !d.can_resume && !d.can_restart && !d.can_open);
        let d = detail(&snap(WireState::Completed), 0, &rules());
        assert!(!d.can_pause && !d.can_resume && d.can_open);
        let failed = WireState::Failed {
            reason: "x".into(),
            transient: false,
        };
        let d = detail(&snap(failed), 0, &rules());
        assert!(d.can_resume && d.can_restart && d.problem == "x");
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
