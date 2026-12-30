//! Hymns: lyrics parsing, storage, search and the one-time HymnSite import.

use crate::Result;
use rusqlite::{Connection, OptionalExtension, Row, params};
use scraper::{Html, Selector};
use std::collections::HashMap;
use std::cell::Cell;
use std::sync::{Mutex, MutexGuard, PoisonError};

pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS hymns (
    id INTEGER PRIMARY KEY,
    number INTEGER,
    title TEXT NOT NULL,
    author TEXT NOT NULL,
    composer TEXT NOT NULL,
    tune TEXT NOT NULL,
    meter TEXT NOT NULL,
    source TEXT NOT NULL,
    lyrics TEXT NOT NULL,
    music BLOB,
    score BLOB,
    incomplete INTEGER NOT NULL DEFAULT 0
);";

const SITEMAP: &str = "https://www.hymnsite.com/sitemap.xml";
const HYMN_PAGES: &str = "https://www.hymnsite.com/baptist/tbh";

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct Line {
    pub text: String,
    /// Chord at character position.
    pub chords: Vec<(usize, String)>,
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct Section {
    /// "1", "2", "Refrain", or empty for a song without numbers.
    pub label: String,
    pub lines: Vec<Line>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Hymn {
    /// 0 = not saved yet.
    pub id: i64,
    pub number: Option<u32>,
    pub title: String,
    pub author: String,
    pub composer: String,
    pub tune: String,
    pub meter: String,
    pub source: String,
    pub lyrics: String,
    /// Read only: `save` leaves stored music and score alone.
    pub has_music: bool,
    pub has_score: bool,
}

const REFRAIN: &str = "Refrain";

fn line(raw: &str) -> Line {
    let mut out = Line::default();
    let mut rest = raw;
    while let Some((before, after)) = rest.split_once('[') {
        let Some((chord, tail)) = after.split_once(']') else {
            break;
        };
        out.text.push_str(before);
        out.chords.push((out.text.chars().count(), chord.into()));
        rest = tail;
    }
    out.text.push_str(rest);
    out
}

/// A label at the start of a section, and the text after it.
fn label(first: &str) -> (&str, &str) {
    if let Some((head, tail)) = first.split_once(':')
        && head.eq_ignore_ascii_case(REFRAIN)
    {
        return (REFRAIN, tail.trim());
    }
    match first.split_once('.') {
        Some((n, tail)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => {
            (n, tail.trim())
        }
        _ => ("", first),
    }
}

/// The sections in singing order, refrains repeated.
pub fn sections(lyrics: &str) -> Vec<Section> {
    let all: Vec<&str> = lyrics.lines().map(str::trim).collect();
    let marker = |l: &str| l.eq_ignore_ascii_case("(Refrain)");
    let mut blocks: Vec<(&str, Vec<&str>)> = all
        .split(|l| l.is_empty())
        .filter(|block| !block.is_empty())
        .map(|block| {
            let (name, first) = label(block[0]);
            let mut lines = block.to_vec();
            lines[0] = first;
            lines.retain(|l| !l.is_empty());
            (name, lines)
        })
        .collect();
    // a label alone above a blank line: the words below the line are its words
    let mut i = 1;
    while i < blocks.len() {
        let (above, below) = (&blocks[i - 1], &blocks[i]);
        if above.1.is_empty() && below.0.is_empty() && !marker(below.1[0]) {
            blocks[i - 1].1 = blocks.remove(i).1;
        }
        i += 1;
    }
    let marked = all.iter().any(|l| marker(l));
    let refrains: Vec<Option<Section>> = blocks
        .iter()
        .map(|(name, lines)| {
            (*name == REFRAIN).then(|| Section {
                label: REFRAIN.into(),
                // a marker inside a refrain has nothing to repeat
                lines: lines.iter().filter(|l| !marker(l)).map(|l| line(l)).collect(),
            })
        })
        .collect();
    let same = |a: &Section, b: &Section| {
        a.lines.iter().map(|l| &l.text).eq(b.lines.iter().map(|l| &l.text))
    };
    let written = || refrains.iter().flatten();
    let first = written().find(|r| !r.lines.is_empty()).or(written().next());
    // the latest refrain written so far: the one repeated
    let mut refrain = first.cloned();
    let mut first_at = None;
    // the refrain in block `i`, if its words are not the ones being repeated
    let other = |i: usize, now: &Option<Section>| {
        let new = refrains.get(i)?.as_ref().filter(|r| !r.lines.is_empty())?;
        (!now.as_ref().is_some_and(|now| same(now, new))).then(|| new.clone())
    };

    let mut out: Vec<Section> = Vec::new();
    for (i, (name, lines)) in blocks.iter().enumerate() {
        if *name == REFRAIN {
            if refrains[i].as_ref().is_some_and(|r| !r.lines.is_empty()) {
                first_at.get_or_insert(out.len());
            }
            if let Some(new) = other(i, &refrain) {
                out.push(new.clone());
                refrain = Some(new);
                continue;
            }
            // Written where it is sung: before the last block, after a stanza with no marker.
            let in_place = marked
                && i + 1 < blocks.len()
                && (i == 0 || !blocks[i - 1].1.iter().any(|l| marker(l)));
            let only_refrain = blocks.iter().all(|(name, _)| *name == REFRAIN);
            if in_place || only_refrain {
                out.extend(refrain.clone());
            }
            continue;
        }
        let mut section = Section {
            label: (*name).into(),
            lines: Vec::new(),
        };
        for l in lines {
            if !marker(l) {
                section.lines.push(line(l));
                continue;
            }
            if !section.lines.is_empty() {
                out.push(section.clone());
                section.lines.clear();
            }
            out.extend(refrain.clone());
        }
        if !section.lines.is_empty() {
            out.push(section);
        }
        // a refrain with other words, written next, takes the place of the repeat
        if !marked && other(i + 1, &refrain).is_none() {
            out.extend(refrain.clone());
        }
    }
    // typed words always reach the screen: a first refrain nothing sang is sung where written
    if let (Some(first), Some(at)) = (first, first_at)
        && !out.iter().any(|s| s.label == REFRAIN && same(s, first))
    {
        out.insert(at, first.clone());
    }
    out
}

const SELECT: &str = "SELECT id, number, title, author, composer, tune, meter, source, lyrics,
    music IS NOT NULL, score IS NOT NULL FROM hymns";

fn from_row(row: &Row) -> rusqlite::Result<Hymn> {
    Ok(Hymn {
        id: row.get(0)?,
        number: row.get(1)?,
        title: row.get(2)?,
        author: row.get(3)?,
        composer: row.get(4)?,
        tune: row.get(5)?,
        meter: row.get(6)?,
        source: row.get(7)?,
        lyrics: row.get(8)?,
        has_music: row.get(9)?,
        has_score: row.get(10)?,
    })
}

pub fn get(db: &Connection, id: i64) -> Result<Option<Hymn>> {
    let sql = format!("{SELECT} WHERE id = ?1");
    Ok(db.query_row(&sql, [id], from_row).optional()?)
}

/// Tells apart the hymns that share a title, which have no number to go by on screen:
/// id to "tune: Coronation", or the composer where there is no tune. Others are left out.
pub fn same_title(db: &Connection) -> Result<HashMap<i64, String>> {
    let mut query = db.prepare_cached(
        "SELECT id, tune, composer FROM hymns WHERE title COLLATE NOCASE IN
         (SELECT title FROM hymns GROUP BY title COLLATE NOCASE HAVING count(*) > 1)",
    )?;
    let rows = query.query_map([], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
    })?;
    let mut labels = HashMap::new();
    for row in rows {
        let (id, tune, composer) = row?;
        if !tune.trim().is_empty() {
            labels.insert(id, format!("tune: {}", tune_name(&tune)));
        } else if !composer.trim().is_empty() {
            labels.insert(id, format!("music: {}", composer.trim()));
        }
    }
    Ok(labels)
}

/// Tune names are stored in capitals: "ST. ANNE" is shown as "St. Anne".
pub fn tune_name(tune: &str) -> String {
    let mut start = true;
    let mut name = String::new();
    for c in tune.trim().chars() {
        if start {
            name.extend(c.to_uppercase());
        } else {
            name.extend(c.to_lowercase());
        }
        start = c.is_whitespace() || c == '-';
    }
    name
}

pub fn save(db: &Connection, h: &Hymn) -> Result<i64> {
    let values = params![
        h.number, h.title, h.author, h.composer, h.tune, h.meter, h.source, h.lyrics
    ];
    if h.id == 0 {
        db.execute(
            "INSERT INTO hymns (number, title, author, composer, tune, meter, source, lyrics)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            values,
        )?;
        return Ok(db.last_insert_rowid());
    }
    let changed = db.execute(
        "UPDATE hymns SET number = ?1, title = ?2, author = ?3, composer = ?4, tune = ?5,
         meter = ?6, source = ?7, lyrics = ?8 WHERE id = ?9",
        params![
            h.number, h.title, h.author, h.composer, h.tune, h.meter, h.source, h.lyrics, h.id
        ],
    )?;
    if changed == 0 {
        return Err("that hymn no longer exists".into());
    }
    Ok(h.id)
}

pub fn delete(db: &Connection, id: i64) -> Result<()> {
    db.execute("DELETE FROM hymns WHERE id = ?1", [id])?;
    Ok(())
}

/// Lower-case words, each after a space, without accents, apostrophes or punctuation.
fn words(text: &str) -> String {
    let plain: String = crate::words::folded(text)
        .filter(|c| !matches!(c, '\'' | '‘' | '’'))
        .map(|c| match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'è' | 'ê' | 'ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            c => c,
        })
        .collect();
    let mut out = String::new();
    for word in plain.split(|c: char| !c.is_alphanumeric()) {
        if !word.is_empty() {
            out.push(' ');
            out.push_str(word);
        }
    }
    out
}

/// Hymns whose title has every typed word at the start of a word: first the titles that start
/// with the whole text, then by alphabet. With `lyrics`, then the hymns matched only by their
/// words, those with all of them in one line first, each with the line to show.
pub fn find(
    db: &Connection,
    query: &str,
    lyrics: bool,
    limit: usize,
) -> Result<Vec<(Hymn, Option<String>)>> {
    let typed = words(query);
    if typed.is_empty() {
        return Ok(Vec::new());
    }
    let wanted: Vec<String> = typed.split_whitespace().map(|w| format!(" {w}")).collect();
    let all = |text: &str| wanted.iter().all(|w| text.contains(w));
    // shortcut: reads every hymn on each search, use an FTS5 table past a few thousand songs
    let mut statement = db.prepare(SELECT)?;
    let mut hits = Vec::new();
    for hymn in statement.query_map([], from_row)? {
        let hymn = hymn?;
        let title = words(&hymn.title);
        let (rank, shown) = if title.starts_with(&typed) {
            (0, None)
        } else if all(&title) {
            (1, None)
        } else if lyrics {
            // without chords and stanza labels
            let lines: Vec<(String, String)> = sections(&hymn.lyrics)
                .into_iter()
                .flat_map(|s| s.lines)
                .map(|l| (words(&l.text), l.text))
                .collect();
            if let Some((_, line)) = lines.iter().find(|(w, _)| all(w)) {
                (2, Some(line.clone()))
            } else if all(&lines.iter().map(|(w, _)| w.as_str()).collect::<String>()) {
                let any = |(w, _): &&(String, String)| wanted.iter().any(|x| w.contains(x));
                (3, lines.iter().find(any).map(|(_, line)| line.clone()))
            } else {
                continue;
            }
        } else {
            continue;
        };
        hits.push(((rank, title, hymn.id), hymn, shown));
    }
    hits.sort_by(|a, b| a.0.cmp(&b.0));
    let hits = hits.into_iter().take(limit);
    Ok(hits.map(|(_, hymn, shown)| (hymn, shown)).collect())
}

fn blob(db: &Connection, sql: &str, id: i64) -> Result<Option<Vec<u8>>> {
    Ok(db.query_row(sql, [id], |r| r.get(0)).optional()?.flatten())
}

pub fn music(db: &Connection, id: i64) -> Result<Option<Vec<u8>>> {
    blob(db, "SELECT music FROM hymns WHERE id = ?1", id)
}

pub fn score(db: &Connection, id: i64) -> Result<Option<Vec<u8>>> {
    blob(db, "SELECT score FROM hymns WHERE id = ?1", id)
}

/// UTF-8, else Windows-1252.
fn decode(bytes: &[u8]) -> String {
    const HIGH: &str = "€\u{81}‚ƒ„…†‡ˆ‰Š‹Œ\u{8d}Ž\u{8f}\u{90}‘’“”•–—˜™š›œ\u{9d}žŸ";
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text.into(),
        Err(_) => bytes
            .iter()
            .map(|&b| match b {
                0x80..=0x9f => HIGH.chars().nth(usize::from(b - 0x80)).unwrap_or('?'),
                _ => char::from(b),
            })
            .collect::<String>(),
    };
    text.trim_start_matches('\u{feff}').into()
}

/// The site's tab-indented text as the lyrics format.
fn tidy(text: &str) -> String {
    let lines: Vec<String> = text.lines().map(|l| l.trim().replace('\t', " ")).collect();
    lines.join("\n").trim().into()
}

/// A hymn page's details, and its links to the text, music and score.
fn page(url: &str, html: &str) -> Result<(Hymn, String, Option<String>, Option<String>)> {
    let document = Html::parse_document(html);
    let select = |css| Selector::parse(css).expect("valid selector");
    let title: String = document
        .select(&select("h1"))
        .next()
        .ok_or("no title on the page")?
        .text()
        .collect();
    let field = |name: &str| -> String {
        document
            .select(&select("b"))
            .find(|b| b.text().collect::<String>().trim() == name)
            .and_then(|b| b.next_sibling()?.value().as_text().map(|t| t.trim().into()))
            .unwrap_or_default()
    };
    let base = &url[..url.rfind('/').map_or(0, |i| i + 1)];
    // Only links into the site's own folders are followed.
    let link = |folder: &str, end: &str| -> Option<String> {
        document
            .select(&select("a[href]"))
            .filter_map(|a| a.value().attr("href"))
            .find(|href| {
                href.starts_with(folder)
                    && href.ends_with(end)
                    && !["-01.mid", "-12.mid", "-20.mid"]
                        .iter()
                        .any(|other| href.ends_with(other))
            })
            .map(|href| format!("{base}{href}"))
    };
    let number = url
        .strip_prefix(HYMN_PAGES)
        .and_then(|rest| rest.get(..3)?.parse().ok());
    let hymn = Hymn {
        number,
        title: title.trim().into(),
        author: field("Text:"),
        composer: field("Music:"),
        tune: field("Tune:"),
        meter: field("Meter:"),
        source: url.into(),
        ..Hymn::default()
    };
    let text = link("lyrics/", ".txt").ok_or("no text file on the page")?;
    Ok((hymn, text, link("midi/", ".mid"), link("pdf/", ".pdf")))
}

fn lock(db: &Mutex<Connection>) -> MutexGuard<'_, Connection> {
    db.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A stored hymn that still lacks a file.
struct Partial {
    id: i64,
    has_music: bool,
    has_score: bool,
}

/// Stores the hymn on this page, or fills in the files a stored one lacks. True if it was new.
fn import_one(
    db: &Mutex<Connection>,
    get: &dyn Fn(&str) -> Result<Vec<u8>>,
    url: &str,
    html: &[u8],
    stored: Option<&Partial>,
) -> Result<bool> {
    let (mut hymn, text, midi, pdf) = page(url, &decode(html))?;
    if stored.is_none() {
        let text = decode(&get(&text)?);
        if text.trim_start().starts_with('<') {
            return Err("the text file is a web page".into());
        }
        hymn.lyrics = tidy(&text);
        if hymn.lyrics.is_empty() {
            return Err("the text file is empty".into());
        }
    }
    let mut incomplete = false;
    let mut file = |link: Option<String>, magic: &[u8], have: bool| -> Option<Vec<u8>> {
        let link = link.filter(|_| !have)?;
        match get(&link) {
            Ok(bytes) if bytes.starts_with(magic) => return Some(bytes),
            Ok(_) => eprintln!("not the expected kind of file: {link}"),
            Err(e) => eprintln!("file not fetched: {link}: {e}"),
        }
        incomplete = true;
        None
    };
    let music = file(midi, b"MThd", stored.is_some_and(|s| s.has_music));
    let score = file(pdf, b"%PDF", stored.is_some_and(|s| s.has_score));

    let mut db = lock(db);
    let all = db.transaction()?;
    let id = match stored {
        Some(partial) => partial.id,
        None => {
            // from the first new hymn on, the copy from before the import is kept
            all.execute(
                "INSERT OR REPLACE INTO setting(key, value) VALUES (?1, '1')",
                [crate::library::UNFINISHED_IMPORT],
            )?;
            save(&all, &hymn)?
        }
    };
    all.execute(
        "UPDATE hymns SET music = COALESCE(music, ?1), score = COALESCE(score, ?2),
         incomplete = ?3 WHERE id = ?4 AND source = ?5",
        // the source too: a deleted hymn's id may now belong to a typed song
        params![music, score, incomplete, id, hymn.source],
    )?;
    all.commit()?;
    Ok(stored.is_none())
}

/// Imports the Baptist Hymnal hymns that are not stored yet and returns how many it added.
/// A hymn whose music or score fails is stored without it, and a later run fills it in.
/// `progress` gets (tried, to do), where "to do" counts missing and incomplete hymns.
/// `wait` runs before every download but the first: it keeps the pause HymnSite is owed, and
/// returns false to stop, which ends the import without an error.
/// The caller must run only one import at a time.
pub fn import(
    db: &Mutex<Connection>,
    fetch: &dyn Fn(&str) -> Result<Vec<u8>>,
    wait: &dyn Fn() -> bool,
    progress: &dyn Fn(usize, usize),
) -> Result<usize> {
    let sitemap = decode(&fetch(SITEMAP)?);
    let urls: Vec<&str> = sitemap
        .split("<loc>")
        .filter_map(|part| Some(part.split_once("</loc>")?.0.trim()))
        .filter(|url| {
            url.strip_prefix(HYMN_PAGES).is_some_and(|rest| {
                rest.ends_with(".shtml") && rest.starts_with(|c: char| c.is_ascii_digit())
            })
        })
        .collect();
    if urls.is_empty() {
        return Err("no hymns found in the HymnSite sitemap".into());
    }
    let mut todo = Vec::new();
    {
        let db = lock(db);
        let mut stored = db.prepare(
            "SELECT id, music IS NOT NULL, score IS NOT NULL, incomplete FROM hymns
             WHERE source = ?1 ORDER BY incomplete DESC LIMIT 1",
        )?;
        for url in urls {
            let row = stored
                .query_row([url], |r| {
                    let partial = Partial {
                        id: r.get(0)?,
                        has_music: r.get(1)?,
                        has_score: r.get(2)?,
                    };
                    Ok((partial, r.get::<_, bool>(3)?))
                })
                .optional()?;
            match row {
                None => todo.push((url, None)),
                Some((partial, true)) => todo.push((url, Some(partial))),
                Some(_) => {}
            }
        }
    }
    let stopped = Cell::new(false);
    let get = |url: &str| {
        if stopped.get() || !wait() {
            stopped.set(true);
            return Err("the import was stopped".into());
        }
        fetch(url)
    };
    let mut added = 0;
    let mut refused = 0;
    for (tried, (url, stored)) in todo.iter().enumerate() {
        match get(url) {
            Ok(html) => {
                refused = 0;
                match import_one(db, &get, url, &html, stored.as_ref()) {
                    Ok(new) => added += usize::from(new),
                    Err(e) => eprintln!("hymn not imported: {url}: {e}"),
                }
            }
            Err(_) if stopped.get() => break,
            Err(e) => {
                eprintln!("page not fetched: {url}: {e}");
                refused += 1;
                if refused == 5 {
                    return Err(format!(
                        "HymnSite is not answering. Hymns added: {added}. \
                         Run the import again to continue."
                    )
                    .into());
                }
            }
        }
        progress(tried + 1, todo.len());
    }
    Ok(added)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const RIVER: &[u8] = include_bytes!("../tests/samples/hymns/river.txt");
    const JOYFUL: &str = include_str!("../tests/samples/hymns/joyful.txt");
    const PAGE: &str = include_str!("../tests/samples/hymns/page.html");

    fn db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(crate::library::SCHEMA).unwrap();
        db.execute_batch(SCHEMA).unwrap();
        db
    }

    fn hymn(number: u32, title: &str, lyrics: &str) -> Hymn {
        Hymn {
            number: Some(number),
            title: title.into(),
            lyrics: lyrics.into(),
            ..Hymn::default()
        }
    }

    fn labels(sections: &[Section]) -> Vec<&str> {
        sections.iter().map(|s| s.label.as_str()).collect()
    }

    #[test]
    fn a_marker_inside_a_later_refrain_is_not_sung_as_words() {
        for lyrics in [
            "1. one\n(Refrain)\n\nRefrain:\nA\n\n2. two\n\nRefrain:\nB\n(Refrain)",
            "1. one\n\nRefrain:\n(Refrain)\n\n2. two\n\nRefrain:\nB",
        ] {
            let sung = sections(lyrics);
            let lines = sung.iter().flat_map(|s| &s.lines).map(|l| l.text.as_str());
            assert!(lines.clone().all(|l| l != "(Refrain)"), "{sung:?}");
            assert!(lines.clone().any(|l| l == "B"), "{sung:?}");
            assert!(sung.iter().all(|s| !s.lines.is_empty()), "{sung:?}");
        }
    }

    #[test]
    fn refrain_is_placed_at_each_marker() {
        let s = sections(&decode(RIVER));
        assert_eq!(labels(&s), ["1", "Refrain", "2", "Refrain"]);
        assert_eq!(s[0].lines[0].text, "Shall we gather at the river,");
        assert_eq!(s[0].lines.len(), 2);
        assert_eq!(s[1].lines[0].text, "Yes, we’ll gather at the river,");
        assert_eq!(s[1], s[3]);
    }

    #[test]
    fn unmarked_refrain_follows_every_stanza() {
        let s = sections("1. one\n\nRefrain:\nsing\n\n2. two");
        assert_eq!(labels(&s), ["1", "Refrain", "2", "Refrain"]);
    }

    #[test]
    fn refrain_written_after_the_first_stanza_is_sung_there() {
        let s = sections("1. one\n\nRefrain:\nsing\n\n2. two\n(Refrain)\n\n3. three");
        assert_eq!(labels(&s), ["1", "Refrain", "2", "Refrain", "3"]);
    }

    #[test]
    fn a_blank_line_under_a_label_does_not_cut_it_from_its_words() {
        for (apart, together) in [
            ("1. one\n\nRefrain:\n\nsing\n\n2. two", "1. one\n\nRefrain:\nsing\n\n2. two"),
            ("1.\n\n\none\n\n2.\n\ntwo", "1.\none\n\n2.\ntwo"),
        ] {
            assert_eq!(sections(apart), sections(together), "{apart}");
        }
        // a label or the marker after the blank line is not taken in
        let s = sections("1.\n\n2. two");
        assert_eq!(labels(&s), ["2"]);
        let s = sections("Refrain:\nsing\n\n1.\n\n(Refrain)\n\n2. two");
        assert_eq!(labels(&s), ["Refrain", "Refrain", "2"]);
    }

    #[test]
    fn a_refrain_with_other_words_is_sung_where_it_is_written() {
        let shown = |song: &str| -> Vec<String> {
            let lines = sections(song).into_iter().flat_map(|s| s.lines);
            lines.map(|l| l.text).collect()
        };
        for (song, want) in [
            ("1. 1\n\nRefrain:\nA\n\n2. 2\n\nRefrain:\nB", "1 A 2 B"),
            ("1. 1\n\nRefrain:\nA\n\n2. 2\n\n3. 3\n\nRefrain:\nB", "1 A 2 A 3 B"),
            ("1. 1\n\nRefrain:\nA\n\n2. 2\n\nRefrain:\n\nB", "1 A 2 B"),
            ("1. 1\n(Refrain)\n\nRefrain:\nA\n\nRefrain:\nB\n\n2. 2\n(Refrain)", "1 A B 2 B"),
            ("Refrain:\nA\n\n1. 1\n\nRefrain:\nB", "A 1 B"),
            // the same words again change nothing
            ("1. 1\n\nRefrain:\nA\n\n2. 2\n\nRefrain:\n[G]A", "1 A 2 A"),
        ] {
            assert_eq!(shown(song).join(" "), want, "{song:?}");
        }
    }

    #[test]
    fn no_typed_line_disappears() {
        for song in [
            "Refrain:\nsing\n\nverse one\n\nRefrain:\n\nverse two",
            "Refrain:\n\n1. one\n\nRefrain:\n\nsing",
            "1. one\n\nRefrain:\n\nsing\n(Refrain)",
            "1. one\n\nRefrain:\n\nsing\nagain\n\n2. two",
            "1. one\n(Refrain)\n\nRefrain:\n\nsing",
            "Refrain:\n\nsing",
            "Refrain:\nA\n\nRefrain:\nB\n\n1. one",
            "Refrain:\nA\n\n1. one\n\nRefrain:\nB",
            "Refrain:\n\n1. one\n\n2. two\n\nRefrain:\nB",
            "1. one\n\n2. two\n\nRefrain:\nA\n\nRefrain:\nB",
            "1. one\n(Refrain)\n\nRefrain:\nA\n\n2. two\n\nRefrain:\nB",
            "1. one\n\nRefrain:\nA\n\nRefrain:\nB\n(Refrain)",
            "1. one\n(Refrain)\nend\n\nRefrain:\nA\n\nRefrain:\nB\n\nRefrain:\nA",
        ] {
            let shown: Vec<String> = sections(song)
                .into_iter()
                .flat_map(|s| s.lines)
                .map(|l| l.text)
                .collect();
            for typed in song.lines() {
                let text = label(typed).1;
                if !text.is_empty() && text != "(Refrain)" {
                    assert!(shown.iter().any(|l| l == text), "{text} is gone from {song:?}");
                }
            }
        }
    }

    #[test]
    fn chords_keep_their_character_position() {
        let s = sections("[G]Amazing [C]grace, [oh\nñ[D7]o");
        assert_eq!(s[0].lines[0].text, "Amazing grace, [oh");
        assert_eq!(s[0].lines[0].chords, [(0, "G".into()), (8, "C".into())]);
        assert_eq!(s[0].lines[1].chords, [(1, "D7".into())]);
    }

    #[test]
    fn song_without_numbers_gives_plain_sections() {
        let s = sections("\n one\ntwo\n\n\nthree\n");
        assert_eq!(labels(&s), ["", ""]);
        assert_eq!(s[0].lines.len(), 2);
    }

    #[test]
    fn save_get_and_delete() {
        let db = db();
        let mut h = hymn(7, "Old", "la");
        h.id = save(&db, &h).unwrap();
        h.title = "New".into();
        assert_eq!(save(&db, &h).unwrap(), h.id);
        assert_eq!(get(&db, h.id).unwrap().unwrap(), h);
        assert_eq!(music(&db, h.id).unwrap(), None);
        delete(&db, h.id).unwrap();
        assert_eq!(get(&db, h.id).unwrap(), None);
        assert!(save(&db, &h).is_err());
    }

    /// The titles found, and for a match in the words the line shown.
    fn found(db: &Connection, q: &str, lyrics: bool) -> Vec<(String, Option<String>)> {
        let hits = find(db, q, lyrics, 10).unwrap();
        hits.into_iter().map(|(h, line)| (h.title, line)).collect()
    }

    fn titles(db: &Connection, q: &str, lyrics: bool) -> Vec<String> {
        found(db, q, lyrics).into_iter().map(|f| f.0).collect()
    }

    #[test]
    fn find_by_title() {
        let db = db();
        let joyful = "Joyful Joyful We Adore Thee";
        for (number, title) in [
            (7, joyful),
            (8, "O God, Our Help in Ages Past"),
            (9, "Come, Thou Fount"),
            (10, "Sing, O Come"),
            (11, "Jésus, the Very Thought"),
            (12, "God’s Way"),
        ] {
            save(&db, &hymn(number, title, "1. a line\nhidden in the middle")).unwrap();
        }
        assert_eq!(titles(&db, "joyful adore", false), [joyful]);
        assert_eq!(titles(&db, "ador JOY", false), [joyful]);
        assert_eq!(titles(&db, "o god our", false), ["O God, Our Help in Ages Past"]);
        // the title that starts with it, then by alphabet
        assert_eq!(titles(&db, "come", false), ["Come, Thou Fount", "Sing, O Come"]);
        assert_eq!(titles(&db, "come thou", false), ["Come, Thou Fount"]);
        assert_eq!(titles(&db, "jesus", false), ["Jésus, the Very Thought"]);
        for spelled in ["gods way", "god's", "GOD’S WAY"] {
            assert_eq!(titles(&db, spelled, false), ["God’s Way"], "{spelled}");
        }
        // only the start of a word, no number, no words of the hymn
        for nothing in ["oyful", "7", "hidden in the middle", "\"*", "  "] {
            assert!(titles(&db, nothing, false).is_empty(), "{nothing}");
        }
        assert_eq!(find(&db, "o", false, 1).unwrap().len(), 1);
    }

    #[test]
    fn find_by_lyrics_too() {
        let db = db();
        let save = |title: &str, lyrics: &str| save(&db, &hymn(1, title, lyrics)).unwrap();
        save("Apart", "1. amazing things\nand then\nsweet grace");
        save("Chorded", "1. first line\nA[G]maz[C]ing gr[D]ace, how sweet\nlast");
        save("Grace Amazing", "1. nothing");
        let line = |text: &str| Some(text.to_string());
        assert_eq!(titles(&db, "amazing grace", false), ["Grace Amazing"]);
        // title first, then the words together in a line, then spread over the hymn
        assert_eq!(
            found(&db, "amazing grace", true),
            [
                ("Grace Amazing".into(), None),
                ("Chorded".into(), line("Amazing grace, how sweet")),
                ("Apart".into(), line("amazing things")),
            ]
        );
        assert_eq!(
            found(&db, "how sweet", true),
            [("Chorded".into(), line("Amazing grace, how sweet"))]
        );
        assert!(titles(&db, "1", true).is_empty());
    }

    const BASE: &str = "https://www.hymnsite.com/baptist/";

    /// A fake site: hymn 7 has no music links, 518 has both, 600's text fails.
    fn site(url: &str) -> Result<Vec<u8>> {
        if url == SITEMAP {
            let locs: String = ["", "tbh007-a.shtml", "tbh518-river.shtml", "tbh600-b.shtml"]
                .iter()
                .map(|p| format!("<url><loc>{BASE}{p}</loc></url>"))
                .collect();
            return Ok(locs.into_bytes());
        }
        Ok(match url.strip_prefix(BASE).ok_or("off site")? {
            "tbh518-river.shtml" => PAGE.into(),
            "lyrics/tbh518-river.txt" => RIVER.into(),
            "midi/tbh518-river.mid" => b"MThd-plain".to_vec(),
            "pdf/tbh518-river.pdf" => b"%PDF-score".to_vec(),
            "tbh007-a.shtml" => b"<h1>Joyful</h1><a href=lyrics/a.txt>t</a>".to_vec(),
            "lyrics/a.txt" => JOYFUL.into(),
            "tbh600-b.shtml" => b"<h1>Broken</h1><a href=lyrics/b.txt>t</a>".to_vec(),
            _ => return Err("404".into()),
        })
    }

    #[test]
    fn import_stores_what_it_can_and_resumes() {
        let db = Mutex::new(db());
        let asked = RefCell::new(Vec::new());
        let seen = RefCell::new(Vec::new());
        let fetch = |url: &str| {
            assert!(db.try_lock().is_ok(), "lock held while fetching");
            asked.borrow_mut().push(url.to_string());
            site(url)
        };
        let progress = |done, total| seen.borrow_mut().push((done, total));

        assert_eq!(import(&db, &fetch, &|| true, &progress).unwrap(), 2);
        assert_eq!(*seen.borrow(), [(1, 3), (2, 3), (3, 3)]);
        {
            let db = db.lock().unwrap();
            let river = &find(&db, "gather", false, 1).unwrap()[0].0;
            assert_eq!(river.title, "Shall We Gather at the River");
            assert_eq!(river.author, "Robert Lowry");
            assert_eq!(river.composer, "Robert Lowry");
            assert_eq!(river.tune, "HANSON PLACE");
            assert_eq!(river.meter, "8.7.8.7 with Refrain");
            assert_eq!(river.source, format!("{BASE}tbh518-river.shtml"));
            assert!(
                river
                    .lyrics
                    .starts_with("1. Shall we gather at the river,\nWhere")
            );
            assert!(river.has_music && river.has_score);
            assert_eq!(music(&db, river.id).unwrap().unwrap(), b"MThd-plain");
            assert_eq!(score(&db, river.id).unwrap().unwrap(), b"%PDF-score");
            let joyful = &find(&db, "joyful", false, 1).unwrap()[0].0;
            assert!(!joyful.has_music && !joyful.has_score);
        }

        asked.borrow_mut().clear();
        assert_eq!(import(&db, &fetch, &|| true, &progress).unwrap(), 0);
        assert_eq!(
            *asked.borrow(),
            [
                SITEMAP.to_string(),
                format!("{BASE}tbh600-b.shtml"),
                format!("{BASE}lyrics/b.txt")
            ]
        );
    }

    #[test]
    fn a_stopped_import_asks_for_nothing_more_and_continues_later() {
        let db = Mutex::new(db());
        for downloads in 0..8_usize {
            let asked = Cell::new(0);
            let fetch = |url: &str| {
                asked.set(asked.get() + 1);
                site(url)
            };
            let left: Cell<usize> = Cell::new(downloads);
            let wait = || left.replace(left.get().saturating_sub(1)) > 0;
            import(&db, &fetch, &wait, &|_, _| {}).unwrap();
            // the sitemap comes before the first wait
            assert!(asked.get() <= downloads + 1);
        }
        import(&db, &site, &|| true, &|_, _| {}).unwrap();
        let river = &find(&db.lock().unwrap(), "gather", false, 1).unwrap()[0].0;
        assert!(river.has_music && river.has_score);
        let count = "SELECT count(*) FROM hymns";
        let stored: i64 = db.lock().unwrap().query_row(count, [], |r| r.get(0)).unwrap();
        assert_eq!(stored, 2);
    }

    #[test]
    fn broken_files_are_filled_in_later_without_touching_the_text() {
        let db = Mutex::new(db());
        let fetch = |url: &str| match url {
            u if u.ends_with(".mid") => Err("500".into()),
            u if u.ends_with(".pdf") => Ok(b"<html>busy</html>".to_vec()),
            u => site(u),
        };
        assert_eq!(import(&db, &fetch, &|| true, &|_, _| {}).unwrap(), 2);
        let mut river = find(&db.lock().unwrap(), "gather", false, 1).unwrap().remove(0).0;
        assert!(!river.has_music && !river.has_score);
        river.title = "Gather".into();
        river.lyrics = "my words".into();
        save(&db.lock().unwrap(), &river).unwrap();

        let asked = RefCell::new(Vec::new());
        let fetch = |url: &str| {
            asked.borrow_mut().push(url.to_string());
            site(url)
        };
        assert_eq!(import(&db, &fetch, &|| true, &|_, _| {}).unwrap(), 0);
        assert!(!asked.borrow().iter().any(|u| u.ends_with("518-river.txt")));
        {
            let db = db.lock().unwrap();
            let after = get(&db, river.id).unwrap().unwrap();
            assert!(after.has_music && after.has_score);
            assert_eq!(
                (after.title.as_str(), after.lyrics.as_str()),
                ("Gather", "my words")
            );
            assert_eq!(music(&db, river.id).unwrap().unwrap(), b"MThd-plain");
        }

        asked.borrow_mut().clear();
        import(&db, &fetch, &|| true, &|_, _| {}).unwrap();
        assert!(!asked.borrow().iter().any(|u| u.contains("518")));
    }

    #[test]
    fn an_edited_title_is_not_imported_twice() {
        let db = Mutex::new(db());
        import(&db, &site, &|| true, &|_, _| {}).unwrap();
        let mut river = find(&db.lock().unwrap(), "gather", false, 1).unwrap().remove(0).0;
        river.title = "New title".into();
        save(&db.lock().unwrap(), &river).unwrap();
        import(&db, &site, &|| true, &|_, _| {}).unwrap();
        let count = |sql| {
            let db = db.lock().unwrap();
            db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap()
        };
        assert_eq!(count("SELECT count(*) FROM hymns WHERE number = 518"), 1);
        assert_eq!(count("SELECT count(*) FROM hymns WHERE title = 'New title'"), 1);
    }

    #[test]
    fn a_retry_never_writes_on_a_typed_song() {
        let db = Mutex::new(db());
        let no_files = |url: &str| match url {
            u if u.ends_with(".mid") || u.ends_with(".pdf") => Err("500".into()),
            u => site(u),
        };
        import(&db, &no_files, &|| true, &|_, _| {}).unwrap();
        let id = find(&db.lock().unwrap(), "gather", false, 1).unwrap()[0].0.id;
        let typed = Cell::new(0);
        // while the files are fetched, the hymn is deleted and a typed song takes its id
        let fetch = |url: &str| {
            if url.ends_with(".mid") {
                let db = db.lock().unwrap();
                delete(&db, id).unwrap();
                typed.set(save(&db, &hymn(518, "Mine", "la")).unwrap());
            }
            site(url)
        };
        import(&db, &fetch, &|| true, &|_, _| {}).unwrap();
        assert_eq!(typed.get(), id);
        let mine = get(&db.lock().unwrap(), id).unwrap().unwrap();
        assert!(!mine.has_music && !mine.has_score);
    }

    /// A sitemap of `hymns` hymns, with only the pages numbered in `up` answering.
    fn refusing(hymns: u32, up: &'static [u32]) -> impl Fn(&str) -> Result<Vec<u8>> {
        move |url| {
            if url == SITEMAP {
                let locs: String = (1..=hymns)
                    .map(|n| format!("<loc>{BASE}tbh{n:03}-x.shtml</loc>"))
                    .collect();
                return Ok(locs.into_bytes());
            }
            if url.ends_with("lyrics/a.txt") {
                return Ok(JOYFUL.into());
            }
            if up
                .iter()
                .any(|n| url.ends_with(&format!("tbh{n:03}-x.shtml")))
            {
                return Ok(b"<h1>Up</h1><a href=lyrics/a.txt>t</a>".to_vec());
            }
            Err("refused".into())
        }
    }

    #[test]
    fn import_gives_up_after_five_refused_pages_in_a_row() {
        let db = Mutex::new(db());
        let asked = RefCell::new(0);
        let site = refusing(20, &[]);
        let fetch = |url: &str| {
            *asked.borrow_mut() += 1;
            site(url)
        };
        let error = import(&db, &fetch, &|| true, &|_, _| {}).unwrap_err();
        assert_eq!(*asked.borrow(), 1 + 5);
        assert!(error.to_string().contains("Hymns added: 0."));

        // A page that answers starts the count again: 1-4 fail, 5 works, 6-10 fail.
        let error = import(&db, &refusing(20, &[5]), &|| true, &|_, _| {}).unwrap_err();
        assert!(error.to_string().contains("Hymns added: 1."));
    }
}
