//! The unselected files of a file selection, kept out of the download folder.
//!
//! librqbit 9.1 opens every file of a torrent, selected or not, and writes into an
//! unselected file the part of a piece it shares with a selected neighbour, at its
//! offset in that file. A piece shared at the end of an unselected file makes the file
//! full length: a sparse file on most file systems, but written out in full (zeros) on
//! others such as exFAT and FAT32, and listed at full size everywhere, unplayable.
//!
//! So librqbit is given, for each unselected file, a file of puppy's own instead:
//! `<data_dir>/torrents/<id>.parts/<librqbit file index>` (see
//! [`storage`](crate::storage)). The download folder only gets the chosen files; the
//! shared pieces are still written, checked and seeded from there. The folder goes with
//! the download ([`remove`]).
//!
//! Downloads made before kept those pieces in placeholders in the download folder: a
//! restore moves what they hold into the parts folder ([`adopt`]).

use std::collections::BTreeSet;
#[cfg(unix)]
use std::fs::{File, OpenOptions};
use std::io;
#[cfg(unix)]
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use puppy_core::types::DownloadId;

use crate::selection::Chosen;
#[cfg(unix)]
use crate::selection::{Record, Stamp};
use crate::source::TorrentInfo;

/// `<data_dir>/torrents/<id>.parts`: download `id`'s unselected files.
pub(crate) fn dir(data_dir: &Path, id: DownloadId) -> PathBuf {
    data_dir.join("torrents").join(format!("{id}.parts"))
}

/// Removes a parts folder; already gone is fine.
pub(crate) fn remove(dir: &Path) -> io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Where a download's unselected files are: in `dir`, one per librqbit file index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Parts {
    dir: PathBuf,
    /// librqbit indices of the unselected files.
    lib: BTreeSet<usize>,
}

impl Parts {
    /// The parts of `info` with only `chosen`'s files selected; `None` when every file
    /// is (an ordered choice of every file).
    pub fn new(dir: PathBuf, info: &TorrentInfo, chosen: &Chosen) -> Option<Parts> {
        let lib: BTreeSet<usize> = (0..info.files.len())
            .filter(|i| !chosen.indices.contains(i))
            .filter_map(|i| info.lib_index.get(i).copied())
            .collect();
        (!lib.is_empty()).then_some(Parts { dir, lib })
    }

    /// Where unselected file `lib` (a librqbit index) is kept; `None`: not unselected.
    pub fn path(&self, lib: usize) -> Option<PathBuf> {
        self.lib
            .contains(&lib)
            .then(|| self.dir.join(lib.to_string()))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

/// Where a torrent's files are on disk: under `output`, but the unselected ones in
/// `parts`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Disk<'a> {
    pub output: &'a Path,
    pub parts: Option<&'a Parts>,
}

impl Disk<'_> {
    /// The file at `rel` in the torrent, librqbit index `lib`.
    pub fn path(&self, lib: usize, rel: &Path) -> PathBuf {
        self.parts
            .and_then(|p| p.path(lib))
            .unwrap_or_else(|| self.output.join(rel))
    }
}

/// The piece length of the `.torrent` `torrent`.
pub(crate) fn piece_length(torrent: &[u8]) -> Option<u64> {
    let meta = librqbit::torrent_from_bytes(torrent).ok()?;
    let info = meta.info.data.validate().ok()?;
    Some(u64::from(info.lengths().default_piece_length()))
}

/// Moves what the placeholders of `chosen` (those librqbit created in `output` before,
/// still as it left them: [`Stamp::still_ours`]) hold of the pieces they share into
/// `parts`, then deletes them and the folders they leave empty (never `output`).
/// `piece_length`: the torrent's. A placeholder whose parts file is already there is
/// just deleted. Returns `chosen` without placeholders: puppy no longer makes any, and
/// one that is not still ours is the user's. Blocking.
///
/// A piece is shared only at a file's start or end, so the first and last
/// `piece_length` bytes are copied, at their offsets, into a sparse file of the same
/// length and modification time (a fast-resume record of the placeholder still matches
/// it).
///
/// Unix only: elsewhere a new file is not sparse (NTFS would write the whole length
/// out), so the placeholders stay, recorded as before: deleting the download deletes
/// them, and the shared pieces are fetched again into the parts folder.
#[cfg(not(unix))]
pub(crate) fn adopt(
    _parts: &Parts,
    _output: &Path,
    _info: &TorrentInfo,
    _piece_length: u64,
    chosen: &Chosen,
) -> Chosen {
    chosen.clone()
}

/// See the other `adopt`.
#[cfg(unix)]
pub(crate) fn adopt(
    parts: &Parts,
    output: &Path,
    info: &TorrentInfo,
    piece_length: u64,
    chosen: &Chosen,
) -> Chosen {
    let record = &chosen.record;
    for &i in &record.created {
        let (Some(rel), Some(&lib), Some(stamp)) = (
            info.files.get(i),
            info.lib_index.get(i),
            record.stamps.iter().find(|s| s.index == i),
        ) else {
            continue;
        };
        let Some(to) = parts.path(lib) else {
            continue;
        };
        let from = output.join(rel);
        let ours = std::fs::symlink_metadata(&from)
            .ok()
            .and_then(|md| Stamp::of(i, &md))
            .is_some_and(|now| stamp.still_ours(&now, record.last_write_ns));
        if !ours {
            continue;
        }
        let moved = match std::fs::symlink_metadata(&to) {
            Ok(_) => Ok(()),
            Err(_) => copy_ends(&from, &to, piece_length),
        };
        if let Err(e) = moved {
            tracing::warn!(path = %from.display(), "moving a placeholder out: {e}");
            let _ = std::fs::remove_file(to.with_extension("tmp"));
            continue;
        }
        if let Err(e) = std::fs::remove_file(&from) {
            tracing::warn!(path = %from.display(), "removing a placeholder: {e}");
            continue;
        }
        let mut dir = from.parent();
        while let Some(d) = dir.filter(|d| d.starts_with(output) && *d != output) {
            if std::fs::remove_dir(d).is_err() {
                break;
            }
            dir = d.parent();
        }
    }
    let mut c = chosen.clone();
    c.record = Record {
        last_write_ns: record.last_write_ns,
        ..Record::default()
    };
    c
}

/// Copies the first and last `piece_length` bytes of `from` into a new sparse `to` of
/// the same length and modification time, synced. `to` appears complete or not at all
/// (written beside it, then renamed).
#[cfg(unix)]
fn copy_ends(from: &Path, to: &Path, piece_length: u64) -> io::Result<()> {
    let mut src = File::open(from)?;
    let md = src.metadata()?;
    let len = md.len();
    if let Some(d) = to.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = to.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut dst = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
    dst.set_len(len)?;
    let head = len.min(piece_length);
    let tail = len.saturating_sub(piece_length).max(head);
    for (start, end) in [(0, head), (tail, len)] {
        src.seek(SeekFrom::Start(start))?;
        dst.seek(SeekFrom::Start(start))?;
        let copied = io::copy(&mut (&mut src).take(end - start), &mut dst)?;
        if copied != end - start {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the placeholder got shorter",
            ));
        }
    }
    dst.flush()?;
    dst.set_modified(md.modified()?)?;
    dst.sync_all()?;
    drop(dst);
    std::fs::rename(&tmp, to)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(not(unix))]
    use crate::selection::Record;

    fn info(paths: &[&str]) -> TorrentInfo {
        TorrentInfo {
            info_hash: "0".repeat(40),
            name: "t".into(),
            total_bytes: 0,
            single_file: None,
            files: paths.iter().map(PathBuf::from).collect(),
            sizes: vec![0; paths.len()],
            // A padding file before the last one.
            lib_index: (0..paths.len())
                .map(|i| if i + 1 == paths.len() { i + 1 } else { i })
                .collect(),
        }
    }

    #[test]
    fn unselected_files_map_to_the_parts_folder() {
        let t = info(&["a", "b/c", "d"]);
        let c = Chosen::new(&t, vec![1], Record::default());
        let p = Parts::new(PathBuf::from("/data/1.parts"), &t, &c).unwrap();
        assert_eq!(p.path(0), Some(PathBuf::from("/data/1.parts/0")));
        assert_eq!(p.path(1), None);
        assert_eq!(p.path(3), Some(PathBuf::from("/data/1.parts/3")));
        let disk = Disk {
            output: Path::new("/out"),
            parts: Some(&p),
        };
        assert_eq!(disk.path(1, Path::new("b/c")), PathBuf::from("/out/b/c"));
        assert_eq!(
            disk.path(3, Path::new("d")),
            PathBuf::from("/data/1.parts/3")
        );
        let all = Chosen::new(&t, vec![0, 1, 2], Record::default());
        assert_eq!(Parts::new(PathBuf::from("/p"), &t, &all), None);
    }

    #[cfg(unix)]
    #[test]
    fn adopt_moves_only_placeholders_still_ours() {
        let d = tempfile::tempdir().unwrap();
        let out = d.path().join("out");
        std::fs::create_dir_all(out.join("x/y")).unwrap();
        let t = info(&["sel", "x/y/stub", "mine", "gone"]);
        let stub: Vec<u8> = (0..10u8).collect();
        std::fs::write(out.join("sel"), b"selected").unwrap();
        std::fs::write(out.join("x/y/stub"), &stub).unwrap();
        std::fs::write(out.join("mine"), b"m").unwrap();
        let mut c = Chosen::new(
            &t,
            vec![0],
            Record {
                created: vec![1, 2, 3],
                ..Record::default()
            },
        );
        c.stamp(&out, &t);
        // The user rewrote `mine` since: theirs now.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(out.join("mine"), b"user").unwrap();
        let parts = Parts::new(d.path().join("1.parts"), &t, &c).unwrap();
        let mtime = std::fs::metadata(out.join("x/y/stub"))
            .unwrap()
            .modified()
            .unwrap();

        let after = adopt(&parts, &out, &t, 3, &c);
        assert_eq!(after.record, Record::default());
        assert!(!out.join("x").exists(), "the stub and its emptied folders");
        assert_eq!(std::fs::read(out.join("mine")).unwrap(), b"user");
        assert_eq!(std::fs::read(out.join("sel")).unwrap(), b"selected");
        let kept = parts.path(1).unwrap();
        let got = std::fs::read(&kept).unwrap();
        assert_eq!(
            got,
            [0, 1, 2, 0, 0, 0, 0, 7, 8, 9],
            "both ends, at their offsets"
        );
        assert_eq!(std::fs::metadata(&kept).unwrap().modified().unwrap(), mtime);
        assert!(parts.path(2).is_some_and(|p| !p.exists()));
    }
}
