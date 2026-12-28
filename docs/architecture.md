# Architecture

puppy is one binary playing several roles. A long-running **daemon** owns every
download, the queue and the state on disk. Everything you interact with (the
dashboard, the scriptable commands, the browser extension's native host) is a
short-lived **client** that talks to the daemon over a per-user local socket. So
downloads keep going when no client is open, and every client sees the same
queue.

```mermaid
flowchart LR
    subgraph clients["Clients (crates/puppy, puppy-tui)"]
        TUI["Dashboard<br/>puppy"]
        CLI["Commands<br/>puppy add / ls / wait …"]
        NH["Native host<br/>puppy native-host"]
    end
    EXT["Browser extension<br/>(extension/, MV3)"] -- "native messaging<br/>(stdin/stdout)" --> NH

    TUI & CLI & NH -- "puppy-client" --> SOCK(("local socket<br/>Unix socket / named pipe<br/>NDJSON, puppy-proto"))

    subgraph daemon["Daemon (puppy-daemon)"]
        SRV["Server"] --> MGR["Manager<br/>queue · scheduler · retries · limits"]
        MGR --> STORE[("state.json")]
        MGR --> NOTIFY["Notifications"]
        UPD["Updater"]
    end
    SOCK --> SRV

    MGR -- "Engine trait" --> URL["URL engine (puppy-core)<br/>HTTP(S) · FTP(S) · SFTP<br/>mirrors · Metalink"]
    MGR -- "Engine trait" --> TOR["Torrent engine (puppy-torrent)<br/>librqbit inside"]
```

## Crates

| Crate | Role |
|---|---|
| `puppy` | The binary: argument parsing, the scriptable commands (`cli/`), the native messaging host (`native_host/`), `puppy browser install` (`browser/`). Runs the daemon with `puppy daemon`. |
| `puppy-tui` | The dashboard. |
| `puppy-client` | Connecting to the daemon (starting one if needed), requests, events. |
| `puppy-proto` | The wire protocol: request, reply and event types, plus line framing. |
| `puppy-daemon` | Paths, config, the state store, the manager, the server, notifications, self-update. |
| `puppy-core` | The `Engine` trait, shared types and the URL engine (HTTP(S), FTP(S), SFTP, mirrors, Metalink, checksums, rate limiting). |
| `puppy-torrent` | `TorrentEngine`: librqbit behind the `Engine` trait. No librqbit type appears in its public API. |
| `puppy-gui` | A prototype desktop window, outside the workspace. See its [README](../crates/puppy-gui/README.md). |
| `puppy-testserver` | HTTP, FTP(S), SFTP and fake GitHub servers for tests, with throttling and injected failures. |

`puppy-core` is at the bottom, and the engines (`puppy-core`, `puppy-torrent`) know
nothing about the daemon, the protocol or the clients. `puppy-proto` builds on
`puppy-core`'s types, `puppy-daemon` on both plus `puppy-torrent`, and the clients
(`puppy-client`, `puppy-tui`) use `puppy-daemon` only for its platform paths and
for starting it in tests.

## The protocol

Clients and the daemon exchange newline-delimited JSON (`puppy-proto`). Every line
is size-capped. A connection starts with `hello`, which carries `PROTOCOL_VERSION`.
After that, each request carries a `req_id` and gets exactly one reply with the
same id. A client that sends `subscribe` also receives a stream of events:
periodic snapshots plus `Added`, `Completed`, `Failed`, `NeedsAttention` and others.

The protocol is built to evolve without breaking older clients:

- New request methods are additive. The server parses leniently, so an unknown
  method gets a `bad_request` reply with the right `req_id`.
- Every enum the daemon sends has an `Unknown` catch-all, so a new variant decodes
  as `Unknown` instead of failing the whole message.
- New optional fields are additive. A new required field, or a change of meaning,
  bumps `PROTOCOL_VERSION`.
- Downloads go over the wire as `WireState`, not puppy-core's internal state type.
  The internal type can then stay exhaustive.

**Access control.** On Unix the socket is created mode 0600 inside a 0700
directory, and both sides check the peer's credentials. The daemon drops
connections from other users, and the client refuses a socket squatted by someone
else (`puppy-client/src/peer.rs`). On Windows the named pipe's DACL admits only
the current user. This matters because requests carry cookies and credentials.

**Back-pressure.** The server answers requests on separate tasks, so a slow one
never blocks the others. It caps the requests in flight per connection, and
past that cap it stops reading. A client that never reads events gets events
dropped (and a warning) rather than stalling the daemon.

## The daemon

`lifecycle.rs` wires everything together. It sets up logging, takes the
single-instance lock, cleans up a stale socket, loads the config and the store,
builds the engines, the manager and the server, and then runs until one of these:
a `shutdown` request, a signal, or (when a client started the daemon on demand)
an idle timeout. Shutdown is graceful: engines pause their transfers and state
is flushed.

**The manager** (`manager/`) is the core of the daemon:

- It holds the download list and queue order in one `std::sync::Mutex<State>`,
  never held across an `.await`.
- The scheduler starts queued downloads on the engine that accepts their source,
  at most `max_active` at a time.
- Long engine calls (probing a new URL, validating before a resume) run as spawned
  **jobs**. While a job is in flight, commands that race it (pause, remove) leave a
  request on the job, and the job settles it when the engine call returns.
- Transient failures (network errors, timeouts, HTTP 5xx/429/408) are retried with
  exponential backoff for as long as the daemon runs. Permanent failures and
  "the remote file changed" go to the user as *failed* or *needs attention*.
- `budget.rs` splits the global download limit across the engines.
- Engine events feed back into the state, snapshots for clients and desktop
  notifications. Notifications go through a bounded queue and a worker thread,
  so a missing notification server can't block anything.

**The store** (`store.rs`) is `state.json` in the data directory. It holds
downloads, queue order and runtime settings, plus the request contexts
(cookies, headers) needed to resume. That's why it is written atomically
(temp file and rename) and readable only by the user. On start, `restore.rs`
re-adds every unfinished download to its engine in `Restore` mode.

**The updater** (`update/`) checks GitHub once a day. It installs a release (with
its checksum verified) only while nothing is downloading and no client is
connected. Then it swaps the binary in place and shuts the daemon down. The next
client, or the login service, starts the new binary.

## Engines

The manager sees downloads only through the `Engine` trait
(`puppy-core/src/engine.rs`): `add` (in `Fresh` or `Restore` mode), `pause`,
`resume`, `remove`, `status`, `detail`, limits, and a broadcast channel of
`EngineEvent`s. Adding a new protocol means writing an engine, or a transport
inside the URL engine. The daemon and the clients don't change.

### URL engine (`puppy-core`)

`HttpEngine` manages one `HttpDownload` per id. The name is historical: one
download's **locations** (its URL and any mirrors) can each be HTTP(S), FTP(S)
or SFTP. Each protocol supplies the same three pieces: `probe` (size,
validators, range support, file name), `validate` (is the remote file still the
one the `.part` holds bytes of?) and `worker` (download one byte range).
Everything else is shared:

- **Segmentation.** `segments.rs` plans byte ranges, and idle workers steal half of
  the largest remaining range. Workers spread over the locations, and a failing
  mirror is dropped while the others carry on.
- **Files.** Data goes to `<name>.part`. A crash-safe sidecar, `<name>.part.puppy`,
  records each segment's progress. Only a finished, checksum-verified file is
  renamed to its final name. Every handle to `.part` lives inside one `transfer`
  call and is closed before finalizing, because Windows can't rename or delete
  an open file.
- **Safe resume.** Before continuing from a sidecar, the file is revalidated. HTTP
  uses ETag or Last-Modified, FTP uses `SIZE` + `MDTM`, and without validators
  puppy re-fetches spot ranges and compares them byte for byte. A changed remote
  file is never silently continued.
- **Redirects** are followed by puppy itself (`http/redirect.rs`), not by
  reqwest. Each hop then gets only what a browser would send it: no cookies or
  custom headers across origins.
- **Rate limits.** Token buckets (`limiter.rs`): every chunk is charged against
  both the per-download and the engine-wide bucket.
- **SFTP** logs in without prompting (ssh-agent, then unencrypted key files, then
  the URL's password) and refuses unknown host keys. There is no trust on first
  use; `puppy ssh trust` adds a key.
- **Metalink** documents expand into one download per file, with its mirrors and
  its strongest hash as the checksum. They are fetched in the client
  (`http/document.rs`), as `.torrent` URLs are (`puppy-torrent/src/remote.rs`),
  which then hand the daemon an ordinary `.torrent` file.

### Torrent engine (`puppy-torrent`)

One librqbit `Session` sits behind the `Engine` trait. A poll task maps
librqbit's stats to puppy's status every 500 ms, emits events and runs seeding
(ratio and time targets, counted across restarts). File selection and seeding
records live in sidecars under the data directory.

puppy's own store stays the source of truth. librqbit's session persistence is
used only for piece bitmaps (**fast resume**), and puppy writes those itself at
a clean shutdown and uses them only when the files on disk still match its
record. Otherwise the torrent is rechecked.

## The dashboard

`puppy-tui` is split so that almost all of it is pure and testable:

- `app/`: a state machine. `App::update(msg, now)` folds a message (key, mouse,
  daemon event, command result, tick) into the state and returns the daemon
  commands (`Cmd`) to run. No I/O and no clock.
- `ui/` and `widgets/`: pure drawing from `App` into a ratatui buffer. This
  includes the segment strip, the piece map, popups and hit regions for the mouse.
- `runtime.rs`: the only module that does terminal I/O. It sets up raw mode and
  the alternate screen (restored on every exit path, panics included), runs the
  event loop, executes `Cmd`s on spawned tasks and redraws at most once per frame.
- `api.rs`: `DaemonApi`, the dashboard's view of the daemon. It's implemented
  over `puppy-client`, and faked in tests.

Rendering tests (`tests/render.rs`) draw into buffers at fixed sizes and themes.
The README screenshot comes from the same code (`scripts/hero.sh`).

## Browser downloads

The MV3 extension intercepts a download and sends the URL, cookies, referer and
headers to `puppy native-host`. The browser starts that process and talks to
it over native messaging. The host forwards the request to the daemon like any
other client, starting the daemon if needed. Its stdout carries only framed
replies, and it never logs, because requests contain cookies. `puppy browser
install` registers the host manifest for each Chrome-family browser it finds
(Windows: in the registry).

## On disk

| What | Where |
|---|---|
| Config | `config.toml` in `~/.config/puppy` (Linux) or the data directory |
| State | `state.json` in the data directory (`~/.local/share/puppy`, `~/Library/Application Support/puppy`, `%APPDATA%\puppy`) |
| Daemon log | `logs/puppyd.log` in the data directory |
| Dashboard layout | `tui.toml` in the data directory |
| Torrent sidecars, fast resume | under the data directory |
| In-progress files | `<name>.part` and `<name>.part.puppy` next to the destination |

`PUPPY_HOME=<dir>` relocates config and data, which the tests use to run
isolated daemons.

## Testing

Tests run against the real thing wherever possible. `puppy-testserver` serves
HTTP, FTP(S) (with test certificates generated at run time) and SFTP. It can
throttle, drop connections, change files mid-download and omit validators.
Daemon and CLI tests start real daemons under a temporary `PUPPY_HOME`. CI
runs fmt, clippy (`-D warnings`) and the whole workspace's tests on Linux,
macOS and Windows, on x86_64 and ARM64.
