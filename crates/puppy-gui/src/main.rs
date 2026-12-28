//! A desktop window for puppy: another client of the daemon, like the terminal dashboard.
//! Closing it leaves the daemon, and the downloads, running.

// No console window behind the app on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod backend;
mod cli;
mod locate;
mod view;
mod window;

slint::include_modules!();

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context;
use backend::Env;
use puppy_daemon::config::Config;
use puppy_daemon::paths::Paths;
use puppy_tui::api::ClientApi;
use slint::language::ColorScheme;

fn main() -> anyhow::Result<()> {
    let paths = Paths::resolve().context("cannot set up puppy's directories")?;
    let (config, config_error) = match Config::load(&paths.config_file()) {
        Ok(c) => (c, None),
        // The daemon refuses to start with it too, but one may already be running.
        Err(e) => (Config::default(), Some(e.to_string())),
    };
    let exe = locate::puppy();
    let missing = exe.is_none();
    let exe = exe.unwrap_or_else(|| PathBuf::from("puppy"));
    let known_hosts = paths.known_hosts();
    let mut http = config.http_config();
    http.sftp.trusted_hosts = Some(known_hosts.clone());
    let env = Env {
        api: Arc::new(ClientApi::new(paths, exe.clone()).with_http(http.clone())),
        exe,
        http,
        known_hosts,
    };

    let ui = MainWindow::new().context("cannot open a window")?;
    let theme = ui.global::<Theme>();
    match config.theme.as_str() {
        "dark" => theme.set_scheme(ColorScheme::Dark),
        "light" => theme.set_scheme(ColorScheme::Light),
        _ => {}
    }
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let backend = backend::Backend::start(env, tx).context("cannot start")?;
    window::connect(&ui, backend.sender(), rx, missing)?;
    if let Some(e) = config_error {
        ui.global::<Data>().set_error(e.into());
    }
    let result = ui.run();
    backend.stop();
    result.context("the window failed")
}
