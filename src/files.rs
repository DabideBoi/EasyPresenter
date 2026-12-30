//! The operator's own pictures and videos, copied into `<data>/files`.
//!
//! The program names every stored file itself; what a file is, its first bytes say.

use crate::Result;
use crate::library::Library;
use crate::live::Item;
use crate::plan;
use futures_util::{Stream, StreamExt};
use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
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
/// An upload silent for this long is given up: a phone that left the Wi-Fi never says so.
pub const IDLE: Duration = Duration::from_secs(60);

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

/// What a file added without a name is called.
pub fn usual_name(video: bool) -> &'static str {
    if video { "Video" } else { "Picture" }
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

/// Takes a file off the list; a file not listed is not an error. It can be large, so what is
/// returned is left for the caller to [`unlink`] once it holds no lock. It is renamed first, and
/// [`clean`] finishes the job if the unlink fails or never happens.
pub fn delist(lib: &Library, data: &Path, file: &str) -> Result<Option<PathBuf>> {
    if lib.with(|db| name_of(db, file))?.is_none() {
        return Ok(None);
    }
    let path = folder(data).join(file);
    let gone = folder(data).join(format!("{file}.gone"));
    let moved = match std::fs::rename(&path, &gone) {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => {
            eprintln!("could not delete {file}: {e}");
            return Err("that file could not be deleted; try again in a moment".into());
        }
    };
    // one transaction: the file never leaves the list with its queued copies unmarked
    let removed = lib.with(|db| {
        let tx = db.transaction()?;
        tx.execute("DELETE FROM files WHERE file = ?1", [file])?;
        plan::source_gone(&tx, &Item::File { file: file.into() }, "This file was deleted.")?;
        Ok(tx.commit()?)
    });
    if let Err(e) = removed {
        if moved {
            let _ = std::fs::rename(&gone, &path);
        }
        return Err(e);
    }
    Ok(moved.then_some(gone))
}

pub fn unlink(path: &Path) {
    if let Err(e) = std::fs::remove_file(path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!("could not remove a file, the next start tries again: {e}");
    }
}

/// Removes what an earlier run left: half copies, and deleted files still on the disk.
pub fn clean(lib: &Library, data: &Path) {
    let Ok(entries) = std::fs::read_dir(folder(data)) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if let Some(file) = name.strip_suffix(".part") {
            // a row is written just before the rename, so one may be there
            let gone = lib.with(|db| Ok(db.execute("DELETE FROM files WHERE file = ?1", [file])?));
            if let Err(e) = gone.and_then(|_| Ok(std::fs::remove_file(entry.path())?)) {
                eprintln!("could not remove a half-copied file: {e}");
            }
        } else if let Some(file) = name.strip_suffix(".gone") {
            match lib.with(|db| name_of(db, file)) {
                Ok(None) => unlink(&entry.path()),
                // killed before it left the list: it is put back
                Ok(Some(_)) => {
                    if let Err(e) = std::fs::rename(entry.path(), folder(data).join(file)) {
                        eprintln!("could not put a file back: {e}");
                    }
                }
                Err(e) => eprintln!("could not look up a deleted file: {e}"),
            }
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
        let Some(path) = self.0.take() else {
            return;
        };
        // the server drops a request whose phone went away, on an async worker
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => drop(runtime.spawn_blocking(move || unlink(&path))),
            Err(_) => unlink(&path),
        }
    }
}

fn not_saved(e: impl std::fmt::Display) -> String {
    eprintln!("upload not saved: {e}");
    NOT_SAVED.into()
}

/// The next part of an upload; one that stops arriving counts as cut off.
async fn next<B, E>(
    body: &mut (impl Stream<Item = std::result::Result<B, E>> + Unpin),
    idle: Duration,
) -> Option<std::result::Result<B, &'static str>> {
    match tokio::time::timeout(idle, body.next()).await {
        Ok(chunk) => chunk.map(|c| c.map_err(|_| CUT_OFF)),
        Err(_) => Some(Err(CUT_OFF)),
    }
}

/// Streams `body` into the files folder and lists it as `name`, or by its kind if that is empty.
/// The error is a sentence.
#[allow(clippy::too_many_arguments)]
pub async fn receive<B: AsRef<[u8]>, E>(
    lib: &Arc<Library>,
    data: &Path,
    name: &str,
    length: Option<u64>,
    mut body: impl Stream<Item = std::result::Result<B, E>> + Unpin,
    max: u64,
    idle: Duration,
    free: impl Fn() -> Option<u64>,
) -> std::result::Result<String, String> {
    let mut part = Part(None);
    let done = copy(lib, data, name, length, &mut body, max, idle, free, &mut part).await;
    if done.is_err() {
        if let Some(path) = part.0.take() {
            let _ = tokio::task::spawn_blocking(move || unlink(&path)).await;
        }
        // read to the end, or the browser sees a broken connection instead of the reason
        while let Some(Ok(_)) = next(&mut body, idle).await {}
    }
    done
}

#[allow(clippy::too_many_arguments)]
async fn copy<B: AsRef<[u8]>, E>(
    lib: &Arc<Library>,
    data: &Path,
    name: &str,
    length: Option<u64>,
    body: &mut (impl Stream<Item = std::result::Result<B, E>> + Unpin),
    max: u64,
    idle: Duration,
    free: impl Fn() -> Option<u64>,
    guard: &mut Part,
) -> std::result::Result<String, String> {
    room(length.unwrap_or(0), max, free())?;
    let mut head = Vec::new();
    while head.len() < HEAD {
        match next(body, idle).await {
            Some(chunk) => head.extend_from_slice(chunk?.as_ref()),
            None => break,
        }
    }
    let kind = sniff(&head)?;
    room(head.len() as u64, max, None)?;
    let file = format!("{:032x}.{kind}", rand::random::<u128>());
    let dir = folder(data);
    std::fs::create_dir_all(&dir).map_err(not_saved)?;
    let part = dir.join(format!("{file}.part"));
    guard.0 = Some(part.clone());
    let mut out = tokio::fs::File::create(&part).await.map_err(not_saved)?;
    out.write_all(&head).await.map_err(not_saved)?;
    let mut size = head.len() as u64;
    let mut checked = 0;
    while let Some(chunk) = next(body, idle).await {
        let chunk = chunk?;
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
    let name = if name.is_empty() { usual_name(is_video(&file)) } else { name };
    let (lib, name, stored) = (lib.clone(), name.to_string(), file.clone());
    // from here it finishes even if the request is dropped
    guard.0 = None;
    tokio::task::spawn_blocking(move || {
        lib.with(|db| {
            db.execute("INSERT INTO files(file, name) VALUES (?1, ?2)", [&stored, &name])?;
            if let Err(e) = std::fs::rename(&part, dir.join(&stored)) {
                db.execute("DELETE FROM files WHERE file = ?1", [&stored])?;
                return Err(e.into());
            }
            Ok(())
        })
        .inspect_err(|_| unlink(&part))
        .map_err(not_saved)?;
        // so the new name survives a power cut; Windows cannot open a folder this way
        if let Ok(dir) = std::fs::File::open(&dir) {
            let _ = dir.sync_all();
        }
        Ok::<_, String>(())
    })
    .await
    .map_err(not_saved)??;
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
    use std::time::Duration;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nand then the rest of a picture";

    fn library() -> (tempfile::TempDir, Arc<Library>) {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open(&dir.path().join("library.db")).unwrap();
        (dir, Arc::new(lib))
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
        let file = receive(&lib, dir.path(), "Harvest", None, whole(PNG), MAX, IDLE, || None).await.unwrap();
        assert!(file.ends_with(".png") && file.len() == 36, "{file}");
        assert_eq!(left(dir.path()), std::slice::from_ref(&file));
        assert_eq!(std::fs::read(folder(dir.path()).join(&file)).unwrap(), PNG);
        let listed = list(&lib, dir.path()).unwrap();
        assert_eq!((listed[0].name.as_str(), listed[0].video, listed[0].missing), ("Harvest", false, false));
        std::fs::remove_file(folder(dir.path()).join(&file)).unwrap();
        assert!(list(&lib, dir.path()).unwrap()[0].missing);
        assert!(delist(&lib, dir.path(), &file).unwrap().is_none());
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
            let why = receive(&lib, data, "x", length, whole(PNG), max, IDLE, || free).await.unwrap_err();
            assert!(why.contains(word), "{why}");
            assert!(left(data).is_empty() && list(&lib, data).unwrap().is_empty());
        }
        assert!(receive(&lib, data, "x", Some(size), whole(PNG), MAX, IDLE, || Some(SPARE + size)).await.is_ok());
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
        let why = receive(&lib, dir.path(), "x", None, body, MAX, IDLE, free).await.unwrap_err();
        assert!(why.contains("free space"), "{why}");
        assert!(left(dir.path()).is_empty());
    }

    #[tokio::test]
    async fn a_broken_or_dropped_upload_leaves_nothing() {
        let (dir, lib) = library();
        let chunks = vec![Ok(PNG.repeat(4)), Err("gone")];
        let body = futures_util::stream::iter(chunks);
        let why = receive(&lib, dir.path(), "x", None, body, MAX, IDLE, || None).await.unwrap_err();
        assert!(why.contains("cut off"), "{why}");
        assert!(left(dir.path()).is_empty());
        // the server may drop the whole request when the phone goes away
        let body = futures_util::stream::iter(vec![Ok::<_, Infallible>(PNG.repeat(4))])
            .chain(futures_util::stream::pending());
        let copying = receive(&lib, dir.path(), "x", None, Box::pin(body), MAX, IDLE, || None);
        let gave_up = tokio::time::timeout(std::time::Duration::from_millis(200), copying).await;
        assert!(gave_up.is_err());
        gone(dir.path()).await;
    }

    /// Waits for a removal running on another thread.
    async fn gone(dir: &Path) {
        for _ in 0..100 {
            if left(dir).is_empty() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("left behind: {:?}", left(dir));
    }

    #[tokio::test]
    async fn an_upload_that_stops_arriving_is_given_up() {
        let (dir, lib) = library();
        // the second never ends, so the drain after it must give up too
        for chunks in [vec![], vec![Ok::<_, Infallible>(PNG.repeat(4))]] {
            let body = futures_util::stream::iter(chunks).chain(futures_util::stream::pending());
            let idle = Duration::from_millis(50);
            let copying = receive(&lib, dir.path(), "x", None, Box::pin(body), MAX, idle, || None);
            let done = tokio::time::timeout(Duration::from_secs(5), copying).await.expect("waited for ever");
            assert!(done.unwrap_err().contains("cut off"));
            assert!(left(dir.path()).is_empty() && list(&lib, dir.path()).unwrap().is_empty());
        }
    }

    #[test]
    fn a_deleted_file_left_on_the_disk_goes_at_the_next_start() {
        let (dir, lib) = library();
        std::fs::create_dir_all(folder(dir.path())).unwrap();
        for name in ["aa.mp4", "bb.png", "cc.png.gone"] {
            std::fs::write(folder(dir.path()).join(name), PNG).unwrap();
        }
        lib.with(|db| {
            let rows = "INSERT INTO files(file, name) VALUES ('aa.mp4', 'x'), ('cc.png', 'y')";
            Ok(db.execute_batch(rows)?)
        })
        .unwrap();
        // the slow removal is left to the caller
        let rest = delist(&lib, dir.path(), "aa.mp4").unwrap().unwrap();
        assert!(rest.is_file() && name_of_listed(&lib, "aa.mp4").is_none());
        // cc.png was killed between renaming and leaving the list: it is still listed
        clean(&lib, dir.path());
        let mut now = left(dir.path());
        now.sort();
        assert_eq!(now, ["bb.png", "cc.png"]);
    }

    fn name_of_listed(lib: &Library, file: &str) -> Option<String> {
        lib.with(|db| name_of(db, file)).unwrap()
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
