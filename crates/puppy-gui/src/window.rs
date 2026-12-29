//! The window's state: folds the backend's messages into what the UI shows and turns
//! what the user does into commands. Everything here runs on the UI thread.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use puppy_core::sftp::hostkey;
use puppy_core::types::{DownloadId, EngineDetail, TorrentFile};
use puppy_proto::{DownloadSnapshot, Event, Settings, Totals, UpdateStatus, WireState};
use puppy_tui::app::forms::{GlobalLimitsForm, LimitForm, SeedForm};
use puppy_tui::app::{Action, App, Cmd, CmdError, History, Msg, Picker, TextInput};
use puppy_tui::format::{rate_input, speed};
use puppy_tui::theme::{Theme as TermTheme, ThemeChoice as TermThemeChoice};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use crate::backend::{HostKey, Job, Note};
use crate::cli::{self, Added};
use crate::{
    Actions, Adding, BrowserRow, Can, Cell, Data, Detail, Field, MainWindow, PickRow, Row,
    SheetKind, Tone, view,
};

const NO_PUPPY: &str =
    "The puppy program was not found. Install it, or set PUPPY_BIN to where it is.";

struct State {
    ui: slint::Weak<MainWindow>,
    jobs: UnboundedSender<Job>,
    /// No `puppy` binary to start a daemon with.
    no_puppy: bool,
    /// The dashboard's state, never drawn: it holds the downloads and the filter, and
    /// knows what each download's state allows, so both clients agree.
    app: App,
    /// The state filter; see [`view::in_state`].
    only: i32,
    totals: Totals,
    settings: Option<Settings>,
    connected: bool,
    selected: Option<DownloadId>,
    /// The selected download's, once fetched.
    engine: Option<EngineDetail>,
    /// The download whose details are being fetched: one fetch at a time.
    fetching: Option<DownloadId>,
    history: History,
    /// The torrent file picker, while it is up.
    picker: Option<Picker>,
    /// The picker only shows the files: there is nothing to choose (any more).
    viewing: bool,
    /// The torrent whose files are being fetched for the picker, and whether to show them
    /// even with nothing to choose.
    listing: Option<(DownloadId, bool)>,
    /// Torrents whose picker already opened by itself: once each.
    asked: HashSet<DownloadId>,
    /// The last add's number, and whether its sheet still waits for the outcome.
    adding: (u32, bool),
    /// The server key on show, until it is trusted or forgotten.
    key: Option<Box<HostKey>>,
    picks: Rc<VecModel<PickRow>>,
    rows: Rc<VecModel<Row>>,
    fields: Rc<VecModel<Field>>,
    cells: Rc<VecModel<Cell>>,
    speeds: Rc<VecModel<f32>>,
    browsers: Rc<VecModel<BrowserRow>>,
}

/// Wires the window up: `rx` is what the backend sends, `jobs` what it takes.
pub fn connect(
    ui: &MainWindow,
    jobs: UnboundedSender<Job>,
    mut rx: UnboundedReceiver<Note>,
    no_puppy: bool,
) -> Result<(), slint::EventLoopError> {
    let state = State {
        ui: ui.as_weak(),
        jobs,
        no_puppy,
        app: App::new(TermTheme::detect(TermThemeChoice::Dark, &|_| None)),
        only: 0,
        totals: Totals::default(),
        settings: None,
        connected: false,
        selected: None,
        engine: None,
        fetching: None,
        history: History::default(),
        picker: None,
        viewing: false,
        listing: None,
        asked: HashSet::new(),
        adding: (0, false),
        key: None,
        picks: Rc::default(),
        rows: Rc::default(),
        fields: Rc::default(),
        cells: Rc::default(),
        speeds: Rc::default(),
        browsers: Rc::default(),
    };
    let data = ui.global::<Data>();
    data.set_rows(ModelRc::from(state.rows.clone()));
    data.set_fields(ModelRc::from(state.fields.clone()));
    data.set_cells(ModelRc::from(state.cells.clone()));
    data.set_speeds(ModelRc::from(state.speeds.clone()));
    data.set_picks(ModelRc::from(state.picks.clone()));
    data.set_browsers(ModelRc::from(state.browsers.clone()));
    data.set_versions(concat!("puppy-gui ", env!("CARGO_PKG_VERSION"), " (prototype)").into());
    data.set_down(speed(0).into());
    data.set_up(speed(0).into());

    let state = Rc::new(RefCell::new(state));
    connect_actions(ui, &state);
    slint::spawn_local(async move {
        while let Some(note) = rx.recv().await {
            state.borrow_mut().on_note(note);
        }
    })?;
    Ok(())
}

/// Connects each callback to an expression on the state.
macro_rules! wire {
    ($actions:ident, $state:ident: $($on:ident = |$s:ident $(, $arg:ident)*| $body:expr;)*) => {
        $(
            let shared = $state.clone();
            $actions.$on(move |$($arg),*| {
                #[allow(unused_mut)]
                let mut $s = shared.borrow_mut();
                $body
            });
        )*
    };
}

fn connect_actions(ui: &MainWindow, state: &Rc<RefCell<State>>) {
    let actions = ui.global::<Actions>();
    wire! { actions, state:
        on_select = |s, id| s.select(id.parse().ok());
        on_step = |s, n| s.step(n);
        on_filter = |s, text, only| s.filter(&text, only);
        on_pause = |s, id| s.send_for(&id, Cmd::Pause);
        on_resume = |s, id| s.send_for(&id, Cmd::Resume);
        on_restart = |s, id| s.send_for(&id, Cmd::Restart);
        on_remove = |s, id, delete_files| s.send_for(&id, |id| Cmd::Remove { id, delete_files });
        on_all = |s, what| s.all(&what);
        on_move = |s, id, by| s.move_by(&id, by);
        on_set_limit = |s, id, limit| s.set_limit(&id, &limit).into();
        on_set_seed = |s, id, ratio, time| s.set_seed(&id, &ratio, &time).into();
        on_set_queue = |s, max, down, up| s.set_queue(max, &down, &up).into();
        on_show_folder = |s, id| s.show_folder(&id);
        on_open_file = |s, id| {
            if let Some(path) = s.find(&id).and_then(|d| d.path.clone()) {
                s.send(Cmd::OpenFile(path));
            }
        };
        on_restart_daemon = |s| s.send(Cmd::RestartDaemon);
        on_stop_daemon = |s| s.job(Job::Stop);
        on_choose_files = |s, id| {
            if let Ok(id) = id.parse() {
                s.list_files(id, true);
            }
        };
        on_pick_toggle = |s, row| s.pick(|p| {
            p.cursor = row.max(0) as usize;
            p.toggle_row(p.cursor);
        });
        on_pick_fold = |s, row, fold| s.pick(|p| view::fold(p, row.max(0) as usize, fold));
        on_pick_all = |s, on| s.pick(|p| p.set_all(on));
        on_pick_filter = |s, text| s.pick(|p| {
            p.filter = TextInput::with_value(&text);
            p.cursor = 0;
        });
        on_pick_ordered = |s, on| s.pick(|p| p.ordered = on);
        on_pick_move = |s, n| {
            s.pick(|p| p.scroll(n as isize));
            s.picker.as_ref().map_or(0, |p| p.cursor as i32)
        };
        on_pick_submit = |s| s.submit_picker();
        on_pick_close = |s| s.close_picker();
        on_add = |s| s.add();
        on_import = |s| s.import();
        on_clear_adding = |s| s.clear_adding();
        on_load_browsers = |s| s.job(Job::Browsers);
        on_register_browser = |s, id, on| s.job(Job::Register(id.into(), on));
        on_fetch_key = |s, server| s.fetch_key(&server);
        on_trust_key = |s| s.trust_key();
        on_forget_key = |s| s.forget_key();
        on_check_update = |s| s.update(true);
        on_install_update = |s| s.update(false);
    }
    actions.on_quit(|| {
        let _ = slint::quit_event_loop();
    });

    let weak = ui.as_weak();
    actions.on_browse_folder(move || {
        browse(&weak, |dialog, ui| async move {
            if let Some(dir) = dialog.pick_folder().await {
                ui.global::<Adding>().set_dir(shown(dir.path()));
            }
        })
    });
    let weak = ui.as_weak();
    actions.on_browse_list(move || {
        browse(&weak, |dialog, ui| async move {
            if let Some(file) = dialog.pick_file().await {
                ui.global::<Adding>().set_list(shown(file.path()));
            }
        })
    });
    let weak = ui.as_weak();
    actions.on_browse_sources(move || {
        browse(&weak, |dialog, ui| async move {
            let dialog = dialog.add_filter("Torrents and metalinks", &SOURCE_FILES);
            let Some(files) = dialog.pick_files().await else {
                return;
            };
            let adding = ui.global::<Adding>();
            let mut sources = adding.get_sources().trim_end().to_string();
            for f in files {
                if !sources.is_empty() {
                    sources.push('\n');
                }
                sources.push_str(&f.path().to_string_lossy());
            }
            adding.set_sources(sources.into());
        })
    });
}

const SOURCE_FILES: [&str; 3] = ["torrent", "meta4", "metalink"];

fn shown(path: &std::path::Path) -> slint::SharedString {
    path.to_string_lossy().as_ref().into()
}

/// Runs a file dialog over the window without blocking it.
fn browse<F: Future<Output = ()> + 'static>(
    ui: &slint::Weak<MainWindow>,
    pick: impl FnOnce(rfd::AsyncFileDialog, MainWindow) -> F,
) {
    if let Some(ui) = ui.upgrade() {
        let dialog = rfd::AsyncFileDialog::new().set_parent(&ui.window().window_handle());
        let _ = slint::spawn_local(pick(dialog, ui));
    }
}

impl State {
    fn job(&self, job: Job) {
        let _ = self.jobs.send(job);
    }

    fn send(&self, cmd: Cmd) {
        self.job(Job::Cmd(cmd));
    }

    fn send_for(&self, id: &str, cmd: impl FnOnce(DownloadId) -> Cmd) {
        if let Ok(id) = id.parse() {
            self.send(cmd(id));
        }
    }

    fn find(&self, id: &str) -> Option<&DownloadSnapshot> {
        let id: DownloadId = id.parse().ok()?;
        self.app.downloads.iter().find(|d| d.id == id)
    }

    /// The downloads the filter lets through, in the daemon's order.
    fn visible(&self) -> Vec<&DownloadSnapshot> {
        self.app
            .visible_iter()
            .filter(|d| view::in_state(&d.state, self.only))
            .collect()
    }

    /// `pause`, `resume` or `restart`.
    fn all(&self, what: &str) {
        if let Some(what) = ["pause", "resume", "restart"].iter().find(|w| **w == what) {
            self.job(Job::All(what));
        }
    }

    /// Moves a download in the queue: see `Actions.move`.
    fn move_by(&self, id: &str, by: i32) {
        let Some((id, at)) = self
            .find(id)
            .and_then(|d| d.queue_position.map(|at| (d.id, at)))
        else {
            return;
        };
        let queued = |d: &&DownloadSnapshot| d.queue_position.is_some();
        let last = self.app.downloads.iter().filter(queued).count().max(1) - 1;
        let position = match by {
            -2 => 0,
            -1 => at.saturating_sub(1),
            1 => (at + 1).min(last),
            _ => last,
        };
        self.send(Cmd::Move { id, position });
    }

    // These go through the dashboard's own forms, so that both take the same input. Each
    // returns what is wrong with it, or "".

    fn set_limit(&self, id: &str, limit: &str) -> String {
        let Some(d) = self.find(id) else {
            return "This download is gone".into();
        };
        let mut form = LimitForm::new(d.id, None);
        form.input = TextInput::with_value(limit);
        self.submit(form.submit(), form.error)
    }

    fn set_seed(&self, id: &str, ratio: &str, time: &str) -> String {
        let Some(d) = self.find(id) else {
            return "This download is gone".into();
        };
        let mut form = SeedForm::new(d);
        form.ratio = TextInput::with_value(ratio);
        form.time = TextInput::with_value(time);
        // An unchanged form stays what it was: an inherited value stays inherited.
        if form.unchanged() {
            return String::new();
        }
        self.submit(form.submit(), form.error)
    }

    fn set_queue(&self, max_active: i32, down: &str, up: &str) -> String {
        let Some(now) = &self.settings else {
            return "Not connected to puppy".into();
        };
        let mut form = GlobalLimitsForm::new(None, None);
        form.down = TextInput::with_value(down);
        form.up = TextInput::with_value(up);
        let Some(cmd) = form.submit() else {
            return form.error.unwrap_or_default();
        };
        let (d, u) = (now.global_down_limit, now.global_up_limit);
        if cmd != (Cmd::SetGlobalLimits { down: d, up: u }) {
            self.send(cmd);
        }
        let max_active = max_active.clamp(1, u16::MAX.into()) as u16;
        if max_active != now.max_active {
            self.send(Cmd::SetMaxActive(max_active));
        }
        String::new()
    }

    fn submit(&self, cmd: Option<Cmd>, error: Option<String>) -> String {
        match cmd {
            Some(cmd) => {
                self.send(cmd);
                String::new()
            }
            None => error.unwrap_or_else(|| "This cannot be set".into()),
        }
    }

    /// Shows a download in the file manager; the download folder without one.
    fn show_folder(&self, id: &str) {
        self.send(Cmd::Reveal {
            path: self.find(id).and_then(|d| d.path.clone()),
            fallback: self.settings.as_ref().map(|s| s.download_dir.clone()),
        });
    }

    fn add(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let form = ui.global::<Adding>();
        let more = form.get_more();
        // What "More options" hides does not count.
        let extra = |s: slint::SharedString| if more { s.into() } else { String::new() };
        let add = cli::Add {
            sources: form.get_sources().into(),
            dir: form.get_dir().into(),
            paused: form.get_paused(),
            limit: extra(form.get_limit()),
            name: extra(form.get_name()),
            checksum: extra(form.get_checksum()),
            mirrors: extra(form.get_mirrors()),
            headers: extra(form.get_headers()),
            cookie: extra(form.get_cookie()),
            referer: extra(form.get_referer()),
            metalink: match form.get_metalink() {
                1 if more => cli::Metalink::Always,
                2 if more => cli::Metalink::Never,
                _ => cli::Metalink::Detect,
            },
            files: extra(form.get_files()),
            seed_ratio: extra(form.get_seed_ratio()),
            seed_time: extra(form.get_seed_time()),
        };
        self.start_adding(&form, add.plan());
    }

    fn import(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let form = ui.global::<Adding>();
        let run = cli::import(
            &form.get_list(),
            &form.get_dir(),
            form.get_paused(),
            &form.get_limit(),
        );
        self.start_adding(&form, run.map(|r| vec![r]));
    }

    fn start_adding(&mut self, form: &Adding, runs: Result<Vec<cli::Run>, String>) {
        if form.get_busy() {
            return;
        }
        match runs {
            Ok(runs) => {
                self.adding = (self.adding.0 + 1, true);
                form.set_busy(true);
                form.set_problem("".into());
                self.job(Job::Add(self.adding.0, runs));
            }
            Err(e) => form.set_problem(view::safe(&e)),
        }
    }

    /// An add's sheet closes if anything was added; what was not is said over the list.
    fn on_added(&mut self, n: u32, added: Added) {
        let Some(ui) = self.ui.upgrade() else { return };
        let data = ui.global::<Data>();
        if self.adding == (n, true) {
            let form = ui.global::<Adding>();
            form.set_busy(false);
            if added.count == 0 {
                form.set_problem(view::safe_lines(&added.failed));
                return;
            }
            self.clear_adding();
            data.set_sheet(SheetKind::None);
        }
        if !added.failed.is_empty() {
            data.set_error(view::safe_lines(&format!(
                "Could not add everything:\n{}",
                added.failed
            )));
        }
        if !added.warnings.is_empty() {
            data.set_info(view::safe_lines(&added.warnings));
        }
    }

    /// Empties the add form: what it held may be secret, or only meant for one download.
    fn clear_adding(&mut self) {
        self.adding.1 = false;
        let Some(ui) = self.ui.upgrade() else { return };
        let form = ui.global::<Adding>();
        for set in [
            Adding::set_sources,
            Adding::set_list,
            Adding::set_dir,
            Adding::set_limit,
            Adding::set_name,
            Adding::set_checksum,
            Adding::set_mirrors,
            Adding::set_headers,
            Adding::set_cookie,
            Adding::set_referer,
            Adding::set_files,
            Adding::set_seed_ratio,
            Adding::set_seed_time,
            Adding::set_problem,
        ] {
            set(&form, slint::SharedString::default());
        }
        form.set_metalink(0);
        form.set_paused(false);
        form.set_more(false);
        form.set_busy(false);
    }

    fn fetch_key(&mut self, server: &str) {
        if server.trim().is_empty() {
            return;
        }
        self.forget_key();
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<Data>().set_key_busy(true);
        }
        self.job(Job::FetchKey(server.into()));
    }

    fn on_key(&mut self, fetched: Result<Box<HostKey>, String>) {
        let (text, tone, ask) = match &fetched {
            Ok(k) => view::host_key(
                &hostkey::host_pattern(&k.host, k.port),
                &hostkey::describe(&k.key),
                &k.verdict,
            ),
            Err(e) => (e.clone(), Tone::Bad, false),
        };
        self.key = fetched.ok().filter(|_| ask);
        self.show_key(&text, tone);
    }

    fn trust_key(&mut self) {
        if let Some(key) = self.key.take() {
            self.job(Job::TrustKey(key));
        }
    }

    fn forget_key(&mut self) {
        self.key = None;
        self.show_key("", Tone::Muted);
    }

    fn show_key(&self, text: &str, tone: Tone) {
        let Some(ui) = self.ui.upgrade() else { return };
        let data = ui.global::<Data>();
        data.set_key_busy(false);
        data.set_key_text(view::safe_lines(text));
        data.set_key_tone(tone);
        data.set_key_ask(self.key.is_some());
    }

    fn update(&self, check_only: bool) {
        let Some(ui) = self.ui.upgrade() else { return };
        let data = ui.global::<Data>();
        data.set_update_busy(true);
        data.set_update_text(
            if check_only {
                "Checking…"
            } else {
                "Installing…"
            }
            .into(),
        );
        self.job(Job::Update { check_only });
    }

    fn on_update(&self, status: &UpdateStatus) {
        let Some(ui) = self.ui.upgrade() else { return };
        let data = ui.global::<Data>();
        let (text, ready) = view::update(status);
        data.set_update_text(view::safe(&text));
        data.set_update_ready(view::safe(ready.unwrap_or_default()));
        data.set_update_busy(matches!(status, UpdateStatus::Installing { .. }));
        // Only what the user would act on is said over the list too.
        if ready.is_some() || matches!(status, UpdateStatus::Installed { .. }) {
            data.set_info(data.get_update_text());
        }
    }

    fn on_note(&mut self, note: Note) {
        let Some(ui) = self.ui.upgrade() else { return };
        let data = ui.global::<Data>();
        match note {
            Note::Msg(msg) => self.on_msg(msg),
            Note::Added(n, added) => self.on_added(n, added),
            Note::Browsers(Ok(all)) => {
                sync(&self.browsers, all.iter().map(view::browser).collect());
                data.set_browsers_problem("".into());
            }
            Note::Browsers(Err(e)) => data.set_browsers_problem(view::safe_lines(&e)),
            Note::Update(Ok(status)) => self.on_update(&status),
            Note::Update(Err(e)) => {
                data.set_update_busy(false);
                data.set_update_text(view::safe_lines(&e));
            }
            Note::HostKey(key) => self.on_key(key),
            Note::Trusted(Ok(())) => self.show_key(
                "Trusted. Downloads from this server work now; start failed ones over.",
                Tone::Good,
            ),
            Note::Trusted(Err(e)) => self.show_key(&e, Tone::Bad),
            Note::Stopped => {
                let _ = slint::quit_event_loop();
            }
            Note::Failed(what, why) => {
                data.set_error(view::safe_lines(&format!("Could not {what}: {why}")));
            }
        }
    }

    /// Shows only what matches; the selection stays if it can.
    fn filter(&mut self, text: &str, only: i32) {
        let index = self.selected_index();
        self.app.filter = TextInput::with_value(text);
        self.only = only;
        self.show_downloads(index);
        self.fetch_detail();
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
        let ids: Vec<DownloadId> = self.visible().iter().map(|d| d.id).collect();
        let Some(last) = ids.len().checked_sub(1) else {
            return -1;
        };
        let at = self
            .selected_index()
            .map_or(0, |i| i.saturating_add_signed(n as isize));
        let at = at.min(last);
        self.select(Some(ids[at]));
        at as i32
    }

    fn selected_index(&self) -> Option<usize> {
        self.visible()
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
        self.app.can(Action::ChooseFiles, d)
    }

    /// Fetches a torrent's files; its picker opens once they are here.
    fn list_files(&mut self, id: DownloadId, only_look: bool) {
        self.asked.insert(id);
        self.listing = Some((id, only_look));
        self.send(Cmd::FetchFiles(id));
    }

    /// Opens the picker of a torrent that started waiting for a file choice, the
    /// selected one first, and closes it when the choice was made elsewhere.
    fn update_picker(&mut self) {
        if let Some(p) = &self.picker {
            // Files that are only shown stay while their download does.
            let mine = |d: &DownloadSnapshot| d.id == p.id && (self.viewing || self.choosing(d));
            if !self.app.downloads.iter().any(mine) {
                self.close_picker();
            }
        }
        if self.picker.is_none() && self.listing.is_none() && self.connected {
            let waits = |d: &&DownloadSnapshot| self.choosing(d) && !self.asked.contains(&d.id);
            let all = &self.app.downloads;
            let selected = all.iter().find(|d| Some(d.id) == self.selected);
            if let Some(d) = selected.filter(waits).or_else(|| all.iter().find(waits)) {
                self.list_files(d.id, false);
            }
        }
    }

    fn open_picker(&mut self, id: DownloadId, files: Vec<TorrentFile>) {
        let Some((_, only_look)) = self.listing.filter(|(l, _)| *l == id) else {
            return;
        };
        self.listing = None;
        if let Some(d) = self.app.downloads.iter().find(|d| d.id == id) {
            self.viewing = !self.choosing(d);
            // It opened by itself, but was answered elsewhere meanwhile.
            if self.viewing && !only_look {
                return;
            }
            self.picker = Some(Picker::with_files(id, &d.name, files));
            self.show_picker();
        }
    }

    fn submit_picker(&mut self) {
        if self.viewing {
            return;
        }
        let mut cmd = None;
        self.pick(|p| cmd = p.submit());
        if let Some(cmd) = cmd {
            self.send(cmd);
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
        data.set_picker_viewing(self.viewing);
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
                .set_error(view::safe_lines(&format!("Could not {what}: {e}")));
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
                data.set_versions(
                    format!(
                        "puppy-gui {} (prototype)\nConnected to puppy {version}",
                        env!("CARGO_PKG_VERSION")
                    )
                    .into(),
                );
                self.show_settings(settings);
                self.set_downloads(downloads);
            }
            Msg::Daemon(Event::Snapshot { downloads, totals }) => {
                self.history.record(&downloads, &totals, Instant::now());
                self.totals = totals;
                self.set_downloads(downloads);
                self.fetch_detail();
            }
            Msg::Daemon(Event::Update { status }) => self.on_update(&status),
            Msg::Settings(settings) => self.show_settings(settings),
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
                if self.listing.is_some_and(|(l, _)| l == id) {
                    self.listing = None;
                }
                self.error("list the torrent's files", &e);
            }
            Msg::Selected(id, result) => self.on_selected(id, result),
            Msg::Disconnected => self.lost("Connection to puppy lost. Reconnecting…", false),
            Msg::Incompatible(_) => self.lost(
                "The running puppy is another version than this window. Restart it, and if that \
                 does not help, download the window's latest version.",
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

    fn show_settings(&mut self, settings: Settings) {
        if let Some(ui) = self.ui.upgrade() {
            let data = ui.global::<Data>();
            let limit = |l: Option<u64>| l.map(rate_input).unwrap_or_default();
            data.set_download_dir(shown(&settings.download_dir));
            data.set_max_active(settings.max_active.into());
            data.set_global_down(limit(settings.global_down_limit).into());
            data.set_global_up(limit(settings.global_up_limit).into());
        }
        self.settings = Some(settings);
    }

    fn set_downloads(&mut self, downloads: Vec<DownloadSnapshot>) {
        let index = self.selected_index();
        self.app.downloads = downloads;
        self.show_downloads(index);
        self.update_picker();
    }

    /// `index`: where the selection was. When the selected download went away, the one in
    /// its place is selected.
    fn show_downloads(&mut self, index: Option<usize>) {
        if self.selected_index().is_none() {
            let visible = self.visible();
            let index = index.unwrap_or(0).min(visible.len().saturating_sub(1));
            let selected = visible.get(index).map(|d| d.id);
            self.selected = selected;
            self.engine = None;
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let rows: Vec<Row> = self.visible().iter().map(|d| view::row(d, now)).collect();
        if let Some(ui) = self.ui.upgrade() {
            let data = ui.global::<Data>();
            let any = !self.app.downloads.is_empty();
            data.set_any_downloads(any);
            data.set_filtered_out(any && rows.is_empty());
            data.set_summary(view::summary(&self.totals).into());
            data.set_down(speed(self.totals.down_bps).into());
            data.set_up(speed(self.totals.up_bps).into());
        }
        sync(&self.rows, rows);
        self.show_detail();
    }

    fn show_detail(&self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let data = ui.global::<Data>();
        let visible = self.visible();
        let Some(d) = visible.iter().find(|d| Some(d.id) == self.selected) else {
            data.set_detail(Detail::default());
            data.set_can(Can::default());
            return;
        };
        let (peak, speeds) = view::graph(self.history.get(d.id));
        data.set_detail(view::detail(d, peak));
        data.set_can(view::can(d, &self.app, self.connected));
        sync(&self.speeds, speeds);
        sync(&self.fields, view::fields(d, self.engine.as_ref()));
        sync(
            &self.cells,
            self.engine
                .as_ref()
                // What was last fetched of a finished download may lack its last parts.
                .filter(|_| d.state != WireState::Completed)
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
