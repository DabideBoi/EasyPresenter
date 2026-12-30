//! What is on the projector: the one record phones change and every page follows.

use crate::Result;
use crate::library::{Library, Verse};
use crate::reference::Passage;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::watch;

const PAGE_CHARS: usize = 320;
const SETTING: &str = "live";

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Item {
    #[default]
    Empty,
    Passage {
        passage: Passage,
        translations: Vec<String>,
    },
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
pub struct Live {
    pub item: Item,
    pub page: usize,
    pub blank: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct Column {
    pub translation: String,
    pub verses: Vec<Verse>,
}

#[derive(Serialize, Clone, Debug)]
pub struct Screen {
    pub kind: String,
    pub title: String,
    pub blank: bool,
    pub page: usize,
    pub pages: usize,
    pub columns: Vec<Column>,
}

/// The screen for `live`; a page past the end shows the last one.
pub fn render(lib: &Library, live: &Live) -> Result<Screen> {
    match &live.item {
        Item::Empty => Ok(Screen {
            kind: "empty".into(),
            title: String::new(),
            blank: live.blank,
            page: 0,
            pages: 1,
            columns: Vec::new(),
        }),
        Item::Passage {
            passage,
            translations,
        } => render_passage(lib, passage, translations, live.page, live.blank),
    }
}

fn render_passage(
    lib: &Library,
    passage: &Passage,
    translations: &[String],
    page: usize,
    blank: bool,
) -> Result<Screen> {
    let mut columns = Vec::new();
    for translation in translations {
        columns.push(Column {
            translation: translation.clone(),
            verses: lib.verses(translation, passage)?,
        });
    }

    // each verse number's length in every column, so all columns break at the same numbers
    let mut lengths = BTreeMap::new();
    for (i, column) in columns.iter().enumerate() {
        for verse in &column.verses {
            lengths
                .entry(verse.n)
                .or_insert_with(|| vec![0; columns.len()])[i] = verse.text.chars().count();
        }
    }
    // the title stops at the last verse there is; a whole chapter stays "John 3"
    let mut shown = *passage;
    if let Some((&last, _)) = lengths.last_key_value()
        && (shown.start > 1 || shown.end < 999)
    {
        shown.end = shown.end.min(last);
    }
    let mut starts = Vec::new();
    let mut used = vec![0; columns.len()];
    for (n, verse) in lengths {
        let full = used.iter().zip(&verse).any(|(u, l)| u + l > PAGE_CHARS);
        if starts.is_empty() || full {
            starts.push(n);
            used = verse;
        } else {
            used.iter_mut().zip(verse).for_each(|(u, l)| *u += l);
        }
    }
    if starts.is_empty() {
        return Err("there are no verses in that passage".into());
    }

    let page = page.min(starts.len() - 1);
    let end = starts.get(page + 1).copied().unwrap_or(u16::MAX);
    for column in &mut columns {
        column.verses.retain(|v| v.n >= starts[page] && v.n < end);
    }
    Ok(Screen {
        kind: "passage".into(),
        title: shown.display(translations[0] == "ADB1905"),
        blank,
        page,
        pages: starts.len(),
        columns,
    })
}

pub enum Command {
    Show(Item),
    Next,
    Back,
    /// Toggles.
    Blank,
}

pub struct Hub {
    lib: Arc<Library>,
    live: Mutex<Live>,
    screen: watch::Sender<Screen>,
}

impl Hub {
    pub fn load(lib: Arc<Library>) -> Result<Hub> {
        // a state from another version, or naming verses now gone, starts as empty
        let saved: Live = lib
            .setting(SETTING)?
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default();
        let (mut live, screen) = match render(&lib, &saved) {
            Ok(screen) => (saved, screen),
            Err(_) => (Live::default(), render(&lib, &Live::default())?),
        };
        // the library may have shrunk since the save
        live.page = screen.page;
        Ok(Hub {
            lib,
            live: Mutex::new(live),
            screen: watch::Sender::new(screen),
        })
    }

    /// On error nothing changes. A failed save is not an error: the screen still changes.
    pub fn apply(&self, command: Command) -> Result<Screen> {
        // held until the screen is sent, so two phones cannot interleave
        let mut live = self.live.lock().unwrap_or_else(PoisonError::into_inner);
        let mut next = live.clone();
        match command {
            Command::Show(item) => {
                next = Live {
                    item,
                    ..Live::default()
                }
            }
            Command::Next => next.page += 1,
            Command::Back => next.page = next.page.saturating_sub(1),
            Command::Blank => next.blank = !next.blank,
        }
        let screen = render(&self.lib, &next)?;
        next.page = screen.page;
        *live = next;
        // never waits for listeners: each one reads only the latest screen
        self.screen.send_replace(screen.clone());
        // after the send, so a locked database does not hold up this change
        if let Err(e) = self.save(&live) {
            eprintln!("could not save the screen: {e}");
        }
        Ok(screen)
    }

    fn save(&self, live: &Live) -> Result<()> {
        self.lib.set_setting(SETTING, &serde_json::to_string(live)?)
    }

    /// Clone the screen out of the receiver at once; never hold a borrow across an await,
    /// because that blocks commands.
    pub fn subscribe(&self) -> watch::Receiver<Screen> {
        self.screen.subscribe()
    }

    pub fn current(&self) -> Screen {
        self.screen.borrow().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::import_bible;

    /// John 3 with verses of the given lengths; a length of 0 leaves that verse out.
    fn bible(lib: &Library, translation: &str, lengths: &[usize]) {
        let verses: Vec<_> = (1..)
            .zip(lengths)
            .filter(|(_, len)| **len > 0)
            .map(|(n, len)| serde_json::json!({"verse": n, "text": "ñ".repeat(*len)}))
            .collect();
        let json = serde_json::json!({"books": [{"name": "John",
            "chapters": [{"chapter": 3, "verses": verses}]}]});
        import_bible(lib, translation, &json.to_string()).unwrap();
    }

    fn library(lengths: &[usize]) -> (tempfile::TempDir, Arc<Library>) {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open(&dir.path().join("library.db")).unwrap();
        bible(&lib, "KJV", lengths);
        (dir, Arc::new(lib))
    }

    fn show(start: u16, end: u16, translations: &[&str]) -> Command {
        Command::Show(Item::Passage {
            passage: Passage {
                book: 43,
                chapter: 3,
                start,
                end,
            },
            translations: translations.iter().map(|t| t.to_string()).collect(),
        })
    }

    fn numbers(screen: &Screen) -> Vec<Vec<u16>> {
        screen
            .columns
            .iter()
            .map(|c| c.verses.iter().map(|v| v.n).collect())
            .collect()
    }

    fn json(screen: &Screen) -> String {
        serde_json::to_string(screen).unwrap()
    }

    /// Two pages of one verse each, showing the first.
    fn two_pages() -> (tempfile::TempDir, Arc<Library>, Hub) {
        let (dir, lib) = library(&[200, 200]);
        let hub = Hub::load(lib.clone()).unwrap();
        hub.apply(show(1, 2, &["KJV"])).unwrap();
        (dir, lib, hub)
    }

    #[test]
    fn long_passage_splits_between_verses() {
        let (_dir, lib) = library(&[200, 200, 100]);
        let hub = Hub::load(lib).unwrap();
        let first = hub.apply(show(1, 3, &["KJV"])).unwrap();
        assert_eq!((first.pages, numbers(&first)), (2, vec![vec![1]]));
        assert_eq!(first.kind, "passage");
        assert_eq!(first.title, "John 3:1-3");
        assert_eq!(first.columns[0].translation, "KJV");
        let second = hub.apply(Command::Next).unwrap();
        assert_eq!((second.page, numbers(&second)), (1, vec![vec![2, 3]]));
    }

    #[test]
    fn page_limit_is_320_characters_and_long_verses_stand_alone() {
        let (_dir, lib) = library(&[160, 160, 500, 10]);
        let hub = Hub::load(lib).unwrap();
        let mut screen = hub.apply(show(1, 4, &["KJV"])).unwrap();
        for want in [vec![1, 2], vec![3], vec![4]] {
            assert_eq!((screen.pages, numbers(&screen)), (3, vec![want]));
            screen = hub.apply(Command::Next).unwrap();
        }
    }

    #[test]
    fn columns_break_at_the_same_verses() {
        // the Tagalog is longer in verse 2 and has no verse 3
        let (_dir, lib) = library(&[100, 100, 100, 100]);
        bible(&lib, "ADB1905", &[100, 300, 0, 100]);
        let hub = Hub::load(lib).unwrap();
        let mut screen = hub.apply(show(1, 4, &["ADB1905", "KJV"])).unwrap();
        assert_eq!(screen.title, "Juan 3:1-4");
        for want in [
            [vec![1], vec![1]],
            [vec![2], vec![2, 3]],
            [vec![4], vec![4]],
        ] {
            assert_eq!(numbers(&screen), want);
            screen = hub.apply(Command::Next).unwrap();
        }
    }

    #[test]
    fn next_stops_at_last_page() {
        let (_dir, _lib, hub) = two_pages();
        assert_eq!(hub.apply(Command::Back).unwrap().page, 0);
        for _ in 0..3 {
            hub.apply(Command::Next).unwrap();
        }
        assert_eq!(hub.current().page, 1);
        assert_eq!(hub.apply(Command::Back).unwrap().page, 0);
    }

    #[test]
    fn blank_toggles_and_keeps_place() {
        let (_dir, _lib, hub) = two_pages();
        hub.apply(Command::Next).unwrap();
        assert!(hub.apply(Command::Blank).unwrap().blank);
        let screen = hub.apply(Command::Blank).unwrap();
        assert_eq!((screen.blank, screen.page), (false, 1));
    }

    #[test]
    fn next_while_blank() {
        let (_dir, _lib, hub) = two_pages();
        hub.apply(Command::Blank).unwrap();
        let screen = hub.apply(Command::Next).unwrap();
        assert_eq!((screen.blank, screen.page), (true, 1));
    }

    #[test]
    fn show_unblanks_and_starts_at_page_zero() {
        let (_dir, _lib, hub) = two_pages();
        hub.apply(Command::Next).unwrap();
        hub.apply(Command::Blank).unwrap();
        let screen = hub.apply(show(1, 2, &["KJV"])).unwrap();
        assert_eq!((screen.blank, screen.page), (false, 0));
    }

    #[test]
    fn empty_passage_is_refused() {
        let (_dir, lib, hub) = two_pages();
        let before = json(&hub.current());
        let saved = lib.setting("live").unwrap();
        let listener = hub.subscribe();
        assert!(hub.apply(show(99, 99, &["KJV"])).is_err());
        assert!(hub.apply(show(1, 2, &[])).is_err());
        assert_eq!(json(&hub.current()), before);
        assert_eq!(lib.setting("live").unwrap(), saved);
        assert!(!listener.has_changed().unwrap());
    }

    #[test]
    fn listeners_see_only_the_latest_and_never_block() {
        let (_dir, _lib, hub) = two_pages();
        drop(hub.subscribe());
        let mut slow = hub.subscribe();
        hub.apply(Command::Next).unwrap();
        hub.apply(Command::Blank).unwrap();
        assert!(slow.has_changed().unwrap());
        assert_eq!(json(&slow.borrow_and_update()), json(&hub.current()));
    }

    #[test]
    fn restart_restores() {
        let (_dir, lib, hub) = two_pages();
        hub.apply(Command::Next).unwrap();
        hub.apply(Command::Blank).unwrap();
        let again = Hub::load(lib).unwrap();
        assert_eq!(json(&again.current()), json(&hub.current()));
    }

    #[test]
    fn failed_save_still_changes_the_screen() {
        let (_dir, lib, hub) = two_pages();
        lib.with(|db| {
            Ok(db.execute_batch(
                "CREATE TRIGGER full BEFORE INSERT ON setting
                 BEGIN SELECT RAISE(FAIL, 'disk full'); END",
            )?)
        })
        .unwrap();
        let mut listener = hub.subscribe();
        let mut seen = || {
            assert!(listener.has_changed().unwrap());
            listener.borrow_and_update().clone()
        };

        assert_eq!(hub.apply(Command::Next).unwrap().page, 1);
        assert_eq!(seen().page, 1);
        assert!(hub.apply(Command::Blank).unwrap().blank);
        assert!(seen().blank);
        hub.apply(show(1, 1, &["KJV"])).unwrap();
        assert_eq!(seen().title, "John 3:1");
        assert_eq!(hub.current().title, "John 3:1");

        lib.with(|db| Ok(db.execute_batch("DROP TRIGGER full")?))
            .unwrap();
        hub.apply(Command::Blank).unwrap();
        let again = Hub::load(lib).unwrap();
        assert_eq!(json(&again.current()), json(&hub.current()));
    }

    #[test]
    fn saved_page_past_the_end_loads_as_the_page_shown() {
        let (_dir, lib, _hub) = two_pages();
        let saved = lib.setting("live").unwrap().unwrap();
        lib.set_setting("live", &saved.replace(r#""page":0"#, r#""page":9"#))
            .unwrap();
        let hub = Hub::load(lib).unwrap();
        assert_eq!(hub.current().page, 1);
        assert_eq!(hub.apply(Command::Back).unwrap().page, 0);
    }

    #[test]
    fn title_stops_at_the_last_verse() {
        let (_dir, lib) = library(&[10, 10, 10]);
        let hub = Hub::load(lib).unwrap();
        for (start, end, want) in [
            (2, 99, "John 3:2-3"),
            (3, 99, "John 3:3"),
            (1, 99, "John 3:1-3"),
            (2, 999, "John 3:2-3"),
            (1, 999, "John 3"),
        ] {
            let screen = hub.apply(show(start, end, &["KJV"])).unwrap();
            assert_eq!(screen.title, want);
        }
    }

    #[test]
    fn unreadable_saved_state_starts_empty() {
        let (_dir, lib) = library(&[10]);
        for saved in [
            "not json",
            r#"{"item":{"kind":"hologram"},"page":0,"blank":false}"#,
            r#"{"item":{"kind":"passage","passage":{"book":43,"chapter":9,"start":1,"end":1},
                "translations":["KJV"]},"page":0,"blank":false}"#,
        ] {
            lib.set_setting("live", saved).unwrap();
            let screen = Hub::load(lib.clone()).unwrap().current();
            assert_eq!(
                (screen.kind.as_str(), screen.pages),
                ("empty", 1),
                "{saved}"
            );
            assert!(screen.columns.is_empty());
        }
    }
}
