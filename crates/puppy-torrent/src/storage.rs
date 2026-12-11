//! librqbit's file storage, writing each file under its safe name.
//!
//! librqbit writes a torrent's files at their paths in the torrent. A name that is
//! unsafe on some OS (`a: b`, `con.txt`, `x.`) is accepted by puppy but written under
//! another name ([`source::disk_path`]): [`SafeNamesFactory`] wraps librqbit's
//! filesystem storage and hands it the renamed paths, so librqbit writes, checks and
//! deletes the same files puppy lists ([`source::TorrentInfo::files`] goes through the
//! same mapping). With a file selection it also hands librqbit, for each unselected
//! file, a file of puppy's own outside the download folder ([`parts`](crate::parts)).

use std::any::TypeId;
use std::collections::HashMap;
use std::io::IoSlice;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use librqbit::storage::filesystem::FilesystemStorageFactory;
use librqbit::storage::{BoxStorageFactory, StorageFactory, StorageFactoryExt, TorrentStorage};
use librqbit::{ManagedTorrentShared, TorrentMetadata};

use crate::parts::Parts;
use crate::source::{disk_component, disk_path};

/// The session's storage factory (`SessionOptions::default_storage_factory`).
pub(crate) fn factory() -> BoxStorageFactory {
    SafeNamesFactory::default().boxed()
}

/// The storage factory of a torrent with unselected files: those are kept in `parts`
/// (`AddTorrentOptions::storage_factory`).
pub(crate) fn with_parts(parts: Parts) -> BoxStorageFactory {
    SafeNamesFactory {
        parts: Some(Arc::new(parts)),
    }
    .boxed()
}

/// librqbit's filesystem storage with safe names, and the unselected files of a file
/// selection in `parts`.
#[derive(Default, Clone)]
pub(crate) struct SafeNamesFactory {
    parts: Option<Arc<Parts>>,
}

impl StorageFactory for SafeNamesFactory {
    type Storage = SafeNames;

    fn create(
        &self,
        shared: &ManagedTorrentShared,
        metadata: &TorrentMetadata,
    ) -> anyhow::Result<SafeNames> {
        Ok(SafeNames {
            inner: Box::new(FilesystemStorageFactory::default().create(shared, metadata)?),
            renamed: Default::default(),
            parts: self.parts.clone(),
        })
    }

    /// Answers as the filesystem storage too: librqbit's session persistence (puppy's
    /// stored piece maps) only works with that, and the files are on disk all the same.
    fn is_type_id(&self, type_id: TypeId) -> bool {
        type_id == TypeId::of::<Self>() || type_id == TypeId::of::<FilesystemStorageFactory>()
    }

    fn clone_box(&self) -> BoxStorageFactory {
        self.clone().boxed()
    }
}

/// A filesystem storage that writes each file at its [`disk_path`].
pub(crate) struct SafeNames {
    inner: Box<dyn TorrentStorage>,
    /// librqbit's path of each file and of each folder above one (what it passes to
    /// `remove_file` / `remove_directory_if_empty`) -> where it is on disk. Filled by
    /// `init`.
    renamed: Arc<HashMap<PathBuf, PathBuf>>,
    /// Where the unselected files go (absolute paths, outside the output folder).
    parts: Option<Arc<Parts>>,
}

impl SafeNames {
    /// Where librqbit's `path` is on disk. A path `init` did not see (never expected)
    /// is passed on made safe, so nothing outside the output folder is touched.
    fn on_disk(&self, path: &Path) -> PathBuf {
        match self.renamed.get(path) {
            Some(p) => p.clone(),
            None => disk_path(path.iter().map(|c| c.to_string_lossy())),
        }
    }
}

impl TorrentStorage for SafeNames {
    /// Hands librqbit's storage the files' safe paths, built from the torrent's own
    /// path components (`file_infos` holds them joined, which on Windows reads `C:evil`
    /// as a drive). Both lists come from the same metainfo, in the same order. An
    /// unselected file is given its absolute path in the parts folder (librqbit joins
    /// it to the output folder, which keeps an absolute path as it is).
    fn init(
        &mut self,
        shared: &ManagedTorrentShared,
        metadata: &TorrentMetadata,
    ) -> anyhow::Result<()> {
        let mut file_infos = metadata.file_infos.clone();
        let mut renamed = HashMap::new();
        let parted = |i: usize| self.parts.as_deref().and_then(|p| p.path(i));
        for (i, (fi, details)) in file_infos
            .iter_mut()
            .zip(metadata.info.iter_file_details())
            .enumerate()
        {
            // librqbit's path and the safe one, a component at a time: each prefix is a
            // folder librqbit may ask to remove (the last one is the file).
            let (mut theirs, mut ours) = (PathBuf::new(), PathBuf::new());
            for c in details.filename.iter_components() {
                theirs.push(&*c);
                ours.push(&*disk_component(&c));
                renamed
                    .entry(theirs.clone())
                    .or_insert_with(|| ours.clone());
            }
            if let Some(kept) = parted(i).filter(|_| !fi.attrs.padding) {
                renamed.insert(theirs, kept.clone());
                ours = kept;
            }
            fi.relative_filename = ours;
        }
        if let Some(p) = &self.parts
            && let Err(e) = std::fs::create_dir_all(p.dir())
        {
            anyhow::bail!("creating {}: {e}", p.dir().display());
        }
        self.renamed = Arc::new(renamed);
        let safe = TorrentMetadata {
            info: metadata.info.clone(),
            torrent_bytes: metadata.torrent_bytes.clone(),
            info_bytes: metadata.info_bytes.clone(),
            file_infos,
        };
        self.inner.init(shared, &safe)
    }

    fn pread_exact(&self, file_id: usize, offset: u64, buf: &mut [u8]) -> anyhow::Result<()> {
        self.inner.pread_exact(file_id, offset, buf)
    }

    fn pwrite_all(&self, file_id: usize, offset: u64, buf: &[u8]) -> anyhow::Result<()> {
        self.inner.pwrite_all(file_id, offset, buf)
    }

    fn pwrite_all_vectored(
        &self,
        file_id: usize,
        offset: u64,
        bufs: [IoSlice<'_>; 2],
    ) -> anyhow::Result<usize> {
        self.inner.pwrite_all_vectored(file_id, offset, bufs)
    }

    // librqbit passes its own paths here (`file_infos`, not the ones given to `init`).
    fn remove_file(&self, file_id: usize, filename: &Path) -> anyhow::Result<()> {
        self.inner.remove_file(file_id, &self.on_disk(filename))
    }

    fn remove_directory_if_empty(&self, path: &Path) -> anyhow::Result<()> {
        self.inner.remove_directory_if_empty(&self.on_disk(path))
    }

    fn ensure_file_length(&self, file_id: usize, length: u64) -> anyhow::Result<()> {
        self.inner.ensure_file_length(file_id, length)
    }

    fn take(&self) -> anyhow::Result<Box<dyn TorrentStorage>> {
        Ok(Box::new(SafeNames {
            inner: self.inner.take()?,
            renamed: self.renamed.clone(),
            parts: self.parts.clone(),
        }))
    }
}
