//! Downloads the Bibles and stores them in the library.

use crate::library::Library;
use crate::{Result, books, words};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

/// Commit of scrollmapper/bible_databases; scripts/get-testdata.sh uses the same one.
const COMMIT: &str = "59b18c5af5845728c275d5b7178ad0d024172b1f";

/// Stored name and file name of each Bible.
const BIBLES: [(&str, &str); 2] = [("KJV", "KJV"), ("ADB1905", "TagAngBiblia")];

const OFFLINE: &str =
    "The first start needs internet to download the Bible. Connect and start again.";

#[derive(Deserialize)]
struct Bible {
    books: Vec<Book>,
}

#[derive(Deserialize)]
struct Book {
    name: String,
    chapters: Vec<Chapter>,
}

#[derive(Deserialize)]
struct Chapter {
    chapter: u16,
    verses: Vec<Line>,
}

#[derive(Deserialize)]
struct Line {
    verse: u16,
    text: String,
}

/// Replaces one translation with the verses in `json`; returns how many.
pub fn import_bible(library: &Library, translation: &str, json: &str) -> Result<usize> {
    store(library, translation, json, None)
}

/// All in one transaction: any error, or a count other than `exact`, keeps what was there.
fn store(library: &Library, translation: &str, json: &str, exact: Option<usize>) -> Result<usize> {
    let bible: Bible = serde_json::from_str(json)?;
    library.with(|db| {
        let tx = db.transaction()?;
        tx.execute("DELETE FROM verse WHERE translation = ?1", [translation])?;
        tx.execute(
            "DELETE FROM verse_fts WHERE translation = ?1",
            [translation],
        )?;
        let mut count = 0;
        {
            let mut verse = tx.prepare(
                "INSERT INTO verse(translation, book, chapter, verse, text)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            let mut search = tx.prepare(
                "INSERT INTO verse_fts(translation, book, chapter, verse, text)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for book in &bible.books {
                let id = books::find(&book.name)
                    .ok_or_else(|| format!("unknown Bible book: {}", book.name))?;
                for chapter in &book.chapters {
                    for line in &chapter.verses {
                        let row = params![
                            translation,
                            id,
                            chapter.chapter,
                            line.verse,
                            line.text.trim()
                        ];
                        verse.execute(row)?;
                        search.execute(row)?;
                        count += 1;
                    }
                }
            }
        }
        if count == 0 || exact.is_some_and(|n| n != count) {
            return Err(format!("the {translation} Bible is incomplete: {count} verses").into());
        }
        tx.commit()?;
        Ok(count)
    })
}

pub fn fetch(url: &str) -> Result<Vec<u8>> {
    fetch_within(url, Duration::from_secs(600))
}

/// For one passage page: a hanging request would keep every other one waiting.
pub fn fetch_page(url: &str) -> Result<Vec<u8>> {
    fetch_within(url, Duration::from_secs(30))
}

/// `limit` covers the whole request, the body included.
fn fetch_within(url: &str, limit: Duration) -> Result<Vec<u8>> {
    let mut response = ureq::get(url)
        .config()
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_global(Some(limit))
        .build()
        .header("User-Agent", "http-client/1.0")
        .call()?;
    // the Bibles are near ureq's 10 MB default limit
    Ok(response
        .body_mut()
        .with_config()
        .limit(64 * 1024 * 1024)
        .read_to_vec()?)
}

/// Downloads whatever the library lacks. A Bible is whole at exactly `minimum` verses.
pub fn ensure_library(library: &Library, minimum: usize, progress: impl Fn(&str)) -> Result<()> {
    let base = format!(
        "https://raw.githubusercontent.com/scrollmapper/bible_databases/{COMMIT}/formats/json"
    );
    ensure_all(library, &base, TOPICS, minimum, progress)
}

fn ensure_all(
    library: &Library,
    base: &str,
    topics: &str,
    minimum: usize,
    progress: impl Fn(&str),
) -> Result<()> {
    ensure_from(library, base, minimum, &progress)?;
    ensure_topics(library, topics, progress);
    Ok(())
}

fn ensure_from(
    library: &Library,
    base: &str,
    minimum: usize,
    progress: impl Fn(&str),
) -> Result<()> {
    for (translation, file) in BIBLES {
        if library.verse_count(translation)? == minimum {
            continue;
        }
        progress(&format!("Downloading the {translation} Bible..."));
        let offline = |cause: &dyn std::fmt::Display| format!("{OFFLINE} ({cause})");
        let bytes = fetch(&format!("{base}/{file}.json")).map_err(|e| offline(&e))?;
        let json = String::from_utf8(bytes).map_err(|e| offline(&e))?;
        // a Wi-Fi login page arrives fine but is not a Bible
        store(library, translation, &json, Some(minimum)).map_err(|e| {
            if e.is::<serde_json::Error>() {
                offline(&e).into()
            } else {
                e
            }
        })?;
    }
    Ok(())
}

const TOPICS: &str = "https://a.openbible.info/data/topic-scores.zip";

/// Downloads the search topics when there are none. Search works without them, so a failure
/// is only reported and the next start tries again.
fn ensure_topics(library: &Library, url: &str, progress: impl Fn(&str)) {
    if let Err(error) = load_topics(library, url, &progress) {
        progress(&format!(
            "The search topics could not be loaded ({error}). Phrase search will work by \
             wording only, and the download will be tried again at the next start."
        ));
    }
}

fn load_topics(library: &Library, url: &str, progress: impl Fn(&str)) -> Result<()> {
    let present: bool = library
        .with(|db| Ok(db.query_row("SELECT EXISTS(SELECT 1 FROM topic)", [], |r| r.get(0))?))?;
    if present {
        return Ok(());
    }
    progress("Downloading the search topics...");
    // start-up waits for this, and search works without it
    let zipped = fetch_within(url, Duration::from_secs(60)).map_err(|_| "the download failed")?;
    import_topics(library, &unzip(zipped, MAX_TOPICS)?)?;
    Ok(())
}

const MAX_TOPICS: u64 = 64 * 1024 * 1024;

/// The text of the one file in the zip.
fn unzip(zipped: Vec<u8>, cap: u64) -> Result<String> {
    const BAD: &str = "the file is not a usable zip file";
    let mut archive = zip::ZipArchive::new(Cursor::new(zipped)).map_err(|_| BAD)?;
    let mut tsv = Vec::new();
    // one byte past the cap shows that there is more
    archive
        .by_index(0)
        .map_err(|_| BAD)?
        .take(cap + 1)
        .read_to_end(&mut tsv)
        .map_err(|_| BAD)?;
    if tsv.len() as u64 > cap {
        return Err("the search topics file is too large".into());
    }
    Ok(String::from_utf8(tsv).map_err(|_| BAD)?)
}

/// Replaces the topics with OpenBible.info's `Topic<TAB>OSIS<TAB>Score` lines; returns how many
/// verse rows were stored. A range is spread over its verses in the starting chapter.
pub fn import_topics(library: &Library, tsv: &str) -> Result<usize> {
    library.with(|db| {
        let tx = db.transaction()?;
        tx.execute_batch(
            "DELETE FROM topic; DELETE FROM topic_fts; DELETE FROM topic_verse;
             DELETE FROM popularity;",
        )?;
        let mut count = 0;
        {
            let mut topic = tx.prepare("INSERT INTO topic(name) VALUES (?1)")?;
            let mut name_search =
                tx.prepare("INSERT INTO topic_fts(rowid, name) VALUES (?1, ?2)")?;
            let mut vote = tx.prepare(
                "INSERT INTO topic_verse(topic, book, chapter, verse, score)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            let mut chapter_end = tx.prepare(
                "SELECT max(verse) FROM verse
                 WHERE translation = 'KJV' AND book = ?1 AND chapter = ?2",
            )?;
            let mut ids = HashMap::new();
            for line in tsv.lines().skip(1) {
                let mut fields = line.split('\t');
                let (Some(name), Some(range), Some(score)) =
                    (fields.next(), fields.next(), fields.next())
                else {
                    continue;
                };
                let (from, to) = match range.split_once('-') {
                    Some((from, to)) => (from, Some(to)),
                    None => (range, None),
                };
                let Some((book, chapter, first)) = osis(from) else {
                    continue;
                };
                // a score of zero or less would break the logarithm in the search
                let Some(score) = score.trim().parse::<f64>().ok().filter(|s| *s > 0.0) else {
                    continue;
                };
                let last = match to.and_then(osis) {
                    Some((b, c, last)) if (b, c) == (book, chapter) => last,
                    Some(_) => chapter_end
                        .query_row(params![book, chapter], |r| r.get::<_, Option<u16>>(0))?
                        .unwrap_or(first),
                    None => first,
                };
                // no chapter has more than 176 verses
                let last = last.min(176).max(first);
                let share = score / f64::from(last - first + 1).sqrt();
                let id = match ids.get(name) {
                    Some(&id) => id,
                    None => {
                        let id = topic.insert([name])?;
                        name_search.execute(params![id, name])?;
                        ids.insert(name, id);
                        id
                    }
                };
                for verse in first..=last {
                    vote.execute(params![id, book, chapter, verse, share])?;
                    count += 1;
                }
            }
        }
        if count == 0 {
            return Err("the search topics are empty".into());
        }
        tx.execute(
            "INSERT INTO popularity
             SELECT book, chapter, verse, sum(score) FROM topic_verse GROUP BY 1, 2, 3",
            [],
        )?;
        tx.commit()?;
        Ok(count)
    })
}

/// Book, chapter and verse of an OSIS reference such as `John.3.16`.
fn osis(text: &str) -> Option<(u8, u16, u16)> {
    let mut parts = text.split('.');
    let book = books::find(parts.next()?)?;
    Some((
        book,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    ))
}

// ── Greek and Hebrew ──

/// How the download of the word study files is going.
#[derive(Default, Clone, Serialize, Debug)]
pub struct WordsImport {
    pub running: bool,
    /// Every file is in the library.
    pub complete: bool,
    pub done: usize,
    pub total: usize,
    /// Why it is not complete, once it has given up.
    pub message: String,
}

/// Downloads the word study files the library lacks. A file that fails is tried again at the
/// next start; a complete library is only read.
pub fn ensure_words(
    library: &Library,
    urls: &[&str],
    fetch: &dyn Fn(&str) -> Result<Vec<u8>>,
    progress: &Mutex<WordsImport>,
) {
    let now = || progress.lock().unwrap_or_else(PoisonError::into_inner);
    let key = |url: &str| format!("words {url}");
    // last first: the definitions are there before the words that need them
    let missing: Vec<&str> = urls
        .iter()
        .rev()
        .copied()
        .filter(|url| !matches!(library.setting(&key(url)), Ok(Some(_))))
        .collect();
    *now() = WordsImport {
        running: !missing.is_empty(),
        complete: missing.is_empty(),
        done: urls.len() - missing.len(),
        total: urls.len(),
        message: String::new(),
    };
    let (mut offline, mut bad) = (false, false);
    for url in missing {
        let bytes = match fetch(url) {
            Ok(bytes) => bytes,
            Err(e) => {
                eprintln!("Greek and Hebrew not downloaded: {url}: {e}");
                offline = true;
                continue;
            }
        };
        let loaded = String::from_utf8(bytes)
            .map_err(Into::into)
            .and_then(|text| words::import_in_turns(library.connection(), url, &text))
            .and_then(|_| library.set_setting(&key(url), "done"));
        match loaded {
            Ok(()) => now().done += 1,
            Err(e) => {
                eprintln!("Greek and Hebrew not loaded: {url}: {e}");
                bad = true;
            }
        }
    }
    let mut end = now();
    end.running = false;
    end.complete = !offline && !bad;
    let why = match (bad, offline) {
        (true, _) => "Greek and Hebrew words: a file could not be loaded.",
        (false, true) => "Greek and Hebrew words are not downloaded yet.",
        (false, false) => return,
    };
    end.message = format!("{why} The program will try again at its next start.");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reference::Passage;
    use std::io::Write;
    use std::net::TcpListener;

    const JSON: &str = r#"{"books":[{"name":"John","chapters":[{"chapter":3,"verses":[
        {"verse":16,"text":"For God so loved the world"},
        {"verse":17,"text":"For God sent not his Son"}]}]}]}"#;

    #[test]
    fn a_stalled_download_is_given_up() {
        // connects, then never answers
        let silent = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", silent.local_addr().unwrap());
        let start = std::time::Instant::now();
        assert!(fetch_within(&url, Duration::from_millis(200)).is_err());
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    fn library() -> (tempfile::TempDir, Library) {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open(&dir.path().join("library.db")).unwrap();
        (dir, lib)
    }

    fn john(lib: &Library) -> Vec<(u16, String)> {
        let passage = Passage {
            book: 43,
            chapter: 3,
            start: 16,
            end: 999,
        };
        let verses = lib.verses("KJV", &passage).unwrap();
        verses.into_iter().map(|v| (v.n, v.text)).collect()
    }

    fn fts_rows(lib: &Library) -> i64 {
        lib.with(|c| Ok(c.query_row("SELECT count(*) FROM verse_fts", [], |r| r.get(0))?))
            .unwrap()
    }

    /// Answers one request with `body`, claiming it is `length` bytes long.
    fn serve_once(body: &'static str, length: usize) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.read(&mut [0; 4096]);
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n");
            let _ = stream.write_all(format!("{head}{body}").as_bytes());
        });
        url
    }

    fn assert_needs_internet(lib: &Library, error: &dyn std::error::Error) {
        let message = error.to_string();
        let cause = message.strip_prefix(OFFLINE).expect(&message);
        assert!(cause.len() > 3, "no cause in: {message}");
        assert_eq!(lib.verse_count("KJV").unwrap(), 0);
    }

    #[test]
    fn ensure_library_treats_a_login_page_as_no_internet() {
        let (_dir, lib) = library();
        let page = "<html><body>Sign in to the Wi-Fi</body></html>";
        let url = serve_once(page, page.len());
        let error = ensure_from(&lib, &url, 2, |_| {}).unwrap_err();
        assert_needs_internet(&lib, &*error);
    }

    #[test]
    fn imports_and_reads() {
        let (_dir, lib) = library();
        assert_eq!(import_bible(&lib, "KJV", JSON).unwrap(), 2);
        assert_eq!(
            john(&lib),
            [
                (16, "For God so loved the world".to_string()),
                (17, "For God sent not his Son".to_string())
            ]
        );
    }

    #[test]
    fn reimport_replaces() {
        let (_dir, lib) = library();
        import_bible(&lib, "KJV", JSON).unwrap();
        import_bible(&lib, "KJV", JSON).unwrap();
        assert_eq!(lib.verse_count("KJV").unwrap(), 2);
        assert_eq!(fts_rows(&lib), 2);
    }

    #[test]
    fn bad_import_changes_nothing() {
        let (_dir, lib) = library();
        import_bible(&lib, "KJV", JSON).unwrap();
        let before = john(&lib);
        let unknown = r#"{"books":[{"name":"John","chapters":[{"chapter":1,"verses":[
            {"verse":1,"text":"x"}]}]},{"name":"Hezekiah","chapters":[]}]}"#;
        for bad in [unknown, r#"{"books":[]}"#, "<html>"] {
            assert!(import_bible(&lib, "KJV", bad).is_err(), "{bad}");
        }
        assert_eq!(john(&lib), before);
        assert_eq!(lib.verse_count("KJV").unwrap(), 2);
        assert_eq!(fts_rows(&lib), 2);
    }

    #[test]
    fn ensure_library_rejects_short_bible() {
        let (_dir, lib) = library();
        assert!(store(&lib, "KJV", JSON, Some(31_102)).is_err());
        assert_eq!(lib.verse_count("KJV").unwrap(), 0);
        assert_eq!(fts_rows(&lib), 0);
    }

    #[test]
    fn ensure_library_downloads_only_what_is_missing() {
        let (_dir, lib) = library();
        import_bible(&lib, "KJV", JSON).unwrap();
        let url = serve_once(JSON, JSON.len());
        let messages = std::cell::RefCell::new(Vec::new());
        ensure_from(&lib, &url, 2, |m| messages.borrow_mut().push(m.to_string())).unwrap();
        assert_eq!(lib.verse_count("ADB1905").unwrap(), 2);
        assert_eq!(messages.into_inner(), ["Downloading the ADB1905 Bible..."]);
        // nothing is missing now, so no server is needed
        ensure_from(&lib, "http://127.0.0.1:1", 2, |m| panic!("{m}")).unwrap();
    }

    #[test]
    fn ensure_library_stores_nothing_when_the_download_fails() {
        let (_dir, lib) = library();
        let cut_off = serve_once(JSON, JSON.len() + 100);
        for url in ["http://127.0.0.1:1".to_string(), cut_off] {
            let error = ensure_from(&lib, &url, 2, |_| {}).unwrap_err();
            assert_needs_internet(&lib, &*error);
        }
    }

    fn zipped(text: &str) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file("topic-scores.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
        zip.finish().unwrap().into_inner()
    }

    /// Answers one request with this status and body.
    fn answer_once(status: &'static str, body: Vec<u8>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.read(&mut [0; 4096]);
            let head = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
        });
        url
    }

    #[test]
    fn a_failed_topic_download_does_not_stop_the_start() {
        let (_dir, lib) = library();
        import_bible(&lib, "KJV", JSON).unwrap();
        import_bible(&lib, "ADB1905", JSON).unwrap();
        let messages = std::cell::RefCell::new(Vec::new());
        let start = |url: &str| {
            messages.borrow_mut().clear();
            ensure_all(&lib, "http://127.0.0.1:1", url, 2, |m| {
                messages.borrow_mut().push(m.to_string())
            })
        };
        for (url, reason) in [
            (
                answer_once("500 Internal Server Error", Vec::new()),
                "the download failed",
            ),
            (
                answer_once("200 OK", b"<html>blocked</html>".to_vec()),
                "not a usable zip file",
            ),
            (
                answer_once("200 OK", zipped("<html>")),
                "the search topics are empty",
            ),
        ] {
            start(&url).unwrap();
            let last = messages.borrow().last().unwrap().clone();
            assert!(last.contains(reason), "{last}");
            assert!(last.contains("by wording only"), "{last}");
            assert!(last.contains("tried again at the next start"), "{last}");
        }
        let good = zipped("Topic\tOSIS\tScore\nlaw\tExod.20.1\t8\n");
        start(&answer_once("200 OK", good)).unwrap();
        assert_eq!(*messages.borrow(), ["Downloading the search topics..."]);
        // stored now, so the next start asks for nothing
        start("http://127.0.0.1:1").unwrap();
        assert!(messages.borrow().is_empty());
    }

    #[test]
    fn a_failed_bible_download_still_stops_the_start() {
        let (_dir, lib) = library();
        let nowhere = "http://127.0.0.1:1";
        let error = ensure_all(&lib, nowhere, nowhere, 2, |_| {}).unwrap_err();
        assert_needs_internet(&lib, &*error);
    }

    #[test]
    fn an_oversized_topic_file_is_refused_not_cut() {
        assert_eq!(unzip(zipped("12345678"), 8).unwrap(), "12345678");
        let error = unzip(zipped("123456789"), 8).unwrap_err();
        assert_eq!(error.to_string(), "the search topics file is too large");
    }

    /// The word study samples, padded to the sizes the real files have.
    fn word_file(url: &str) -> Vec<u8> {
        let (name, size) = [
            ("Mat-Jhn", 14_188_364),
            ("Act-Rev", 15_938_967),
            ("Gen-Deu", 18_190_495),
            ("Jos-Est", 24_500_357),
            ("Job-Sng", 9_540_663),
            ("Isa-Mal", 17_977_558),
            ("TBESG", 4_736_983),
            ("TBESH", 3_288_115),
            ("strongs-hebrew", 2_003_130),
        ]
        .into_iter()
        .find(|(part, _)| url.contains(part))
        .unwrap();
        let file = match name {
            "TBESG" | "TBESH" => format!("{name}.txt"),
            "strongs-hebrew" => "strongs-hebrew-dictionary.js".into(),
            _ if url.contains("TAGNT") => format!("TAGNT {name}.txt"),
            _ => format!("TAHOT {name}.txt"),
        };
        let mut bytes = std::fs::read(format!("tests/samples/words/{file}")).unwrap();
        bytes.push(b'\n');
        bytes.resize(size, b' ');
        bytes
    }

    #[test]
    fn words_are_fetched_once_and_a_failed_file_again_next_time() {
        let (_dir, lib) = library();
        let asked = std::cell::RefCell::new(Vec::new());
        let progress = Mutex::new(WordsImport::default());
        let run = |broken: &str| {
            asked.borrow_mut().clear();
            let fetch = |url: &str| {
                asked.borrow_mut().push(url.to_string());
                match url.contains(broken) {
                    true => Err("no network".into()),
                    false => Ok(word_file(url)),
                }
            };
            ensure_words(&lib, &words::FILES, &fetch, &progress);
            progress.lock().unwrap().clone()
        };
        let love = || lib.with(|db| words::words(db, 43, 3, 16)).unwrap().len();

        let first = run("TAGNT%20Mat-Jhn");
        assert_eq!(
            (first.running, first.complete, first.done, first.total),
            (false, false, 8, 9)
        );
        assert!(
            first.message.contains("not downloaded yet"),
            "{}",
            first.message
        );
        assert_eq!(asked.borrow().len(), 9);
        // definitions first, so no word is offered without its meaning
        assert!(asked.borrow()[0].contains("strongs-hebrew"));
        assert_eq!(love(), 0);

        let second = run("nothing is broken");
        assert_eq!(
            (second.complete, second.done, second.message.as_str()),
            (true, 9, "")
        );
        assert_eq!(*asked.borrow(), [words::FILES[0]]);
        assert!(love() > 0);

        let changes = || lib.with(|db| Ok(db.total_changes())).unwrap();
        let before = changes();
        assert!(run("nothing is broken").complete);
        assert!(asked.borrow().is_empty());
        assert_eq!(changes(), before, "a complete library was written to");
    }

    #[test]
    fn a_bad_word_file_is_reported_and_tried_again() {
        let (_dir, lib) = library();
        let progress = Mutex::new(WordsImport::default());
        ensure_words(
            &lib,
            &words::FILES[..1],
            &|_| Ok(b"<html>".to_vec()),
            &progress,
        );
        let now = progress.lock().unwrap().clone();
        assert!(
            !now.complete && now.message.contains("could not be loaded"),
            "{}",
            now.message
        );
        ensure_words(
            &lib,
            &words::FILES[..1],
            &|url| Ok(word_file(url)),
            &progress,
        );
        assert!(progress.lock().unwrap().complete);
    }
}
