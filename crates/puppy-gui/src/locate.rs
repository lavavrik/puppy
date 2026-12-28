//! Finding the `puppy` binary, which the window needs to start a daemon.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

const EXE: &str = if cfg!(windows) { "puppy.exe" } else { "puppy" };

/// `PUPPY_BIN` if set, else the first `puppy` found: next to this program, on `PATH`,
/// then where the install scripts put it (a desktop's `PATH` often lacks that).
pub fn puppy() -> Option<PathBuf> {
    if let Some(bin) = std::env::var_os("PUPPY_BIN").filter(|v| !v.is_empty()) {
        return Some(bin.into());
    }
    let own = std::env::current_exe().and_then(|e| e.canonicalize()).ok();
    let installed = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(|d| Path::new(&d).join(r"Programs\puppy"))
    } else {
        std::env::home_dir().map(|h| h.join(".local/bin"))
    };
    first_in(
        own.as_deref().and_then(Path::parent),
        std::env::var_os("PATH").as_deref(),
        installed.as_deref(),
    )
}

fn first_in(own: Option<&Path>, path: Option<&OsStr>, installed: Option<&Path>) -> Option<PathBuf> {
    own.map(Path::to_path_buf)
        .into_iter()
        .chain(path.into_iter().flat_map(std::env::split_paths))
        .chain(installed.map(Path::to_path_buf))
        // An empty or relative `PATH` entry would mean the current folder.
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(EXE))
        .find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_beside_itself_then_path_then_the_install_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = |name: &str| {
            let d = tmp.path().join(name);
            std::fs::create_dir(&d).unwrap();
            d
        };
        let (own, on_path, installed) = (dir("own"), dir("path"), dir("installed"));
        let path = std::env::join_paths([Path::new("relative"), &on_path]).unwrap();
        let find = || first_in(Some(&own), Some(&path), Some(&installed));

        assert_eq!(find(), None);
        for d in [&installed, &on_path, &own] {
            std::fs::write(d.join(EXE), "").unwrap();
            assert_eq!(find(), Some(d.join(EXE)));
        }
    }
}
