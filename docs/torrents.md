# Torrents

Add a magnet link, the path of a `.torrent` file or a `.torrent` URL in the
dashboard's add form (`a`), or with `puppy add`. A `.torrent` is copied into the daemon's data directory
(`torrents/<id>.torrent`) so the download can be restored after a restart
even if the original is moved; a magnet's metadata is kept there too once it
has been fetched, so a restart needs no network to restore it. A single-file
torrent goes straight into the download directory; a multi-file torrent, or
any magnet, into its own folder there. Existing files are never overwritten:
a taken folder name gets a counter (`Show (1)`), and a single file whose name
is taken goes into a folder of its own (`file.iso (1)/file.iso`). The torrent
engine starts (and opens its ports) only once the first torrent is added.
Things to know about v1:

- **Torrent URLs**<a id="torrent-urls"></a>: an `http(s)` URL whose path ends
  in `.torrent` (any case; a query string such as a tracker passkey is fine)
  is a torrent, not a file to save. `puppy add` and the dashboard fetch it
  first (asking for `application/x-bittorrent`, through the configured proxy;
  `--header`, `--cookie` and `--referer` go to its site only, and a redirect
  from HTTPS to plain HTTP is refused), check that it is a torrent, keep it in
  the data directory as `fetched-torrents/<info hash>.torrent`, and add that
  file. An error page instead (a login page, say) is reported and nothing is
  added. Torrent options (`--files`, `--seed-ratio`, …) apply to it;
  `--checksum` and `--mirror` do not. A `.torrent` clicked in the browser is
  handled the same way by the native host, with the browser's cookies, and is
  recognized by its URL or by the file name the browser gives it (see
  [Browser downloads](browser.md)). Fetching happens in the client, as for [metalinks](metalink.md), so a daemon from
  before this feature takes the file as it is.

- **File names**: a name in the torrent that is unsafe on some OS is written
  under a safe one, the same on every platform: `<>:"|?*` become `_`, control
  characters and trailing dots and spaces are dropped, and Windows device
  names (`CON`, `nul.txt`, `COM1`, …) get a leading `_`. So
  `SIGNUM: Sci-fi Pack/` lands as `SIGNUM_ Sci-fi Pack/`, and the file list
  shows the names as written. A torrent is refused only if a name cannot be a
  file name at all (empty, `.`, `..`, a path separator), or if a renamed file
  would land on another file's path (ignoring case).

- **Seeding**: a finished torrent seeds (state `seeding`) until `seed_ratio`
  or `seed_time` is reached, then shows as completed. Seeding torrents never
  occupy one of the `max_active` download slots.
- **Choosing files**: `puppy add --files SPEC` downloads only some files of a
  torrent; `--choose` (or the file picker) waits for you in the `choosing`
  state first. See "Command line". Torrents added from the dashboard always
  ask: once a multi-file torrent's contents are known the file picker opens
  (a folder tree with checkboxes; `Space` toggles, `a`/`n` all/none, `/`
  filters by path, `←`/`→` fold, `Enter` (or `y`) confirms; with a filter,
  `a`/`n` act on the shown files; drag its border, or `<`/`>` and `-`/`+`,
  to resize it around its center, `0` or a double click on the border to fit
  it again; the size is remembered). `Esc` leaves it
  waiting; `c` reopens it. By default the picker's files download **one at
  a time, top to bottom** (folders first, as the list shows them): the next
  file starts only once the one before it is complete. This can be slower on
  thin swarms; `o` (or a click on "one at a time, in list order") turns it
  off, so every selected file downloads at once. The order survives a
  restart. The folder layout is fixed when the torrent starts
  waiting: if a file of it appears on disk meanwhile, choosing fails and the
  torrent must be removed and added again.
- **Piece map**: the detail pane shows the exact set of verified pieces, read
  from librqbit while the torrent is live or paused. When librqbit has none
  (while it checks the data, or after an error): a complete torrent shows
  its selected pieces as had; otherwise the last exact map seen is shown;
  before there was one (after a restart, until the check is done) the map
  is synthesized from per-file progress, assuming each file fills in order.
  After a fast resume the exact map is back within moments.
- **Per-torrent speed limits** can only be set while the torrent is queued
  or waiting for its files to be chosen, before it starts (librqbit takes a torrent's limit only when it is added);
  later the dashboard says so and the limit is not kept. The global limits
  apply to torrents at any time.
- **After a daemon restart** a torrent goes on from the pieces it had when
  the daemon stopped (fast resume). At a clean stop (`puppy stop`, or any
  normal shutdown) the daemon flushes each torrent's files to disk and keeps
  its piece map and the size and modification time of its files
  (`torrents/<id>.resume`). It keeps none for a torrent whose file is shorter
  than the pieces it had, or was modified after the torrent last wrote to it
  (for example a seeding torrent's file edited by another program). On
  restore, if the files are exactly as recorded, up to 64 of the recorded
  pieces are read back and their hashes checked; the torrent then shows its
  progress at once instead of re-checking all its data. Otherwise it checks
  the data already on disk in full before it goes on, showing 0 until the
  check is done (a large library takes a while): after the daemon was killed
  or crashed, when there was no record, when a file was changed, moved,
  truncated or deleted while the daemon was down, when a checked piece is
  bad, or when the `.torrent` changed. A record is used once: after a
  restart, only the next clean stop writes a new one.
- **Deleting a torrent's files** (also once it has completed) deletes exactly
  the files the torrent lists, then its folders once empty; anything else in
  them stays. A torrent whose `.torrent` file is gone (shown as "torrent file
  missing") leaves its files on disk, even when asked to delete them.
- **Choosing only some files**: only the chosen files are written to the
  download folder. A piece shared by a chosen file and an unchosen one is
  still needed to check (and seed) the chosen file: puppy keeps the unchosen
  file's part of it in its data folder (`torrents/<id>.parts`, a sparse file
  per unchosen file), deleted with the download. A file that was already at
  an unchosen path is never touched. Downloads made with puppy 0.2.7 or older
  left placeholders for unchosen files in the download folder (full size but
  unplayable when they ended in a shared piece): on Linux and macOS the first
  restart moves the shared pieces out and deletes the placeholders puppy
  created, as long as they are unchanged; a file you replaced or edited stays.
  On Windows they stay until the download is deleted.
- **DHT is on by default, UPnP is off.** Trackers and local peer discovery are
  used too (`lsd = false` turns the latter off). If the torrent engine cannot
  start, torrents fail with "torrent engine unavailable (see daemon log)" and
  are retried automatically.

State lives in the platform data directory (`~/.local/share/puppy`,
`~/Library/Application Support/puppy` or `%APPDATA%\puppy`); the daemon's log
is `logs/puppyd.log` there. `config.toml` lives in the config directory
(`~/.config/puppy` on Linux, the data directory elsewhere). Setting
`PUPPY_HOME=<dir>` relocates both (config in `<dir>/config`, data in `<dir>/data`).
