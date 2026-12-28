# puppy-gui (prototype)

A desktop window for puppy, built with [Slint](https://slint.dev). It is one more client
of the daemon, like the terminal dashboard: both show the same queue, and closing the
window leaves downloads running.

It has its own `Cargo.lock` and is not a workspace member, so the main build and releases
do not involve it. Its own workflow (`.github/workflows/gui.yml`) checks it on Linux, macOS
and Windows, opens the window on each, and keeps the binaries and screenshots as artifacts.

## Run it

```sh
cd crates/puppy-gui
cargo run
```

It needs a `puppy` binary to start the daemon: it looks next to itself, on `PATH`, then
where the install scripts put it. `PUPPY_BIN=/path/to/puppy` overrides that. Building on
Linux needs fontconfig's development files (`libfontconfig-dev` on Debian and Ubuntu).

To try it without touching your own queue, set `PUPPY_HOME` to an empty folder.

## What works

- The live list, with progress, speed, time left and errors.
- Adding anything the dashboard's form takes, with a folder and a checksum.
- Pause, resume, start over, remove (optionally with the files), open, show in folder.
- Details: speed graph, segment or piece map, connections, path, source.
- Reconnecting, and restarting a daemon that speaks another protocol version.
- Light and dark, from the system or `theme` in puppy's config.
- Keys: Up and Down select, Space pauses or resumes, Delete removes, Ctrl+N adds.

## Not yet

- Picking some of a torrent's files (it can only take all of them), limits, queue order,
  seeding, updates, a tray icon, packaging.
- Any use on macOS or Windows.
- It takes the daemon connection, form parsing and formatting from `puppy-tui`, which
  brings terminal crates along. Those parts would move to a crate of their own.

## Layout

- `ui/`: the window, in Slint's language. `types.slint` is all that Rust and the UI share.
- `src/backend.rs`: a thread that talks to the daemon.
- `src/window.rs`: the window's state and what its buttons do.
- `src/view.rs`: what is shown for a download, as pure functions.

## License

The code here is under puppy's licenses. Slint has its own: this uses it under the
[royalty-free license](https://github.com/slint-ui/slint/blob/master/LICENSES/LicenseRef-Slint-Royalty-free-2.0.md),
which requires the Slint badge in the About window to stay.
