//! Finds verses from a loose phrase: verse words, plus OpenBible.info topic votes.

use crate::Result;
use crate::library::Library;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone)]
pub struct Hit {
    pub book: u8,
    pub chapter: u16,
    pub verse: u16,
    pub score: f64,
}

type Key = (u8, u16, u16);

const TOPIC_WEIGHT: f64 = 6.0;
const POPULARITY_WEIGHT: f64 = 2.0;
const PHRASE_BONUS: f64 = 5.0;

const STOP: &str = "the a an and or is are was were be been have has had do does did will would \
    shall should may can could i me my we our you your he him his she her it its they them their \
    that this these those of in on at to for with by from who what when how all not no so as but";

/// Modern words and what the KJV says instead.
const SYNONYMS: [(&str, &str); 7] = [
    ("armor", "armour"),
    ("patient", "suffereth"),
    ("love", "charity"),
    ("worry", "thought"),
    ("savior", "saviour"),
    ("spirit", "ghost"),
    ("anxious", "careful"),
];

/// Names of passages that the verse text never says.
const NICKNAMES: [(&str, Key); 2] = [
    ("golden rule", (40, 7, 12)),
    ("great commission", (40, 28, 19)),
];

fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// The words minus stop words, or all of them if none remain.
fn keywords(all: &[String]) -> Vec<&str> {
    let kept: Vec<&str> = all
        .iter()
        .map(String::as_str)
        .filter(|w| !STOP.split_whitespace().any(|s| s == *w))
        .collect();
    if kept.is_empty() {
        all.iter().map(String::as_str).collect()
    } else {
        kept
    }
}

fn stem(word: &str) -> &str {
    ["ing", "ed", "es", "s", "e"]
        .iter()
        .find_map(|end| word.strip_suffix(end))
        .unwrap_or(word)
}

/// An FTS5 query for any of the words; quoting keeps AND, NEAR and the like plain words.
fn any_of(words: &[&str]) -> String {
    let quoted: Vec<String> = words.iter().map(|w| format!("\"{w}\"")).collect();
    quoted.join(" OR ")
}

/// Best matches first. Anything typed is safe; no usable words gives no hits.
pub fn search(library: &Library, query: &str, limit: usize) -> Result<Vec<Hit>> {
    // shortcut: only the first 40 words count, enough for any verse someone half remembers
    let all: Vec<String> = words(query).into_iter().take(40).collect();
    if all.is_empty() {
        return Ok(Vec::new());
    }
    let keys = keywords(&all);
    let synonyms = keys
        .iter()
        .filter_map(|k| SYNONYMS.iter().find(|s| s.0 == *k).map(|s| s.1));
    let text_query = any_of(&keys.iter().copied().chain(synonyms).collect::<Vec<_>>());
    let wanted: HashSet<&str> = keys.iter().map(|k| stem(k)).collect();
    let phrase = all.join(" ");

    let mut scores: HashMap<Key, f64> = library.with(|db| {
        let mut scores = HashMap::new();
        let key = |r: &rusqlite::Row| Ok::<Key, rusqlite::Error>((r.get(0)?, r.get(1)?, r.get(2)?));

        let mut text = db.prepare_cached(
            "SELECT book, chapter, verse, -bm25(verse_fts) FROM verse_fts
             WHERE verse_fts MATCH ?1 AND translation IN ('KJV', 'ADB1905')
             ORDER BY bm25(verse_fts) LIMIT 1500",
        )?;
        let mut rows = text.query([&text_query])?;
        while let Some(r) = rows.next()? {
            // best first, so the higher of the two translations is the one kept
            scores.entry(key(r)?).or_insert(r.get::<_, f64>(3)?);
        }

        if all.len() > 1 {
            let mut exact = db.prepare_cached(
                "SELECT book, chapter, verse FROM verse_fts
                 WHERE verse_fts MATCH ?1 AND translation IN ('KJV', 'ADB1905')",
            )?;
            let found = exact
                .query_map([format!("\"{phrase}\"")], key)?
                .collect::<rusqlite::Result<HashSet<Key>>>()?;
            for k in found {
                *scores.entry(k).or_insert(0.0) += PHRASE_BONUS;
            }
        }

        let mut topics = db.prepare_cached(
            "SELECT rowid, name FROM topic_fts WHERE topic_fts MATCH ?1
             ORDER BY bm25(topic_fts) LIMIT 60",
        )?;
        let mut votes = db.prepare_cached(
            "SELECT book, chapter, verse, score FROM topic_verse WHERE topic = ?1",
        )?;
        let mut best: HashMap<Key, f64> = HashMap::new();
        let mut rows = topics.query([any_of(&keys)])?;
        while let Some(r) = rows.next()? {
            let name = words(&r.get::<_, String>(1)?);
            let have: HashSet<&str> = keywords(&name).into_iter().map(stem).collect();
            let likeness =
                wanted.intersection(&have).count() as f64 / wanted.union(&have).count() as f64;
            let mut verses = votes.query([r.get::<_, i64>(0)?])?;
            while let Some(v) = verses.next()? {
                let score = likeness * v.get::<_, f64>(3)?.ln_1p() / 3.0;
                let kept = best.entry(key(v)?).or_insert(0.0);
                *kept = kept.max(score);
            }
        }
        for (k, topic) in best {
            *scores.entry(k).or_insert(0.0) += TOPIC_WEIGHT * topic;
        }

        let mut popularity = db.prepare_cached(
            "SELECT score FROM popularity WHERE book = ?1 AND chapter = ?2 AND verse = ?3",
        )?;
        for (k, score) in &mut scores {
            let mut rows = popularity.query([u16::from(k.0), k.1, k.2])?;
            if let Some(r) = rows.next()? {
                *score += POPULARITY_WEIGHT * r.get::<_, f64>(0)?.ln_1p();
            }
        }
        Ok(scores)
    })?;

    for (name, verse) in NICKNAMES {
        if phrase.contains(name) {
            let top = scores.values().copied().fold(0.0, f64::max);
            scores.insert(verse, top + 1.0);
        }
    }

    let mut hits: Vec<Hit> = scores
        .into_iter()
        .map(|((book, chapter, verse), score)| Hit {
            book,
            chapter,
            verse,
            score,
        })
        .collect();
    hits.sort_by(|a, b| {
        let place = |h: &Hit| (h.book, h.chapter, h.verse);
        b.score.total_cmp(&a.score).then(place(a).cmp(&place(b)))
    });
    hits.truncate(limit);
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::import_topics;

    fn library(tsv: &str) -> (tempfile::TempDir, Library) {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open(&dir.path().join("library.db")).unwrap();
        if !tsv.is_empty() {
            import_topics(&lib, tsv).unwrap();
        }
        (dir, lib)
    }

    fn rows(lib: &Library) -> Vec<(u16, f64)> {
        lib.with(|db| {
            let mut q = db.prepare("SELECT verse, score FROM topic_verse ORDER BY verse")?;
            let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .unwrap()
    }

    #[test]
    fn odd_input_is_safe() {
        let (_dir, lib) = library("Topic\tOSIS\tScore\ndo not worry\tMatt.6.25\t9\n");
        let long = "a".repeat(5000);
        let many = "and ".repeat(5000);
        for query in [
            "",
            "\"",
            "*",
            "AND",
            "the of and",
            "NEAR(",
            "a\0b",
            &long,
            &many,
        ] {
            search(&lib, query, 10).unwrap();
        }
    }

    #[test]
    fn finds_by_topic() {
        let (_dir, lib) = library("Topic\tOSIS\tScore\ndo not worry\tMatt.6.25\t9\n");
        let hits = search(&lib, "do not worry", 10).unwrap();
        assert_eq!(
            (hits[0].book, hits[0].chapter, hits[0].verse),
            (40, 6, 25),
            "{hits:?}"
        );
    }

    #[test]
    fn range_is_spread() {
        let (_dir, lib) = library("Topic\tOSIS\tScore\nlaw\tExod.20.1-Exod.20.4\t8\n");
        assert_eq!(rows(&lib), [(1, 4.0), (2, 4.0), (3, 4.0), (4, 4.0)]);
    }

    #[test]
    fn range_into_next_chapter_stops_at_the_end_of_the_first() {
        let (_dir, lib) = library("");
        crate::import::import_bible(
            &lib,
            "KJV",
            r#"{"books":[{"name":"Exodus","chapters":[{"chapter":20,"verses":[
                {"verse":1,"text":"a"},{"verse":2,"text":"b"},{"verse":3,"text":"c"},
                {"verse":4,"text":"d"},{"verse":5,"text":"e"}]}]}]}"#,
        )
        .unwrap();
        import_topics(&lib, "Topic\tOSIS\tScore\nlaw\tExod.20.2-Exod.21.3\t8\n").unwrap();
        assert_eq!(rows(&lib), [(2, 4.0), (3, 4.0), (4, 4.0), (5, 4.0)]);
    }

    #[test]
    fn useless_topic_file_keeps_what_was_there() {
        let (_dir, lib) = library("Topic\tOSIS\tScore\nlaw\tExod.20.1\t8\n");
        for bad in ["", "<html>", "Topic\tOSIS\tScore\nlaw\tNope.1.1\t8\n"] {
            assert!(import_topics(&lib, bad).is_err(), "{bad}");
        }
        assert_eq!(rows(&lib), [(1, 8.0)]);
    }

    #[test]
    fn every_verse_with_the_phrase_gets_the_bonus() {
        let (_dir, lib) = library("");
        let verses: Vec<String> = (1..=201)
            .map(|v| format!(r#"{{"verse":{v},"text":"thus saith the lord"}}"#))
            .collect();
        let bible = |book: &str, verses: &str| {
            format!(
                r#"{{"books":[{{"name":"{book}","chapters":[{{"chapter":1,"verses":[{verses}]}}]}}]}}"#
            )
        };
        crate::import::import_bible(&lib, "KJV", &bible("Genesis", &verses.join(","))).unwrap();
        crate::import::import_bible(&lib, "ADB1905", &bible("John", &verses[0])).unwrap();
        let hits = search(&lib, "thus saith the lord", 1000).unwrap();
        assert_eq!(hits.len(), 202);
        for place in [(1, 1, 201), (43, 1, 1)] {
            let hit = hits
                .iter()
                .find(|h| (h.book, h.chapter, h.verse) == place)
                .unwrap();
            assert!(hit.score >= PHRASE_BONUS, "{hit:?}");
        }
    }
}
