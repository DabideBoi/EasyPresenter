//! The queue: the line-up for a service.

use crate::Result;
use crate::files;
use crate::library::Library;
use crate::live::{Item, Live, render};
use crate::media::Media;
use crate::saved;
use rusqlite::{Connection, OptionalExtension, params};

// ids are never used twice, so a tap on an outdated list cannot reach another item
pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS queue(
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    place INT NOT NULL,
    name TEXT NOT NULL,
    item TEXT NOT NULL,
    gone TEXT NOT NULL DEFAULT ''
);";

const MOST: i64 = 200;
const NAME_CHARS: usize = 80;
/// The setting that holds the id last shown from the queue; 0 before the first.
const AT: &str = "queue_at";

pub struct Entry {
    pub id: i64,
    pub name: String,
    /// None: saved by a version that knows a kind this one does not. It is kept.
    pub item: Option<Item>,
    /// Why its source is gone, or empty.
    pub gone: String,
}

/// The line under a queued item's name. `saved`: a passage needs no internet.
pub fn about(item: Option<&Item>, saved: bool) -> &'static str {
    match item {
        None => "Unknown kind",
        Some(Item::Passage { .. }) if saved => "Verses · ready offline",
        Some(Item::Passage { .. }) => "Verses · needs internet",
        Some(Item::Hymn { .. }) => "Song · ready offline",
        Some(Item::Definition { .. }) => "Word · ready offline",
        Some(Item::File { file }) if files::is_video(file) => "Video · ready offline",
        Some(Item::File { .. }) => "Picture · ready offline",
        Some(Item::Media { media: Media::Canva { .. }, .. }) => "Canva · needs internet",
        Some(Item::Media { media: Media::YouTube { .. }, .. }) => "YouTube · needs internet",
        Some(_) => "Item",
    }
}

/// What the queue calls an item; an error when it cannot be drawn.
pub fn name_of(lib: &Library, item: &Item) -> Result<String> {
    let mut name = match item {
        // from the reference: a saved translation's text may not be here yet
        Item::Passage {
            passage,
            translations,
        } if translations.iter().any(|t| saved::TRANSLATIONS.contains(&t.as_str())) => {
            if passage.start > passage.end || lib.verses("KJV", passage)?.is_empty() {
                return Err("there are no verses in that passage".into());
            }
            let tagalog = ["ADB1905", "MBBTAG"].contains(&translations[0].as_str());
            lib.clamped(passage)?.display(tagalog)
        }
        _ => {
            let live = Live {
                item: item.clone(),
                ..Live::default()
            };
            render(lib, &live)?.title
        }
    };
    if let Item::Passage { translations, .. } = item {
        name = format!("{name} · {}", translations.join(" + "));
    }
    if name.chars().count() > NAME_CHARS {
        name = name.chars().take(NAME_CHARS - 1).chain(['…']).collect();
    }
    Ok(name)
}

pub fn add(db: &Connection, item: &Item, name: &str) -> Result<i64> {
    let count: i64 = db.query_row("SELECT count(*) FROM queue", [], |r| r.get(0))?;
    if count >= MOST {
        return Err(format!("the service is full: it holds {MOST} items").into());
    }
    db.execute(
        "INSERT INTO queue(place, name, item)
         VALUES ((SELECT coalesce(max(place), 0) + 1 FROM queue), ?1, ?2)",
        params![name, serde_json::to_string(item)?],
    )?;
    Ok(db.last_insert_rowid())
}

/// In order.
pub fn list(db: &Connection) -> Result<Vec<Entry>> {
    let mut query = db.prepare_cached("SELECT id, name, item, gone FROM queue ORDER BY place")?;
    let entries = query.query_map([], |r| {
        Ok(Entry {
            id: r.get(0)?,
            name: r.get(1)?,
            item: serde_json::from_str(&r.get::<_, String>(2)?).ok(),
            gone: r.get(3)?,
        })
    })?;
    Ok(entries.collect::<rusqlite::Result<_>>()?)
}

pub fn at(db: &Connection) -> Result<i64> {
    let sql = "SELECT value FROM setting WHERE key = ?1";
    let found: Option<String> = db.query_row(sql, [AT], |r| r.get(0)).optional()?;
    Ok(found.and_then(|id| id.parse().ok()).unwrap_or(0))
}

pub fn set_at(db: &Connection, id: i64) -> Result<()> {
    db.execute(
        "INSERT OR REPLACE INTO setting(key, value) VALUES (?1, ?2)",
        params![AT, id.to_string()],
    )?;
    Ok(())
}

/// One place up or down. An end, or an id that has gone, changes nothing.
pub fn step(db: &mut Connection, id: i64, up: bool) -> Result<()> {
    let tx = db.transaction()?;
    let sql = if up {
        "SELECT b.id, b.place, a.place FROM queue a JOIN queue b ON b.place < a.place
         WHERE a.id = ?1 ORDER BY b.place DESC LIMIT 1"
    } else {
        "SELECT b.id, b.place, a.place FROM queue a JOIN queue b ON b.place > a.place
         WHERE a.id = ?1 ORDER BY b.place LIMIT 1"
    };
    let other: Option<(i64, i64, i64)> = tx
        .query_row(sql, [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()?;
    if let Some((other, theirs, mine)) = other {
        let set = "UPDATE queue SET place = ?1 WHERE id = ?2";
        tx.execute(set, [theirs, id])?;
        tx.execute(set, [mine, other])?;
    }
    tx.commit()?;
    Ok(())
}

/// Removing the item last shown moves the place back to the one before it, so Next item
/// shows the one that followed it. `unsaved` is the place when it could not be written; true
/// when the place was among `ids` and has been written again.
pub fn remove(db: &mut Connection, ids: &[i64], unsaved: Option<i64>) -> Result<bool> {
    let tx = db.transaction()?;
    let last = match unsaved {
        Some(id) => id,
        None => at(&tx)?,
    };
    let (mut before, mut lost) = (0, false);
    for entry in list(&tx)? {
        let goes = ids.contains(&entry.id);
        if entry.id == last {
            lost = goes;
            break;
        }
        if !goes {
            before = entry.id;
        }
    }
    for id in ids {
        tx.execute("DELETE FROM queue WHERE id = ?1", [id])?;
    }
    if lost {
        set_at(&tx, before)?;
    }
    tx.commit()?;
    Ok(lost)
}

/// The source of `item` was deleted. Its number may be given to something else, so every
/// queued copy is marked for good.
pub fn source_gone(db: &Connection, item: &Item, why: &str) -> Result<()> {
    db.execute(
        "UPDATE queue SET gone = ?1 WHERE item = ?2",
        params![why, serde_json::to_string(item)?],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hymn(id: i64) -> Item {
        Item::Hymn { id }
    }

    fn open(dir: &tempfile::TempDir) -> Library {
        Library::open(&dir.path().join("library.db")).unwrap()
    }

    fn ids(lib: &Library) -> Vec<i64> {
        lib.with(|db| Ok(list(db)?.iter().map(|e| e.id).collect())).unwrap()
    }

    /// Ids 1, 2, 3 for hymns 1, 2, 3.
    fn three(lib: &Library) {
        lib.with(|db| {
            for n in 1..=3 {
                add(db, &hymn(n), "x")?;
            }
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn order_and_place_are_kept_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let lib = open(&dir);
        three(&lib);
        lib.with(|db| {
            step(db, 3, true)?;
            set_at(db, 3)
        })
        .unwrap();
        drop(lib);
        let lib = open(&dir);
        assert_eq!(ids(&lib), [1, 3, 2]);
        assert_eq!(lib.with(|db| at(db)).unwrap(), 3);
    }

    #[test]
    fn removing_the_last_shown_goes_back_one_and_ids_are_not_reused() {
        let dir = tempfile::tempdir().unwrap();
        let lib = open(&dir);
        three(&lib);
        lib.with(|db| {
            set_at(db, 3)?;
            remove(db, &[2], None)?;
            assert_eq!(at(db)?, 3, "another item was removed");
            remove(db, &[3], None)?;
            assert_eq!(at(db)?, 1);
            remove(db, &[1], None)?;
            assert_eq!(at(db)?, 0);
            assert_eq!(add(db, &hymn(9), "x")?, 4);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_library_from_before_the_queue_gets_one() {
        let dir = tempfile::tempdir().unwrap();
        let lib = open(&dir);
        lib.with(|db| Ok(db.execute_batch("DROP TABLE queue")?)).unwrap();
        drop(lib);
        let lib = open(&dir);
        three(&lib);
        assert_eq!(ids(&lib).len(), 3);
    }

    #[test]
    fn a_kind_from_a_newer_version_is_kept_and_said() {
        let dir = tempfile::tempdir().unwrap();
        let lib = open(&dir);
        three(&lib);
        lib.with(|db| {
            db.execute(
                r#"UPDATE queue SET item = '{"kind":"hologram","id":1}' WHERE id = 2"#,
                [],
            )?;
            let entries = list(db)?;
            assert_eq!(entries.len(), 3);
            assert!(entries[1].item.is_none());
            assert_eq!(about(entries[1].item.as_ref(), true), "Unknown kind");
            step(db, 2, true)?;
            let sql = "SELECT item FROM queue WHERE id = 2";
            let kept: String = db.query_row(sql, [], |r| r.get(0))?;
            assert!(kept.contains("hologram"));
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_long_name_is_cut() {
        let dir = tempfile::tempdir().unwrap();
        let lib = open(&dir);
        let item = Item::Media {
            media: Media::YouTube { id: "x".into(), start: 0 },
            name: "ñ".repeat(200),
        };
        let name = name_of(&lib, &item).unwrap();
        assert_eq!((name.chars().count(), name.ends_with('…')), (80, true));
    }
}
