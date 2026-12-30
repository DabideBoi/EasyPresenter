//! Turns "John 3:16-18" into a [`Passage`] and back.

use crate::books;
use serde::{Deserialize, Serialize};

/// `end` of a whole chapter; the library returns only the verses that exist.
const WHOLE: u16 = 999;

/// Verses `start..=end` of one chapter.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub struct Passage {
    pub book: u8,
    pub chapter: u16,
    pub start: u16,
    pub end: u16,
}

impl Passage {
    pub fn display(&self, tagalog: bool) -> String {
        let name =
            books::by_id(self.book).map_or("?", |b| if tagalog { b.tagalog } else { b.name });
        let Passage {
            chapter,
            start,
            end,
            ..
        } = *self;
        if start == 1 && end >= WHOLE {
            format!("{name} {chapter}")
        } else if start == end {
            format!("{name} {chapter}:{start}")
        } else {
            format!("{name} {chapter}:{start}-{end}")
        }
    }
}

pub fn parse(text: &str) -> Option<Passage> {
    let text = text
        .replace(['‐', '‑', '‒', '–', '—', '―', '−'], "-")
        .replace('：', ":");
    // the book name ends at the last letter; everything after it is chapter and verses
    let (last, letter) = text.char_indices().rfind(|(_, c)| c.is_alphabetic())?;
    let (name, tail) = text.split_at(last + letter.len_utf8());
    let book = books::by_id(books::find(name)?)?;

    let tail = tail.trim_matches(|c: char| c.is_whitespace() || ".,;!?)]".contains(c));
    let (from, to) = match tail.split_once('-') {
        Some((from, to)) => (from, Some(to.trim().parse::<u16>().ok()?)),
        None => (tail, None),
    };
    let from: Vec<u16> = from
        .split(|c: char| c.is_whitespace() || ":.;".contains(c))
        .filter(|n| !n.is_empty())
        .map(|n| n.parse().ok())
        .collect::<Option<_>>()?;

    let (chapter, start, end) = match from[..] {
        [verse] if book.chapters == 1 => (1, verse, to.unwrap_or(verse)),
        [chapter] if to.is_none() => (chapter, 1, WHOLE),
        [chapter, verse] => (chapter, verse, to.unwrap_or(verse)),
        _ => return None,
    };
    let valid = (1..=u16::from(book.chapters)).contains(&chapter) && start >= 1 && end >= start;
    valid.then_some(Passage {
        book: book.id,
        chapter,
        start,
        end,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_references() {
        let p = |b, c, s, e| {
            Some(Passage {
                book: b,
                chapter: c,
                start: s,
                end: e,
            })
        };
        for (s, want) in [
            ("John 3:16", p(43, 3, 16, 16)),
            ("jn3:16", p(43, 3, 16, 16)),
            ("Jn 3 16", p(43, 3, 16, 16)),
            ("John 3:16–18", p(43, 3, 16, 18)),
            ("john 3.16-18", p(43, 3, 16, 18)),
            ("1cor 13", p(46, 13, 1, 999)),
            ("Juan 3:16", p(43, 3, 16, 16)),
            ("Psalm 23", p(19, 23, 1, 999)),
            ("Jude 5", p(65, 1, 5, 5)),
        ] {
            assert_eq!(parse(s), want, "{s}");
        }
        for s in [
            "God loves the world",
            "John",
            "John 99",
            "John 3:18-16",
            "John 0:1",
            "",
        ] {
            assert_eq!(parse(s), None, "{s}");
        }
    }

    #[test]
    fn parses_hurried_references() {
        let p = |b, c, s, e| {
            Some(Passage {
                book: b,
                chapter: c,
                start: s,
                end: e,
            })
        };
        for (s, want) in [
            ("  JOHN   3 : 16 ", p(43, 3, 16, 16)),
            ("(Jn. 3:16.)", p(43, 3, 16, 16)),
            ("jn 3;16", p(43, 3, 16, 16)),
            ("John\u{a0}3\t16", p(43, 3, 16, 16)),
            ("III John 4", p(64, 1, 4, 4)),
            ("Jude 3 - 5", p(65, 1, 3, 5)),
            ("1 Mga Taga-Corinto 13:4", p(46, 13, 4, 4)),
            ("Taga Roma 8 28", p(45, 8, 28, 28)),
            ("Taga Efeso 2:8", p(49, 2, 8, 8)),
            ("i sam 17", p(9, 17, 1, 999)),
        ] {
            assert_eq!(parse(s), want, "{s}");
        }
        for s in [
            "John 3-4",
            "John 3:16-4:2",
            "John 3:16-",
            "John -3",
            "John 3:16,17",
            "John 3:99999",
        ] {
            assert_eq!(parse(s), None, "{s}");
        }
    }

    #[test]
    fn displays() {
        let p = |s, e| Passage {
            book: 43,
            chapter: 3,
            start: s,
            end: e,
        };
        assert_eq!(p(16, 18).display(false), "John 3:16-18");
        assert_eq!(p(16, 16).display(true), "Juan 3:16");
        assert_eq!(p(1, 999).display(false), "John 3");
    }
}
