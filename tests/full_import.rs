//! Imports the real downloads: cargo test --test full_import -- --ignored

use easypresenter::import::import_bible;
use easypresenter::library::Library;
use easypresenter::reference::Passage;

#[test]
#[ignore = "needs scripts/get-testdata.sh"]
fn imports_both_full_bibles() {
    let dir = tempfile::tempdir().unwrap();
    let library = Library::open(&dir.path().join("library.db")).unwrap();
    for (translation, file) in [("KJV", "KJV"), ("ADB1905", "TagAngBiblia")] {
        let path = format!("{}/testdata/{file}.json", env!("CARGO_MANIFEST_DIR"));
        let json = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        assert_eq!(
            import_bible(&library, translation, &json).unwrap(),
            31_102,
            "{translation}"
        );
        assert_eq!(library.verse_count(translation).unwrap(), 31_102);
    }
    let john = Passage {
        book: 43,
        chapter: 3,
        start: 16,
        end: 16,
    };
    let verses = library.verses("KJV", &john).unwrap();
    assert!(verses[0].text.starts_with("For God so loved the world"));
}
