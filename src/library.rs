//! The SQLite file: schema, verses, settings and backups.

use crate::Result;
use crate::reference::Passage;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS verse(translation TEXT, book INT, chapter INT, verse INT, text TEXT NOT NULL,
  PRIMARY KEY(translation, book, chapter, verse)) WITHOUT ROWID;
CREATE VIRTUAL TABLE IF NOT EXISTS verse_fts USING fts5(translation UNINDEXED, book UNINDEXED,
  chapter UNINDEXED, verse UNINDEXED, text, tokenize='porter unicode61');
CREATE TABLE IF NOT EXISTS topic(id INTEGER PRIMARY KEY, name TEXT NOT NULL);
-- rowid = topic.id
CREATE VIRTUAL TABLE IF NOT EXISTS topic_fts USING fts5(name, tokenize='porter unicode61');
CREATE TABLE IF NOT EXISTS topic_verse(topic INT, book INT, chapter INT, verse INT, score REAL);
CREATE INDEX IF NOT EXISTS topic_verse_topic ON topic_verse(topic);
CREATE TABLE IF NOT EXISTS popularity(book INT, chapter INT, verse INT, score REAL,
  PRIMARY KEY(book, chapter, verse)) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS setting(key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
";

/// Every module's tables; at each start these must be safe to run and, once made, write nothing.
const SCHEMAS: &[&str] = &[
    SCHEMA,
    crate::hymns::SCHEMA,
    crate::words::SCHEMA,
    crate::saved::SCHEMA,
    crate::files::SCHEMA,
    crate::plan::SCHEMA,
];
/// Fetched passages that may not be stored whole, held while the program runs.
const UNSTORED: usize = 4;

/// The setting that is "1" from an import's first new hymn until a run finishes it.
pub(crate) const UNFINISHED_IMPORT: &str = "import-unfinished";
const BACKUPS_KEPT: usize = 7;

/// `YYYY-MM-DD`: digits and dashes in those places.
fn is_date(text: &str) -> bool {
    text.len() == 10
        && text.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 => b == b'-',
            _ => b.is_ascii_digit(),
        })
}

#[derive(Serialize, Clone, Debug)]
pub struct Verse {
    pub n: u16,
    pub text: String,
}

pub struct Library {
    // shortcut: one connection, so reads wait for an import; add a read connection if that shows
    db: Mutex<Connection>,
    pub(crate) dictionary: crate::words::Cache,
    /// The last few passages the limits kept out of the store; the latest used is last.
    unstored: Mutex<Vec<(String, Passage, Vec<Verse>)>>,
}

impl Library {
    pub fn open(path: &Path) -> Result<Library> {
        let db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(5))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        for schema in SCHEMAS {
            db.execute_batch(schema)?;
        }
        // setting it writes even when unchanged, which a full disk would refuse
        let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version != 1 {
            db.pragma_update(None, "user_version", 1)?;
        }
        Ok(Library {
            db: Mutex::new(db),
            dictionary: Default::default(),
            unstored: Default::default(),
        })
    }

    /// Calling another `Library` method inside `f` deadlocks.
    pub fn with<T>(&self, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
        // a panic elsewhere leaves the connection usable: its transaction rolled back on drop
        f(&mut self.db.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// For work that locks in short turns, such as the hymn import.
    pub fn connection(&self) -> &Mutex<Connection> {
        &self.db
    }

    /// A saved translation gives nothing for a passage it does not have, and may give the
    /// rest of a joined group around `p`.
    pub fn verses(&self, translation: &str, p: &Passage) -> Result<Vec<Verse>> {
        if crate::saved::TRANSLATIONS.contains(&translation) {
            return self.saved_verses(translation, p);
        }
        self.with(|db| {
            let mut query = db.prepare_cached(
                "SELECT verse, text FROM verse WHERE translation = ?1 AND book = ?2
                 AND chapter = ?3 AND verse BETWEEN ?4 AND ?5 ORDER BY verse",
            )?;
            let rows = query.query_map(
                params![translation, p.book, p.chapter, p.start, p.end],
                |r| {
                    Ok(Verse {
                        n: r.get(0)?,
                        text: r.get(1)?,
                    })
                },
            )?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
    }

    // ── Saved translations ──

    /// `p` ending no later than the KJV chapter does; a whole chapter stays one.
    pub fn clamped(&self, p: &Passage) -> Result<Passage> {
        let mut p = *p;
        if p.end < 999 {
            let last: Option<u16> = self.with(|db| {
                Ok(db.query_row(
                    "SELECT max(verse) FROM verse WHERE translation='KJV' AND book=?1 AND chapter=?2",
                    params![p.book, p.chapter],
                    |r| r.get(0),
                )?)
            })?;
            p.end = last.map_or(p.end, |last| p.end.min(last));
        }
        Ok(p)
    }

    /// `p` grown to take in every joined verse the saved translations have around it, so
    /// columns side by side hold the same verses.
    pub fn widened(&self, p: &Passage, translations: &[String]) -> Result<Passage> {
        let mut wide = *p;
        loop {
            let before = wide;
            for t in translations {
                if !crate::saved::TRANSLATIONS.contains(&t.as_str()) {
                    continue;
                }
                let verses = self.verses(t, &before)?;
                if let (Some(first), Some(last)) = (verses.first(), verses.last()) {
                    wide.start = wide.start.min(first.n);
                    if wide.end < 999 {
                        wide.end = wide.end.max(last.n);
                    }
                }
            }
            if wide == before {
                return Ok(wide);
            }
        }
    }

    /// [`Library::widened`] by what is in the database, changing nothing.
    pub fn widened_stored(&self, p: &Passage, translations: &[String]) -> Result<Passage> {
        let mut wide = *p;
        loop {
            let before = wide;
            for t in translations {
                if !crate::saved::TRANSLATIONS.contains(&t.as_str()) {
                    continue;
                }
                let asked = self.clamped(&before)?;
                if let Some((first, last)) = self.with(|db| crate::saved::span(db, t, &asked))? {
                    wide.start = wide.start.min(first);
                    if wide.end < 999 {
                        wide.end = wide.end.max(last);
                    }
                }
            }
            if wide == before {
                return Ok(wide);
            }
        }
    }

    /// Whether `p` can be had offline, after a restart too. Changes nothing.
    pub fn ready(&self, translation: &str, p: &Passage) -> Result<bool> {
        if !crate::saved::TRANSLATIONS.contains(&translation) {
            return Ok(!self.verses(translation, p)?.is_empty());
        }
        let p = self.clamped(p)?;
        self.with(|db| {
            let permitted = crate::saved::is_permitted(db, translation)?
                && db.query_row(
                    "SELECT EXISTS (SELECT 1 FROM saved_verse WHERE translation = ?1
                     AND book = ?2 AND chapter = ?3 AND verse BETWEEN ?4 AND ?5)",
                    params![translation, p.book, p.chapter, p.start, p.end],
                    |r| r.get(0),
                )?;
            Ok(permitted || crate::saved::has(db, translation, &p)?)
        })
    }

    /// The store first, so a permitted copy imported later wins over what is in memory.
    fn saved_verses(&self, translation: &str, p: &Passage) -> Result<Vec<Verse>> {
        let p = self.clamped(p)?;
        let stored = self.stored_verses(translation, &p)?;
        if !stored.is_empty() {
            return Ok(stored);
        }
        let mut held = self.unstored.lock().unwrap_or_else(PoisonError::into_inner);
        // left-out verses asked for alone are fetched, and so held, with those before them
        let listed = |n| crate::saved::may_leave_out(p.book, p.chapter, n);
        let found = held.iter().position(|(t, q, _)| {
            t == translation
                && (*q == p
                    || (Passage { start: p.start, ..*q } == p
                        && q.start < p.start
                        && (q.start + 1..=p.end).all(listed)))
        });
        Ok(found.map_or_else(Vec::new, |i| {
            let entry = held.remove(i);
            let verses = &entry.2;
            // from the head of a joined group, never one of its followers
            let first = verses
                .iter()
                .rposition(|v| v.n <= p.start && !v.text.is_empty());
            let verses = verses[first.unwrap_or(0)..].to_vec();
            held.push(entry);
            verses
        }))
    }

    fn stored_verses(&self, translation: &str, p: &Passage) -> Result<Vec<Verse>> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        self.with(|db| {
            // shortcut: a permitted copy is taken as it is, so a partial one shows the verses it
            // has; check against the KJV's numbers if churches import partial files
            if crate::saved::is_permitted(db, translation)? {
                let mut query = db.prepare_cached(
                    "SELECT verse, text FROM saved_verse WHERE translation = ?1 AND book = ?2
                     AND chapter = ?3 AND verse BETWEEN ?4 AND ?5 ORDER BY verse",
                )?;
                let rows = query.query_map(
                    params![translation, p.book, p.chapter, p.start, p.end],
                    |r| {
                        Ok(Verse {
                            n: r.get(0)?,
                            text: r.get(1)?,
                        })
                    },
                )?;
                let verses = rows.collect::<rusqlite::Result<Vec<_>>>()?;
                if !verses.is_empty() {
                    return Ok(verses);
                }
            }
            Ok(match crate::saved::stored(db, translation, p, now)? {
                crate::saved::Found::Ready(verses) => {
                    let verses = verses.into_iter();
                    verses.map(|v| Verse { n: v.n, text: v.text }).collect()
                }
                crate::saved::Found::NeedsInternet => Vec::new(),
            })
        })
    }

    /// Saves a fetched passage as far as the limits allow; what is left out stays at hand.
    pub fn keep_fetched(
        &self,
        translation: &str,
        p: &Passage,
        verses: &[crate::saved::Verse],
        keep: &[(String, Passage)],
    ) -> Result<()> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        let whole = self.with(|db| {
            crate::saved::save(db, translation, p, verses, keep, now)?;
            // the last verse fetched, so a chapter shorter than the KJV's counts as stored
            let p = Passage {
                end: verses.last().map_or(p.end, |v| v.n),
                ..*p
            };
            Ok(matches!(
                crate::saved::stored(db, translation, &p, now)?,
                crate::saved::Found::Ready(_)
            ))
        })?;
        let stored = whole && self.ready(translation, p)?;
        if !stored {
            let verses = verses.iter().map(|v| Verse { n: v.n, text: v.text.clone() });
            let mut held = self.unstored.lock().unwrap_or_else(PoisonError::into_inner);
            held.push((translation.into(), *p, verses.collect()));
            if held.len() > UNSTORED {
                held.remove(0);
            }
        }
        Ok(())
    }

    pub fn verse_count(&self, translation: &str) -> Result<usize> {
        self.with(|db| {
            let count: i64 = db.query_row(
                "SELECT count(*) FROM verse WHERE translation = ?1",
                [translation],
                |r| r.get(0),
            )?;
            Ok(count.try_into()?)
        })
    }

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        self.with(|db| {
            Ok(db
                .query_row("SELECT value FROM setting WHERE key = ?1", [key], |r| {
                    r.get(0)
                })
                .optional()?)
        })
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.with(|db| {
            db.execute(
                "INSERT OR REPLACE INTO setting(key, value) VALUES (?1, ?2)",
                [key, value],
            )?;
            Ok(())
        })
    }

    /// Writes `dir/library-<date>.db` unless it exists, then keeps it and the six newest others.
    pub fn backup(&self, dir: &Path, date: &str) -> Result<()> {
        if !is_date(date) {
            return Err(format!("not a YYYY-MM-DD date: {date}").into());
        }
        let file = dir.join(format!("library-{date}.db"));
        if !self.copy_to(&file, false)? {
            return Ok(());
        }
        let mut backups = Vec::new();
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            // only exact names are ours: anything else may be a copy someone made by hand
            let Some((_, kind)) = name
                .strip_prefix("library-")
                .and_then(|n| n.rsplit_once('.'))
                .filter(|(date, _)| is_date(date))
            else {
                continue;
            };
            if entry.file_type()?.is_dir() {
                continue;
            }
            match kind {
                // the one just written stays, even if the clock is behind the older names
                "db" if path != file => backups.push(path),
                "part" => std::fs::remove_file(path)?,
                _ => {}
            }
        }
        backups.sort();
        for old in &backups[..backups.len().saturating_sub(BACKUPS_KEPT - 1)] {
            std::fs::remove_file(old)?;
        }
        Ok(())
    }

    /// Today's date here, as YYYY-MM-DD.
    pub fn today(&self) -> Result<String> {
        self.with(|db| Ok(db.query_row("SELECT date('now', 'localtime')", [], |r| r.get(0))?))
    }

    /// Writes `dir/library-before-import.db`, apart from the daily copies. While an import is
    /// unfinished the copy is kept: the library now holds half of that import.
    pub fn backup_before_import(&self, dir: &Path) -> Result<()> {
        let unfinished = self.setting(UNFINISHED_IMPORT)?.as_deref() == Some("1");
        self.copy_to(&dir.join("library-before-import.db"), !unfinished)?;
        Ok(())
    }

    /// The import has nothing more to add, so the next import may replace the copy from before this one.
    pub fn import_finished(&self) -> Result<()> {
        self.set_setting(UNFINISHED_IMPORT, "0")
    }

    /// True if `file` was written: not for a library without a Bible, nor over a file unless
    /// `replace`.
    fn copy_to(&self, file: &Path, replace: bool) -> Result<bool> {
        let empty = self.with(|db| {
            Ok(
                !db.query_row("SELECT EXISTS(SELECT 1 FROM verse)", [], |r| {
                    r.get::<_, bool>(0)
                })?,
            )
        })?;
        if empty || (!replace && file.is_file()) {
            return Ok(false);
        }
        std::fs::create_dir_all(file.parent().ok_or("no backup folder")?)?;
        // write under another name, so a cut-off copy never counts as a backup
        let part = file.with_extension("part");
        if part.is_file() {
            std::fs::remove_file(&part)?;
        }
        let target = part.to_str().ok_or("the backup folder name is not UTF-8")?;
        let copy = || -> Result<()> {
            self.with(|db| Ok(db.execute("VACUUM INTO ?1", [target])?))?;
            // backups together must not add up to more of a translation than may be stored;
            // the verses can be fetched again. VACUUM leaves none of them in a freed page.
            let copied = Connection::open(&part)?;
            let fetched = "DELETE FROM saved_verse
                WHERE translation NOT IN (SELECT translation FROM saved_permission)";
            if copied.execute(fetched, [])? > 0 {
                copied.execute("VACUUM", [])?;
            }
            drop(copied);
            // on the disk before it may replace a good copy
            std::fs::File::options()
                .write(true)
                .open(&part)?
                .sync_all()?;
            Ok(std::fs::rename(&part, file)?)
        };
        copy().inspect_err(|_| {
            let _ = std::fs::remove_file(&part);
        })?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::import_bible;

    const JSON: &str = r#"{"books":[{"name":"John","chapters":[{"chapter":3,"verses":[
        {"verse":16,"text":"For God so loved the world"}]}]}]}"#;

    #[test]
    fn opening_again_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.db");
        import_bible(&Library::open(&path).unwrap(), "KJV", JSON).unwrap();
        let before = std::fs::read(&path).unwrap();
        let again = Library::open(&path).unwrap();
        // every write goes through the log first
        let log = std::fs::metadata(dir.path().join("library.db-wal")).map_or(0, |m| m.len());
        assert_eq!(log, 0, "bytes written by opening");
        drop(again);
        assert!(
            std::fs::read(&path).unwrap() == before,
            "library.db changed"
        );
    }

    #[test]
    fn a_backup_holds_copyrighted_verses_only_with_a_permission() {
        let dir = tempfile::tempdir().unwrap();
        let lib = with_bible(dir.path());
        lib.with(|db| {
            Ok(db.execute_batch(
                "INSERT INTO saved_verse VALUES ('ESV', 43, 3, 16, 16, 'fetched-words', 1),
                   ('NASB', 43, 3, 16, 16, 'permitted-words', 1);
                 INSERT INTO saved_permission VALUES ('NASB', 'a letter');",
            )?)
        })
        .unwrap();
        lib.backup(&dir.path().join("daily"), "2026-01-01").unwrap();
        lib.backup_before_import(&dir.path().join("import")).unwrap();
        let kept = |db: &Connection| {
            let sql = "SELECT group_concat(translation) FROM saved_verse";
            db.query_row(sql, [], |r| r.get::<_, String>(0)).unwrap()
        };
        for copy in ["daily/library-2026-01-01.db", "import/library-before-import.db"] {
            let bytes = std::fs::read(dir.path().join(copy)).unwrap();
            // not in a freed page either
            assert!(!bytes.windows(13).any(|w| w == b"fetched-words"), "{copy}");
            let copy = Library::open(&dir.path().join(copy)).unwrap();
            assert_eq!(copy.with(|db| Ok(kept(db))).unwrap(), "NASB");
            assert_eq!(copy.verse_count("KJV").unwrap(), 1);
        }
        assert_eq!(lib.with(|db| Ok(kept(db))).unwrap(), "ESV,NASB", "the library is left alone");
    }

    #[test]
    fn backup_keeps_seven() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open(&dir.path().join("library.db")).unwrap();
        let out = dir.path().join("backups");
        let names = || {
            let mut names: Vec<String> = std::fs::read_dir(&out)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        };

        lib.backup(&out, "2026-01-01").unwrap();
        assert!(!out.exists(), "an empty library is not worth a backup");

        import_bible(&lib, "KJV", JSON).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        // not ours, so they stay; the last is what a cut-off backup leaves behind
        for name in [
            "library-2026-01-01 (good).db",
            "library-keep.db",
            "library-2025-12-31.part",
        ] {
            std::fs::write(out.join(name), "x").unwrap();
        }
        for bad in [
            "",
            "2026-1-1",
            "2026-01-01 (good)",
            "../2026-01",
            "２026-01-01",
        ] {
            assert!(lib.backup(&out, bad).is_err(), "{bad}");
        }
        for day in 1..=9 {
            lib.backup(&out, &format!("2026-01-0{day}")).unwrap();
        }
        let mut want: Vec<String> = (3..=9)
            .map(|d| format!("library-2026-01-0{d}.db"))
            .collect();
        want.insert(0, "library-2026-01-01 (good).db".to_string());
        want.push("library-keep.db".to_string());
        assert_eq!(names(), want);
        // opened and closed at once: an open copy has -wal and -shm files beside it
        let copied = |translation| {
            let copy = Library::open(&out.join("library-2026-01-09.db")).unwrap();
            copy.verse_count(translation).unwrap()
        };
        assert_eq!(copied("KJV"), 1);

        // the second backup of a day is skipped, so the file keeps the first one's content
        lib.with(|c| Ok(c.execute("DELETE FROM verse", [])?))
            .unwrap();
        import_bible(&lib, "ADB1905", JSON).unwrap();
        lib.backup(&out, "2026-01-09").unwrap();
        assert_eq!(names(), want);
        assert_eq!(copied("ADB1905"), 0);
    }

    fn files(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn with_bible(dir: &Path) -> Library {
        let lib = Library::open(&dir.join("library.db")).unwrap();
        import_bible(&lib, "KJV", JSON).unwrap();
        lib
    }

    #[test]
    fn a_backup_survives_its_own_cleanup_when_the_clock_is_behind() {
        let dir = tempfile::tempdir().unwrap();
        let lib = with_bible(dir.path());
        let out = dir.path().join("backups");
        for day in 1..=7 {
            lib.backup(&out, &format!("2030-01-0{day}")).unwrap();
        }
        lib.backup(&out, "2026-01-01").unwrap();
        let names = files(&out);
        assert_eq!(names.len(), 7, "{names:?}");
        assert_eq!(names[0], "library-2026-01-01.db");
        assert_eq!(names[1], "library-2030-01-02.db");
    }

    #[test]
    fn the_pre_import_backup_is_apart_from_the_daily_ones() {
        let dir = tempfile::tempdir().unwrap();
        let lib = with_bible(dir.path());
        let out = dir.path().join("backups");
        for day in 1..=7 {
            lib.backup(&out, &format!("2026-01-0{day}")).unwrap();
        }
        let mut want = files(&out);
        lib.backup_before_import(&out).unwrap();
        // the import was cut off after adding a hymn, and is started again
        lib.set_setting(UNFINISHED_IMPORT, "1").unwrap();
        import_bible(&lib, "ADB1905", JSON).unwrap();
        lib.backup_before_import(&out).unwrap();
        want.push("library-before-import.db".into());
        assert_eq!(files(&out), want);
        let copy = Library::open(&out.join("library-before-import.db")).unwrap();
        assert_eq!(copy.verse_count("ADB1905").unwrap(), 0);
    }

    #[test]
    fn a_failed_copy_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let lib = with_bible(dir.path());
        let out = dir.path().join("backups");
        // folders where the copies should go, so the last step fails
        let today = format!("library-{}.db", lib.today().unwrap());
        for name in [today.as_str(), "library-before-import.db"] {
            std::fs::create_dir_all(out.join(name)).unwrap();
        }
        let before = files(&out);
        assert!(lib.backup_before_import(&out).is_err());
        assert_eq!(files(&out), before);
    }

    #[test]
    fn a_folder_named_like_a_backup_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let lib = with_bible(dir.path());
        let out = dir.path().join("backups");
        std::fs::create_dir_all(out.join("library-2020-01-01.db")).unwrap();
        std::fs::create_dir_all(out.join("library-2020-01-02.part")).unwrap();
        for day in 1..=9 {
            lib.backup(&out, &format!("2026-01-0{day}")).unwrap();
        }
        assert_eq!(files(&out).len(), 7 + 2);
    }

    #[test]
    fn keeps_settings_across_opens() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.db");
        let lib = Library::open(&path).unwrap();
        assert_eq!(lib.setting("pin").unwrap(), None);
        lib.set_setting("pin", "1").unwrap();
        lib.set_setting("pin", "2").unwrap();
        drop(lib);
        let lib = Library::open(&path).unwrap();
        assert_eq!(lib.setting("pin").unwrap().as_deref(), Some("2"));
    }

    #[test]
    fn an_older_library_gains_the_word_tables() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.db");
        {
            let db = Connection::open(&path).unwrap();
            db.execute_batch(SCHEMA).unwrap();
            db.execute_batch(crate::hymns::SCHEMA).unwrap();
            db.execute("INSERT INTO setting VALUES ('pin', 'kept')", [])
                .unwrap();
        }
        let lib = Library::open(&path).unwrap();
        assert_eq!(lib.setting("pin").unwrap().as_deref(), Some("kept"));
        let words = lib.with(|db| crate::words::words(db, 43, 3, 16));
        assert!(words.unwrap().is_empty());
        let love = lib.with(|db| crate::words::definition(db, "G25"));
        assert!(love.unwrap().is_none());
    }
}
