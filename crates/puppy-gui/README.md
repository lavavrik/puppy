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

What the dashboard and the `puppy` command do for a person:

- The live list with progress, speed, time left and errors, a filter by name, address or
  state, and totals.
- Adding addresses, magnet links, `.torrent` and `.meta4` files, several at once, with every
  option of `puppy add`: folder, name, checksum, mirrors, headers, cookies, limits and the
  rest. Lists in the `--input-file` format, too.
- Choosing a torrent's files, and seeing which ones were chosen.
- Pause, resume, start over (one or all), remove (optionally with the files), open, show in
  folder, queue order, speed limits, seeding goals.
- Settings: downloads at once, limits for everything, browser setup, SFTP server keys.
- Checking for an update and installing it. That updates `puppy`, not this program.
- Stopping the daemon, reconnecting, and restarting one that speaks another protocol version.
- Light and dark, from the system, `theme` in puppy's config, or the View menu until it quits.
- The dashboard's keys; Help, Keyboard lists them.

`wait`, `watch`, `completions` and `--json` stay in the terminal: they are for scripts.

## Not yet

- A tray icon, packaging, updating itself.
- File dialogs on Linux go through the desktop portal. Without one, "Browse…" does nothing
  and a path has to be typed.
- It takes the daemon connection, form parsing and formatting from `puppy-tui`, which
  brings terminal crates along. Those parts would move to a crate of their own.

## Layout

- `ui/`: the window, in Slint's language. `types.slint` is all that Rust and the UI share.
- `src/backend.rs`: a thread that talks to the daemon and runs `puppy`.
- `src/cli.rs`: the `puppy` runs, for what only the command does (`add` with all its options,
  browser setup, updates), and reading their `--json` output. Addresses, headers and cookies
  go through standard input: other users of the computer can see arguments.
- `src/window.rs`: the window's state and what its buttons do.
- `src/view.rs`: what is shown for a download, as pure functions.

## License

The code here is under puppy's licenses. Slint has its own: this uses it under the
[royalty-free license](https://github.com/slint-ui/slint/blob/master/LICENSES/LicenseRef-Slint-Royalty-free-2.0.md),
which requires the Slint badge in the About window to stay.
