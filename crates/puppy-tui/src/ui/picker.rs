//! The file picker popup: a folder tree with checkboxes and sizes, the selected totals
//! in the title, an optional filter line, an inline error and the confirm button.
//!
//! ```text
//! ╭ Choose files — Show ──────────── 3 of 4 files · 650.0 MiB of 951.0 MiB ╮
//! │ ▾ ▣ S01                                                     600.0 MiB  │
//! │     ☑ e1.mkv                                            1   300.0 MiB  │
//! │     ☐ e2.mkv                                            2   300.0 MiB  │
//! │ ▸ ☑ S02                                                     350.0 MiB  │
//! │   ☑ notes.txt                                           4     1.0 MiB  │
//! │                                                                        │
//! │ ☑ one at a time, in list order                          [ Download ]   │
//! ╰────────────────────────────────────────────────────────────────────────╯
//! ```

use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Widget};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use super::popup::frame;
use super::{panel, spans, text, width, wrap};
use crate::app::picker::{Check, MIN_HEIGHT, MIN_WIDTH};
use crate::app::{App, HitTarget, Mode, PickerFrame, Popup};
use crate::format;
use crate::theme::Token;

/// The picker is at most this wide until resized (wider than the form popups: paths
/// are long).
pub const PICKER_MAX_WIDTH: u16 = 100;
/// The size column (`1023.9 MiB`).
const SIZE_W: u16 = 10;
/// From this content width on, files show their 1-based number.
const NUMBERS_FROM: u16 = 50;
/// Lines an inline error may wrap to.
const ERROR_LINES: usize = 2;
pub const TITLE: &str = "Choose files — ";
pub const LOADING: &str = "loading the file list…";
pub const BUTTON: &str = "[ Download ]";
/// The download order toggle: one file at a time, top to bottom.
pub const ORDERED: &str = "one at a time, in list order";
/// [`ORDERED`] where room is short.
pub const ORDERED_SHORT: &str = "in order";
pub const SENDING: &str = "choosing…";
pub const TOO_SMALL: &str = "terminal too small for the file picker";

/// Draws the picker over `region` (above the footer), centered in `area`, at the size
/// the user set (else fitted); returns the filter's cursor while it is typed into.
pub(super) fn draw(app: &mut App, buf: &mut Buffer, region: Rect, area: Rect) -> Option<Position> {
    let t = app.theme;
    let max_width = area.width.saturating_sub(2);
    let w = match app.picker_size.width {
        Some(w) => w.clamp(MIN_WIDTH, max_width.max(MIN_WIDTH)).min(max_width),
        None => PICKER_MAX_WIDTH.min(area.width.saturating_sub(4)),
    };
    let height = app
        .picker_size
        .height
        .map(|h| h.clamp(MIN_HEIGHT, region.height.max(MIN_HEIGHT)));
    if w < MIN_WIDTH || region.height < MIN_HEIGHT {
        // Still modal: say why nothing shows.
        if region.height > 0 && area.width > 0 {
            let y = region.y + region.height / 2;
            let line = Rect::new(area.x, y, area.width, 1);
            Clear.render(line, buf);
            super::centered(buf, line, y, &[(TOO_SMALL, app.theme.style(Token::Warn))]);
            app.hits.push((line, HitTarget::PopupInside));
        }
        return None;
    }
    let note = match &app.mode {
        Mode::Popup(Popup::Picker(p)) => app
            .downloads
            .iter()
            .find(|d| d.id == p.id)
            .and_then(|d| d.note.clone()),
        _ => None,
    };
    // Drawing takes the hit list while it holds the picker.
    let mut hits = std::mem::take(&mut app.hits);
    let drawn = match &mut app.mode {
        Mode::Popup(Popup::Picker(p)) => Some(draw_picker(
            &t, p, note, &mut hits, buf, region, area, w, height,
        )),
        _ => None,
    };
    app.hits = hits;
    let (cursor, rect) = drawn?;
    app.picker_frame = Some(PickerFrame {
        rect,
        max_width,
        max_height: region.height,
    });
    edges(&mut app.hits, rect);
    cursor
}

/// The picker's border as resize handles (corners resize both ways).
fn edges(hits: &mut crate::app::HitMap, r: Rect) {
    if r.width < 2 || r.height < 2 {
        return;
    }
    let (right, bottom) = (r.right() - 1, r.bottom() - 1);
    let side = HitTarget::PickerEdge {
        horizontal: true,
        vertical: false,
    };
    let end = HitTarget::PickerEdge {
        horizontal: false,
        vertical: true,
    };
    let corner = HitTarget::PickerEdge {
        horizontal: true,
        vertical: true,
    };
    hits.push((Rect::new(r.x, r.y, 1, r.height), side));
    hits.push((Rect::new(right, r.y, 1, r.height), side));
    hits.push((Rect::new(r.x, r.y, r.width, 1), end));
    hits.push((Rect::new(r.x, bottom, r.width, 1), end));
    for (x, y) in [(r.x, r.y), (right, r.y), (r.x, bottom), (right, bottom)] {
        hits.push((Rect::new(x, y, 1, 1), corner));
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_picker(
    t: &crate::theme::Theme,
    p: &mut crate::app::Picker,
    note: Option<String>,
    hits: &mut crate::app::HitMap,
    buf: &mut Buffer,
    region: Rect,
    area: Rect,
    w: u16,
    height: Option<u16>,
) -> (Option<Position>, Rect) {
    let t = *t;
    let rows = p.rows();
    let matching = p.matches();
    let (n, total_n, bytes, total_bytes) = p.totals();
    let content_w = w - 4;

    // Rows inside the border.
    let filter_row = u16::from(p.filtering || !p.filter.is_empty());
    let errors = p
        .error
        .as_deref()
        .map(|e| wrap(e, usize::from(content_w.saturating_sub(2)), ERROR_LINES))
        .unwrap_or_default();
    let max_inner = region.height - 2;
    let mut err_h = errors.len() as u16;
    let mut fixed = filter_row + err_h + 1;
    if fixed + 1 > max_inner {
        err_h = 0;
        fixed = filter_row + 1;
    }
    let wanted = if p.loading {
        3
    } else {
        u16::try_from(rows.len()).unwrap_or(u16::MAX).max(1)
    };
    let (list_h, spacer) = match height {
        // As tall as set: the list takes what the rest leaves.
        Some(h) => {
            let inner = h.min(region.height) - 2;
            let spacer = u16::from(inner >= fixed + 2);
            (inner.saturating_sub(fixed + spacer).max(1), spacer)
        }
        None => {
            let list_h = wanted.min(max_inner.saturating_sub(fixed)).max(1);
            (list_h, u16::from(list_h + fixed < max_inner))
        }
    };
    let rect = frame(region, area, w, 2 + fixed + list_h + spacer);

    // Title: the name on the left, the selected totals on the right when both fit.
    let totals = format!(
        " {n} of {total_n} files · {} of {} ",
        format::bytes(bytes),
        format::bytes(total_bytes)
    );
    let avail = w.saturating_sub(4);
    let totals_in_title = !p.loading && width(TITLE) + 10 + width(&totals) <= avail;
    let name_room = avail
        .saturating_sub(width(TITLE) + 2)
        .saturating_sub(if totals_in_title {
            width(&totals) + 1
        } else {
            0
        });
    let name = format::truncate(&format::display_safe(&p.name), usize::from(name_room));
    let mut block = panel(
        &t,
        vec![
            Span::styled(format!(" {TITLE}"), t.style(Token::Title)),
            Span::styled(
                format!("{name} "),
                t.style(Token::Text).add_modifier(Modifier::BOLD),
            ),
        ],
        true,
    );
    if totals_in_title {
        block = block.title(
            Line::from(Span::styled(totals.clone(), t.style(Token::Accent))).right_aligned(),
        );
    }

    // Scroll: the cursor stays visible.
    let shown = usize::from(list_h);
    p.page = shown;
    p.cursor = p.cursor.min(rows.len().saturating_sub(1));
    let mut offset = p.offset.min(rows.len().saturating_sub(shown));
    if p.cursor < offset {
        offset = p.cursor;
    } else if p.cursor >= offset + shown {
        offset = p.cursor + 1 - shown;
    }
    p.offset = offset;
    if rows.len() > shown {
        let pos = format!(
            " {}–{} of {} ",
            offset + 1,
            (offset + shown).min(rows.len()),
            rows.len()
        );
        block =
            block.title_bottom(Line::from(Span::styled(pos, t.style(Token::Dim))).right_aligned());
    }
    let inner = block.inner(rect);
    Clear.render(rect, buf);
    block.render(rect, buf);
    hits.push((rect, HitTarget::PopupInside));

    let x0 = inner.x + 1;
    let cw = inner.width.saturating_sub(2);
    let mut y = inner.y;
    let mut cursor = None;
    let dim = t.style(Token::Dim);

    if filter_row == 1 {
        let used = spans(
            buf,
            x0,
            y,
            cw,
            &[("/", t.style(Token::Key)), (" ", Style::new())],
        );
        let count = matching.iter().filter(|m| **m).count();
        let found = format!("{count} match{}", if count == 1 { "" } else { "es" });
        let fw = width(&found);
        let room = cw.saturating_sub(used + fw + 2);
        let value = format::display_safe(&p.filter.value);
        let drawn = text(buf, x0 + used, y, room, &value, t.style(Token::Text));
        if cw > used + fw + 2 {
            text(buf, x0 + cw - fw, y, fw, &found, dim);
        }
        if p.filtering {
            let before: usize = value
                .graphemes(true)
                .take(p.filter.cursor)
                .map(UnicodeWidthStr::width)
                .sum();
            let before = u16::try_from(before).unwrap_or(u16::MAX).min(drawn);
            cursor = Some(Position::new(x0 + used + before, y));
        }
        y += 1;
    }

    let list = Rect::new(inner.x, y, inner.width, list_h);
    if p.loading {
        super::centered(buf, list, y + list_h / 2, &[(LOADING, dim)]);
    } else if rows.is_empty() {
        let needle = format::truncate(
            &format::display_safe(p.filter.value.trim()),
            usize::from(cw / 2),
        );
        let quoted = format!("“{needle}”");
        let msg = if p.files.is_empty() {
            vec![("this torrent lists no files", dim)]
        } else {
            vec![
                ("no files match ", dim),
                (quoted.as_str(), t.style(Token::Text)),
                (" — ", dim),
                ("Esc", t.style(Token::Key)),
                (" clears", dim),
            ]
        };
        super::centered(buf, list, y, &msg);
    } else {
        let num_w = if cw >= NUMBERS_FROM {
            p.files.len().to_string().len() as u16
        } else {
            0
        };
        let right = SIZE_W + if num_w > 0 { num_w + 2 } else { 0 };
        let filtered = !p.filter.value.trim().is_empty();
        for (k, &node) in rows.iter().enumerate().skip(offset).take(shown) {
            let ry = y + (k - offset) as u16;
            let selected = k == p.cursor;
            let st = |tok| {
                if selected {
                    t.on_selected(tok)
                } else {
                    t.style(tok)
                }
            };
            let row_rect = Rect::new(inner.x, ry, inner.width, 1);
            if selected {
                buf.set_style(row_rect, t.style(Token::Selected));
                text(buf, inner.x, ry, 1, "▌", st(Token::BorderFocus));
            }
            hits.push((row_rect, HitTarget::PickerRow(k)));
            let n = &p.nodes[node];
            let indent = (n.depth as u16 * 2).min(cw / 3);
            let x = x0 + indent;
            let check = match n.file {
                Some(f) if p.checked[f] => Check::All,
                Some(_) => Check::None,
                None => p.check_with(node, &matching),
            };
            if n.is_folder() {
                let open = filtered || !p.collapsed.contains(&node);
                let glyph = if open { "▾" } else { "▸" };
                text(buf, x, ry, 1, glyph, st(Token::Accent));
                hits.push((Rect::new(x, ry, 2, 1), HitTarget::PickerFold(k)));
            }
            let (mark, mark_tok) = match check {
                Check::All => ("☑", Token::Accent),
                Check::Some => ("▣", Token::Accent),
                Check::None => ("☐", Token::Dim),
            };
            text(buf, x + 2, ry, 1, mark, st(mark_tok));
            let name_x = x + 4;
            let name_room = (x0 + cw).saturating_sub(name_x + right + 1);
            let mut name_style = if check == Check::None {
                st(Token::Dim)
            } else {
                st(Token::Text)
            };
            if n.is_folder() {
                name_style = name_style.add_modifier(Modifier::BOLD);
            }
            text(buf, name_x, ry, name_room, &n.name, name_style);
            // Right: the file's number (1-based, as `puppy select` takes it), the size.
            let size_tok = if check == Check::None {
                Token::Dim
            } else {
                Token::Text
            };
            if num_w > 0
                && let Some(f) = n.file
            {
                let num = format!("{:>w$}", p.files[f].index + 1, w = usize::from(num_w));
                text(buf, x0 + cw - right, ry, num_w, &num, st(Token::Dim));
            }
            let size = format!("{:>w$}", format::bytes(n.size), w = usize::from(SIZE_W));
            text(buf, x0 + cw - SIZE_W, ry, SIZE_W, &size, st(size_tok));
        }
        if rows.len() > shown {
            scrollbar(&t, buf, rect, list, offset, shown, rows.len());
        }
    }
    y += list_h;

    for (i, line) in errors.iter().take(usize::from(err_h)).enumerate() {
        let mark = if i == 0 { "✗ " } else { "  " };
        spans(
            buf,
            x0,
            y,
            cw,
            &[(mark, t.style(Token::Err)), (line, t.style(Token::Err))],
        );
        y += 1;
    }
    y += spacer;

    // The button row: the torrent's note (why it waits) or the totals on the left.
    let (label, label_style) = if p.submitting {
        (SENDING, dim)
    } else {
        (BUTTON, t.style(Token::Badge))
    };
    let bw = width(label);
    let bx = (x0 + cw).saturating_sub(bw);
    let left = note
        .map(|n| (n, t.style(Token::Warn)))
        .or_else(|| (!totals_in_title && !p.loading).then(|| (totals.trim().to_string(), dim)));
    let mut lx = x0;
    if !p.loading {
        // The short label when the full one would squeeze the note or the totals.
        let room = bx.saturating_sub(x0 + 2);
        let after = left.as_ref().map_or(0, |(s, _)| width(s) + 3);
        let label = if 2 + width(ORDERED) + after <= room {
            ORDERED
        } else {
            ORDERED_SHORT
        };
        // The download order toggle (`o`, or a click).
        let (mark, mark_tok) = if p.ordered {
            ("☑", Token::Accent)
        } else {
            ("☐", Token::Dim)
        };
        let label_tok = if p.ordered { Token::Text } else { Token::Dim };
        let used = spans(
            buf,
            lx,
            y,
            bx.saturating_sub(lx + 2),
            &[
                (mark, t.style(mark_tok)),
                (" ", Style::new()),
                (label, t.style(label_tok)),
            ],
        );
        if used > 0 {
            hits.push((Rect::new(lx, y, used, 1), HitTarget::PopupCheckbox));
            lx += used + 3;
        }
    }
    if let Some((s, style)) = left {
        text(buf, lx, y, bx.saturating_sub(lx + 2), &s, style);
    }
    if !p.loading {
        text(buf, bx, y, bw, label, label_style);
    }
    if !p.loading && !p.submitting {
        hits.push((Rect::new(bx, y, bw, 1), HitTarget::PopupButton));
    }
    (cursor, rect)
}

/// Thumb over the picker's right border, beside the list rows.
fn scrollbar(
    t: &crate::theme::Theme,
    buf: &mut Buffer,
    rect: Rect,
    list: Rect,
    offset: usize,
    shown: usize,
    count: usize,
) {
    let track = usize::from(list.height);
    if track == 0 || rect.width == 0 || count <= shown {
        return;
    }
    let thumb = (track * shown / count).clamp(1, track);
    let pos = (track - thumb) * offset / (count - shown);
    let x = rect.right() - 1;
    for k in pos..pos + thumb {
        if let Some(cell) = buf.cell_mut((x, list.y + k as u16)) {
            cell.set_symbol("┃").set_style(t.style(Token::BorderFocus));
        }
    }
}
