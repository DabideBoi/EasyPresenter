//! What is on the projector: the one record phones change and every page follows.

use crate::Result;
use crate::hymns::{self, Hymn, Section};
use crate::library::{Library, Verse};
use crate::media::{Media, Slide, Video};
use crate::music::Instrument;
use crate::reference::Passage;
use crate::saved;
use crate::words;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::watch;

const PAGE_CHARS: usize = 320;
const SETTING: &str = "live";
/// A longer section of a hymn takes two screens.
const SCREEN_LINES: usize = 8;
/// What one screen of a definition takes in.
const DEFINITION_CHARS: usize = 420;
/// A short line of a definition takes a whole line of the screen.
const LINE_CHARS: usize = 60;

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Item {
    #[default]
    Empty,
    Passage {
        passage: Passage,
        translations: Vec<String>,
    },
    Hymn {
        id: i64,
    },
    Definition {
        strongs: String,
    },
    /// A Canva design or a YouTube video, in its own browser tab.
    Media {
        media: Media,
        name: String,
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
    /// A hymn's words on this screen.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<String>,
    /// "stanza 2 of 4" or "refrain".
    #[serde(skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// The Greek or Hebrew word whose definition is in `lines`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub word: Option<Headword>,
    /// Something the operator should check before showing; not for the projector.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub warning: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub song: Option<Song>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub music: Option<Music>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media: Option<OnMedia>,
}

#[derive(Serialize, Clone, Debug)]
pub struct Headword {
    pub lemma: String,
    pub translit: String,
    pub gloss: String,
    /// Written right to left.
    pub hebrew: bool,
}

/// The whole of the hymn on screen, for the musicians.
#[derive(Serialize, Clone, Debug)]
pub struct Song {
    pub id: i64,
    pub title: String,
    pub stanzas: u32,
    pub has_music: bool,
    pub has_score: bool,
    pub sections: Vec<Section>,
    /// The one on screen.
    pub section: usize,
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// Being rendered.
    Preparing,
    /// The projector has been told to play it.
    Starting,
    /// The projector says it is sounding.
    Playing,
    Stopped,
}

/// The accompaniment of the hymn on screen. Never saved: nothing starts by itself.
#[derive(Serialize, Clone, Debug)]
pub struct Music {
    pub hymn: i64,
    pub verses: u32,
    pub instrument: Instrument,
    /// New for every Play.
    pub serial: u64,
    pub state: State,
    /// Why it stopped, when that was not asked for.
    pub note: String,
    #[serde(skip)]
    file: PathBuf,
    #[serde(skip)]
    heard: Instant,
}

/// What the projector page says about the music.
#[derive(Deserialize, Clone, Copy, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Report {
    Playing,
    Ended,
    /// The browser would not play it.
    Refused,
    /// The page was opened again during the music.
    Reloaded,
}

/// The screen for `live`; a page past the end shows the last one.
pub fn render(lib: &Library, live: &Live) -> Result<Screen> {
    Ok(draw(lib, None, live)?.0)
}

/// A passage as read from the library, all its screens. That of the live item is held, so
/// BLANK, NEXT and BACK do not depend on the library still having it.
struct Gathered {
    /// Widened to whole joined groups.
    passage: Passage,
    columns: Vec<Column>,
    warning: String,
    /// The verses editions leave out, as sentences.
    left_out: String,
}

type Held = Option<(Item, Gathered)>;

/// Draws from `held` if it is the same item, else reads the library and returns what to hold.
fn draw(lib: &Library, held: Option<&(Item, Gathered)>, live: &Live) -> Result<(Screen, Held)> {
    if let Item::Passage {
        passage,
        translations,
    } = &live.item
    {
        if let Some((_, gathered)) = held.filter(|h| h.0 == live.item) {
            return Ok((paginate(gathered, translations, live.page, live.blank)?, None));
        }
        let gathered = gather(lib, passage, translations)?;
        let screen = paginate(&gathered, translations, live.page, live.blank)?;
        return Ok((screen, Some((live.item.clone(), gathered))));
    }
    Ok((draw_other(lib, live)?, None))
}

fn draw_other(lib: &Library, live: &Live) -> Result<Screen> {
    match &live.item {
        Item::Empty => Ok(Screen {
            kind: "empty".into(),
            title: String::new(),
            blank: live.blank,
            page: 0,
            pages: 1,
            columns: Vec::new(),
            lines: Vec::new(),
            note: String::new(),
            word: None,
            warning: String::new(),
            song: None,
            music: None,
            media: None,
        }),
        Item::Media { name, .. } => Ok(Screen {
            kind: "media".into(),
            title: name.clone(),
            blank: live.blank,
            page: 0,
            pages: 1,
            columns: Vec::new(),
            lines: Vec::new(),
            note: String::new(),
            word: None,
            warning: String::new(),
            song: None,
            music: None,
            media: None,
        }),
        Item::Hymn { id } => {
            let hymn = lib.with(|db| hymns::get(db, *id))?;
            let hymn = hymn.ok_or("that hymn no longer exists")?;
            render_hymn(&hymn, live.page, live.blank)
        }
        Item::Definition { strongs } => render_definition(lib, strongs, live.page, live.blank),
        Item::Passage { .. } => Err("a passage is drawn by `draw`".into()),
    }
}

fn gather(lib: &Library, passage: &Passage, translations: &[String]) -> Result<Gathered> {
    let passage = &lib.widened(passage, translations)?;
    let mut columns = Vec::new();
    for translation in translations {
        let verses = lib.verses(translation, passage)?;
        // a saved translation must have all of it, or an empty column would go unnoticed
        if verses.is_empty() && saved::TRANSLATIONS.contains(&translation.as_str()) {
            return Err(format!("this passage isn't saved in {translation}").into());
        }
        columns.push(Column {
            translation: translation.clone(),
            verses,
        });
    }
    let count = verse_count_warning(lib, passage, &columns)?;
    let left_out: Vec<String> = columns.iter().filter_map(|c| leaves_out(passage, c)).collect();
    let left_out = left_out.join(" ");
    let warning = [count.as_str(), &left_out].join(" ").trim().to_string();
    Ok(Gathered {
        passage: *passage,
        columns,
        warning,
        left_out,
    })
}

/// "The ESV leaves out John 5:4.", if it does.
fn leaves_out(passage: &Passage, column: &Column) -> Option<String> {
    let names: Vec<String> = column
        .verses
        .iter()
        .filter(|v| v.text == saved::LEFT_OUT_TEXT)
        .map(|v| Passage { start: v.n, end: v.n, ..*passage }.display(false))
        .collect();
    let (last, rest) = names.split_last()?;
    let names = match rest {
        [] => last.clone(),
        _ => format!("{} and {last}", rest.join(", ")),
    };
    Some(format!("The {} leaves out {names}.", column.translation))
}

fn paginate(
    gathered: &Gathered,
    translations: &[String],
    page: usize,
    blank: bool,
) -> Result<Screen> {
    let Gathered {
        passage,
        columns,
        warning,
        left_out,
    } = gathered;
    let mut columns = columns.clone();
    let last = columns.iter().flat_map(|c| &c.verses).map(|v| v.n).max();
    // never drawn, and the numbers around it stay as they are
    for column in &mut columns {
        column.verses.retain(|v| v.text != saved::LEFT_OUT_TEXT);
    }
    // a joined verse has no text of its own: no screen may start at one
    let joined: BTreeSet<u16> = columns
        .iter()
        .flat_map(|c| &c.verses)
        .filter(|v| v.text.is_empty())
        .map(|v| v.n)
        .collect();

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
    if let Some(last) = last
        && (shown.start > 1 || shown.end < 999)
    {
        shown.end = shown.end.min(last);
    }
    let mut starts = Vec::new();
    let mut used = vec![0; columns.len()];
    for (n, verse) in lengths {
        let full = used.iter().zip(&verse).any(|(u, l)| u + l > PAGE_CHARS);
        if starts.is_empty() || (full && !joined.contains(&n)) {
            starts.push(n);
            used = verse;
        } else {
            used.iter_mut().zip(verse).for_each(|(u, l)| *u += l);
        }
    }
    if starts.is_empty() {
        // the period is added again where errors are sent
        return Err(match left_out.strip_suffix('.') {
            Some(why) => why.into(),
            None => "there are no verses in that passage".into(),
        });
    }

    let page = page.min(starts.len() - 1);
    let end = starts.get(page + 1).copied().unwrap_or(u16::MAX);
    for column in &mut columns {
        column.verses.retain(|v| v.n >= starts[page] && v.n < end);
    }
    Ok(Screen {
        kind: "passage".into(),
        title: shown.display(["ADB1905", "MBBTAG"].contains(&translations[0].as_str())),
        blank,
        page,
        pages: starts.len(),
        columns,
        lines: Vec::new(),
        note: String::new(),
        word: None,
        warning: warning.clone(),
        song: None,
        music: None,
        media: None,
    })
}

/// A whole chapter in a saved translation is checked against the KJV's length.
fn verse_count_warning(lib: &Library, passage: &Passage, columns: &[Column]) -> Result<String> {
    if passage.start != 1 || passage.end < 999 {
        return Ok(String::new());
    }
    let kjv = lib.verses("KJV", passage)?.len();
    let off: Vec<String> = columns
        .iter()
        .filter(|c| saved::TRANSLATIONS.contains(&c.translation.as_str()))
        .filter(|c| kjv > 0 && c.verses.len() != kjv)
        .map(|c| format!("{} has {} verses", c.translation, c.verses.len()))
        .collect();
    Ok(if off.is_empty() {
        String::new()
    } else {
        format!(
            "{} in this chapter and KJV has {kjv}: check it before showing.",
            off.join(", ")
        )
    })
}

/// Cut in half until every part fits a screen.
fn screens(section: usize, from: usize, to: usize, out: &mut Vec<(usize, usize, usize)>) {
    if to - from <= SCREEN_LINES {
        out.push((section, from, to));
        return;
    }
    let half = from + (to - from).div_ceil(2);
    screens(section, from, half, out);
    screens(section, half, to, out);
}

fn render_hymn(hymn: &Hymn, page: usize, blank: bool) -> Result<Screen> {
    let mut sections = hymns::sections(&hymn.lyrics);
    // a label with no words would be a black screen in the middle of singing
    sections.retain(|s| !s.lines.is_empty());
    let mut pages = Vec::new();
    // each section's stanza number; 0 for the refrain
    let mut numbers = Vec::new();
    let (mut stanzas, mut last) = (0, "");
    for (i, section) in sections.iter().enumerate() {
        screens(i, 0, section.lines.len(), &mut pages);
        if section.label == "Refrain" {
            numbers.push(0);
            continue;
        }
        // a stanza cut by its refrain keeps one number
        if section.label.is_empty() || section.label != last {
            stanzas += 1;
        }
        last = &section.label;
        numbers.push(stanzas);
    }
    if pages.is_empty() {
        return Err("that song has no words".into());
    }
    let page = page.min(pages.len() - 1);
    let (section, from, to) = pages[page];
    let note = match numbers[section] {
        0 => "refrain".to_string(),
        n => format!("stanza {n} of {stanzas}"),
    };
    Ok(Screen {
        kind: "hymn".into(),
        title: hymn.title.clone(),
        blank,
        page,
        pages: pages.len(),
        columns: Vec::new(),
        lines: sections[section].lines[from..to]
            .iter()
            .map(|l| l.text.clone())
            .collect(),
        note,
        word: None,
        warning: String::new(),
        song: Some(Song {
            id: hymn.id,
            title: hymn.title.clone(),
            stanzas,
            has_music: hymn.has_music,
            has_score: hymn.has_score,
            sections,
            section,
        }),
        music: None,
        media: None,
    })
}

/// The meaning's lines cut into screens, long lines between words.
fn definition_pages(meaning: &str) -> Vec<Vec<String>> {
    let mut lines = Vec::new();
    for line in meaning.lines() {
        let mut part = String::new();
        for word in line.split_whitespace() {
            if !part.is_empty() {
                if part.chars().count() + 1 + word.chars().count() > DEFINITION_CHARS {
                    lines.push(std::mem::take(&mut part));
                } else {
                    part.push(' ');
                }
            }
            part.push_str(word);
        }
        if !part.is_empty() {
            lines.push(part);
        }
    }
    let mut pages = vec![Vec::new()];
    let mut used = 0;
    for line in lines {
        let cost = line.chars().count().max(LINE_CHARS);
        if used + cost > DEFINITION_CHARS && used > 0 {
            pages.push(Vec::new());
            used = 0;
        }
        used += cost;
        if let Some(page) = pages.last_mut() {
            page.push(line);
        }
    }
    // a last screen with only an editor's initials is not worth a press of Next
    if pages.len() > 1
        && used <= LINE_CHARS
        && let Some(last) = pages.pop()
        && let Some(before) = pages.last_mut()
    {
        before.extend(last);
    }
    pages
}

fn render_definition(lib: &Library, strongs: &str, page: usize, blank: bool) -> Result<Screen> {
    let found = lib.with(|db| words::definition(db, strongs))?;
    let d = found.ok_or("there is no definition for that word")?;
    let mut pages = definition_pages(&d.meaning);
    let count = pages.len();
    let page = page.min(count - 1);
    Ok(Screen {
        kind: "definition".into(),
        title: format!("{} · {}", d.gloss, d.strongs),
        blank,
        page,
        pages: count,
        columns: Vec::new(),
        lines: pages.swap_remove(page),
        note: if count > 1 {
            format!("part {} of {count}", page + 1)
        } else {
            String::new()
        },
        word: Some(Headword {
            hebrew: d.strongs.starts_with('H'),
            lemma: d.lemma,
            translit: d.translit,
            gloss: d.gloss,
        }),
        warning: String::new(),
        song: None,
        music: None,
        media: None,
    })
}

// ── Canva and YouTube ──

/// How the browser stands to the live item. Never saved: after a restart nothing is in front.
#[derive(Default)]
pub struct Staged {
    /// New for every Show, Blank and request for media; work holding an older number is dropped.
    pub serial: u64,
    /// The name of the item being loaded.
    pub loading: Option<String>,
    /// The live item's tab is the one in front.
    pub up: bool,
    /// The browser's media tab still holds the live item.
    pub tab: bool,
    /// The projector page may not be in front.
    pub away: bool,
    /// Why something is not on screen.
    pub note: String,
    /// The last switch to the projector page failed. Kept until a switch works.
    pub stuck: String,
    /// The Canva item on screen has no internet.
    pub offline: bool,
    pub video: Option<Video>,
    pub slide: Option<Slide>,
    /// The slide on screen as a JPEG, and the number that changes with it.
    pub picture: Option<(u64, Arc<Vec<u8>>)>,
}

/// What the pages are told about Canva and YouTube.
#[derive(Serialize, Clone, Debug)]
pub struct OnMedia {
    pub serial: u64,
    pub up: bool,
    pub youtube: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loading: Option<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub note: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub video: Option<Video>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slide: Option<Slide>,
    /// 0 while there is none.
    pub picture: u64,
}

impl Staged {
    fn told(&self, live: &Live) -> Option<OnMedia> {
        let offline = match self.offline && self.up && !live.blank {
            true => "There is no internet connection.",
            false => "",
        };
        let note = [self.note.as_str(), offline, self.stuck.as_str()];
        let note = note.into_iter().filter(|n| !n.is_empty()).collect::<Vec<_>>().join(" ");
        let youtube = match &live.item {
            Item::Media { media, .. } => matches!(media, Media::YouTube { .. }),
            _ if self.loading.is_none() && note.is_empty() => return None,
            _ => false,
        };
        Some(OnMedia {
            serial: self.serial,
            up: self.up && !live.blank,
            youtube,
            loading: self.loading.clone(),
            note,
            video: self.video.clone(),
            slide: self.slide,
            picture: self.picture.as_ref().map_or(0, |p| p.0),
        })
    }

    /// Something else was shown, or Blank pressed: whatever was on its way is not wanted.
    fn interrupt(&mut self, other_item: bool) {
        self.serial += 1;
        self.up = false;
        let stopped = self.loading.take();
        if other_item {
            self.tab = false;
            self.note.clear();
            (self.video, self.slide, self.picture) = (None, None, None);
        } else if let Some(name) = stopped {
            self.note = format!("Getting {name} ready was stopped.");
        }
    }
}

pub enum Command {
    Show(Item),
    Next,
    Back,
    /// Toggles.
    Blank,
}

struct Inner {
    live: Live,
    held: Held,
    music: Option<Music>,
    serial: u64,
    staged: Staged,
    /// Counts what the operator did to the screen.
    acted: u64,
}

// both numbers only grow, so their sum changes whenever either does
fn mark_of(inner: &Inner) -> u64 {
    inner.acted + inner.staged.serial
}

pub struct Hub {
    lib: Arc<Library>,
    live: Mutex<Inner>,
    screen: watch::Sender<Screen>,
}

impl Hub {
    pub fn load(lib: Arc<Library>) -> Result<Hub> {
        // a state from another version, or naming verses now gone, starts as empty
        let saved: Live = lib
            .setting(SETTING)?
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default();
        let (mut live, (screen, held)) = match draw(&lib, None, &saved) {
            Ok(drawn) => (saved, drawn),
            Err(_) => (Live::default(), draw(&lib, None, &Live::default())?),
        };
        // the library may have shrunk since the save
        live.page = screen.page;
        // from the clock, so a projector page open across a restart sees new numbers
        let serial = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let mut staged = Staged { serial, ..Staged::default() };
        if matches!(live.item, Item::Media { .. }) {
            staged.note = "The program was restarted, so this is not on the projector.".into();
        }
        let mut screen = screen;
        screen.media = staged.told(&live);
        Ok(Hub {
            lib,
            live: Mutex::new(Inner {
                live,
                held,
                music: None,
                serial,
                staged,
                acted: 0,
            }),
            screen: watch::Sender::new(screen),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.live.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// On error nothing changes. A failed save is not an error: the screen still changes.
    pub fn apply(&self, command: Command) -> Result<Screen> {
        // held until the screen is sent, so two phones cannot interleave
        self.apply_to(&mut self.lock(), command)
    }

    /// Like [`Hub::apply`], unless the operator has done something since [`Hub::act`] gave `mark`.
    pub fn apply_if(&self, mark: u64, command: Command) -> Result<Option<Screen>> {
        let mut inner = self.lock();
        if mark_of(&inner) != mark {
            return Ok(None);
        }
        self.apply_to(&mut inner, command).map(Some)
    }

    /// The operator did something: a passage still being fetched must not replace it.
    pub fn act(&self) -> u64 {
        let mut inner = self.lock();
        inner.acted += 1;
        mark_of(&inner)
    }

    /// Changes with every [`Hub::act`], command, and new Canva or YouTube request.
    pub fn mark(&self) -> u64 {
        mark_of(&self.lock())
    }

    fn apply_to(&self, inner: &mut Inner, command: Command) -> Result<Screen> {
        inner.acted += 1;
        let mut next = inner.live.clone();
        let interrupts = matches!(command, Command::Show(_) | Command::Blank);
        let fresh = matches!(command, Command::Show(_));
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
        // a Show reads the library anew; the rest keep to what is on screen
        let held = inner.held.as_ref().filter(|_| !fresh);
        let (mut screen, drawn) = draw(&self.lib, held, &next)?;
        if drawn.is_some() {
            inner.held = drawn;
        }
        next.page = screen.page;
        let other_item = next.item != inner.live.item;
        if other_item {
            inner.music = None;
        }
        if interrupts {
            inner.staged.interrupt(other_item);
        }
        inner.live = next;
        screen.music = inner.music.clone();
        screen.media = inner.staged.told(&inner.live);
        // never waits for listeners: each one reads only the latest screen
        self.screen.send_replace(screen.clone());
        // after the send, so a locked database does not hold up this change
        if let Err(e) = self.save(&inner.live) {
            eprintln!("could not save the screen: {e}");
        }
        Ok(screen)
    }

    /// Draws the screen again after a hymn was edited or deleted.
    pub fn refresh(&self) {
        let mut inner = self.lock();
        // anew, so an edit or an imported copy shows; else what is held
        let drawn = draw(&self.lib, None, &inner.live)
            .or_else(|_| draw(&self.lib, inner.held.as_ref(), &inner.live));
        let mut screen = match drawn {
            Ok((screen, held)) => {
                if held.is_some() {
                    inner.held = held;
                }
                screen
            }
            Err(_) => {
                inner.live = Live {
                    blank: inner.live.blank,
                    ..Live::default()
                };
                inner.music = None;
                if let Err(e) = self.save(&inner.live) {
                    eprintln!("could not save the screen: {e}");
                }
                match render(&self.lib, &inner.live) {
                    Ok(screen) => screen,
                    Err(e) => return eprintln!("could not draw the screen: {e}"),
                }
            }
        };
        inner.live.page = screen.page;
        screen.music = inner.music.clone();
        screen.media = inner.staged.told(&inner.live);
        self.screen.send_replace(screen);
    }

    /// Reads how Canva and YouTube stand.
    pub fn peek<T>(&self, read: impl FnOnce(&Live, &Staged) -> T) -> T {
        let inner = self.lock();
        read(&inner.live, &inner.staged)
    }

    /// Changes how Canva and YouTube stand, and with a new media item what is live.
    pub fn stage<T>(&self, change: impl FnOnce(&mut Live, &mut Staged) -> T) -> T {
        let mut inner = self.lock();
        let inner = &mut *inner;
        let before = inner.live.clone();
        let result = change(&mut inner.live, &mut inner.staged);
        let mut screen = self.current();
        if inner.live != before {
            if inner.live.item != before.item {
                inner.music = None;
            }
            match render(&self.lib, &inner.live) {
                Ok(drawn) => screen = drawn,
                Err(e) => eprintln!("could not draw the screen: {e}"),
            }
        }
        screen.music = inner.music.clone();
        screen.media = inner.staged.told(&inner.live);
        self.screen.send_replace(screen);
        if inner.live != before
            && let Err(e) = self.save(&inner.live)
        {
            eprintln!("could not save the screen: {e}");
        }
        result
    }

    fn send_music(&self, inner: &Inner) {
        self.screen
            .send_modify(|screen| screen.music = inner.music.clone());
    }

    /// A Play was asked for. Returns its number, for [`Hub::ready`].
    pub fn prepare(&self, hymn: i64, verses: u32, instrument: Instrument) -> Result<u64> {
        let mut inner = self.lock();
        if inner.live.item != (Item::Hymn { id: hymn }) {
            return Err("show the hymn before playing its music".into());
        }
        inner.serial += 1;
        let serial = inner.serial;
        inner.music = Some(Music {
            hymn,
            verses,
            instrument,
            serial,
            state: State::Preparing,
            note: String::new(),
            file: PathBuf::new(),
            heard: Instant::now(),
        });
        self.send_music(&inner);
        Ok(serial)
    }

    /// Changes the music numbered `serial`, if it is still wanted.
    fn music(&self, serial: u64, change: impl FnOnce(&mut Music)) {
        let mut inner = self.lock();
        let Some(music) = &mut inner.music else {
            return;
        };
        if music.serial != serial || music.state == State::Stopped {
            return;
        }
        let before = (music.state, music.note.clone());
        music.heard = Instant::now();
        change(music);
        if (music.state, &music.note) != (before.0, &before.1) {
            self.send_music(&inner);
        }
    }

    /// Whether the music numbered `serial` is still waited for.
    pub fn wanted(&self, serial: u64) -> bool {
        let inner = self.lock();
        let music = inner.music.as_ref();
        music.is_some_and(|m| m.serial == serial && m.state != State::Stopped)
    }

    /// The rendered file, or the sentence that says why there is none.
    pub fn ready(&self, serial: u64, file: std::result::Result<PathBuf, String>) {
        self.music(serial, |music| match file {
            Ok(file) => (music.state, music.file) = (State::Starting, file),
            Err(why) => (music.state, music.note) = (State::Stopped, why),
        });
    }

    pub fn stop(&self) {
        let mut inner = self.lock();
        if let Some(music) = &mut inner.music {
            music.state = State::Stopped;
            music.note.clear();
            self.send_music(&inner);
        }
    }

    pub fn report(&self, serial: u64, report: Report) {
        self.music(serial, |music| {
            if music.state == State::Preparing {
                return;
            }
            let (state, note) = match report {
                Report::Playing => (State::Playing, ""),
                Report::Ended => (State::Stopped, ""),
                Report::Refused => (
                    State::Stopped,
                    "The projector's browser would not play. Click the projector screen \
                     once, then press Play again.",
                ),
                Report::Reloaded => (
                    State::Stopped,
                    "The music stopped because the projector page was opened again.",
                ),
            };
            music.state = state;
            music.note = note.into();
        });
    }

    /// Stops music the projector has been silent about for `limit`. False once there is
    /// nothing left to watch.
    pub fn watch(&self, serial: u64, limit: Duration) -> bool {
        let mut inner = self.lock();
        let Some(music) = &mut inner.music else {
            return false;
        };
        if music.serial != serial || music.state == State::Stopped {
            return false;
        }
        if music.state == State::Preparing || music.heard.elapsed() < limit {
            return true;
        }
        music.state = State::Stopped;
        music.note = "Nothing is being heard from the projector. Is it open?".into();
        self.send_music(&inner);
        false
    }

    /// The file the projector may fetch: only that of the music asked for now.
    pub fn music_file(&self, hymn: i64, verses: u32, instrument: Instrument) -> Option<PathBuf> {
        let inner = self.lock();
        let music = inner.music.as_ref()?;
        let wanted = (hymn, verses, instrument);
        (matches!(music.state, State::Starting | State::Playing)
            && (music.hymn, music.verses, music.instrument) == wanted)
            .then(|| music.file.clone())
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
    use std::time::Duration;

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

    fn song(lib: &Library, title: &str, lyrics: &str) -> i64 {
        let hymn = crate::hymns::Hymn {
            number: Some(7),
            title: title.into(),
            lyrics: lyrics.into(),
            ..Default::default()
        };
        lib.with(|db| crate::hymns::save(db, &hymn)).unwrap()
    }

    fn lines(n: usize) -> String {
        (1..=n).map(|i| format!("[G]line {i}\n")).collect()
    }

    fn hymn_hub(lyrics: &str) -> (tempfile::TempDir, Arc<Library>, Hub, i64) {
        let (dir, lib) = library(&[10]);
        let id = song(&lib, "Joyful", lyrics);
        let hub = Hub::load(lib.clone()).unwrap();
        hub.apply(Command::Show(Item::Hymn { id })).unwrap();
        (dir, lib, hub, id)
    }

    const REFRAINED: &str = "1. one\n\nRefrain:\nsing\n\n2. two";

    #[test]
    fn hymn_pages_are_its_sections() {
        let (_dir, _lib, hub, id) = hymn_hub(REFRAINED);
        let mut screen = hub.current();
        for (note, line, section) in [
            ("stanza 1 of 2", "one", 0),
            ("refrain", "sing", 1),
            ("stanza 2 of 2", "two", 2),
            ("refrain", "sing", 3),
        ] {
            assert_eq!(screen.kind, "hymn");
            assert_eq!(screen.title, "Joyful");
            assert_eq!((screen.note.as_str(), screen.pages), (note, 4));
            assert_eq!(screen.lines, [line]);
            let song = screen.song.as_ref().unwrap();
            assert_eq!((song.id, song.section, song.stanzas), (id, section, 2));
            assert_eq!(song.sections.len(), 4);
            screen = hub.apply(Command::Next).unwrap();
        }
    }

    #[test]
    fn a_section_over_eight_lines_is_split_in_half() {
        let (_dir, _lib, hub, _) = hymn_hub(&format!("1. {}\n\n2. {}", lines(8), lines(9)));
        let mut screen = hub.current();
        assert_eq!((screen.pages, screen.lines.len()), (3, 8));
        assert_eq!(screen.lines[0], "line 1", "chords are not on the projector");
        for count in [5, 4] {
            screen = hub.apply(Command::Next).unwrap();
            assert_eq!(screen.lines.len(), count);
            assert_eq!(screen.note, "stanza 2 of 2");
            assert_eq!(screen.song.as_ref().unwrap().section, 1);
        }
        let (_dir, _lib, hub, _) = hymn_hub(&lines(40));
        assert!(hub.current().pages >= 5);
        assert!(hub.current().lines.len() <= 8);
    }

    #[test]
    fn a_section_without_words_takes_no_screen() {
        let (_dir, lib, hub, _) = hymn_hub("1. one\n\nRefrain:\n\n2. two");
        let mut screen = hub.current();
        for (note, line) in [("stanza 1 of 2", "one"), ("stanza 2 of 2", "two")] {
            assert_eq!((screen.note.as_str(), screen.pages), (note, 2));
            assert_eq!(screen.lines, [line]);
            screen = hub.apply(Command::Next).unwrap();
        }
        // the words after a blank line are not lost
        let id = song(&lib, "Apart", "Refrain:\n\nsing");
        let screen = hub.apply(Command::Show(Item::Hymn { id })).unwrap();
        assert_eq!((screen.pages, screen.lines), (1, vec!["sing".to_string()]));
        // and a song of labels only is refused, leaving what was on screen
        let id = song(&lib, "Nothing", "Refrain:");
        let error = hub.apply(Command::Show(Item::Hymn { id })).unwrap_err();
        assert!(error.to_string().contains("no words"), "{error}");
        assert_eq!(hub.current().title, "Apart");
    }

    #[test]
    fn a_passage_screen_has_no_hymn_fields() {
        let (_dir, _lib, hub) = two_pages();
        let text = json(&hub.current());
        for key in ["\"lines\"", "\"note\"", "\"song\"", "\"music\""] {
            assert!(!text.contains(key), "{key} in {text}");
        }
    }

    #[test]
    fn music_stops_for_another_item_only() {
        let (_dir, _lib, hub, id) = hymn_hub(REFRAINED);
        let serial = hub.prepare(id, 2, Instrument::Organ).unwrap();
        let state = || hub.current().music.unwrap().state;
        assert_eq!(state(), State::Preparing);
        assert!(hub.music_file(id, 2, Instrument::Organ).is_none());
        hub.ready(serial, Ok("a.wav".into()));
        assert_eq!(state(), State::Starting);
        assert!(hub.music_file(id, 2, Instrument::Organ).is_some());
        assert!(hub.music_file(id, 3, Instrument::Organ).is_none());
        assert!(hub.music_file(id, 2, Instrument::Piano).is_none());
        hub.report(serial, Report::Playing);
        assert_eq!(state(), State::Playing);
        for command in [Command::Next, Command::Back, Command::Blank] {
            hub.apply(command).unwrap();
            assert_eq!(state(), State::Playing);
        }
        hub.apply(Command::Show(Item::Hymn { id })).unwrap();
        assert_eq!(state(), State::Playing, "the same hymn again");
        let screen = hub.apply(show(1, 1, &["KJV"])).unwrap();
        assert!(screen.music.is_none());
        assert!(hub.music_file(id, 2, Instrument::Organ).is_none());
        // a render that finishes late must not start anything
        hub.ready(serial, Ok("a.wav".into()));
        assert!(hub.current().music.is_none());
        assert!(
            hub.prepare(id, 2, Instrument::Organ).is_err(),
            "not on screen"
        );
    }

    #[test]
    fn music_that_is_not_heard_from_is_stopped() {
        let (_dir, _lib, hub, id) = hymn_hub(REFRAINED);
        let serial = hub.prepare(id, 1, Instrument::Piano).unwrap();
        hub.ready(serial, Ok("a.wav".into()));
        assert!(hub.watch(serial, Duration::from_secs(60)));
        hub.report(serial + 1, Report::Playing);
        assert_eq!(hub.current().music.unwrap().state, State::Starting);
        assert!(!hub.watch(serial, Duration::ZERO));
        let music = hub.current().music.unwrap();
        assert_eq!(music.state, State::Stopped);
        assert!(music.note.contains("projector"), "{}", music.note);
        // and a late report does not bring it back
        hub.report(serial, Report::Playing);
        assert_eq!(hub.current().music.unwrap().state, State::Stopped);
    }

    #[test]
    fn restart_restores_the_hymn_but_no_music_and_edits_refresh() {
        let (_dir, lib, hub, id) = hymn_hub(REFRAINED);
        let serial = hub.prepare(id, 1, Instrument::Piano).unwrap();
        hub.ready(serial, Ok("a.wav".into()));
        hub.apply(Command::Next).unwrap();
        assert!(!lib.setting("live").unwrap().unwrap().contains("music"));
        let again = Hub::load(lib.clone()).unwrap().current();
        assert_eq!((again.kind.as_str(), again.page), ("hymn", 1));
        assert!(again.music.is_none());

        song(&lib, "Other", "1. x");
        lib.with(|db| {
            let mut hymn = crate::hymns::get(db, id)?.unwrap();
            hymn.title = "Renamed".into();
            crate::hymns::save(db, &hymn)
        })
        .unwrap();
        hub.refresh();
        assert_eq!(hub.current().title, "Renamed");
        assert!(hub.current().music.is_some());
        lib.with(|db| crate::hymns::delete(db, id)).unwrap();
        hub.refresh();
        assert_eq!(hub.current().kind, "empty");
        assert!(hub.current().music.is_none());
        assert_eq!(Hub::load(lib).unwrap().current().kind, "empty");
    }

    #[test]
    fn a_long_definition_is_walked_in_parts() {
        let (_dir, lib) = library(&[20]);
        let meaning = format!("first\n{}\nlast", "word ".repeat(300));
        lib.with(|db| {
            db.execute(
                "INSERT INTO definitions VALUES ('H0001', 'אָב', 'av', 'father', ?1)",
                [&meaning],
            )?;
            // only Greek meanings live in `definitions`; an empty one takes Strong's
            db.execute(
                "INSERT INTO definitions VALUES ('G0025', 'ἀγαπάω', 'agapaō', 'to love', 'short')",
                [],
            )?;
            Ok(())
        })
        .unwrap();
        let hub = Hub::load(lib.clone()).unwrap();
        let show = |strongs: &str| {
            Command::Show(Item::Definition {
                strongs: strongs.into(),
            })
        };
        let mut screen = hub.apply(show("H0001")).unwrap();
        assert_eq!(screen.kind, "definition");
        assert_eq!(screen.title, "father · H0001");
        let word = screen.word.clone().unwrap();
        assert!(word.hebrew && word.lemma == "אָב");
        assert!(screen.pages > 2);
        assert_eq!(screen.note, format!("part 1 of {}", screen.pages));
        let mut all = screen.lines.clone();
        for _ in 1..screen.pages {
            assert!(
                screen
                    .lines
                    .iter()
                    .map(|l| l.chars().count())
                    .sum::<usize>()
                    <= DEFINITION_CHARS + LINE_CHARS
            );
            screen = hub.apply(Command::Next).unwrap();
            all.extend(screen.lines.clone());
        }
        // nothing lost, nothing twice
        let text = |s: &str| s.split_whitespace().map(str::to_string).collect::<Vec<_>>();
        assert_eq!(text(&all.join(" ")), text(&meaning));
        assert_eq!(hub.apply(Command::Back).unwrap().page, screen.page - 1);
        // it survives a restart
        assert_eq!(Hub::load(lib).unwrap().current().kind, "definition");

        let short = hub.apply(show("G0025")).unwrap();
        assert_eq!((short.pages, short.note.as_str()), (1, ""));
        assert!(!short.word.unwrap().hebrew);
        assert!(hub.apply(show("G9999")).is_err());
    }
}
