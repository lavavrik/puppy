//! `.torrent` URLs: an HTTP(S) URL whose path ends in `.torrent` is a torrent to add,
//! not a file to save. The client fetches it (with the user's headers and cookies, as
//! for a metalink: see `puppy_core::http::document`), checks that it is a torrent, and
//! keeps it in puppy's data folder; the daemon is then given that file as an ordinary
//! `.torrent` source. The file has to stay: a download queued or added paused reads it
//! only when it starts, and restore falls back to it.

use std::path::{Path, PathBuf};

use puppy_core::config::HttpConfig;
use puppy_core::http::document::{self, DocumentKind};
use puppy_core::types::RequestContext;

use crate::source::{MAX_TORRENT_FILE, parse_torrent};

/// The media type of a `.torrent` file.
pub const MEDIA_TYPE: &str = "application/x-bittorrent";

/// How a `.torrent` URL is fetched.
const DOCUMENT: DocumentKind = DocumentKind {
    noun: "the torrent file",
    accept: MEDIA_TYPE,
    max_bytes: MAX_TORRENT_FILE as usize,
};

/// The folder, in puppy's data folder, where fetched `.torrent` files are kept.
pub fn folder(data_dir: &Path) -> PathBuf {
    data_dir.join("fetched-torrents")
}

/// The `.torrent` URL that `s` is: HTTP(S) with a host, its path ending in `.torrent`
/// (any case; a query string, such as a tracker's passkey, does not matter).
pub fn detect(s: &str) -> Option<url::Url> {
    let url = url::Url::parse(s).ok()?;
    let torrent = matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some_and(|h| !h.is_empty())
        && url.path().to_ascii_lowercase().ends_with(".torrent");
    torrent.then_some(url)
}

/// Fetches the torrent at `url` (with `context`, through `cfg`'s proxy), checks it, and
/// writes it to `dir` as `<info hash>.torrent` (the same torrent fetched again replaces
/// its file). Returns the file's path. The error is a sentence for the user.
pub async fn fetch(
    cfg: &HttpConfig,
    url: &url::Url,
    context: &RequestContext,
    dir: &Path,
) -> Result<PathBuf, String> {
    let got = document::fetch(cfg, url, context, &DOCUMENT).await?;
    let info_hash = check(&got.bytes, got.content_type.as_deref())?;
    tokio::fs::create_dir_all(dir)
        .await
        .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let path = dir.join(format!("{info_hash}.torrent"));
    puppy_core::fsutil::atomic_write(&path, &got.bytes, true)
        .await
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    Ok(path)
}

/// The info hash of the fetched `bytes`, if they are a torrent puppy can add. Otherwise
/// what came instead, when the server said what it is (an HTML login page, say).
fn check(bytes: &[u8], content_type: Option<&str>) -> Result<String, String> {
    match parse_torrent(bytes) {
        Ok(info) => Ok(info.info_hash),
        Err(e) => match content_type {
            Some(t) if !is_torrent_media_type(t) => {
                Err(format!("not a torrent file: the server sent {t}"))
            }
            _ => Err(e.to_string()),
        },
    }
}

/// Whether `content_type` (parameters ignored) says `.torrent`: also the generic
/// `application/octet-stream`, which many servers send for one.
fn is_torrent_media_type(content_type: &str) -> bool {
    let essence = content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    essence == MEDIA_TYPE || essence == "application/octet-stream"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_torrent_urls() {
        for yes in [
            "https://example.org/a.torrent",
            "http://example.org/dir/A.TORRENT",
            "https://tracker.example/dl/x.torrent?passkey=abc",
            "https://example.org/a%20b.torrent#frag",
        ] {
            assert!(detect(yes).is_some(), "{yes}");
        }
        for no in [
            "https://example.org/a.iso",
            "https://example.org/a.torrent/",
            "https://example.org/get?file=a.torrent",
            "ftp://example.org/a.torrent",
            "magnet:?xt=urn:btih:abc",
            "/home/me/a.torrent",
            "a.torrent",
        ] {
            assert!(detect(no).is_none(), "{no}");
        }
    }

    #[test]
    fn says_what_came_instead() {
        let e = check(b"<html>log in</html>", Some("text/html; charset=utf-8")).unwrap_err();
        assert_eq!(
            e,
            "not a torrent file: the server sent text/html; charset=utf-8"
        );
        // Said to be a torrent, or nothing said: the parser's own reason.
        for t in [None, Some(MEDIA_TYPE), Some("application/octet-stream")] {
            let e = check(b"<html>", t).unwrap_err();
            assert!(e.contains("not a valid torrent file"), "{t:?}: {e}");
        }
    }
}
