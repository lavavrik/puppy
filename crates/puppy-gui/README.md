# puppy-gui (prototype)

A desktop window for puppy, built with [Slint](https://slint.dev). It is one more client
of the daemon, like the terminal dashboard: both show the same queue, and closing the
window leaves downloads running.

## Install

It uses the `puppy` program, so [install that](https://github.com/lavavrik/puppy#install)
first. Then download `puppy-gui-<version>-<platform>` from the
[latest release](https://github.com/lavavrik/puppy/releases/latest) and unpack it anywhere.

- **Linux:** run `puppy-gui`. It needs glibc 2.35 or newer and fontconfig, which desktops
  have. There is no static (musl) build.
- **macOS:** open `puppy.app`. It is not signed by an Apple developer account, so macOS
  refuses at first: allow it in System Settings, Privacy & Security, or run
  `xattr -dr com.apple.quarantine puppy.app`.
- **Windows:** run `puppy-gui.exe`. It is not signed, so SmartScreen may warn once.

`puppy` updates itself; the window does not yet, so download its new version now and then.

## Build it

It has its own `Cargo.lock` and is not a workspace member, so the main build does not
involve it. Its workflow (`.github/workflows/gui.yml`) checks it on Linux, macOS and
Windows, and packages it and opens the window on every platform it is released for. The
release workflow calls that one and publishes its archives.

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

- A tray icon, an installer, an app icon, signing, updating itself.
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
