//! The window's state: folds the backend's messages into what the UI shows and turns
//! what the user does into commands. Everything here runs on the UI thread.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use puppy_core::types::{DownloadId, EngineDetail, TorrentFile};
use puppy_proto::{DownloadSnapshot, Event, Settings, Totals};
use puppy_tui::app::{Action, AddForm, App, Cmd, CmdError, History, Msg, Picker, TextInput};
use puppy_tui::format::speed;
use puppy_tui::theme::{Theme as TermTheme, ThemeChoice as TermThemeChoice};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use crate::{Actions, Cell, Data, Detail, Field, MainWindow, PickRow, Row, view};

const NO_PUPPY: &str =
    "The puppy program was not found. Install it, or set PUPPY_BIN to where it is.";

struct State {
    ui: slint::Weak<MainWindow>,
    cmds: UnboundedSender<Cmd>,
    /// No `puppy` binary to start a daemon with.
    no_puppy: bool,
    downloads: Vec<DownloadSnapshot>,
    totals: Totals,
    settings: Option<Settings>,
    connected: bool,
    selected: Option<DownloadId>,
    /// The selected download's, once fetched.
    engine: Option<EngineDetail>,
    /// The download whose details are being fetched: one fetch at a time.
    fetching: Option<DownloadId>,
    history: History,
    /// Only asked what a download's state allows; see [`view::detail`].
    rules: App,
    /// The torrent file picker, while it is up.
    picker: Option<Picker>,
    /// The torrent whose files are being fetched for the picker.
    listing: Option<DownloadId>,
    /// Torrents whose picker already opened by itself: once each.
    asked: HashSet<DownloadId>,
    picks: Rc<VecModel<PickRow>>,
    rows: Rc<VecModel<Row>>,
    fields: Rc<VecModel<Field>>,
    cells: Rc<VecModel<Cell>>,
    speeds: Rc<VecModel<f32>>,
}

/// Wires the window up: `rx` is what the backend sends, `cmds` what it takes.
pub fn connect(
    ui: &MainWindow,
    cmds: UnboundedSender<Cmd>,
    mut rx: UnboundedReceiver<Msg>,
    no_puppy: bool,
) -> Result<(), slint::EventLoopError> {
    let state = State {
        ui: ui.as_weak(),
        cmds,
        no_puppy,
        downloads: Vec::new(),
        totals: Totals::default(),
        settings: None,
        connected: false,
        selected: None,
        engine: None,
        fetching: None,
        history: History::default(),
        rules: App::new(TermTheme::detect(TermThemeChoice::Dark, &|_| None)),
        picker: None,
        listing: None,
        asked: HashSet::new(),
        picks: Rc::default(),
        rows: Rc::default(),
        fields: Rc::default(),
        cells: Rc::default(),
        speeds: Rc::default(),
    };
    let data = ui.global::<Data>();
    data.set_rows(ModelRc::from(state.rows.clone()));
    data.set_fields(ModelRc::from(state.fields.clone()));
    data.set_cells(ModelRc::from(state.cells.clone()));
    data.set_speeds(ModelRc::from(state.speeds.clone()));
    data.set_picks(ModelRc::from(state.picks.clone()));
    data.set_versions(concat!("puppy-gui ", env!("CARGO_PKG_VERSION"), " (prototype)").into());
    data.set_down(speed(0).into());
    data.set_up(speed(0).into());

    let state = Rc::new(RefCell::new(state));
    connect_actions(ui, &state);
    slint::spawn_local(async move {
        while let Some(msg) = rx.recv().await {
            state.borrow_mut().on_msg(msg);
        }
    })?;
    Ok(())
}

fn connect_actions(ui: &MainWindow, state: &Rc<RefCell<State>>) {
    let actions = ui.global::<Actions>();
    let s = state.clone();
    actions.on_select(move |id| s.borrow_mut().select(id.parse().ok()));
    let s = state.clone();
    actions.on_step(move |n| s.borrow_mut().step(n));
    let s = state.clone();
    actions.on_add(move |source, dir, checksum, paused| {
        s.borrow().add(&source, &dir, &checksum, paused).into()
    });
    let s = state.clone();
    actions.on_restart_daemon(move || s.borrow().send(Cmd::RestartDaemon));
    let s = state.clone();
    actions.on_remove(move |id, delete_files| {
        s.borrow()
            .send_for(&id, |id| Cmd::Remove { id, delete_files })
    });
    let s = state.clone();
    actions.on_pause(move |id| s.borrow().send_for(&id, Cmd::Pause));
    let s = state.clone();
    actions.on_resume(move |id| s.borrow().send_for(&id, Cmd::Resume));
    let s = state.clone();
    actions.on_restart(move |id| s.borrow().send_for(&id, Cmd::Restart));
    let s = state.clone();
    actions.on_choose_files(move |id| {
        if let Ok(id) = id.parse() {
            s.borrow_mut().list_files(id);
        }
    });
    let s = state.clone();
    actions.on_pick_toggle(move |row| {
        s.borrow_mut().pick(|p| {
            p.cursor = row.max(0) as usize;
            p.toggle_row(p.cursor);
        })
    });
    let s = state.clone();
    actions.on_pick_fold(move |row, fold| {
        s.borrow_mut()
            .pick(|p| view::fold(p, row.max(0) as usize, fold))
    });
    let s = state.clone();
    actions.on_pick_all(move |on| s.borrow_mut().pick(|p| p.set_all(on)));
    let s = state.clone();
    actions.on_pick_filter(move |text| {
        s.borrow_mut().pick(|p| {
            p.filter = TextInput::with_value(&text);
            p.cursor = 0;
        })
    });
    let s = state.clone();
    actions.on_pick_ordered(move |on| s.borrow_mut().pick(|p| p.ordered = on));
    let s = state.clone();
    actions.on_pick_move(move |n| {
        let mut s = s.borrow_mut();
        s.pick(|p| p.scroll(n as isize));
        s.picker.as_ref().map_or(0, |p| p.cursor as i32)
    });
    let s = state.clone();
    actions.on_pick_submit(move || {
        let mut s = s.borrow_mut();
        let mut cmd = None;
        s.pick(|p| cmd = p.submit());
        if let Some(cmd) = cmd {
            s.send(cmd);
        }
    });
    let s = state.clone();
    actions.on_pick_close(move || s.borrow_mut().close_picker());
    let s = state.clone();
    actions.on_show_folder(move |id| {
        let s = s.borrow();
        if let Some(d) = s.find(&id) {
            s.send(Cmd::Reveal {
                path: d.path.clone(),
                fallback: s.settings.as_ref().map(|s| s.download_dir.clone()),
            });
        }
    });
    let s = state.clone();
    actions.on_open_file(move |id| {
        let s = s.borrow();
        if let Some(path) = s.find(&id).and_then(|d| d.path.clone()) {
            s.send(Cmd::OpenFile(path));
        }
    });
}

impl State {
    fn send(&self, cmd: Cmd) {
        let _ = self.cmds.send(cmd);
    }

    fn send_for(&self, id: &str, cmd: impl FnOnce(DownloadId) -> Cmd) {
        if let Ok(id) = id.parse() {
            self.send(cmd(id));
        }
    }

    fn find(&self, id: &str) -> Option<&DownloadSnapshot> {
        let id: DownloadId = id.parse().ok()?;
        self.downloads.iter().find(|d| d.id == id)
    }

    /// Adds a download through the dashboard's own form, so both accept the same.
    fn add(&self, source: &str, dir: &str, checksum: &str, paused: bool) -> String {
        let mut form = AddForm {
            source: TextInput::with_value(source),
            dir: TextInput::with_value(dir),
            checksum: TextInput::with_value(checksum),
            start_paused: paused,
            ..AddForm::default()
        };
        match form.submit() {
            Some(cmd) => {
                self.send(cmd);
                String::new()
            }
            None => form.error.unwrap_or_else(|| "cannot add this".into()),
        }
    }

    fn select(&mut self, id: Option<DownloadId>) {
        if self.selected != id {
            self.selected = id;
            self.engine = None;
        }
        self.show_detail();
        self.fetch_detail();
    }

    fn step(&mut self, n: i32) -> i32 {
        if self.downloads.is_empty() {
            return -1;
        }
        let last = self.downloads.len() as i32 - 1;
        let at = self.selected_index().map_or(0, |i| i as i32 + n);
        let at = at.clamp(0, last);
        self.select(Some(self.downloads[at as usize].id));
        at
    }

    fn selected_index(&self) -> Option<usize> {
        self.downloads
            .iter()
            .position(|d| Some(d.id) == self.selected)
    }

    fn fetch_detail(&mut self) {
        if let Some(id) = self.selected
            && self.connected
            && self.fetching.is_none()
        {
            self.fetching = Some(id);
            self.send(Cmd::FetchDetail(id));
        }
    }

    fn choosing(&self, d: &DownloadSnapshot) -> bool {
        self.rules.can(Action::ChooseFiles, d)
    }

    /// Fetches a torrent's files; its picker opens once they are here.
    fn list_files(&mut self, id: DownloadId) {
        self.asked.insert(id);
        self.listing = Some(id);
        self.send(Cmd::FetchFiles(id));
    }

    /// Opens the picker of a torrent that started waiting for a file choice, the
    /// selected one first, and closes it when the choice was made elsewhere.
    fn update_picker(&mut self) {
        if let Some(p) = &self.picker {
            let waits = |d: &DownloadSnapshot| d.id == p.id && self.choosing(d);
            if !self.downloads.iter().any(waits) {
                self.close_picker();
            }
        }
        if self.picker.is_none() && self.listing.is_none() && self.connected {
            let waits = |d: &&DownloadSnapshot| self.choosing(d) && !self.asked.contains(&d.id);
            let selected = self.selected_index().map(|i| &self.downloads[i]);
            if let Some(d) = selected
                .filter(waits)
                .or_else(|| self.downloads.iter().find(waits))
            {
                self.list_files(d.id);
            }
        }
    }

    fn open_picker(&mut self, id: DownloadId, files: Vec<TorrentFile>) {
        if self.listing != Some(id) {
            return;
        }
        self.listing = None;
        // Unless it was answered elsewhere meanwhile.
        if let Some(d) = self
            .downloads
            .iter()
            .find(|d| d.id == id && self.choosing(d))
        {
            self.picker = Some(Picker::with_files(id, &d.name, files));
            self.show_picker();
        }
    }

    fn close_picker(&mut self) {
        self.picker = None;
        self.show_picker();
    }

    fn pick(&mut self, change: impl FnOnce(&mut Picker)) {
        if let Some(p) = &mut self.picker {
            change(p);
            self.show_picker();
        }
    }

    fn show_picker(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let data = ui.global::<Data>();
        let Some(p) = &self.picker else {
            data.set_picker_open(false);
            return;
        };
        sync(&self.picks, view::picks(p));
        data.set_picker_name(view::safe(&p.name));
        data.set_picker_cursor(p.cursor as i32);
        data.set_picker_summary(view::pick_summary(p).into());
        data.set_picker_problem(view::safe(p.error.as_deref().unwrap_or_default()));
        data.set_picker_ordered(p.ordered);
        data.set_picker_busy(p.submitting);
        data.set_picker_open(true);
    }

    fn on_selected(&mut self, id: DownloadId, result: Result<(), CmdError>) {
        match (result, &self.picker) {
            (Ok(()), Some(p)) if p.id == id => self.close_picker(),
            (Err(e), Some(p)) if p.id == id => self.pick(|p| p.refused(&e.to_string())),
            (Err(e), _) => self.error("choose the files", &e),
            _ => {}
        }
    }

    fn error(&self, what: &str, e: &CmdError) {
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<Data>()
                .set_error(format!("Could not {what}: {e}").into());
        }
    }

    fn on_msg(&mut self, msg: Msg) {
        let Some(ui) = self.ui.upgrade() else { return };
        let data = ui.global::<Data>();
        match msg {
            Msg::Connected {
                version,
                settings,
                downloads,
            } => {
                self.connected = true;
                self.fetching = None;
                data.set_banner("".into());
                data.set_can_restart_daemon(false);
                data.set_connected(true);
                data.set_download_dir(settings.download_dir.display().to_string().into());
                data.set_versions(
                    format!(
                        "puppy-gui {} (prototype)\nConnected to puppy {version}",
                        env!("CARGO_PKG_VERSION")
                    )
                    .into(),
                );
                self.settings = Some(settings);
                self.set_downloads(downloads);
            }
            Msg::Daemon(Event::Snapshot { downloads, totals }) => {
                self.history.record(&downloads, &totals, Instant::now());
                self.totals = totals;
                self.set_downloads(downloads);
                self.fetch_detail();
            }
            Msg::Detail(id, engine) => {
                self.fetching = None;
                if self.selected == Some(id) {
                    // Nothing new (e.g. it just finished): keep what is shown.
                    if engine.is_some() {
                        self.engine = engine;
                    }
                    self.show_detail();
                } else {
                    // The selection moved on meanwhile.
                    self.fetch_detail();
                }
            }
            Msg::CmdResult(outcome) => {
                if let Err(e) = outcome.result {
                    self.error(&outcome.label, &e);
                }
            }
            Msg::Files(id, files) => self.open_picker(id, files),
            Msg::FilesFailed(id, e) => {
                if self.listing == Some(id) {
                    self.listing = None;
                }
                self.error("list the torrent's files", &e);
            }
            Msg::Selected(id, result) => self.on_selected(id, result),
            Msg::Disconnected => self.lost("Connection to puppy lost. Reconnecting…", false),
            Msg::Incompatible(_) => self.lost(
                "The running puppy is another version than this window. Restart it to continue.",
                true,
            ),
            Msg::NoDaemon(e) | Msg::ConnectError(e) if !self.no_puppy => {
                self.lost(&format!("Cannot reach puppy: {e}"), false)
            }
            Msg::NoDaemon(_) | Msg::ConnectError(_) => self.lost(NO_PUPPY, false),
            // The other events come with a snapshot; the rest is the terminal's.
            _ => {}
        }
    }

    fn lost(&mut self, why: &str, can_restart: bool) {
        self.connected = false;
        self.fetching = None;
        self.listing = None;
        if let Some(ui) = self.ui.upgrade() {
            let data = ui.global::<Data>();
            data.set_connected(false);
            data.set_banner(why.into());
            data.set_can_restart_daemon(can_restart);
        }
        self.show_detail();
    }

    fn set_downloads(&mut self, downloads: Vec<DownloadSnapshot>) {
        // When the selected download goes away, the one in its place is selected.
        let index = self.selected_index().unwrap_or(0);
        self.downloads = downloads;
        if self.selected_index().is_none() {
            self.selected = self
                .downloads
                .get(index.min(self.downloads.len().saturating_sub(1)))
                .map(|d| d.id);
            self.engine = None;
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        sync(
            &self.rows,
            self.downloads.iter().map(|d| view::row(d, now)).collect(),
        );
        if let Some(ui) = self.ui.upgrade() {
            let data = ui.global::<Data>();
            data.set_summary(view::summary(&self.totals).into());
            data.set_down(speed(self.totals.down_bps).into());
            data.set_up(speed(self.totals.up_bps).into());
        }
        self.show_detail();
        self.update_picker();
    }

    fn show_detail(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let data = ui.global::<Data>();
        let Some(d) = self.selected_index().map(|i| &self.downloads[i]) else {
            data.set_detail(Detail::default());
            return;
        };
        let (peak, speeds) = view::graph(self.history.get(d.id));
        let mut detail = view::detail(d, peak, &self.rules);
        if !self.connected {
            detail.can_pause = false;
            detail.can_resume = false;
            detail.can_restart = false;
            detail.choosing = false;
        }
        data.set_detail(detail);
        sync(&self.speeds, speeds);
        sync(&self.fields, view::fields(d, self.engine.as_ref()));
        sync(
            &self.cells,
            self.engine
                .as_ref()
                .map(|e| view::cells(e, d.total_bytes))
                .unwrap_or_default(),
        );
    }
}

/// Makes `model` hold `new`, touching only what differs: rows keep their place, hover
/// and animations.
fn sync<T: Clone + PartialEq + 'static>(model: &VecModel<T>, new: Vec<T>) {
    while model.row_count() > new.len() {
        model.remove(model.row_count() - 1);
    }
    for (i, item) in new.into_iter().enumerate() {
        match model.row_data(i) {
            Some(old) if old == item => {}
            Some(_) => model.set_row_data(i, item),
            None => model.push(item),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_grows_changes_and_shrinks() {
        let model = VecModel::from(vec![1, 2, 3]);
        for new in [vec![1, 5, 3, 4], vec![5], vec![], vec![7, 8]] {
            sync(&model, new.clone());
            assert_eq!(model.iter().collect::<Vec<_>>(), new);
        }
    }
}
