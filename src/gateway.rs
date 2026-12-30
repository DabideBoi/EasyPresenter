//! The one way to Bible Gateway: one request at a time, well apart. A Show goes first, then the
//! newest preview still looked at, then what was asked to be saved ahead.

use crate::library::Library;
use crate::live::{Command, Hub, Item};
use crate::reference::Passage;
use crate::saved;
use crate::server::Fetch;
use crate::stage::Stage;
use crate::Result;
use serde::Serialize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

/// A translation and a passage.
pub type Key = (String, Passage);

/// The setting that holds what is to be saved ahead.
const AHEAD: &str = "saved_ahead";
/// A preview its phone has not asked about for this long is not fetched.
const ABANDONED: Duration = Duration::from_secs(4);
/// After a failed request, how long saving ahead rests.
const RETRY: Duration = Duration::from_secs(300);
/// Outcomes remembered for phones still to ask.
const REMEMBERED: usize = 32;

/// How a passage asked for stands.
#[derive(Serialize, Clone, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Waiting { ticket: u64, seconds: u64 },
    /// It is on the projector.
    Shown(bool),
    /// A preview's passage is saved: ask for the preview again.
    Ready(bool),
    Unsaved { translation: String, sentence: String },
    /// Given up, because something else was asked for.
    Dropped(String),
}

struct Wish {
    ticket: u64,
    passage: Passage,
    translations: Vec<String>,
    /// Of a Show: [`Hub::mark`] when it was asked.
    mark: u64,
    /// Of a preview: when its phone last asked.
    asked: Instant,
}

#[derive(Default)]
struct State {
    show: Option<Wish>,
    /// Oldest first.
    previews: Vec<Wish>,
    done: Vec<(u64, Status)>,
    tickets: u64,
    /// When the last request ended.
    last: Option<Instant>,
    /// Saved ahead without success: over the limit, or a page that could not be read.
    tried: Vec<Key>,
    ahead_after: Option<Instant>,
}

impl State {
    fn finish(&mut self, ticket: u64, status: Status) {
        self.done.push((ticket, status));
        if self.done.len() > REMEMBERED {
            self.done.remove(0);
        }
    }
}

enum Step {
    /// A passage went on the projector: the browser's tabs must follow.
    Follow,
    Fetch(Key),
    Sleep(Duration),
}

pub struct Gateway {
    lib: Arc<Library>,
    hub: Arc<Hub>,
    fetch: Fetch,
    pause: Duration,
    state: Mutex<State>,
    wake: Notify,
    started: AtomicBool,
}

fn is_saved(translation: &str) -> bool {
    saved::TRANSLATIONS.contains(&translation)
}

impl Gateway {
    pub fn new(lib: Arc<Library>, hub: Arc<Hub>, fetch: Fetch, pause: Duration) -> Arc<Gateway> {
        Arc::new(Gateway {
            lib,
            hub,
            fetch,
            pause,
            state: Mutex::default(),
            wake: Notify::new(),
            started: AtomicBool::new(false),
        })
    }

    /// Starts the worker, once, if called where there is a runtime.
    pub fn start(self: &Arc<Self>, stage: &Arc<Stage>) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if !self.started.swap(true, Ordering::SeqCst) {
            runtime.spawn(self.clone().work(stage.clone()));
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The first translation that does not have the passage yet, and what to fetch for it.
    pub fn missing(&self, passage: &Passage, translations: &[String]) -> Result<Option<Key>> {
        if !translations.iter().any(|t| is_saved(t)) {
            return Ok(None);
        }
        // nothing to send for, and nothing that could ever arrive
        if passage.start > passage.end || self.lib.verses("KJV", passage)?.is_empty() {
            return Err("there are no verses in that passage".into());
        }
        let wide = self.lib.widened(passage, translations)?;
        for t in translations.iter().filter(|t| is_saved(t)) {
            if self.lib.verses(t, &wide)?.is_empty() {
                return Ok(Some((t.clone(), wide)));
            }
        }
        Ok(None)
    }

    fn ask(&self, passage: Passage, translations: Vec<String>, show: bool) -> u64 {
        // a Show counts as doing something, so an older one is not shown after it
        let mark = if show { self.hub.act() } else { 0 };
        let mut state = self.lock();
        state.tickets += 1;
        let ticket = state.tickets;
        let wish = Wish { ticket, passage, translations, mark, asked: Instant::now() };
        if !show {
            state.previews.push(wish);
        } else if let Some(old) = state.show.replace(wish) {
            state.finish(old.ticket, something_else());
        }
        drop(state);
        self.wake.notify_one();
        ticket
    }

    /// Fetches what is missing, then shows the passage unless something else was done meanwhile.
    pub fn show(&self, passage: Passage, translations: Vec<String>) -> u64 {
        self.ask(passage, translations, true)
    }

    /// Fetches what is missing for as long as [`Gateway::status`] is asked for it.
    pub fn preview(&self, passage: Passage, translations: Vec<String>) -> u64 {
        self.ask(passage, translations, false)
    }

    pub fn status(&self, ticket: u64) -> Status {
        let mark = self.hub.mark();
        let mut state = self.lock();
        if let Some((_, status)) = state.done.iter().find(|d| d.0 == ticket) {
            return status.clone();
        }
        let left = state.last.map_or(Duration::ZERO, |l| self.pause.saturating_sub(l.elapsed()));
        let seconds = left.as_secs() + u64::from(left.subsec_nanos() > 0);
        if state.show.as_ref().is_some_and(|w| w.ticket == ticket) {
            // said at once, though the worker may be busy with a request
            if state.show.as_ref().is_some_and(|w| w.mark != mark) {
                state.show = None;
                state.finish(ticket, something_else());
                return something_else();
            }
            return Status::Waiting { ticket, seconds };
        }
        if let Some(wish) = state.previews.iter_mut().find(|w| w.ticket == ticket) {
            wish.asked = Instant::now();
            return Status::Waiting { ticket, seconds };
        }
        Status::Dropped("Not fetched. Tap the passage again.".into())
    }

    // ── Saving ahead ──

    fn list(&self) -> Result<Vec<Key>> {
        let json = self.lib.setting(AHEAD)?;
        Ok(json.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default())
    }

    /// The whole of what is coming up: fetched in the background, in this order, and not removed
    /// to make room while it is listed. Replaces the list given before.
    pub fn save_ahead(&self, passages: &[Key]) -> Result<()> {
        self.lib.set_setting(AHEAD, &serde_json::to_string(passages)?)?;
        let mut state = self.lock();
        state.tried.clear();
        state.ahead_after = None;
        drop(state);
        self.wake.notify_one();
        Ok(())
    }

    /// Each passage saved ahead, and whether it is ready offline.
    pub fn ahead(&self) -> Result<Vec<(Key, bool)>> {
        let mut list = Vec::new();
        for (translation, passage) in self.list()? {
            let ready = !self.lib.verses(&translation, &passage)?.is_empty();
            list.push(((translation, passage), ready));
        }
        Ok(list)
    }

    // ── The worker ──

    async fn work(self: Arc<Self>, stage: Arc<Stage>) {
        loop {
            let gateway = self.clone();
            let step = match tokio::task::spawn_blocking(move || gateway.step()).await {
                Ok(Ok(step)) => step,
                other => {
                    eprintln!("saved translations: {other:?}", other = other.map(|r| r.map(|_| ())));
                    Step::Sleep(Duration::from_secs(5))
                }
            };
            match step {
                Step::Follow => stage.follow().await,
                Step::Sleep(time) => {
                    let _ = tokio::time::timeout(time, self.wake.notified()).await;
                }
                Step::Fetch(key) => {
                    let gateway = self.clone();
                    if let Err(e) = tokio::task::spawn_blocking(move || gateway.get(key)).await {
                        eprintln!("saved translations: {e}");
                    }
                }
            }
        }
    }

    /// Settles what can be settled, and says what to do next.
    fn step(&self) -> Result<Step> {
        let mark = self.hub.mark();
        let mut state = self.lock();
        let mut next = None;
        if let Some(wish) = state.show.take() {
            if wish.mark != mark {
                state.finish(wish.ticket, something_else());
            } else if let Some(key) = self.missing(&wish.passage, &wish.translations)? {
                next = Some(key);
                state.show = Some(wish);
            } else {
                let item = Item::Passage {
                    passage: wish.passage,
                    translations: wish.translations,
                };
                let shown = self.hub.apply_if(wish.mark, Command::Show(item))?.is_some();
                let status = if shown { Status::Shown(true) } else { something_else() };
                state.finish(wish.ticket, status);
                return Ok(Step::Follow);
            }
        }
        for wish in std::mem::take(&mut state.previews).into_iter().rev() {
            if wish.asked.elapsed() > ABANDONED {
                let why = "Not fetched. Tap the passage again.";
                state.finish(wish.ticket, Status::Dropped(why.into()));
            } else if let Some(key) = self.missing(&wish.passage, &wish.translations)? {
                next = next.or(Some(key));
                state.previews.insert(0, wish);
            } else {
                state.finish(wish.ticket, Status::Ready(true));
            }
        }
        if next.is_none() && state.ahead_after.is_none_or(|at| at <= Instant::now()) {
            for key in self.list()? {
                if is_saved(&key.0)
                    && !state.tried.contains(&key)
                    && self.lib.verses(&key.0, &key.1)?.is_empty()
                {
                    next = Some(key);
                    break;
                }
            }
        }
        let Some(key) = next else {
            return Ok(Step::Sleep(Duration::from_secs(1)));
        };
        let left = state.last.map_or(Duration::ZERO, |l| self.pause.saturating_sub(l.elapsed()));
        // chosen again after the wait, so a later Show can go before this
        if !left.is_zero() {
            return Ok(Step::Sleep(left.min(Duration::from_secs(1))));
        }
        Ok(Step::Fetch(key))
    }

    /// One request, saved as far as the limits allow.
    fn get(&self, key: Key) {
        let (translation, passage) = &key;
        let passage = self.lib.clamped(passage).unwrap_or(*passage);
        let page = (self.fetch)(&saved::url(translation, &passage));
        self.lock().last = Some(Instant::now());
        let mut offline = false;
        let done = match page {
            // still not there afterwards would mean asking for ever
            Ok(page) => self.save(translation, &passage, &page).and_then(|()| {
                match self.lib.verses(translation, &passage) {
                    Ok(verses) if !verses.is_empty() => Ok(()),
                    _ => Err(format!("The {translation} passage could not be kept.")),
                }
            }),
            Err(e) => {
                offline = true;
                eprintln!("Bible Gateway: {e}");
                let status = match e.downcast_ref::<ureq::Error>() {
                    Some(ureq::Error::StatusCode(code)) => {
                        format!("Bible Gateway answered with error {code}. ")
                    }
                    _ => String::new(),
                };
                Err(format!("{status}This passage isn't saved in {translation}."))
            }
        };
        let mut state = self.lock();
        state.ahead_after = offline.then(|| Instant::now() + RETRY);
        // saved ahead: a page that cannot be read or kept is not asked for again and again
        if !offline {
            state.tried.push(key.clone());
        }
        let Err(why) = done else {
            return;
        };
        let status = Status::Unsaved {
            translation: translation.clone(),
            sentence: format!("{why} Show it in KJV or ADB1905?"),
        };
        let wants = |w: &Wish| {
            (w.passage.book, w.passage.chapter) == (key.1.book, key.1.chapter)
                && w.passage.start <= key.1.end
                && key.1.start <= w.passage.end
                && w.translations.contains(translation)
        };
        let mut failed: Vec<u64> = state.show.take_if(|w| wants(w)).map(|w| w.ticket).into_iter().collect();
        failed.extend(state.previews.iter().filter(|w| wants(w)).map(|w| w.ticket));
        state.previews.retain(|w| !wants(w));
        for ticket in failed {
            state.finish(ticket, status.clone());
        }
    }

    /// The error is a sentence for the control page.
    fn save(&self, translation: &str, passage: &Passage, page: &[u8]) -> std::result::Result<(), String> {
        let sentence = |e: Box<dyn std::error::Error + Send + Sync>| {
            eprintln!("Bible Gateway: {e}");
            let text = e.to_string();
            let mut rest = text.chars();
            let first = rest.next().map(|c| c.to_ascii_uppercase());
            format!("{}{}.", first.unwrap_or_default(), rest.as_str())
        };
        let verses = saved::parse_page(&String::from_utf8_lossy(page), translation, passage)
            .map_err(sentence)?;
        let mut keep = self.list().map_err(sentence)?;
        // what is on the projector stays, so NEXT and BACK still have it
        keep.extend(self.hub.peek(|live, _| match &live.item {
            Item::Passage { passage, translations } => {
                translations.iter().map(|t| (t.clone(), *passage)).collect()
            }
            _ => Vec::new(),
        }));
        self.lib
            .keep_fetched(translation, passage, &verses, &keep)
            .map_err(sentence)
    }
}

fn something_else() -> Status {
    Status::Dropped("Not shown: something else was chosen meanwhile.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::import_bible;

    fn john(verse: u16) -> Passage {
        Passage { book: 43, chapter: 3, start: verse, end: verse }
    }

    fn library(dir: &std::path::Path) -> Arc<Library> {
        let lib = Arc::new(Library::open(&dir.join("library.db")).unwrap());
        let verses: Vec<_> = (1..=36)
            .map(|v| serde_json::json!({"verse": v, "text": "x"}))
            .collect();
        let json = serde_json::json!({"books": [{"name": "John",
            "chapters": [{"chapter": 3, "verses": verses}]}]});
        if lib.verse_count("KJV").unwrap() == 0 {
            import_bible(&lib, "KJV", &json.to_string()).unwrap();
        }
        lib
    }

    type Calls = Arc<Mutex<Vec<Instant>>>;

    /// Answers any ESV verse of John 3 with invented words, or fails while `offline`.
    fn gateway(lib: &Arc<Library>, pause: Duration, offline: bool) -> (Arc<Gateway>, Calls) {
        let calls = Calls::default();
        let seen = calls.clone();
        let fetch: Fetch = Arc::new(move |url: &str| {
            seen.lock().unwrap().push(Instant::now());
            if offline {
                return Err("no network".into());
            }
            let verse = url.split("%3A").nth(1).unwrap().split('&').next().unwrap();
            Ok(format!(
                "<div class=\"version-ESV\"><span class=\"text John-3-{verse}\">made up</span></div>"
            )
            .into_bytes())
        });
        let hub = Arc::new(Hub::load(lib.clone()).unwrap());
        let gateway = Gateway::new(lib.clone(), hub.clone(), fetch, pause);
        gateway.start(&Stage::new(hub, None, Duration::ZERO));
        (gateway, calls)
    }

    async fn until(mut done: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(8);
        while !done() {
            assert!(Instant::now() < end, "never happened");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn ready(gateway: &Gateway) -> Vec<bool> {
        gateway.ahead().unwrap().into_iter().map(|a| a.1).collect()
    }

    fn wanted() -> Vec<Key> {
        let esv = |v| ("ESV".to_string(), john(v));
        vec![esv(1), esv(2), ("KJV".to_string(), john(3))]
    }

    #[tokio::test]
    async fn saves_ahead_well_apart_and_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let lib = library(dir.path());
        {
            // offline: listed, and needing internet
            let (first, calls) = gateway(&lib, Duration::from_millis(100), true);
            first.save_ahead(&wanted()).unwrap();
            until(|| calls.lock().unwrap().len() == 1).await;
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert_eq!(calls.lock().unwrap().len(), 1, "a failure rests, it is not repeated");
            assert_eq!(ready(&first), [false, false, true]);
        }
        // a new start resumes by itself
        let pause = Duration::from_millis(200);
        let (again, calls) = gateway(&lib, pause, false);
        until(|| ready(&again) == [true, true, true]).await;
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert!(calls[1] - calls[0] >= pause);
    }

    #[tokio::test]
    async fn what_is_saved_ahead_is_not_removed_to_make_room() {
        let dir = tempfile::tempdir().unwrap();
        let lib = library(dir.path());
        lib.with(|db| {
            // 250 verses of another book fill the translation, verse 1 the oldest
            for v in 1..=250 {
                db.execute("INSERT INTO saved_verse VALUES ('ESV', 19, 119, ?1, ?1, 'old', ?1)", [v])?;
            }
            Ok(())
        })
        .unwrap();
        let kept = ("ESV".to_string(), Passage { book: 19, chapter: 119, start: 1, end: 1 });
        let (gateway, _) = gateway(&lib, Duration::ZERO, false);
        gateway.save_ahead(&[kept.clone(), ("ESV".to_string(), john(1))]).unwrap();
        until(|| ready(&gateway) == [true, true]).await;
        assert!(lib.verses("ESV", &Passage { start: 2, end: 2, ..kept.1 }).unwrap().is_empty());
    }
}
