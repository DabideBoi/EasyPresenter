//! Greek and Hebrew words behind each KJV verse, and their definitions.
//! Data: STEPBible-Data (www.STEPBible.org, Tyndale House Cambridge), CC BY 4.0.
//! Hebrew meanings: Strong's dictionary (1894), JSON by Open Scriptures, CC BY-SA.

use crate::Result;
use crate::library::Library;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::sync::{Arc, Mutex, PoisonError};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS words (
    book INTEGER NOT NULL, chapter INTEGER NOT NULL, verse INTEGER NOT NULL,
    position INTEGER NOT NULL, original TEXT NOT NULL, translit TEXT NOT NULL,
    gloss TEXT NOT NULL, strongs TEXT NOT NULL,
    PRIMARY KEY (book, chapter, verse, position)
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS definitions (
    strongs TEXT PRIMARY KEY, lemma TEXT NOT NULL, translit TEXT NOT NULL,
    gloss TEXT NOT NULL, meaning TEXT NOT NULL
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS strong_hebrew (
    strongs TEXT PRIMARY KEY, meaning TEXT NOT NULL
) WITHOUT ROWID;
";

macro_rules! step {
    ($path:literal) => {
        concat!(
            "https://raw.githubusercontent.com/STEPBible/STEPBible-Data/5de0a47f35f0fc13dfe1430d104e5db8a4285f9c/",
            $path
        )
    };
}

#[rustfmt::skip]
pub const FILES: [&str; 9] = [
    step!("Translators%20Amalgamated%20OT%2BNT/TAGNT%20Mat-Jhn%20-%20Translators%20Amalgamated%20Greek%20NT%20-%20STEPBible.org%20CC-BY.txt"),
    step!("Translators%20Amalgamated%20OT%2BNT/TAGNT%20Act-Rev%20-%20Translators%20Amalgamated%20Greek%20NT%20-%20STEPBible.org%20CC-BY.txt"),
    step!("Translators%20Amalgamated%20OT%2BNT/TAHOT%20Gen-Deu%20-%20Translators%20Amalgamated%20Hebrew%20OT%20-%20STEPBible.org%20CC%20BY.txt"),
    step!("Translators%20Amalgamated%20OT%2BNT/TAHOT%20Jos-Est%20-%20Translators%20Amalgamated%20Hebrew%20OT%20-%20STEPBible.org%20CC%20BY.txt"),
    step!("Translators%20Amalgamated%20OT%2BNT/TAHOT%20Job-Sng%20-%20Translators%20Amalgamated%20Hebrew%20OT%20-%20STEPBible.org%20CC%20BY.txt"),
    step!("Translators%20Amalgamated%20OT%2BNT/TAHOT%20Isa-Mal%20-%20Translators%20Amalgamated%20Hebrew%20OT%20-%20STEPBible.org%20CC%20BY.txt"),
    step!("Lexicons/TBESG%20-%20Translators%20Brief%20lexicon%20of%20Extended%20Strongs%20for%20Greek%20-%20STEPBible.org%20CC%20BY.txt"),
    step!("Lexicons/TBESH%20-%20Translators%20Brief%20lexicon%20of%20Extended%20Strongs%20for%20Hebrew%20-%20STEPBible.org%20CC%20BY.txt"),
    "https://raw.githubusercontent.com/openscriptures/strongs/0acd2f251c2d35ff8db2dece4e0593979d3ac223/hebrew/strongs-hebrew-dictionary.js",
];

/// The files' book codes, in Bible order.
const CODES: &str = "Gen Exo Lev Num Deu Jos Jdg Rut 1Sa 2Sa 1Ki 2Ki 1Ch 2Ch Ezr Neh Est Job \
    Psa Pro Ecc Sng Isa Jer Lam Ezk Dan Hos Jol Amo Oba Jon Mic Nam Hab Zep Hag Zec Mal \
    Mat Mrk Luk Jhn Act Rom 1Co 2Co Gal Eph Php Col 1Th 2Th 1Ti 2Ti Tit Phm Heb Jas 1Pe 2Pe \
    1Jn 2Jn 3Jn Jud Rev";

#[derive(Debug, Serialize)]
pub struct Word {
    pub position: u16,
    pub original: String,
    pub translit: String,
    pub gloss: String,
    pub strongs: String,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Definition {
    pub strongs: String,
    pub lemma: String,
    pub translit: String,
    pub gloss: String,
    pub meaning: String,
}

/// A part of each name in `FILES` and that file's size in bytes at the pinned commit.
const SIZES: [(&str, usize); 9] = [
    ("Mat-Jhn", 14_188_364),
    ("Act-Rev", 15_938_967),
    ("Gen-Deu", 18_190_495),
    ("Jos-Est", 24_500_357),
    ("Job-Sng", 9_540_663),
    ("Isa-Mal", 17_977_558),
    ("TBESG", 4_736_983),
    ("TBESH", 3_288_115),
    ("strongs-hebrew", 2_003_130),
];

/// Loads one of `FILES`, told apart by its file name. Refuses a file that is not whole.
/// Returns the number of words, definitions or meanings stored.
pub fn import(conn: &mut Connection, name: &str, text: &str) -> Result<usize> {
    import_sized(conn, name, text, size_of(name)?)
}

/// About what one turn at the database takes in; a verse is never cut.
const PIECE: usize = 256 * 1024;

/// Like [`import`], but locks the database for one piece at a time, so the screen can change
/// meanwhile. A failure can leave some of the file's verses stored; importing again repairs that.
pub fn import_in_turns(db: &Mutex<Connection>, name: &str, text: &str) -> Result<usize> {
    in_turns(db, name, text, size_of(name)?, PIECE)
}

fn in_turns(
    db: &Mutex<Connection>,
    name: &str,
    text: &str,
    size: usize,
    piece: usize,
) -> Result<usize> {
    whole(name, text, size)?;
    let mut count = 0;
    for part in pieces(name, text, piece) {
        count += store(
            &mut db.lock().unwrap_or_else(PoisonError::into_inner),
            name,
            part,
        )?;
        // the lock is not fair: without a pause this thread would take it straight back
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    something(name, count)
}

/// Cuts at line ends, in a word file only where the verse changes.
fn pieces<'a>(name: &str, text: &'a str, size: usize) -> Vec<&'a str> {
    // the Strong's file is one JSON object, and small
    if name.contains("strongs-hebrew") {
        return vec![text];
    }
    let words = !name.contains("TBES");
    let (mut out, mut start, mut at, mut last) = (Vec::new(), 0, 0, None);
    for line in text.split_inclusive('\n') {
        let key = line.split_once('#').and_then(|(r, _)| verse_key(r));
        let may_cut = !words || (key.is_some() && key != last);
        if at - start >= size && may_cut {
            out.push(&text[start..at]);
            start = at;
        }
        last = key.or(last);
        at += line.len();
    }
    out.push(&text[start..]);
    out
}

fn size_of(name: &str) -> Result<usize> {
    let Some((_, size)) = SIZES.iter().find(|(part, _)| name.contains(part)) else {
        return Err(format!("not a word study file: {name}").into());
    };
    Ok(*size)
}

fn whole(name: &str, text: &str, size: usize) -> Result<()> {
    if text.len() != size {
        let got = text.len();
        return Err(format!("{name} is incomplete or changed: {got} bytes, not {size}").into());
    }
    Ok(())
}

/// A changed format must not look like a finished import.
fn something(name: &str, count: usize) -> Result<usize> {
    if count == 0 {
        return Err(format!("nothing to import in {name}").into());
    }
    Ok(count)
}

fn import_sized(conn: &mut Connection, name: &str, text: &str, size: usize) -> Result<usize> {
    whole(name, text, size)?;
    something(name, store(conn, name, text)?)
}

/// One transaction.
fn store(conn: &mut Connection, name: &str, text: &str) -> Result<usize> {
    let tx = conn.transaction()?;
    let count = if name.contains("strongs-hebrew") {
        import_strongs(&tx, text)?
    } else if name.contains("TBES") {
        import_lexicon(&tx, text)?
    } else if name.contains("TAGNT") {
        import_words(&tx, text, greek)?
    } else {
        import_words(&tx, text, hebrew)?
    };
    tx.commit()?;
    Ok(count)
}

/// One row's original, transliteration, gloss and Strong's number.
type Parsed = [String; 4];

fn import_words(
    conn: &Connection,
    text: &str,
    parse: fn(&str, &[&str]) -> Option<Parsed>,
) -> Result<usize> {
    let mut clear =
        conn.prepare("DELETE FROM words WHERE book = ?1 AND chapter = ?2 AND verse = ?3")?;
    let mut insert = conn.prepare("INSERT INTO words VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)")?;
    // Positions are counted here: where two verses become one, the file's numbers repeat.
    let mut positions = std::collections::HashMap::new();
    let mut count = 0;
    for line in text.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        // Word rows look like `Psa.23.0(23.1)#01=L`; all other lines are notes.
        let Some((reference, kind)) = cols[0].split_once('#') else {
            continue;
        };
        let Some((key, (_, kind))) = verse_key(reference).zip(kind.split_once('=')) else {
            continue;
        };
        let Some([original, translit, gloss, strongs]) = parse(kind, &cols) else {
            continue;
        };
        let (book, chapter, verse) = key;
        let position = positions.entry(key).or_insert(0u16);
        if *position == 0 {
            clear.execute(params![book, chapter, verse])?;
        }
        *position += 1;
        insert.execute(params![
            book, chapter, verse, *position, original, translit, gloss, strongs
        ])?;
        count += 1;
    }
    Ok(count)
}

/// `Act.2.11[2.10]` is verse 2:10 in the KJV. A Hebrew `(..)` number is ignored.
fn verse_key(reference: &str) -> Option<(u8, u16, u16)> {
    let (code, rest) = reference.split_once('.')?;
    let book = CODES.split_whitespace().position(|c| c == code)? as u8 + 1;
    let numbers = match rest.split_once('[') {
        Some((_, kjv)) => kjv.split(']').next()?,
        None => rest.split(['(', '{']).next()?,
    };
    let (chapter, verse) = numbers.split_once('.')?;
    Some((book, chapter.parse().ok()?, verse.parse().ok()?))
}

fn greek(kind: &str, cols: &[&str]) -> Option<Parsed> {
    // K or k marks a word of the Greek behind the KJV.
    if !kind.contains(['K', 'k']) {
        return None;
    }
    let (original, translit) = cols.get(1)?.trim().rsplit_once(" (")?;
    let strongs = cols.get(3)?.split('=').next()?;
    let word = [
        original,
        translit.trim_end_matches(')'),
        without_verse_marker(cols.get(2)?),
        strongs,
    ]
    .map(|s| s.replace('¶', ""));
    // In brackets, K differs from the row's Greek, so use the variant marked t= or T=.
    if (kind.contains("(K") || kind.contains("(k"))
        && let Some(variant) = cols.get(6).and_then(|v| traditional(v, strongs))
    {
        return Some(variant);
    }
    Some(word)
}

/// Drops a leading `[15]`, `{6}` or `(3.1)`; `<the>` and `[The]` stay.
fn without_verse_marker(gloss: &str) -> &str {
    let gloss = gloss.trim();
    gloss
        .strip_prefix(['[', '{', '('])
        .map(|rest| rest.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.'))
        .filter(|rest| rest.len() + 1 < gloss.len())
        .and_then(|rest| rest.strip_prefix([']', '}', ')']))
        .map_or(gloss, str::trim_start)
}

/// Reads `Ἀμών (t=Amōn) Amon - G0300=N-GSM-P in: TR+Byz`, one of several split by `¦`.
fn traditional(variants: &str, row_strongs: &str) -> Option<Parsed> {
    variants.split('¦').find_map(|variant| {
        let (original, rest) = variant
            .split_once(" (t=")
            .or_else(|| variant.split_once(" (T="))?;
        let (translit, rest) = rest.split_once(") ")?;
        let (gloss, tags) = rest.split_once(" - ")?;
        let tags = tags.split(" in:").next()?;
        let numbers: Vec<&str> = tags
            .split(" + ")
            .filter_map(|t| t.trim().split(['=', '|', '«']).next())
            .collect();
        // A phrase has several numbers: keep the row's own if present, else the last.
        let strongs = numbers
            .iter()
            .find(|n| **n == row_strongs)
            .or(numbers.last())?;
        let gloss = without_verse_marker(gloss);
        Some([original.trim(), translit, gloss, strongs].map(String::from))
    })
}

fn hebrew(kind: &str, cols: &[&str]) -> Option<Parsed> {
    // X words are rebuilt from the Greek Old Testament; the KJV does not follow them.
    if kind.starts_with('X') {
        return None;
    }
    // `H9003/{H7225G}`: the braces hold the root, the rest are prefixes and suffixes.
    // shortcut: 37 words have two roots and keep only the first, add a list if both are wanted.
    let root = cols.get(4)?.split_once('{')?.1.split('}').next()?;
    // A lone pe, samekh or inverted nun marks a section break and is not part of the word.
    let original = cols[1]
        .replace(['/', '\\'], "")
        .split_whitespace()
        .filter(|t| !matches!(*t, "\u{5e4}" | "\u{5e1}" | "\u{5c6}"))
        .collect::<Vec<_>>()
        .join(" ");
    let translit = cols.get(2)?.replace('/', "");
    let gloss = cols
        .get(3)?
        .split('/')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    Some([
        original,
        translit.trim().into(),
        gloss,
        root.trim_end_matches('+').into(),
    ])
}

fn import_lexicon(conn: &Connection, text: &str) -> Result<usize> {
    let mut insert =
        conn.prepare("INSERT OR REPLACE INTO definitions VALUES (?1, ?2, ?3, ?4, ?5)")?;
    let mut count = 0;
    for line in text.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        // Columns: eStrong, dStrong, uStrong, lemma, translit, morph, gloss, meaning.
        let [estrong, dstrong, _, lemma, translit, _, gloss, meaning, ..] = cols[..] else {
            continue;
        };
        // Real rows start G1 or H1; notes such as `Herod@Mat.2.1` are skipped.
        if !estrong.starts_with(['G', 'H'])
            || !estrong[1..].starts_with(|c: char| c.is_ascii_digit())
        {
            continue;
        }
        let Some(strongs) = dstrong.split_whitespace().next() else {
            continue;
        };
        insert.execute(params![
            strongs,
            lemma.trim(),
            translit.trim(),
            gloss.trim(),
            // TBESH's meanings need Online Bible's permission; Strong's replaces them.
            if estrong.starts_with('G') {
                plain(meaning)
            } else {
                String::new()
            }
        ])?;
        count += 1;
    }
    Ok(count)
}

fn import_strongs(conn: &Connection, text: &str) -> Result<usize> {
    // The file is a JavaScript assignment around one JSON object.
    let json = text
        .split_once("= {")
        .and_then(|(_, rest)| Some(&rest[..rest.rfind('}')?]))
        .ok_or("no dictionary in the Strong's file")?;
    let entries: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(&format!("{{{json}}}"))?;
    let mut insert = conn.prepare("INSERT OR REPLACE INTO strong_hebrew VALUES (?1, ?2)")?;
    let mut count = 0;
    for (key, entry) in &entries {
        let Some(number) = key.strip_prefix('H').and_then(|n| n.parse::<u16>().ok()) else {
            continue;
        };
        let field = |name: &str| strong_text(entry[name].as_str().unwrap_or(""));
        let (meaning, kjv) = (field("strongs_def"), field("kjv_def"));
        let joined = match (meaning.is_empty(), kjv.is_empty()) {
            (false, false) => format!("{meaning}\nKJV: {kjv}"),
            (false, true) => meaning,
            (true, false) => format!("KJV: {kjv}"),
            (true, true) => continue,
        };
        insert.execute(params![format!("H{number:04}"), joined])?;
        count += 1;
    }
    Ok(count)
}

/// {..} marks a word explained elsewhere; [idiom] and [phrase] are Strong's symbols.
fn strong_text(text: &str) -> String {
    text.replace("[idiom]", "")
        .replace("[phrase]", "")
        .replace(['{', '}'], "")
        .replace("() ", "")
        .replace("( ", "(")
        .replace("  ", " ")
        .trim()
        .to_string()
}

/// Markup to plain text. A `<` not followed by a tag name (such as `<->`) is text.
fn plain(markup: &str) -> String {
    let mut out = String::new();
    let mut rest = markup;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let tag = &rest[start + 1..];
        let name = tag.trim_start_matches('/');
        match tag.find('>') {
            Some(end) if name.starts_with(|c: char| c.is_ascii_alphabetic()) => {
                if name.get(..2).is_some_and(|n| n.eq_ignore_ascii_case("br")) {
                    out.push('\n');
                }
                rest = &tag[end + 1..];
            }
            _ => {
                out.push('<');
                rest = tag;
            }
        }
    }
    out.push_str(rest);
    let out = out
        .replace("__", "")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&");
    let lines: Vec<&str> = out
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    lines.join("\n")
}

pub fn words(conn: &Connection, book: u8, chapter: u16, verse: u16) -> Result<Vec<Word>> {
    let mut query = conn.prepare(
        "SELECT position, original, translit, gloss, strongs FROM words
         WHERE book = ?1 AND chapter = ?2 AND verse = ?3 ORDER BY position",
    )?;
    let rows = query.query_map(params![book, chapter, verse], |row| {
        Ok(Word {
            position: row.get(0)?,
            original: row.get(1)?,
            translit: row.get(2)?,
            gloss: row.get(3)?,
            strongs: row.get(4)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Accepts `G25`, `G0025` or a lettered `H7225G`. An unknown or missing letter
/// falls back to the first entry with the same number.
pub fn definition(conn: &Connection, strongs: &str) -> Result<Option<Definition>> {
    let strongs = strongs.trim();
    let Some(language) = strongs.chars().next().filter(char::is_ascii_alphabetic) else {
        return Ok(None);
    };
    let digits: String = strongs[1..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    let Ok(number) = digits.parse::<u32>() else {
        return Ok(None);
    };
    let base = format!("{}{number:04}", language.to_ascii_uppercase());
    let exact = format!("{base}{}", &strongs[1 + digits.len()..]);
    // A lettered Hebrew number takes the plain number's meaning; grammatical parts
    // (H9001 up) have none and show their gloss.
    // shortcut: a missing letter gets the first lettered entry, ask for a letter if that misleads.
    let found = conn
        .query_row(
            "SELECT strongs, lemma, translit, gloss,
                 CASE WHEN meaning <> '' THEN meaning ELSE coalesce(
                     (SELECT s.meaning FROM strong_hebrew s
                      WHERE s.strongs = substr(definitions.strongs, 1, 5)), gloss)
                 END
             FROM definitions
             WHERE strongs IN (?1, ?2) OR strongs GLOB ?2 || '[A-Za-z]'
             ORDER BY strongs <> ?1, strongs LIMIT 1",
            params![exact, base],
            |row| {
                Ok(Definition {
                    strongs: row.get(0)?,
                    lemma: row.get(1)?,
                    translit: row.get(2)?,
                    gloss: row.get(3)?,
                    meaning: row.get(4)?,
                })
            },
        )
        .optional()?;
    Ok(found)
}

/// Lower case, without Greek accents, Hebrew points or the marks over a transliteration.
pub(crate) fn folded(text: &str) -> impl Iterator<Item = char> + '_ {
    text.chars()
        .filter(|c| {
            !matches!(c, '\u{300}'..='\u{36f}' | '\u{591}'..='\u{5bd}' | '\u{5bf}'..='\u{5c7}' | '\u{1fbd}')
        })
        .map(|c| match c {
            // nearly all of a definition, so it goes first
            c if c.is_ascii() => c.to_ascii_lowercase(),
            c => unaccented(c.to_lowercase().next().unwrap_or(c)),
        })
}

fn unaccented(c: char) -> char {
    match c {
        'ā' | 'é' | 'ē' | 'ō' => match c {
            'ā' => 'a',
            'ō' => 'o',
            _ => 'e',
        },
        'ά'
        | '\u{1f00}'..='\u{1f0f}'
        | '\u{1f70}'
        | '\u{1f71}'
        | '\u{1f80}'..='\u{1f8f}'
        | '\u{1fb0}'..='\u{1fbc}' => 'α',
        'έ' | '\u{1f10}'..='\u{1f1f}' | '\u{1f72}' | '\u{1f73}' => 'ε',
        'ή'
        | '\u{1f20}'..='\u{1f2f}'
        | '\u{1f74}'
        | '\u{1f75}'
        | '\u{1f90}'..='\u{1f9f}'
        | '\u{1fc2}'..='\u{1fc7}'
        | '\u{1fcc}' => 'η',
        'ί'
        | 'ϊ'
        | 'ΐ'
        | '\u{1f30}'..='\u{1f3f}'
        | '\u{1f76}'
        | '\u{1f77}'
        | '\u{1fd0}'..='\u{1fdb}' => 'ι',
        'ό' | '\u{1f40}'..='\u{1f4f}' | '\u{1f78}' | '\u{1f79}' => 'ο',
        'ύ'
        | 'ϋ'
        | 'ΰ'
        | '\u{1f50}'..='\u{1f5f}'
        | '\u{1f7a}'
        | '\u{1f7b}'
        | '\u{1fe0}'..='\u{1fe3}'
        | '\u{1fe6}'..='\u{1feb}' => 'υ',
        'ώ'
        | '\u{1f60}'..='\u{1f6f}'
        | '\u{1f7c}'
        | '\u{1f7d}'
        | '\u{1fa0}'..='\u{1faf}'
        | '\u{1ff2}'..='\u{1ffc}' => 'ω',
        '\u{1fe4}' | '\u{1fe5}' | '\u{1fec}' => 'ρ',
        'ς' => 'σ',
        c => c,
    }
}

/// The words of a text, each with a space on both sides, to find whole words in.
fn spaced(text: &str) -> String {
    let mut out = String::from(" ");
    for c in folded(text) {
        if c.is_alphanumeric() {
            out.push(c);
        } else if !out.ends_with(' ') {
            out.push(' ');
        }
    }
    if !out.ends_with(' ') {
        out.push(' ');
    }
    out
}

/// One word without its dots and apostrophes: `a.ha.vah` is typed `ahavah`.
fn letters(text: &str) -> String {
    folded(text).filter(|c| c.is_alphanumeric()).collect()
}

/// `G26`, `h430` or `430`: the language if given, and the number.
fn strongs_number(text: &str) -> Option<(Option<char>, u32)> {
    let language = text.chars().next()?.to_ascii_uppercase();
    let language = matches!(language, 'G' | 'H').then_some(language);
    let digits = &text[usize::from(language.is_some())..];
    let digits = digits
        .strip_suffix(|c: char| c.is_ascii_alphabetic())
        .unwrap_or(digits);
    let number = digits
        .bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| digits.parse());
    Some((language, number?.ok()?))
}

/// A dictionary entry with its texts already folded for [`search`].
pub struct Entry {
    /// Without the definition text: results do not carry it.
    found: Definition,
    number: Option<(Option<char>, u32)>,
    gloss: String,
    translit: String,
    lemma: String,
    meaning: String,
}

/// The loaded dictionary, kept in `Library` once it is whole.
pub type Cache = Mutex<Option<Arc<[Entry]>>>;

/// Every entry, ready to search. Once `complete`, it is read once and kept (about 14 MB of memory);
/// before that it is read again each time, so a half-imported dictionary is never kept.
/// Folding happens with the database unlocked. Not to be called inside `Library::with`.
pub fn dictionary(library: &Library, complete: bool) -> Result<Arc<[Entry]>> {
    let load = || -> Result<Arc<[Entry]>> {
        let rows = library.with(|db| rows(db))?;
        Ok(rows.into_iter().map(entry).collect())
    };
    if !complete {
        return load();
    }
    let mut kept = library
        .dictionary
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(entries) = &*kept {
        return Ok(entries.clone());
    }
    let entries = load()?;
    *kept = Some(entries.clone());
    Ok(entries)
}

fn rows(conn: &Connection) -> Result<Vec<Definition>> {
    let mut query = conn.prepare_cached(
        "SELECT d.strongs, d.lemma, d.translit, d.gloss,
             CASE WHEN d.meaning <> '' THEN d.meaning ELSE coalesce(s.meaning, '') END
         FROM definitions d
         LEFT JOIN strong_hebrew s ON s.strongs = substr(d.strongs, 1, 5)",
    )?;
    let rows = query.query_map([], |row| {
        Ok(Definition {
            strongs: row.get(0)?,
            lemma: row.get(1)?,
            translit: row.get(2)?,
            gloss: row.get(3)?,
            meaning: row.get(4)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn entry(mut d: Definition) -> Entry {
    Entry {
        number: strongs_number(&d.strongs),
        gloss: spaced(&d.gloss),
        translit: letters(&d.translit),
        lemma: letters(&d.lemma),
        meaning: spaced(&std::mem::take(&mut d.meaning)),
        found: d,
    }
}

/// Dictionary entries for an English word, a transliteration, an original word or a Strong's
/// number: first the exact short meaning or word, then a word within the short meaning, then
/// one within the definition.
pub fn search(entries: &[Entry], q: &str, limit: usize) -> Vec<Definition> {
    let q = q.trim();
    let (number, words, word) = (strongs_number(q), spaced(q), letters(q));
    if word.is_empty() {
        return Vec::new();
    }
    let rank = |e: &Entry| {
        if let Some((language, number)) = number {
            e.number
                .filter(|(l, n)| *n == number && (language.is_none() || *l == language))
                .map(|_| 0)
        } else if e.gloss == words || e.translit == word || e.lemma == word {
            Some(0)
        } else if e.gloss.contains(&words) {
            Some(1)
        } else {
            e.meaning.contains(&words).then_some(2)
        }
    };
    let mut found: Vec<(u8, &Definition)> = entries
        .iter()
        .filter_map(|e| Some((rank(e)?, &e.found)))
        .collect();
    // the shorter the short meaning, the closer it is to what was typed; numbers go in order
    let length = |d: &Definition| if number.is_some() { 0 } else { d.gloss.len() };
    found.sort_by(|(a, x), (b, y)| (a, length(x), &x.strongs).cmp(&(b, length(y), &y.strongs)));
    found
        .into_iter()
        .take(limit)
        .map(|(_, d)| d.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! sample {
        ($name:literal) => {
            (
                $name,
                include_str!(concat!("../tests/samples/words/", $name)),
            )
        };
    }

    const SAMPLES: [(&str, &str); 9] = [
        sample!("TAGNT Mat-Jhn.txt"),
        sample!("TAGNT Act-Rev.txt"),
        sample!("TAHOT Gen-Deu.txt"),
        sample!("TAHOT Jos-Est.txt"),
        sample!("TAHOT Job-Sng.txt"),
        sample!("TAHOT Isa-Mal.txt"),
        sample!("TBESG.txt"),
        sample!("TBESH.txt"),
        sample!("strongs-hebrew-dictionary.js"),
    ];

    fn loaded() -> Connection {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        for (name, text) in SAMPLES {
            import_sized(&mut conn, name, text, text.len()).unwrap();
        }
        conn
    }

    #[test]
    fn john_3_16_has_love() {
        let conn = loaded();
        let verse = words(&conn, 43, 3, 16).unwrap();
        let love = verse.iter().find(|w| w.strongs == "G0025").unwrap();
        assert!(love.gloss.contains("love"));
        // Escaped: the file spells accents its own way (U+1F71, not U+03AC).
        assert_eq!(
            love.original,
            "\u{1f20}\u{3b3}\u{1f71}\u{3c0}\u{3b7}\u{3c3}\u{3b5}\u{3bd}"
        );
        assert_eq!(love.translit, "\u{113}gap\u{113}sen");
        assert_eq!(love.position, 2);
    }

    #[test]
    fn greek_follows_the_kjv() {
        let conn = loaded();
        // The KJV's "Amon", not the row's "Amos".
        let amon = &words(&conn, 40, 1, 10).unwrap()[0];
        assert_eq!(
            (amon.original.as_str(), amon.strongs.as_str()),
            ("\u{1f08}\u{3bc}\u{1f7d}\u{3bd}", "G0300")
        );
        assert_eq!(words(&conn, 40, 1, 25).unwrap().len(), 1);
        // Words only in modern editions are left out.
        assert!(words(&conn, 40, 3, 6).unwrap().is_empty());
        // The KJV's verse number wins.
        assert_eq!(words(&conn, 44, 2, 10).unwrap().len(), 4);
    }

    #[test]
    fn phrase_variant_picks_one_number() {
        let v = "ἐν τοῖς οὐρανοῖς (T=en tois ouranois) in the heavens - G1722=PREP + G3588=T-DPM + G3772=N-DPM in: TR+Byz";
        assert_eq!(traditional(v, "G3770").unwrap()[3], "G3772");
        assert_eq!(traditional(v, "G1722").unwrap()[3], "G1722");
        // One row of the file has two numbers joined: keep the first.
        let v = "μου (t=mou) my - G0846|G3165«G3450=P-1GS in: TR";
        assert_eq!(traditional(v, "G1473").unwrap()[3], "G0846");
    }

    #[test]
    fn hebrew_words() {
        let conn = loaded();
        let first = &words(&conn, 1, 1, 1).unwrap()[0];
        assert_eq!(first.strongs, "H7225G");
        assert!(
            first
                .original
                .chars()
                .any(|c| ('\u{5d0}'..='\u{5ea}').contains(&c))
        );
        assert!(!first.original.contains('/'));
        assert_eq!(first.gloss, "in beginning");
    }

    #[test]
    fn psalm_uses_the_english_number() {
        let conn = loaded();
        assert!(!words(&conn, 19, 23, 1).unwrap().is_empty());
        // The title, Hebrew verse 1, is English verse 0.
        assert!(!words(&conn, 19, 23, 0).unwrap().is_empty());
    }

    #[test]
    fn definitions_by_any_spelling() {
        let conn = loaded();
        let love = definition(&conn, "G25").unwrap().unwrap();
        assert_eq!(Some(&love), definition(&conn, "G0025").unwrap().as_ref());
        assert_eq!(love.gloss, "to love");
        assert!(definition(&conn, "H7225G").unwrap().is_some());
        assert!(definition(&conn, "H7225").unwrap().is_some());
        assert!(definition(&conn, "G9999").unwrap().is_none());
        assert!(definition(&conn, "love").unwrap().is_none());
    }

    #[test]
    fn meanings_are_plain_text() {
        let conn = loaded();
        let mut query = conn.prepare("SELECT strongs FROM definitions").unwrap();
        let meanings: Vec<String> = query
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .map(|s| definition(&conn, &s.unwrap()).unwrap().unwrap().meaning)
            .collect();
        assert!(!meanings.is_empty());
        for m in meanings {
            assert!(!m.contains('<') && !m.contains("__"), "{m}");
        }
        assert_eq!(plain("a<br>b <i>c</i> <-> &gt;<BR />"), "a\nb c <-> >");
    }

    #[test]
    fn repeat_and_bad_imports() {
        let mut conn = loaded();
        let before = words(&conn, 43, 3, 16).unwrap().len();
        let (name, text) = SAMPLES[0];
        import_sized(&mut conn, name, text, text.len()).unwrap();
        assert_eq!(words(&conn, 43, 3, 16).unwrap().len(), before);
        assert!(import(&mut conn, "TAGNT", "<html>404</html>").is_err());
        assert!(import(&mut conn, "notes.txt", "").is_err());
    }

    #[test]
    fn a_cut_off_file_changes_nothing() {
        let mut conn = loaded();
        let (name, text) = SAMPLES[0];
        let before = words(&conn, 43, 3, 16).unwrap().len();
        let cut = &text[..text.rfind("\nJhn.3.16#").unwrap()];
        assert!(import_sized(&mut conn, name, cut, text.len()).is_err());
        // The sample is not the size of the real file.
        assert!(import(&mut conn, name, text).is_err());
        assert_eq!(words(&conn, 43, 3, 16).unwrap().len(), before);
    }

    #[test]
    fn section_letters_are_not_words() {
        let conn = loaded();
        let verse = words(&conn, 1, 1, 5).unwrap();
        let last = &verse.last().unwrap().original;
        assert!(
            last.ends_with('\u{5c3}') && !last.contains([' ', '\u{5e4}']),
            "{last}"
        );
    }

    #[test]
    fn hebrew_meanings_are_strongs() {
        let conn = loaded();
        let first = definition(&conn, "H7225G").unwrap().unwrap();
        assert!(first.meaning.starts_with("the first"), "{}", first.meaning);
        assert!(
            first.meaning.contains("\nKJV: beginning"),
            "{}",
            first.meaning
        );
        assert!(!first.meaning.contains(['{', '[']), "{}", first.meaning);
        assert_eq!(
            definition(&conn, "H9003").unwrap().unwrap().meaning,
            "in/on/with"
        );
    }

    #[test]
    fn verse_markers_leave_the_gloss() {
        let conn = loaded();
        assert_eq!(words(&conn, 40, 17, 15).unwrap()[0].gloss, "Lord,");
    }

    #[test]
    fn joel_keeps_english_numbers_and_kjv_words_stay() {
        let conn = loaded();
        assert_eq!(words(&conn, 29, 2, 28).unwrap().len(), 2);
        assert!(words(&conn, 29, 3, 1).unwrap().is_empty());
        let glosses: Vec<String> = words(&conn, 62, 5, 7)
            .unwrap()
            .into_iter()
            .map(|w| w.gloss)
            .collect();
        assert!(glosses.contains(&"Father".into()), "{glosses:?}");
    }

    #[test]
    fn person_notes_in_the_lexicon_are_not_definitions() {
        let conn = loaded();
        let odd: u32 = conn
            .query_row(
                "SELECT count(*) FROM definitions WHERE strongs NOT GLOB '[GH][0-9]*'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(odd, 0);
    }

    #[test]
    fn strong_symbols_are_removed() {
        let text = "{nine} ([phrase] -teen), ([phrase]) arrow, [idiom] one [round] coin";
        assert_eq!(strong_text(text), "nine (-teen), arrow, one [round] coin");
    }

    #[test]
    fn pieces_import_the_same_words() {
        let whole = loaded();
        let pieces = Connection::open_in_memory().unwrap();
        pieces.execute_batch(SCHEMA).unwrap();
        let pieces = Mutex::new(pieces);
        for (name, text) in SAMPLES {
            in_turns(&pieces, name, text, text.len(), 1).unwrap();
        }
        let dump = |conn: &Connection| -> Vec<String> {
            let sql =
                "SELECT concat_ws('|', book, chapter, verse, position, original, gloss, strongs)
                       FROM words UNION ALL SELECT concat_ws('|', strongs, meaning) FROM definitions
                       UNION ALL SELECT concat_ws('|', strongs, meaning) FROM strong_hebrew";
            let mut query = conn.prepare(sql).unwrap();
            let rows = query.query_map([], |r| r.get(0)).unwrap();
            rows.map(|r| r.unwrap()).collect()
        };
        assert_eq!(dump(&pieces.lock().unwrap()), dump(&whole));
        // a wrong size or a changed format is refused here too
        assert!(import_in_turns(&pieces, "TBESG", "short").is_err());
        assert!(in_turns(&pieces, "TBESG", "notes\n", 6, 1).is_err());
    }

    #[test]
    fn dictionary_search() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        conn.execute_batch(
            "INSERT INTO definitions VALUES
                 ('G0025', 'ἀγαπάω', 'agapaō', 'to love', 'to love, to esteem'),
                 ('G0026', 'ἀγάπη', 'agapē', 'love', 'affection'),
                 ('G0430', 'ἀνέχομαι', 'anechomai', 'to endure', 'to bear with in love'),
                 ('G5368', 'φιλέω', 'phileō', 'to kiss', 'lovely is not it'),
                 ('H0160', 'אַהֲבָה', 'a.ha.vah', 'love', ''),
                 ('H0430G', 'אֱלֹהִים', 'e.lo.him', 'God', '');
             INSERT INTO strong_hebrew VALUES ('H0430', 'gods; the Lord God');",
        )
        .unwrap();
        let entries: Vec<Entry> = rows(&conn).unwrap().into_iter().map(entry).collect();
        let found = |q: &str| -> Vec<String> {
            let found = search(&entries, q, 20);
            found.into_iter().map(|d| d.strongs).collect()
        };
        // exact short meaning, then a word in it, then the definition; "lovely" is another word
        assert_eq!(found("Love"), ["G0026", "H0160", "G0025", "G0430"]);
        assert_eq!(search(&entries, "love", 2).len(), 2);
        assert_eq!(found("the lord"), ["H0430G"]);
        for spelled in ["agape", "AGAPĒ", "ἀγάπη", "αγαπη"] {
            assert_eq!(found(spelled), ["G0026"], "{spelled}");
        }
        for spelled in ["ahavah", "אהבה", "אַהֲבָה"] {
            assert_eq!(found(spelled), ["H0160"], "{spelled}");
        }
        assert_eq!(found("G26"), ["G0026"]);
        assert_eq!(found("h430"), ["H0430G"]);
        assert_eq!(found("430"), ["G0430", "H0430G"]);
        assert!(
            found("\"*").is_empty() && found("  ").is_empty() && found("G99999999999").is_empty()
        );
    }
}
