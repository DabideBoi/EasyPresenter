//! The 66 books, their English and Tagalog names, and lookup from typed text.

pub struct Book {
    pub id: u8,
    pub osis: &'static str,
    pub name: &'static str,
    pub tagalog: &'static str,
    pub aliases: &'static [&'static str],
    pub chapters: u8,
}

const fn b(
    id: u8,
    osis: &'static str,
    name: &'static str,
    tagalog: &'static str,
    aliases: &'static [&'static str],
    chapters: u8,
) -> Book {
    Book {
        id,
        osis,
        name,
        tagalog,
        aliases,
        chapters,
    }
}

#[rustfmt::skip]
pub const BOOKS: [Book; 66] = [
    b(1, "Gen", "Genesis", "Genesis", &["Gn"], 50),
    b(2, "Exod", "Exodus", "Exodo", &["Ex"], 40),
    b(3, "Lev", "Leviticus", "Levitico", &["Lv"], 27),
    b(4, "Num", "Numbers", "Mga Bilang", &["Bilang", "Nm", "Nb"], 36),
    b(5, "Deut", "Deuteronomy", "Deuteronomio", &["Dt"], 34),
    b(6, "Josh", "Joshua", "Josue", &["Jos"], 24),
    b(7, "Judg", "Judges", "Mga Hukom", &["Hukom", "Jdg", "Jdgs"], 21),
    b(8, "Ruth", "Ruth", "Ruth", &["Ru", "Rth"], 4),
    b(9, "1Sam", "1 Samuel", "1 Samuel", &["1 Sa", "1 Sm"], 31),
    b(10, "2Sam", "2 Samuel", "2 Samuel", &["2 Sa", "2 Sm"], 24),
    b(11, "1Kgs", "1 Kings", "1 Mga Hari", &["1 Hari", "1 Ki"], 22),
    b(12, "2Kgs", "2 Kings", "2 Mga Hari", &["2 Hari", "2 Ki"], 25),
    b(13, "1Chr", "1 Chronicles", "1 Mga Cronica", &["1 Cronica", "1 Ch"], 29),
    b(14, "2Chr", "2 Chronicles", "2 Mga Cronica", &["2 Cronica", "2 Ch"], 36),
    b(15, "Ezra", "Ezra", "Ezra", &["Ezr"], 10),
    b(16, "Neh", "Nehemiah", "Nehemias", &["Ne"], 13),
    b(17, "Esth", "Esther", "Esther", &["Es"], 10),
    b(18, "Job", "Job", "Job", &["Jb"], 42),
    b(19, "Ps", "Psalms", "Mga Awit", &["Psalm", "Awit", "Psa", "Pss"], 150),
    b(20, "Prov", "Proverbs", "Mga Kawikaan", &["Kawikaan", "Pr", "Prv"], 31),
    b(21, "Eccl", "Ecclesiastes", "Ang Mangangaral", &["Mangangaral", "Ec", "Qoheleth"], 12),
    b(22, "Song", "Song of Solomon", "Ang Awit ng mga Awit", &["Awit ng mga Awit", "Song", "Song of Songs", "SoS", "Canticles"], 8),
    b(23, "Isa", "Isaiah", "Isaias", &["Is"], 66),
    b(24, "Jer", "Jeremiah", "Jeremias", &["Je"], 52),
    b(25, "Lam", "Lamentations", "Mga Panaghoy", &["Panaghoy", "La"], 5),
    b(26, "Ezek", "Ezekiel", "Ezekiel", &["Eze", "Ezk"], 48),
    b(27, "Dan", "Daniel", "Daniel", &["Dn", "Da"], 12),
    b(28, "Hos", "Hosea", "Oseas", &["Ho"], 14),
    b(29, "Joel", "Joel", "Joel", &["Jl"], 3),
    b(30, "Amos", "Amos", "Amos", &["Am"], 9),
    b(31, "Obad", "Obadiah", "Obadias", &["Ob"], 1),
    b(32, "Jonah", "Jonah", "Jonas", &["Jon", "Jnh"], 4),
    b(33, "Mic", "Micah", "Mikas", &["Mi"], 7),
    b(34, "Nah", "Nahum", "Nahum", &["Na"], 3),
    b(35, "Hab", "Habakkuk", "Habakuk", &["Hb"], 3),
    b(36, "Zeph", "Zephaniah", "Zefanias", &["Zep", "Zp"], 3),
    b(37, "Hag", "Haggai", "Hagai", &["Hg"], 2),
    b(38, "Zech", "Zechariah", "Zacarias", &["Zec", "Zc"], 14),
    b(39, "Mal", "Malachi", "Malakias", &["Ml"], 4),
    b(40, "Matt", "Matthew", "Mateo", &["Mt"], 28),
    b(41, "Mark", "Mark", "Marcos", &["Mk", "Mr", "Mrk"], 16),
    b(42, "Luke", "Luke", "Lucas", &["Lk", "Lu"], 24),
    b(43, "John", "John", "Juan", &["Jn", "Jhn", "Joh"], 21),
    b(44, "Acts", "Acts", "Mga Gawa", &["Gawa", "Ac"], 28),
    b(45, "Rom", "Romans", "Mga Taga-Roma", &["Roma", "Taga-Roma", "Ro", "Rm"], 16),
    b(46, "1Cor", "1 Corinthians", "1 Mga Taga-Corinto", &["1 Corinto", "1 Taga-Corinto", "1 Co"], 16),
    b(47, "2Cor", "2 Corinthians", "2 Mga Taga-Corinto", &["2 Corinto", "2 Taga-Corinto", "2 Co"], 13),
    b(48, "Gal", "Galatians", "Mga Taga-Galacia", &["Galacia", "Taga-Galacia", "Ga"], 6),
    b(49, "Eph", "Ephesians", "Mga Taga-Efeso", &["Efeso", "Taga-Efeso", "Ep"], 6),
    b(50, "Phil", "Philippians", "Mga Taga-Filipos", &["Filipos", "Taga-Filipos", "Phil", "Php", "Pp"], 4),
    b(51, "Col", "Colossians", "Mga Taga-Colosas", &["Colosas", "Taga-Colosas"], 4),
    b(52, "1Thess", "1 Thessalonians", "1 Mga Taga-Tesalonica", &["1 Tesalonica", "1 Taga-Tesalonica", "1 Th"], 5),
    b(53, "2Thess", "2 Thessalonians", "2 Mga Taga-Tesalonica", &["2 Tesalonica", "2 Taga-Tesalonica", "2 Th"], 3),
    b(54, "1Tim", "1 Timothy", "1 Kay Timoteo", &["1 Timoteo", "1 Ti", "1 Tm"], 6),
    b(55, "2Tim", "2 Timothy", "2 Kay Timoteo", &["2 Timoteo", "2 Ti", "2 Tm"], 4),
    b(56, "Titus", "Titus", "Kay Tito", &["Tito", "Tit"], 3),
    b(57, "Phlm", "Philemon", "Kay Filemon", &["Filemon", "Phm"], 1),
    b(58, "Heb", "Hebrews", "Mga Hebreo", &["Hebreo"], 13),
    b(59, "Jas", "James", "Santiago", &["Jm"], 5),
    b(60, "1Pet", "1 Peter", "1 Pedro", &["1 Pe", "1 Pt"], 5),
    b(61, "2Pet", "2 Peter", "2 Pedro", &["2 Pe", "2 Pt"], 3),
    b(62, "1John", "1 John", "1 Juan", &["1 Jn", "1 Jo", "1 Jhn"], 5),
    b(63, "2John", "2 John", "2 Juan", &["2 Jn", "2 Jo", "2 Jhn"], 1),
    b(64, "3John", "3 John", "3 Juan", &["3 Jn", "3 Jo", "3 Jhn"], 1),
    b(65, "Jude", "Jude", "Judas", &["Jde"], 1),
    b(66, "Rev", "Revelation", "Apocalipsis", &["Revelation of John", "Revelations", "Re", "Rv"], 22),
];

pub fn by_id(id: u8) -> Option<&'static Book> {
    BOOKS.get(usize::from(id).checked_sub(1)?)
}

/// Book id for a typed name: an exact name or alias, else a unique prefix of 3+ letters.
pub fn find(text: &str) -> Option<u8> {
    let lower = text.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    if let [first, rest @ ..] = words.as_slice() {
        let number = match *first {
            "i" | "first" | "1st" => Some("1"),
            "ii" | "second" | "2nd" => Some("2"),
            "iii" | "third" | "3rd" => Some("3"),
            _ => None,
        };
        if let Some(id) = number.and_then(|n| lookup(&format!("{n}{}", rest.concat()))) {
            return Some(id);
        }
    }
    lookup(&words.concat())
}

fn key(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn lookup(wanted: &str) -> Option<u8> {
    let names = |b: &'static Book| {
        [b.name, b.tagalog, b.osis]
            .into_iter()
            .chain(b.aliases.iter().copied())
    };
    if let Some(b) = BOOKS.iter().find(|&b| names(b).any(|n| key(n) == wanted)) {
        return Some(b.id);
    }
    if wanted.chars().filter(|c| c.is_alphabetic()).count() < 3 {
        return None;
    }
    let mut hits = BOOKS
        .iter()
        .filter(|&b| names(b).any(|n| key(n).starts_with(wanted)));
    let first = hits.next()?;
    hits.next().is_none().then_some(first.id)
}

#[cfg(test)]
mod tests {
    use crate::books;

    #[test]
    fn finds_books() {
        for (s, id) in [
            ("John", 43),
            ("jn", 43),
            ("Juan", 43),
            ("1 Cor", 46),
            ("1cor", 46),
            ("I Corinthians", 46),
            ("First John", 62),
            ("Psalm", 19),
            ("Mga Awit", 19),
            ("Revelation of John", 66),
            ("Song", 22),
            ("Phil", 50),
            ("Philemon", 57),
        ] {
            assert_eq!(books::find(s), Some(id), "{s}");
        }
        assert_eq!(books::find("xyz"), None);
        assert_eq!(books::find(""), None);
    }

    #[test]
    fn finds_taga_names() {
        for (s, id) in [
            ("Taga Roma", 45),
            ("1 Taga Corinto", 46),
            ("2 Taga-Corinto", 47),
            ("Taga Galacia", 48),
            ("Taga Efeso", 49),
            ("Taga Filipos", 50),
            ("Taga-Colosas", 51),
            ("1 Taga Tesalonica", 52),
            ("2 Taga Tesalonica", 53),
        ] {
            assert_eq!(books::find(s), Some(id), "{s}");
        }
        for s in ["Taga", "tag", "Jud"] {
            assert_eq!(books::find(s), None, "{s}");
        }
    }

    #[test]
    fn table_is_consistent() {
        assert_eq!(
            books::BOOKS.iter().map(|b| b.chapters as u32).sum::<u32>(),
            1189
        );
        for (i, b) in books::BOOKS.iter().enumerate() {
            assert_eq!(b.id as usize, i + 1);
            assert_eq!(books::by_id(b.id).map(|x| x.name), Some(b.name));
            // every spelling must lead back to its own book, so no alias is shared
            for s in [b.name, b.tagalog, b.osis].iter().chain(b.aliases) {
                assert_eq!(books::find(s), Some(b.id), "{s}");
            }
        }
        assert!(books::by_id(0).is_none() && books::by_id(67).is_none());
    }
}
