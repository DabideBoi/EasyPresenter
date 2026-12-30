//! The spec's search phrases on the full data in `testdata/`. Run in release with --ignored.

use easypresenter::books;
use easypresenter::import::{ensure_library, import_bible, import_topics};
use easypresenter::library::Library;
use easypresenter::search::search;
use std::io::Read;
use std::time::{Duration, Instant};

const PHRASES: [(&str, &str); 22] = [
    ("God loves the world", "John 3:16"),
    ("the lord is my shepherd", "Psalms 23:1"),
    ("faith without works", "James 2:26|James 2:17"),
    ("love is patient", "1 Corinthians 13:4"),
    ("fruit of the spirit", "Galatians 5:22"),
    ("do not worry", "Matthew 6:25|Philippians 4:6"),
    ("armor of god", "Ephesians 6:11"),
    ("all have sinned", "Romans 3:23"),
    ("in the beginning", "Genesis 1:1"),
    ("i can do all things", "Philippians 4:13"),
    ("born again", "John 3:3"),
    ("wages of sin", "Romans 6:23"),
    ("saved by grace", "Ephesians 2:8"),
    ("plans to prosper you", "Jeremiah 29:11"),
    ("be still and know", "Psalms 46:10"),
    ("the great commission", "Matthew 28:19"),
    ("trust in the lord with all your heart", "Proverbs 3:5"),
    ("jesus wept", "John 11:35"),
    ("wings like eagles", "Isaiah 40:31"),
    ("golden rule", "Matthew 7:12"),
    ("confess our sins", "1 John 1:9"),
    ("husbands love your wives", "Ephesians 5:25"),
];

fn bibles() -> (tempfile::TempDir, Library) {
    let dir = tempfile::tempdir().unwrap();
    let lib = Library::open(&dir.path().join("library.db")).unwrap();
    for (translation, file) in [("KJV", "KJV"), ("ADB1905", "TagAngBiblia")] {
        let json = std::fs::read_to_string(format!("testdata/{file}.json")).unwrap();
        assert_eq!(import_bible(&lib, translation, &json).unwrap(), 31_102);
    }
    (dir, lib)
}

/// 1-based place of the first expected verse among the top 100, and the time taken.
fn rank(lib: &Library, query: &str, expected: &str) -> (usize, Duration) {
    let start = Instant::now();
    let hits = search(lib, query, 100).unwrap();
    let time = start.elapsed();
    let place = hits.iter().position(|h| {
        let name = books::by_id(h.book).unwrap().name;
        let found = format!("{name} {}:{}", h.chapter, h.verse);
        expected.split('|').any(|e| e == found)
    });
    (place.map_or(usize::MAX, |p| p + 1), time)
}

#[test]
#[ignore = "needs testdata/"]
fn finds_the_spec_phrases() {
    let (_dir, lib) = bibles();
    let zip = std::fs::File::open("testdata/topic-scores.zip").unwrap();
    let mut tsv = String::new();
    zip::ZipArchive::new(zip)
        .unwrap()
        .by_index(0)
        .unwrap()
        .read_to_string(&mut tsv)
        .unwrap();
    import_topics(&lib, &tsv).unwrap();

    let mut ranks = Vec::new();
    let mut slowest = (Duration::ZERO, "");
    for (query, expected) in PHRASES {
        let (place, time) = rank(&lib, query, expected);
        println!("{place:3} {time:>10.1?} {query}");
        ranks.push(place);
        slowest = slowest.max((time, query));
    }
    let (tagalog, _) = rank(&lib, "pagsinta ng Dios sa sanglibutan", "John 3:16");
    let (_, common) = rank(&lib, "the lord", "");
    println!("the lord: {common:.1?}");
    let first = ranks.iter().filter(|&&r| r == 1).count();
    println!("first: {first}/22, Tagalog: {tagalog}, slowest: {slowest:.1?}");

    assert_eq!(ranks[0], 1, "God loves the world");
    assert!(ranks.iter().all(|&r| r <= 10), "{ranks:?}");
    assert!(first >= 18, "{ranks:?}");
    assert!(tagalog <= 5, "{tagalog}");
    if !cfg!(debug_assertions) {
        assert!(slowest.0 < Duration::from_millis(100), "{slowest:?}");
    }
}

#[test]
#[ignore = "needs testdata/ and the internet"]
fn downloads_the_topics_over_https() {
    let (_dir, lib) = bibles();
    ensure_library(&lib, 31_102, |m| println!("{m}")).unwrap();
    assert_eq!(rank(&lib, "God loves the world", "John 3:16").0, 1);
}
