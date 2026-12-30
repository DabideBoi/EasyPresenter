//! The operator's own pictures and videos, copied into `<data>/files`.
//!
//! The program names every stored file itself; what a file is, its first bytes say.

use crate::Result;
use crate::library::Library;
use futures_util::{Stream, StreamExt};
use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;
use std::path::{Path, PathBuf};
use tokio::io::AsyncWriteExt;

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS files(id INTEGER PRIMARY KEY, file TEXT NOT NULL UNIQUE, name TEXT NOT NULL);
";

/// The largest file taken.
pub const MAX: u64 = 4 << 30;
/// What an upload must leave free on the disk.
pub const SPARE: u64 = 1 << 30;
/// Enough of a file to tell what it is.
pub const HEAD: usize = 64;

const ACCEPTED: &str = "Only JPG and PNG pictures and MP4 and WebM videos can be used.";
const TOO_BIG: &str = "That file is larger than 4 GB, which is the most that can be copied.";
const NO_ROOM: &str = "There is not enough free space on the church computer for that file.";
const CUT_OFF: &str = "The copy was cut off, so nothing was added. Try again.";
const NOT_SAVED: &str = "The church computer could not save that file.";

/// The extension a file of these first bytes is stored with, or why it is refused.
pub fn sniff(head: &[u8]) -> std::result::Result<&'static str, String> {
    let refused = |more: &str| Err(format!("{more}{ACCEPTED}"));
    if head.starts_with(&[0xff, 0xd8, 0xff]) {
        return Ok("jpg");
    }
    if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Ok("png");
    }
    // WebM and MKV begin alike; the document type near the start says which
    if head.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) && head.windows(4).any(|w| w == b"webm") {
        return Ok("webm");
    }
    let mov = "This is a MOV video, as iPhones record them. Save or convert it as MP4 first. ";
    match (head.get(4..8), head.get(8..12)) {
        (Some(b"ftyp"), Some(brand)) => match brand {
            b"heic" | b"heix" | b"heim" | b"heis" | b"hevc" | b"mif1" | b"msf1" => refused(
                "This is an iPhone HEIC picture. Send it as JPG, or on the iPhone choose \
                 Settings, Camera, Formats, Most Compatible. ",
            ),
            b"qt  " => refused(mov),
            b"avif" | b"avis" | b"M4A " | b"M4B " | b"crx " => refused(""),
            brand if brand.starts_with(b"3g") => refused(""),
            _ => Ok("mp4"),
        },
        // QuickTime from before it named itself
        (Some(b"moov" | b"mdat" | b"wide"), _) => refused(mov),
        _ => refused(""),
    }
}

pub fn is_video(file: &str) -> bool {
    file.ends_with(".mp4") || file.ends_with(".webm")
}

pub fn content_type(file: &str) -> &'static str {
    match file.rsplit_once('.').map(|(_, end)| end) {
        Some("jpg") => "image/jpeg",
        Some("png") => "image/png",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        _ => "application/octet-stream",
    }
}

pub fn folder(data: &Path) -> PathBuf {
    data.join("files")
}

#[derive(Serialize, Clone, Debug)]
pub struct Stored {
    pub file: String,
    pub name: String,
    pub video: bool,
    pub size: u64,
    /// Listed, but no longer on the disk.
    pub missing: bool,
}

/// The name of a stored file, if it is listed.
pub fn name_of(db: &Connection, file: &str) -> Result<Option<String>> {
    Ok(db
        .query_row("SELECT name FROM files WHERE file = ?1", [file], |r| r.get(0))
        .optional()?)
}

/// Newest first.
pub fn list(lib: &Library, data: &Path) -> Result<Vec<Stored>> {
    let rows: Vec<(String, String)> = lib.with(|db| {
        let mut query = db.prepare_cached("SELECT file, name FROM files ORDER BY id DESC")?;
        let rows = query.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    })?;
    let stored = rows.into_iter().map(|(file, name)| {
        let size = std::fs::metadata(folder(data).join(&file)).ok().map(|m| m.len());
        Stored {
            video: is_video(&file),
            missing: size.is_none(),
            size: size.unwrap_or(0),
            file,
            name,
        }
    });
    Ok(stored.collect())
}

/// Removes the disk file and then its row; a file already gone is not an error.
pub fn delete(lib: &Library, data: &Path, file: &str) -> Result<()> {
    if lib.with(|db| name_of(db, file))?.is_none() {
        return Ok(());
    }
    match std::fs::remove_file(folder(data).join(file)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            eprintln!("could not delete {file}: {e}");
            return Err("that file could not be deleted; try again in a moment".into());
        }
        _ => {}
    }
    lib.with(|db| Ok(db.execute("DELETE FROM files WHERE file = ?1", [file])?))?;
    Ok(())
}

/// Removes what a crashed or killed run left half copied.
pub fn clean(lib: &Library, data: &Path) {
    let Ok(entries) = std::fs::read_dir(folder(data)) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(file) = name.to_str().and_then(|n| n.strip_suffix(".part")) else {
            continue;
        };
        // a row is written just before the rename, so one may be there
        let gone = lib.with(|db| Ok(db.execute("DELETE FROM files WHERE file = ?1", [file])?));
        if let Err(e) = gone.and_then(|_| Ok(std::fs::remove_file(entry.path())?)) {
            eprintln!("could not remove a half-copied file: {e}");
        }
    }
}

/// Whether `size` more bytes may be copied with `free` bytes left; unknown is allowed.
pub fn room(size: u64, max: u64, free: Option<u64>) -> std::result::Result<(), String> {
    if size > max {
        return Err(TOO_BIG.into());
    }
    match free {
        Some(free) if free < size.saturating_add(SPARE) => Err(NO_ROOM.into()),
        _ => Ok(()),
    }
}

/// A file being copied: removed unless it was finished, however the upload ends.
struct Part(Option<PathBuf>);

impl Drop for Part {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn not_saved(e: impl std::fmt::Display) -> String {
    eprintln!("upload not saved: {e}");
    NOT_SAVED.into()
}

/// Streams `body` into the files folder and lists it as `name`. The error is a sentence.
#[allow(clippy::too_many_arguments)]
pub async fn receive<B: AsRef<[u8]>, E>(
    lib: &Library,
    data: &Path,
    name: &str,
    length: Option<u64>,
    mut body: impl Stream<Item = std::result::Result<B, E>> + Unpin,
    max: u64,
    free: impl Fn() -> Option<u64>,
) -> std::result::Result<String, String> {
    let done = copy(lib, data, name, length, &mut body, max, free).await;
    if done.is_err() {
        // read to the end, or the browser sees a broken connection instead of the reason
        while let Some(Ok(_)) = body.next().await {}
    }
    done
}

async fn copy<B: AsRef<[u8]>, E>(
    lib: &Library,
    data: &Path,
    name: &str,
    length: Option<u64>,
    body: &mut (impl Stream<Item = std::result::Result<B, E>> + Unpin),
    max: u64,
    free: impl Fn() -> Option<u64>,
) -> std::result::Result<String, String> {
    room(length.unwrap_or(0), max, free())?;
    let mut head = Vec::new();
    while head.len() < HEAD {
        match body.next().await {
            Some(chunk) => head.extend_from_slice(chunk.map_err(|_| CUT_OFF)?.as_ref()),
            None => break,
        }
    }
    let kind = sniff(&head)?;
    room(head.len() as u64, max, None)?;
    let file = format!("{:032x}.{kind}", rand::random::<u128>());
    let dir = folder(data);
    std::fs::create_dir_all(&dir).map_err(not_saved)?;
    let part = dir.join(format!("{file}.part"));
    let mut guard = Part(Some(part.clone()));
    let mut out = tokio::fs::File::create(&part).await.map_err(not_saved)?;
    out.write_all(&head).await.map_err(not_saved)?;
    let mut size = head.len() as u64;
    let mut checked = 0;
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|_| CUT_OFF)?;
        let chunk = chunk.as_ref();
        size += chunk.len() as u64;
        // asked again every few megabytes: something else may be filling the disk
        let left = (size - checked >= 8 << 20).then(|| {
            checked = size;
            free()
        });
        if size > max {
            return Err(TOO_BIG.into());
        }
        room(0, max, left.flatten())?;
        out.write_all(chunk).await.map_err(not_saved)?;
    }
    if length.is_some_and(|l| l != size) {
        return Err(CUT_OFF.into());
    }
    out.flush().await.map_err(not_saved)?;
    out.sync_all().await.map_err(not_saved)?;
    drop(out);
    lib.with(|db| {
        db.execute("INSERT INTO files(file, name) VALUES (?1, ?2)", [&file, name])?;
        if let Err(e) = std::fs::rename(&part, dir.join(&file)) {
            db.execute("DELETE FROM files WHERE file = ?1", [&file])?;
            return Err(e.into());
        }
        Ok(())
    })
    .map_err(not_saved)?;
    guard.0 = None;
    // so the new name survives a power cut; Windows cannot open a folder this way
    if let Ok(dir) = std::fs::File::open(&dir) {
        let _ = dir.sync_all();
    }
    Ok(file)
}

/// The bytes a `Range` header asks of a file `len` long, first and last included. `None` sends the
/// whole file, as for a header not understood; `Some(Err)` is a range outside the file.
pub fn range(header: &str, len: u64) -> Option<std::result::Result<(u64, u64), ()>> {
    let (from, to) = header.strip_prefix("bytes=")?.split_once('-')?;
    let number = |s: &str| s.bytes().all(|b| b.is_ascii_digit()).then(|| s.parse::<u64>().ok()).flatten();
    let (first, last) = if from.is_empty() {
        let tail = number(to)?;
        if tail == 0 {
            return Some(Err(()));
        }
        (len.saturating_sub(tail), len.saturating_sub(1))
    } else {
        let last = if to.is_empty() { u64::MAX } else { number(to)? };
        let first = number(from)?;
        if last < first {
            return None;
        }
        (first, last.min(len.saturating_sub(1)))
    };
    Some(if first < len { Ok((first, last)) } else { Err(()) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::convert::Infallible;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nand then the rest of a picture";

    fn library() -> (tempfile::TempDir, Library) {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open(&dir.path().join("library.db")).unwrap();
        (dir, lib)
    }

    fn left(dir: &Path) -> Vec<String> {
        let entries = std::fs::read_dir(folder(dir)).into_iter().flatten();
        entries.map(|e| e.unwrap().file_name().into_string().unwrap()).collect()
    }

    fn whole(bytes: &[u8]) -> impl Stream<Item = std::result::Result<Vec<u8>, Infallible>> + Unpin {
        futures_util::stream::iter(bytes.chunks(7).map(|c| Ok(c.to_vec())).collect::<Vec<_>>())
    }

    #[test]
    fn kinds_go_by_content() {
        assert_eq!(sniff(PNG), Ok("png"));
        assert_eq!(sniff(&[0xff, 0xd8, 0xff, 0xe0, 0]), Ok("jpg"));
        assert_eq!(sniff(b"\x1a\x45\xdf\xa3\x9f\x42\x82\x84webm"), Ok("webm"));
        assert_eq!(sniff(b"\0\0\0\x20ftypisom\0\0\0\0"), Ok("mp4"));
        for (head, word) in [
            (&b"\0\0\0\x18ftypheic"[..], "HEIC"),
            (b"\0\0\0\x14ftypqt  ", "MOV"),
            (b"\0\0\0\x08wide\0\0\0\0mdat", "MOV"),
            (b"\x1a\x45\xdf\xa3\x9f\x42\x82\x88matroska", "JPG and PNG"),
            (b"<svg onload=alert(1)>", "JPG and PNG"),
            (b"<!DOCTYPE html>", "JPG and PNG"),
            (b"", "JPG and PNG"),
        ] {
            let why = sniff(head).unwrap_err();
            assert!(why.contains(word) && why.contains("MP4 and WebM"), "{why}");
        }
    }

    #[tokio::test]
    async fn a_copied_file_is_named_by_the_program_and_listed() {
        let (dir, lib) = library();
        let file = receive(&lib, dir.path(), "Harvest", None, whole(PNG), MAX, || None).await.unwrap();
        assert!(file.ends_with(".png") && file.len() == 36, "{file}");
        assert_eq!(left(dir.path()), std::slice::from_ref(&file));
        assert_eq!(std::fs::read(folder(dir.path()).join(&file)).unwrap(), PNG);
        let listed = list(&lib, dir.path()).unwrap();
        assert_eq!((listed[0].name.as_str(), listed[0].video, listed[0].missing), ("Harvest", false, false));
        std::fs::remove_file(folder(dir.path()).join(&file)).unwrap();
        assert!(list(&lib, dir.path()).unwrap()[0].missing);
        delete(&lib, dir.path(), &file).unwrap();
        assert!(list(&lib, dir.path()).unwrap().is_empty());
    }

    #[tokio::test]
    async fn over_the_limit_or_a_full_disk_leaves_nothing() {
        let (dir, lib) = library();
        let data = dir.path();
        let size = PNG.len() as u64;
        for (length, max, free, word) in [
            // said by its length, then found only while it arrives
            (Some(size), 10, None, "4 GB"),
            (None, 20, None, "4 GB"),
            (Some(size), MAX, Some(SPARE + size - 1), "free space"),
            (None, MAX, Some(SPARE - 1), "free space"),
            // shorter than it said
            (Some(size + 1), MAX, None, "cut off"),
        ] {
            let why = receive(&lib, data, "x", length, whole(PNG), max, || free).await.unwrap_err();
            assert!(why.contains(word), "{why}");
            assert!(left(data).is_empty() && list(&lib, data).unwrap().is_empty());
        }
        assert!(receive(&lib, data, "x", Some(size), whole(PNG), MAX, || Some(SPARE + size)).await.is_ok());
    }

    #[tokio::test]
    async fn the_disk_filling_up_during_a_copy_stops_it() {
        let (dir, lib) = library();
        let mut big = PNG.to_vec();
        big.resize(20 << 20, 0);
        let asked = std::sync::atomic::AtomicUsize::new(0);
        let free = || {
            let first = asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
            Some(if first { u64::MAX } else { SPARE - 1 })
        };
        let chunks: Vec<std::result::Result<Vec<u8>, Infallible>> =
            big.chunks(1 << 20).map(|c| Ok(c.to_vec())).collect();
        let body = futures_util::stream::iter(chunks);
        let why = receive(&lib, dir.path(), "x", None, body, MAX, free).await.unwrap_err();
        assert!(why.contains("free space"), "{why}");
        assert!(left(dir.path()).is_empty());
    }

    #[tokio::test]
    async fn a_broken_or_dropped_upload_leaves_nothing() {
        let (dir, lib) = library();
        let chunks = vec![Ok(PNG.repeat(4)), Err("gone")];
        let body = futures_util::stream::iter(chunks);
        let why = receive(&lib, dir.path(), "x", None, body, MAX, || None).await.unwrap_err();
        assert!(why.contains("cut off"), "{why}");
        assert!(left(dir.path()).is_empty());
        // the server may drop the whole request when the phone goes away
        let body = futures_util::stream::iter(vec![Ok::<_, Infallible>(PNG.repeat(4))])
            .chain(futures_util::stream::pending());
        let copying = receive(&lib, dir.path(), "x", None, Box::pin(body), MAX, || None);
        let gave_up = tokio::time::timeout(std::time::Duration::from_millis(200), copying).await;
        assert!(gave_up.is_err());
        assert!(left(dir.path()).is_empty());
    }

    #[test]
    fn a_start_removes_half_copies_and_keeps_whole_files() {
        let (dir, lib) = library();
        std::fs::create_dir_all(folder(dir.path())).unwrap();
        for name in ["aa.png.part", "bb.mp4.part", "cc.png"] {
            std::fs::write(folder(dir.path()).join(name), PNG).unwrap();
        }
        // killed between listing and renaming
        lib.with(|db| Ok(db.execute("INSERT INTO files(file, name) VALUES ('bb.mp4', 'x')", [])?))
            .unwrap();
        clean(&lib, dir.path());
        assert_eq!(left(dir.path()), ["cc.png"]);
        assert!(list(&lib, dir.path()).unwrap().is_empty());
    }

    #[test]
    fn ranges() {
        for (header, want) in [
            ("bytes=0-3", Some(Ok((0, 3)))),
            ("bytes=4-5", Some(Ok((4, 5)))),
            ("bytes=7-", Some(Ok((7, 9)))),
            ("bytes=-3", Some(Ok((7, 9)))),
            ("bytes=-30", Some(Ok((0, 9)))),
            ("bytes=8-99", Some(Ok((8, 9)))),
            ("bytes=10-", Some(Err(()))),
            ("bytes=-0", Some(Err(()))),
            ("bytes=5-4", None),
            ("bytes=0-1,4-5", None),
            ("bytes=a-", None),
            ("lines=1-2", None),
        ] {
            assert_eq!(range(header, 10), want, "{header}");
        }
        assert_eq!(range("bytes=0-", 0), Some(Err(())));
    }
}
