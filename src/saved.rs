//! Passages from copyrighted translations, saved as they are used and kept
//! within the publishers' free quotation limits.

use crate::{Result, books, reference::Passage};
use rusqlite::{Connection, OptionalExtension, params};
use scraper::{ElementRef, Html, Node, Selector};
use serde::Deserialize;

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS saved_verse (
  translation TEXT NOT NULL, book INTEGER NOT NULL, chapter INTEGER NOT NULL, verse INTEGER NOT NULL,
  head INTEGER NOT NULL, text TEXT NOT NULL, used INTEGER NOT NULL,
  PRIMARY KEY (translation, book, chapter, verse));
CREATE TABLE IF NOT EXISTS saved_permission (translation TEXT PRIMARY KEY, permission TEXT NOT NULL);
";
pub const TRANSLATIONS: [&str; 5] = ["AMP", "ESV", "NASB", "LSB", "MBBTAG"];
pub const LIMIT: usize = 250;
/// The stored text of a verse the edition leaves out.
pub const LEFT_OUT_TEXT: &str = "\u{1}";
/// Verses modern editions are known to leave out, as (book, chapter, verse).
const MAY_LEAVE_OUT: [(u8, u16, u16); 16] = [
    (40, 17, 21), (40, 18, 11), (40, 23, 14),
    (41, 7, 16), (41, 9, 44), (41, 9, 46), (41, 11, 26), (41, 15, 28),
    (42, 17, 36), (42, 23, 17),
    (43, 5, 4),
    (44, 8, 37), (44, 15, 34), (44, 24, 7), (44, 28, 29),
    (45, 16, 24),
];
/// `Passage::end` of a whole chapter.
const WHOLE: u16 = 999;
/// No chapter is longer (Psalm 119 has 176); a larger number is a broken page.
const MAX_VERSE: u16 = 200;

/// A verse joined to the one before it has empty `text`: the words are all
/// under the first number of the group.
#[derive(Clone, PartialEq, Debug)]
pub struct Verse {
    pub n: u16,
    pub text: String,
}

#[derive(PartialEq, Debug)]
pub enum Found {
    Ready(Vec<Verse>),
    NeedsInternet,
}

pub fn url(translation: &str, p: &Passage) -> String {
    let name = books::by_id(p.book).map_or(String::new(), |b| b.name.replace(' ', "+"));
    let mut search = format!("{name}+{}", p.chapter);
    if p.start != 1 || p.end < WHOLE {
        search += &format!("%3A{}", p.start);
        if p.end != p.start {
            search += &format!("-{}", p.end);
        }
    }
    format!("https://www.biblegateway.com/passage/?search={search}&version={translation}")
}

fn words(el: ElementRef, out: &mut String) {
    for child in el.children() {
        match child.value() {
            Node::Text(t) => out.push_str(t),
            Node::Element(e) if e.name() == "br" => out.push(' '),
            Node::Element(e)
                if !e.classes().any(|c| {
                    ["chapternum", "versenum", "footnote", "crossreference"].contains(&c)
                }) =>
            {
                if let Some(child) = ElementRef::wrap(child) {
                    words(child, out);
                }
            }
            _ => {}
        }
    }
}

/// Verse numbers a span class names: `John-3-16` or `John-3-16-John-3-17`.
fn numbers(el: ElementRef, osis: &str, chapter: u16) -> Result<Option<(u16, u16)>> {
    let mut range: Option<(u16, u16)> = None;
    for class in el.value().classes() {
        let parts: Vec<&str> = class.split('-').collect();
        for part in parts.chunks_exact(3) {
            if part[0] == osis && part[1].parse() == Ok(chapter) {
                if part[2].is_empty() || !part[2].bytes().all(|b| b.is_ascii_digit()) {
                    continue;
                }
                let n = part[2].parse().ok().filter(|&n| n <= MAX_VERSE);
                let n: u16 = n.ok_or("Bible Gateway sent an impossible verse number")?;
                let (a, b) = range.unwrap_or((n, n));
                range = Some((a.min(n), b.max(n)));
            }
        }
    }
    Ok(range)
}

pub fn may_leave_out(book: u8, chapter: u16, verse: u16) -> bool {
    MAY_LEAVE_OUT.contains(&(book, chapter, verse))
}

/// False for a page with no passage on it, such as a check page or a changed layout.
pub fn has_passage(html: &str, translation: &str) -> bool {
    Selector::parse(&format!(".version-{translation} span.text"))
        .is_ok_and(|spans| Html::parse_document(html).select(&spans).next().is_some())
}

pub fn parse_page(html: &str, translation: &str, p: &Passage) -> Result<Vec<Verse>> {
    let book = books::by_id(p.book).ok_or("unknown book")?;
    let page = Html::parse_document(html);
    let block =
        Selector::parse(&format!(".version-{translation}")).map_err(|_| "bad translation code")?;
    let spans = Selector::parse("span.text").map_err(|e| e.to_string())?;
    let block = page.select(&block).next().ok_or_else(|| {
        format!("Bible Gateway did not return a {translation} passage; the page may have changed")
    })?;

    // first verse of a group -> (last verse of the group, text)
    let mut groups = std::collections::BTreeMap::<u16, (u16, String)>::new();
    for span in block.select(&spans) {
        let skip = span.ancestors().filter_map(ElementRef::wrap).any(|a| {
            let e = a.value();
            matches!(e.name(), "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
                || (e.name() == "span" && e.classes().any(|c| c == "text"))
        });
        if skip {
            continue;
        }
        let Some((first, last)) = numbers(span, book.osis, p.chapter)? else {
            continue;
        };
        let group = groups.entry(first).or_insert((last, String::new()));
        group.0 = group.0.max(last);
        words(span, &mut group.1);
        group.1.push(' ');
    }

    let end = if p.end >= WHOLE {
        groups.values().map(|g| g.0).max().unwrap_or(p.start)
    } else {
        p.end
    };
    let missing = |n: u16| {
        let verse = Passage {
            start: n,
            end: n,
            ..*p
        };
        format!(
            "{} is missing from the {translation} page",
            verse.display(false)
        )
    };
    let mut verses = Vec::new();
    let mut n = p.start;
    while n <= end {
        let found = groups.range(..=n).next_back().filter(|(_, g)| g.0 >= n);
        // no place for it, or an empty one of its own
        if may_leave_out(p.book, p.chapter, n)
            && found.is_none_or(|(&first, (last, text))| {
                first == n && *last == n && text.trim().is_empty()
            })
        {
            verses.push(Verse {
                n,
                text: LEFT_OUT_TEXT.into(),
            });
            n += 1;
            continue;
        }
        let (&first, (last, text)) = found.ok_or_else(|| missing(n))?;
        if first != n {
            return Err(format!("{}: it is joined with verse {first}", missing(n)).into());
        }
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.is_empty() {
            return Err(missing(n).into());
        }
        verses.push(Verse { n, text });
        // the whole group, even past `end`, so `save` knows what the text covers
        verses.extend((n + 1..=*last).map(|n| Verse {
            n,
            text: String::new(),
        }));
        n = last + 1;
    }
    // only a page that also holds some text can be trusted about what it leaves out
    if verses.iter().all(|v| v.text == LEFT_OUT_TEXT) {
        return Err(missing(p.start).into());
    }
    Ok(verses)
}

/// Verses of `p` from the store, widened to whole joined groups, or
/// `NeedsInternet` if any is absent.
pub fn stored(c: &Connection, translation: &str, p: &Passage, now: i64) -> Result<Found> {
    let Some((start, upper, verses)) = find(c, translation, p)? else {
        return Ok(Found::NeedsInternet);
    };
    // a full disk must not keep a saved verse off the screen
    let _ = c.execute(
        "UPDATE saved_verse SET used=?6 WHERE translation=?1 AND book=?2
         AND chapter=?3 AND verse BETWEEN ?4 AND ?5",
        params![translation, p.book, p.chapter, start, upper, now],
    );
    Ok(Found::Ready(verses))
}

/// Whether [`stored`] would give `p`, without counting as a use.
pub fn has(c: &Connection, translation: &str, p: &Passage) -> Result<bool> {
    Ok(find(c, translation, p)?.is_some())
}

/// The first and last verse numbers [`stored`] would give for `p`, without counting as a use.
pub fn span(c: &Connection, translation: &str, p: &Passage) -> Result<Option<(u16, u16)>> {
    let found = find(c, translation, p)?;
    Ok(found.and_then(|(_, _, verses)| Some((verses.first()?.n, verses.last()?.n))))
}

/// The first and last number asked of the store, and the verses, if all are there.
fn find(c: &Connection, translation: &str, p: &Passage) -> Result<Option<(u16, u16, Vec<Verse>)>> {
    // shortcut: a whole chapter is as long as in the KJV; a translation with an
    // extra last verse may show without it once that verse is evicted.
    let end = if p.end >= WHOLE {
        c.query_row(
            "SELECT max(verse) FROM verse WHERE translation='KJV' AND book=?1 AND chapter=?2",
            params![p.book, p.chapter],
            |r| r.get::<_, Option<u16>>(0),
        )?
        .unwrap_or(WHOLE)
    } else {
        p.end
    };
    let head: Option<u16> = c
        .query_row(
            "SELECT head FROM saved_verse WHERE translation=?1 AND book=?2
             AND chapter=?3 AND verse=?4",
            params![translation, p.book, p.chapter, p.start],
            |r| r.get(0),
        )
        .optional()?;
    let start = head.unwrap_or(p.start);
    let last: Option<u16> = c.query_row(
        "SELECT max(verse) FROM saved_verse WHERE translation=?1 AND book=?2
         AND chapter=?3 AND head BETWEEN ?4 AND ?5",
        params![translation, p.book, p.chapter, start, end],
        |r| r.get(0),
    )?;
    let end = last.map_or(end, |last| last.max(end));
    // the KJV length only tests completeness: a whole chapter may run past it
    let upper = if p.end >= WHOLE { p.end } else { end };
    let range = params![translation, p.book, p.chapter, start, upper];
    let verses = c
        .prepare(
            "SELECT verse, text FROM saved_verse WHERE translation=?1 AND book=?2
             AND chapter=?3 AND verse BETWEEN ?4 AND ?5 ORDER BY verse",
        )?
        .query_map(range, |r| {
            Ok(Verse {
                n: r.get(0)?,
                text: r.get(1)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let complete = verses.first().is_some_and(|v| !v.text.is_empty())
        && (start..=end).all(|n| verses.iter().any(|v| v.n == n));
    Ok(complete.then_some((start, upper, verses)))
}

fn count(c: &Connection, sql: &str, params: impl rusqlite::Params) -> Result<usize> {
    let n: u32 = c.query_row(sql, params, |r| r.get(0))?;
    Ok(n as usize)
}

fn check_translation(translation: &str) -> Result<()> {
    if TRANSLATIONS.contains(&translation) {
        Ok(())
    } else {
        Err(format!("{translation} is not a saved translation").into())
    }
}

/// Deletes the whole stored group that holds `verse`, if any.
fn delete_group(
    c: &Connection,
    translation: &str,
    book: u8,
    chapter: u16,
    verse: u16,
) -> Result<()> {
    c.execute(
        "DELETE FROM saved_verse WHERE translation=?1 AND book=?2 AND chapter=?3 AND head IN
         (SELECT head FROM saved_verse WHERE translation=?1 AND book=?2 AND chapter=?3 AND verse=?4)",
        params![translation, book, chapter, verse],
    )?;
    Ok(())
}

const PUT: &str = "INSERT OR REPLACE INTO saved_verse
    (translation, book, chapter, verse, head, text, used) VALUES (?1,?2,?3,?4,?5,?6,?7)";

/// Saves `verses` of `p` as far as the limits allow, evicting the least
/// recently used verses outside `keep`. Returns how many are now saved.
pub fn save(
    c: &mut Connection,
    translation: &str,
    p: &Passage,
    verses: &[Verse],
    keep: &[(String, Passage)],
    now: i64,
) -> Result<usize> {
    check_translation(translation)?;
    let permitted = is_permitted(c, translation)?;
    let mut tx = c.transaction()?;
    // joined verses share one text, so they are saved and evicted together
    let groups: Vec<&[Verse]> = verses.chunk_by(|_, next| next.text.is_empty()).collect();
    let mut saved: Vec<(u8, u16, u16)> = Vec::new(); // this call's groups, never evicted
    let mut stored_now = 0;
    for group in groups {
        let head = group[0].n;
        if group[0].text.is_empty() {
            continue;
        }
        // dropped without `commit`, it brings back everything deleted for this group
        let point = tx.savepoint()?;
        for v in group {
            delete_group(&point, translation, p.book, p.chapter, v.n)?;
        }
        if !permitted {
            // never a complete book: stay at least one verse short of the KJV's
            // an edition may leave some out, and its book is complete without them
            let omissible = MAY_LEAVE_OUT.iter().filter(|v| v.0 == p.book).count();
            let kjv_length = count(
                &point,
                "SELECT count(*) FROM verse WHERE translation='KJV' AND book=?1",
                [p.book],
            )?;
            let book_length = kjv_length.saturating_sub(omissible);
            let in_book = count(
                &point,
                "SELECT count(*) FROM saved_verse WHERE translation=?1 AND book=?2",
                params![translation, p.book],
            )?;
            if in_book + group.len() >= book_length
                || !make_room(&point, translation, group.len(), &saved, keep)?
            {
                continue;
            }
        }
        for v in group {
            point.execute(
                PUT,
                params![translation, p.book, p.chapter, v.n, head, v.text, now],
            )?;
        }
        point.commit()?;
        saved.push((p.book, p.chapter, head));
        stored_now += group.len();
    }
    tx.commit()?;
    Ok(stored_now)
}

/// Evicts until `new` more verses fit under [`LIMIT`]; false if they cannot.
fn make_room(
    c: &Connection,
    translation: &str,
    new: usize,
    saved: &[(u8, u16, u16)],
    keep: &[(String, Passage)],
) -> Result<bool> {
    loop {
        let total = count(
            c,
            "SELECT count(*) FROM saved_verse WHERE translation=?1",
            [translation],
        )?;
        if total + new <= LIMIT {
            return Ok(true);
        }
        let oldest = c
            .prepare(
                "SELECT book, chapter, head, verse FROM saved_verse WHERE translation=?1
                 ORDER BY used, rowid",
            )?
            .query_map([translation], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, u16>(3)?))
            })?
            .collect::<rusqlite::Result<Vec<(u8, u16, u16, u16)>>>()?;
        let kept = |book, chapter, verse| {
            keep.iter().any(|(t, k)| {
                t == translation
                    && k.book == book
                    && k.chapter == chapter
                    && (k.start..=k.end).contains(&verse)
            })
        };
        let victim = oldest.iter().find(|&&(b, ch, h, _)| {
            !saved.contains(&(b, ch, h))
                && !oldest
                    .iter()
                    .any(|&(b2, ch2, h2, v)| (b2, ch2, h2) == (b, ch, h) && kept(b, ch, v))
        });
        let Some(&(book, chapter, head, _)) = victim else {
            return Ok(false);
        };
        c.execute(
            "DELETE FROM saved_verse WHERE translation=?1 AND book=?2 AND chapter=?3 AND head=?4",
            params![translation, book, chapter, head],
        )?;
    }
}

#[derive(Deserialize)]
struct Row {
    book: u8,
    chapter: u16,
    verse: u16,
    text: String,
}

/// Imports a copy the publisher permitted; the limits no longer apply to it.
pub fn import_permitted(
    c: &mut Connection,
    translation: &str,
    json: &str,
    permission: &str,
) -> Result<usize> {
    check_translation(translation)?;
    if permission.trim().is_empty() {
        return Err("write down the publisher's permission before importing".into());
    }
    let rows: Vec<Row> = serde_json::from_str(json)?;
    let valid = |r: &Row| {
        books::by_id(r.book).is_some() && r.chapter > 0 && r.verse > 0 && !r.text.trim().is_empty()
    };
    if rows.is_empty() || !rows.iter().all(valid) {
        return Err("the file has no verses, or a verse with a bad book, number or text".into());
    }
    let tx = c.transaction()?;
    tx.execute(
        "INSERT OR REPLACE INTO saved_permission VALUES (?1, ?2)",
        params![translation, permission.trim()],
    )?;
    for r in &rows {
        delete_group(&tx, translation, r.book, r.chapter, r.verse)?;
        tx.execute(
            PUT,
            params![
                translation,
                r.book,
                r.chapter,
                r.verse,
                r.verse,
                r.text.trim(),
                0
            ],
        )?;
    }
    tx.commit()?;
    Ok(rows.len())
}

pub fn is_permitted(c: &Connection, translation: &str) -> Result<bool> {
    Ok(c.query_row(
        "SELECT EXISTS (SELECT 1 FROM saved_permission WHERE translation=?1)",
        [translation],
        |r| r.get(0),
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(book: u8, chapter: u16, start: u16, end: u16) -> Passage {
        Passage {
            book,
            chapter,
            start,
            end,
        }
    }

    fn v(n: u16, text: &str) -> Verse {
        Verse {
            n,
            text: text.into(),
        }
    }

    fn verses(from: u16, to: u16) -> Vec<Verse> {
        (from..=to).map(|n| v(n, &format!("verse {n}"))).collect()
    }

    /// KJV rows for Psalm 119 (the big book), Jude and John 3, so lengths are known.
    fn db() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(SCHEMA).unwrap();
        c.execute_batch("CREATE TABLE verse (translation TEXT, book INTEGER, chapter INTEGER, verse INTEGER, text TEXT)")
            .unwrap();
        for (book, chapter, n) in [
            (19, 119, 400),
            (19, 120, 400),
            (65, 1, 25),
            (43, 3, 36),
            (43, 4, 54),
        ] {
            for verse in 1..=n {
                c.execute(
                    "INSERT INTO verse VALUES ('KJV', ?1, ?2, ?3, 'x')",
                    [book, chapter, verse],
                )
                .unwrap();
            }
        }
        c
    }

    fn held(c: &Connection, translation: &str) -> usize {
        let sql = "SELECT count(*) FROM saved_verse WHERE translation=?1";
        count(c, sql, [translation]).unwrap()
    }

    #[test]
    fn builds_addresses() {
        let base = "https://www.biblegateway.com/passage/?search=";
        assert_eq!(
            url("ESV", &p(43, 3, 16, 18)),
            format!("{base}John+3%3A16-18&version=ESV")
        );
        assert_eq!(
            url("ESV", &p(43, 3, 16, 16)),
            format!("{base}John+3%3A16&version=ESV")
        );
        assert_eq!(
            url("AMP", &p(46, 13, 1, 999)),
            format!("{base}1+Corinthians+13&version=AMP")
        );
    }

    #[test]
    fn parses_samples() {
        let parse = |html, pass| parse_page(html, "KJV", &pass).unwrap();
        assert_eq!(
            parse(
                include_str!("../tests/samples/passage/prose.html"),
                p(43, 3, 16, 17)
            ),
            [
                v(
                    16,
                    "For God so loved the world, that he gave his only begotten Son,"
                ),
                v(
                    17,
                    "For God sent not his Son into the world to condemn the world."
                ),
            ]
        );
        assert_eq!(
            parse(
                include_str!("../tests/samples/passage/poetry.html"),
                p(19, 23, 1, 999)
            ),
            [
                v(1, "The Lord is my shepherd; I shall not want."),
                v(2, "He maketh me to lie down in green pastures:"),
            ]
        );
        assert_eq!(
            parse(
                include_str!("../tests/samples/passage/heading.html"),
                p(43, 3, 16, 16)
            ),
            [v(
                16,
                "For God so loved the world, that he gave his only begotten Son."
            )]
        );
        assert_eq!(
            parse(
                include_str!("../tests/samples/passage/notes.html"),
                p(43, 3, 16, 16)
            ),
            [v(16, "For God so loved the world, that he gave [his] Son.")]
        );
    }

    #[test]
    fn joined_verses() {
        let html = include_str!("../tests/samples/passage/joined.html");
        let joined = [v(16, "Two invented verses told as one."), v(17, "")];
        assert_eq!(parse_page(html, "KJV", &p(43, 3, 16, 17)).unwrap(), joined);
        // the group is reported whole even when only its first verse was asked for
        assert_eq!(parse_page(html, "KJV", &p(43, 3, 16, 16)).unwrap(), joined);
        let e = parse_page(html, "KJV", &p(43, 3, 17, 18)).unwrap_err();
        assert!(e.to_string().contains("John 3:17"), "{e}");
        assert!(e.to_string().contains("joined with verse 16"), "{e}");
        // the hyphenated form of the class
        let html = html.replace("John-3-16 John-3-17", "John-3-16-John-3-17");
        assert_eq!(parse_page(&html, "KJV", &p(43, 3, 16, 17)).unwrap(), joined);
    }

    #[test]
    fn missing_verses_and_error_pages() {
        let prose = include_str!("../tests/samples/passage/prose.html");
        let e = parse_page(prose, "KJV", &p(43, 3, 16, 18)).unwrap_err();
        assert!(e.to_string().contains("John 3:18"), "{e}");
        // a gap inside a whole chapter
        let gap = prose.replace("John-3-16", "John-3-15");
        let e = parse_page(&gap, "KJV", &p(43, 3, 15, 999)).unwrap_err();
        assert!(e.to_string().contains("John 3:16"), "{e}");
        assert!(parse_page(prose, "ESV", &p(43, 3, 16, 16)).is_err());
        let error = include_str!("../tests/samples/passage/error.html");
        assert!(parse_page(error, "KJV", &p(43, 3, 1, 999)).is_err());
    }

    #[test]
    fn evicts_least_recently_used_but_not_kept() {
        let mut c = db();
        let ps = |from, to| p(19, 119, from, to);
        let keep = [("ESV".to_string(), ps(1, 10))];
        save(&mut c, "ESV", &ps(1, 100), &verses(1, 100), &keep, 1).unwrap();
        save(&mut c, "ESV", &ps(101, 200), &verses(101, 200), &keep, 2).unwrap();
        save(&mut c, "ESV", &ps(201, 250), &verses(201, 250), &keep, 3).unwrap();
        // using 11-20 makes them newer than the rest of the first batch
        assert!(matches!(
            stored(&c, "ESV", &ps(11, 20), 4).unwrap(),
            Found::Ready(_)
        ));
        assert_eq!(
            save(&mut c, "ESV", &ps(251, 260), &verses(251, 260), &keep, 5).unwrap(),
            10
        );
        assert_eq!(held(&c, "ESV"), LIMIT);
        for (from, to) in [(1, 10), (11, 20), (31, 260)] {
            assert!(
                matches!(
                    stored(&c, "ESV", &ps(from, to), 6).unwrap(),
                    Found::Ready(_)
                ),
                "{from}"
            );
        }
        assert_eq!(
            stored(&c, "ESV", &ps(30, 30), 6).unwrap(),
            Found::NeedsInternet
        );
        // the limit is per translation
        assert_eq!(
            save(&mut c, "NASB", &ps(1, 5), &verses(1, 5), &[], 7).unwrap(),
            5
        );
        assert_eq!(held(&c, "ESV"), LIMIT);
    }

    #[test]
    fn limit_holds_when_everything_is_kept() {
        let mut c = db();
        let keep = [("ESV".to_string(), p(19, 119, 1, 999))];
        let all = p(19, 119, 1, 260);
        assert_eq!(
            save(&mut c, "ESV", &all, &verses(1, 260), &keep, 1).unwrap(),
            250
        );
        let other = p(19, 120, 1, 5);
        assert_eq!(
            save(&mut c, "ESV", &other, &verses(1, 5), &keep, 2).unwrap(),
            0
        );
        assert_eq!(held(&c, "ESV"), LIMIT);
    }

    #[test]
    fn never_a_complete_book() {
        let mut c = db();
        let jude = p(65, 1, 1, 999);
        assert_eq!(
            save(&mut c, "ESV", &jude, &verses(1, 25), &[], 1).unwrap(),
            24
        );
        assert_eq!(
            save(&mut c, "ESV", &jude, &verses(25, 25), &[], 2).unwrap(),
            0
        );
        assert_eq!(held(&c, "ESV"), 24);
        assert_eq!(stored(&c, "ESV", &jude, 3).unwrap(), Found::NeedsInternet);
        // joined last verses cannot slip the whole book in under one number
        let mut joined = verses(1, 24);
        joined.push(v(25, ""));
        assert_eq!(save(&mut c, "LSB", &jude, &joined, &[], 1).unwrap(), 23);
        // no KJV to measure the book by: save nothing
        assert_eq!(
            save(&mut c, "ESV", &p(1, 1, 1, 1), &verses(1, 1), &[], 1).unwrap(),
            0
        );
        assert!(save(&mut c, "esv", &jude, &verses(1, 1), &[], 1).is_err());
    }

    #[test]
    fn stored_needs_every_verse() {
        let mut c = db();
        let john = |s, e| p(43, 3, s, e);
        let joined = [v(16, "two"), v(17, ""), v(18, "next")];
        save(&mut c, "ESV", &john(16, 18), &joined, &[], 1).unwrap();
        assert_eq!(
            stored(&c, "ESV", &john(16, 18), 2).unwrap(),
            Found::Ready(joined.to_vec())
        );
        for passage in [john(15, 18), john(16, 19), john(1, 999)] {
            assert_eq!(
                stored(&c, "ESV", &passage, 2).unwrap(),
                Found::NeedsInternet,
                "{passage:?}"
            );
        }
        save(&mut c, "ESV", &john(1, 999), &verses(1, 36), &[], 3).unwrap();
        let Found::Ready(all) = stored(&c, "ESV", &john(1, 999), 4).unwrap() else {
            panic!("whole chapter not ready");
        };
        assert_eq!(all.len(), 36);
    }

    #[test]
    fn permitted_copy_lifts_the_limits() {
        let mut c = db();
        let json: Vec<_> = (1..=300)
            .map(
                |n| serde_json::json!({"book": 19, "chapter": 119, "verse": n, "text": "invented"}),
            )
            .collect();
        let json = serde_json::to_string(&json).unwrap();
        for blank in ["", "  \n"] {
            assert!(import_permitted(&mut c, "ESV", &json, blank).is_err());
        }
        assert!(import_permitted(&mut c, "ESV", "[]", "letter").is_err());
        assert!(!is_permitted(&c, "ESV").unwrap());
        assert_eq!(
            import_permitted(&mut c, "ESV", &json, "letter of 1 May").unwrap(),
            300
        );
        assert!(is_permitted(&c, "ESV").unwrap());
        assert!(!is_permitted(&c, "NASB").unwrap());
        assert_eq!(held(&c, "ESV"), 300);
        let jude = p(65, 1, 1, 999);
        assert_eq!(
            save(&mut c, "ESV", &jude, &verses(1, 25), &[], 1).unwrap(),
            25
        );
        assert_eq!(held(&c, "ESV"), 325);
        let note: String = c
            .query_row("SELECT permission FROM saved_permission", [], |r| r.get(0))
            .unwrap();
        assert_eq!(note, "letter of 1 May");
    }

    #[test]
    fn stored_never_splits_a_joined_group() {
        let mut c = db();
        let ps = |s, e| p(19, 119, s, e);
        let joined = [v(16, "both"), v(17, ""), v(18, "next")];
        save(&mut c, "ESV", &ps(16, 18), &joined, &[], 1).unwrap();
        save(&mut c, "ESV", &ps(101, 347), &verses(101, 347), &[], 2).unwrap();
        for (s, e, want) in [
            (16, 16, &joined[..2]),
            (17, 17, &joined[..2]),
            (17, 18, &joined[..]),
        ] {
            assert_eq!(
                stored(&c, "ESV", &ps(s, e), 3).unwrap(),
                Found::Ready(want.to_vec()),
                "{s}-{e}"
            );
        }
        // a range ending inside the group marks all of it used
        c.execute("UPDATE saved_verse SET used=1 WHERE verse IN (16, 17)", [])
            .unwrap();
        stored(&c, "ESV", &ps(16, 16), 4).unwrap();
        save(&mut c, "ESV", &ps(1, 1), &verses(1, 1), &[], 5).unwrap();
        assert_eq!(
            stored(&c, "ESV", &ps(16, 17), 6).unwrap(),
            Found::Ready(joined[..2].to_vec())
        );
    }

    #[test]
    fn regrouping_holds_the_limit() {
        let mut c = db();
        let ps = |s, e| p(19, 119, s, e);
        save(&mut c, "ESV", &ps(17, 17), &verses(17, 17), &[], 1).unwrap();
        save(&mut c, "ESV", &ps(101, 349), &verses(101, 349), &[], 2).unwrap();
        let joined = [v(16, "both"), v(17, "")];
        assert_eq!(
            save(&mut c, "ESV", &ps(16, 17), &joined, &[], 3).unwrap(),
            2
        );
        assert_eq!(held(&c, "ESV"), LIMIT);
    }

    #[test]
    fn regrouping_leaves_no_stale_placeholder() {
        let mut c = db();
        let ps = |s, e| p(19, 119, s, e);
        let joined = [v(16, "both"), v(17, "")];
        save(&mut c, "ESV", &ps(16, 17), &joined, &[], 1).unwrap();
        save(&mut c, "ESV", &ps(16, 16), &verses(16, 16), &[], 2).unwrap();
        assert_eq!(held(&c, "ESV"), 1);
        assert_eq!(
            stored(&c, "ESV", &ps(16, 17), 3).unwrap(),
            Found::NeedsInternet
        );
        // an imported verse replaces the fetched group it was part of
        save(&mut c, "ESV", &ps(16, 17), &joined, &[], 4).unwrap();
        let json = r#"[{"book":19,"chapter":119,"verse":16,"text":"invented"}]"#;
        import_permitted(&mut c, "ESV", json, "letter").unwrap();
        assert_eq!(held(&c, "ESV"), 1);
    }

    #[test]
    fn a_group_that_does_not_fit_evicts_nothing() {
        let mut c = db();
        let ps = |s, e| p(19, 119, s, e);
        let keep = [("ESV".to_string(), ps(101, 349))];
        save(&mut c, "ESV", &ps(1, 1), &verses(1, 1), &keep, 1).unwrap();
        save(&mut c, "ESV", &ps(101, 349), &verses(101, 349), &keep, 2).unwrap();
        let joined = [v(16, "all three"), v(17, ""), v(18, "")];
        assert_eq!(
            save(&mut c, "ESV", &ps(16, 18), &joined, &keep, 3).unwrap(),
            0
        );
        assert_eq!(held(&c, "ESV"), LIMIT);
        assert!(matches!(
            stored(&c, "ESV", &ps(1, 1), 4).unwrap(),
            Found::Ready(_)
        ));
    }

    #[test]
    fn random_regrouped_saves_keep_the_rules() {
        let mut c = db();
        let mut seed = 2026_u64;
        let mut random = move |n: u16| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            ((seed >> 33) % u64::from(n)) as u16
        };
        let mut full = 0;
        for now in 0..1500 {
            // Jude and John can be completed; Psalm 119 fills the store
            let (book, chapter, len) =
                [(65, 1, 25), (43, 3, 36), (43, 4, 54), (19, 119, 400)][usize::from(random(4))];
            let start = 1 + random(len);
            let mut passage = Vec::new();
            let mut n = start;
            for _ in 0..1 + random(5) {
                let size = 1 + if random(4) == 0 {
                    random(40)
                } else {
                    random(3)
                };
                for i in 0..size {
                    if n <= len {
                        passage.push(v(n, if i == 0 { "words" } else { "" }));
                        n += 1;
                    }
                }
            }
            let at = p(book, chapter, start, n - 1);
            let keep = if random(3) == 0 {
                vec![("ESV".to_string(), p(19, 119, 1, random(300)))]
            } else {
                Vec::new()
            };
            save(&mut c, "ESV", &at, &passage, &keep, now).unwrap();
            stored(&c, "ESV", &p(book, chapter, start, start), now).unwrap();

            let total = held(&c, "ESV");
            assert!(total <= LIMIT, "step {now}: {total}");
            full += usize::from(total > LIMIT - 10);
            for (book, length) in [(65, 25), (43, 90)] {
                let sql = "SELECT count(*) FROM saved_verse WHERE book=?1";
                assert!(count(&c, sql, [book]).unwrap() < length, "step {now}");
            }
            let orphans = "SELECT count(*) FROM saved_verse s WHERE NOT EXISTS
                (SELECT 1 FROM saved_verse h WHERE h.translation=s.translation AND h.book=s.book
                 AND h.chapter=s.chapter AND h.verse=s.head AND h.head=s.head AND h.text<>'')";
            assert_eq!(count(&c, orphans, []).unwrap(), 0, "step {now}");
        }
        assert!(full > 100, "the limit was hardly reached: {full}");
    }

    #[test]
    fn refuses_impossible_verse_numbers() {
        let html = include_str!("../tests/samples/passage/joined.html");
        for bad in ["201", "65535", "99999999"] {
            let html = html.replace("John-3-17", &format!("John-3-{bad}"));
            let e = parse_page(&html, "KJV", &p(43, 3, 16, 16)).unwrap_err();
            assert!(e.to_string().contains("verse number"), "{bad}: {e}");
        }
    }

    #[test]
    fn whole_chapter_longer_than_the_kjvs() {
        let mut c = db();
        // the test KJV's John 3 has 36 verses
        let whole = p(43, 3, 1, 999);
        save(&mut c, "ESV", &whole, &verses(1, 37), &[], 1).unwrap();
        assert_eq!(
            stored(&c, "ESV", &whole, 2).unwrap(),
            Found::Ready(verses(1, 37))
        );
        let sql = "SELECT count(*) FROM saved_verse WHERE used=2";
        assert_eq!(count(&c, sql, []).unwrap(), 37);
    }

    #[test]
    fn a_listed_verse_may_be_left_out_of_an_otherwise_good_page() {
        let page = |spans: &str| format!("<div class=\"version-ESV\">{spans}</div>");
        let three = "<span class=\"text John-5-3\">made up</span>";
        // some pages keep an empty place for it
        let empty = "<span class=\"text John-5-4\"><sup class=\"versenum\">4 </sup></span>";
        for spans in [three.to_string(), format!("{three}{empty}")] {
            let got = parse_page(&page(&spans), "ESV", &p(43, 5, 3, 4)).unwrap();
            assert_eq!(got, [v(3, "made up"), v(4, LEFT_OUT_TEXT)]);
        }
        // nothing else on the page: it may have changed
        assert!(parse_page(&page(empty), "ESV", &p(43, 5, 4, 4)).is_err());
        assert!(parse_page(&page(three), "ESV", &p(43, 5, 3, 5)).is_err());
    }

    #[test]
    fn a_left_out_verse_does_not_make_room_for_a_whole_book() {
        // John here is 36 and 54 verses; one of them may be left out
        let mut c = db();
        save(&mut c, "ESV", &p(43, 3, 1, 36), &verses(1, 36), &[], 1).unwrap();
        save(&mut c, "ESV", &p(43, 4, 1, 54), &verses(1, 54), &[], 2).unwrap();
        assert_eq!(held(&c, "ESV"), 88);
    }
}
