//! The one way to Bible Gateway: one request at a time, well apart. A Show goes first, then the
//! newest preview still looked at, then what is in the queue.

use crate::library::Library;
use crate::live::{Command, Hub, Item};
use crate::plan;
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

/// A preview its phone has not asked about for this long is not fetched.
const ABANDONED: Duration = Duration::from_secs(4);
/// How long saving ahead rests when Bible Gateway could not be reached.
const RETRY: Duration = Duration::from_secs(60);
/// And after a refusal or a check page.
const REFUSED: Duration = Duration::from_secs(300);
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
    /// Of a Show: the queue entry it was pressed on, or 0.
    queued: i64,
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
    /// Fetched and still not stored: over the limit, or a page that could not be read.
    tried: Vec<Key>,
    ahead_after: Option<Instant>,
    /// The rest is for a refusal or a check page.
    refused: bool,
    /// The queue was looked through and nothing is left to save: not again before a change.
    looked: bool,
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
            // as if one had just ended: they stay apart over a restart too
            state: Mutex::new(State {
                last: Some(Instant::now()),
                ..State::default()
            }),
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

    /// Whether the queue entry a Show was pressed on has been removed.
    fn removed(&self, queued: i64) -> bool {
        queued != 0
            && self
                .lib
                .with(|db| plan::list(db))
                .is_ok_and(|list| list.iter().all(|e| e.id != queued))
    }

    /// `mark`: of a Show, what [`Hub::act`] gave when its button was pressed; None for a preview.
    fn ask(&self, passage: Passage, translations: Vec<String>, mark: Option<u64>, queued: i64) -> u64 {
        let mut state = self.lock();
        state.tickets += 1;
        let ticket = state.tickets;
        let show = mark.is_some();
        let wish = Wish { ticket, passage, translations, mark: mark.unwrap_or(0), queued, asked: Instant::now() };
        if !show {
            state.previews.push(wish);
        } else if wish.mark != self.hub.mark() {
            // a later press got here first
            state.finish(ticket, something_else());
        } else if self.removed(queued) {
            state.finish(ticket, taken_off());
        } else if let Some(old) = state.show.replace(wish) {
            state.finish(old.ticket, something_else());
        }
        drop(state);
        self.wake.notify_one();
        ticket
    }

    /// Fetches what is missing, then shows the passage unless something else was done meanwhile.
    pub fn show(&self, passage: Passage, translations: Vec<String>, queued: i64, mark: u64) -> u64 {
        self.ask(passage, translations, Some(mark), queued)
    }

    /// Fetches what is missing for as long as [`Gateway::status`] is asked for it.
    pub fn preview(&self, passage: Passage, translations: Vec<String>) -> u64 {
        self.ask(passage, translations, None, 0)
    }

    pub fn status(&self, ticket: u64) -> Status {
        let mark = self.hub.mark();
        let mut state = self.lock();
        if let Some((_, status)) = state.done.iter().find(|d| d.0 == ticket) {
            return status.clone();
        }
        let left = state.last.map_or(Duration::ZERO, |l| self.pause.saturating_sub(l.elapsed()));
        let whole = |time: Duration| time.as_secs() + u64::from(time.subsec_nanos() > 0);
        // one pause more for every request that goes before this one
        let after = |requests: usize| whole(left + self.pause * requests as u32);
        if state.show.as_ref().is_some_and(|w| w.ticket == ticket) {
            // said at once, though the worker may be busy with a request
            if state.show.as_ref().is_some_and(|w| w.mark != mark) {
                state.show = None;
                state.finish(ticket, something_else());
                return something_else();
            }
            return Status::Waiting { ticket, seconds: after(0) };
        }
        let show = usize::from(state.show.is_some());
        let newer = state.previews.iter().rev().position(|w| w.ticket == ticket);
        if let Some(newer) = newer
            && let Some(wish) = state.previews.iter_mut().find(|w| w.ticket == ticket)
        {
            wish.asked = Instant::now();
            return Status::Waiting { ticket, seconds: after(show + newer) };
        }
        Status::Dropped("Not fetched. Tap the passage again.".into())
    }

    // ── Saving ahead ──

    /// What is saved ahead, and never removed to make room: the passages of the queue, in its
    /// order, each in its translations.
    fn list(&self) -> Result<Vec<Key>> {
        let mut list = Vec::new();
        for entry in self.lib.with(|db| plan::list(db))? {
            if let Some(Item::Passage {
                passage,
                translations,
            }) = entry.item
            {
                let wide = self.lib.widened_stored(&passage, &translations)?;
                list.extend(translations.into_iter().map(|t| (t, wide)));
            }
        }
        Ok(list)
    }

    /// Whether a queued passage can be shown offline, by the database alone.
    pub fn ready_offline(&self, passage: &Passage, translations: &[String]) -> Result<bool> {
        let wide = self.lib.widened_stored(passage, translations)?;
        for t in translations.iter().filter(|t| is_saved(t)) {
            if !self.lib.ready(t, &wide)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The queue's list changed; `removed`: something was taken off it.
    pub fn queue_changed(&self, removed: bool) {
        let mut state = self.lock();
        if removed {
            // what did not fit may fit now
            state.tried.clear();
            if let Some(wish) = state.show.take_if(|w| self.removed(w.queued)) {
                state.finish(wish.ticket, taken_off());
            }
        }
        // a site that refused is left alone for the whole rest
        if !state.refused {
            state.ahead_after = None;
        }
        state.looked = false;
        drop(state);
        self.wake.notify_one();
    }

    /// Saved verses changed other than by a fetch.
    pub fn verses_changed(&self) {
        self.lock().looked = false;
        self.wake.notify_one();
    }

    /// Why nothing is being saved ahead just now, as a line for the queue.
    pub fn resting(&self) -> Option<&'static str> {
        let state = self.lock();
        state.ahead_after.filter(|at| *at > Instant::now())?;
        Some(if state.refused {
            "Bible Gateway would not send the passage. Trying again in a few minutes."
        } else {
            "Could not reach Bible Gateway. Trying again soon."
        })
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
            } else {
                match self.missing(&wish.passage, &wish.translations) {
                    Ok(Some(key)) => {
                        next = Some(key);
                        state.show = Some(wish);
                    }
                    Ok(None) => {
                        let item = Item::Passage {
                            passage: wish.passage,
                            translations: wish.translations,
                        };
                        let status = match self.hub.apply_if(wish.mark, Command::Show(item), wish.queued) {
                            Ok(Some(_)) => Status::Shown(true),
                            Ok(None) => something_else(),
                            Err(e) => Status::Dropped(sentence(e)),
                        };
                        state.finish(wish.ticket, status);
                        return Ok(Step::Follow);
                    }
                    Err(e) => state.finish(wish.ticket, Status::Dropped(sentence(e))),
                }
            }
        }
        for wish in std::mem::take(&mut state.previews).into_iter().rev() {
            if wish.asked.elapsed() > ABANDONED {
                let why = "Not fetched. Tap the passage again.";
                state.finish(wish.ticket, Status::Dropped(why.into()));
            } else {
                match self.missing(&wish.passage, &wish.translations) {
                    Ok(Some(key)) => {
                        next = next.or(Some(key));
                        state.previews.insert(0, wish);
                    }
                    Ok(None) => state.finish(wish.ticket, Status::Ready(true)),
                    Err(e) => state.finish(wish.ticket, Status::Dropped(sentence(e))),
                }
            }
        }
        if state.ahead_after.is_some_and(|at| at <= Instant::now()) {
            state.ahead_after = None;
            state.looked = false;
            self.hub.queue_changed();
        }
        if next.is_none() && state.ahead_after.is_none() && !state.looked {
            for key in self.list()? {
                if is_saved(&key.0)
                    && !state.tried.contains(&key)
                    && !self.lib.ready(&key.0, &key.1)?
                {
                    next = Some(key);
                    break;
                }
            }
            state.looked = next.is_none();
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
        let mut passage = self.lib.clamped(passage).unwrap_or(*passage);
        // the verse before is asked for too: a page with nothing on it proves nothing
        while passage.start > 1
            && (passage.start..=passage.end)
                .all(|n| saved::may_leave_out(passage.book, passage.chapter, n))
        {
            passage.start -= 1;
        }
        let page = (self.fetch)(&saved::url(translation, &passage));
        self.lock().last = Some(Instant::now());
        // no network, a refusal or a check page: saving ahead rests
        let rest;
        let mut refused = true;
        let done = match page {
            // still not there afterwards would mean asking for ever
            Ok(page) => {
                rest = !saved::has_passage(&String::from_utf8_lossy(&page), translation);
                self.save(translation, &passage, &page).and_then(|()| {
                    // what `missing` looks for, so what is not found here is not asked for again
                    match self.lib.verses(translation, &key.1) {
                        Ok(verses) if !verses.is_empty() => Ok(()),
                        _ => Err(format!("The {translation} passage could not be kept.")),
                    }
                })
            }
            Err(e) => {
                rest = true;
                refused = matches!(e.downcast_ref(), Some(ureq::Error::StatusCode(_)));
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
        let stored = self.lib.ready(translation, &key.1).unwrap_or(false);
        let mut state = self.lock();
        // nor does a lost network, after the operator's own try, shorten that
        let held = rest && !refused && state.refused && state.ahead_after.is_some_and(|at| at > Instant::now());
        if !held {
            state.refused = refused;
            state.ahead_after = rest.then(|| Instant::now() + if refused { REFUSED } else { RETRY });
        }
        state.looked = false;
        // the queue's rows may be ready now, or it has a rest to tell of
        self.hub.queue_changed();
        // saved ahead: a page that cannot be read or kept is not asked for again and again
        if !rest && !stored {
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

/// An error as a sentence for the control page.
fn sentence(e: Box<dyn std::error::Error + Send + Sync>) -> String {
    eprintln!("saved translations: {e}");
    let text = e.to_string();
    let mut rest = text.chars();
    let first = rest.next().map(|c| c.to_ascii_uppercase());
    format!("{}{}.", first.unwrap_or_default(), rest.as_str())
}

fn taken_off() -> Status {
    Status::Dropped("Not shown: it was removed from the service.".into())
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

    /// Lines up `keys`, one passage each, in place of what was queued.
    fn save_ahead(gateway: &Gateway, keys: &[Key]) {
        gateway
            .lib
            .with(|db| {
                db.execute("DELETE FROM queue", [])?;
                for (translation, passage) in keys {
                    let translations = vec![translation.clone()];
                    plan::add(db, &Item::Passage { passage: *passage, translations }, "x")?;
                }
                Ok(())
            })
            .unwrap();
        gateway.queue_changed(true);
    }

    fn ready(gateway: &Gateway) -> Vec<bool> {
        let list = gateway.list().unwrap();
        list.iter().map(|(t, p)| gateway.lib.ready(t, p).unwrap()).collect()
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
            save_ahead(&first, &wanted());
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
        save_ahead(&gateway, &[kept.clone(), ("ESV".to_string(), john(1))]);
        until(|| ready(&gateway) == [true, true]).await;
        assert!(lib.verses("ESV", &Passage { start: 2, end: 2, ..kept.1 }).unwrap().is_empty());
    }

    /// Fills ESV's 250 with verses that are listed, so nothing else can be stored.
    fn full(lib: &Library) -> Key {
        lib.with(|db| {
            for v in 1..=250 {
                db.execute("INSERT INTO saved_verse VALUES ('ESV', 19, 119, ?1, ?1, 'old', ?1)", [v])?;
            }
            Ok(())
        })
        .unwrap();
        ("ESV".to_string(), Passage { book: 19, chapter: 119, start: 1, end: 250 })
    }

    #[test]
    fn ready_offline_means_in_the_database() {
        let dir = tempfile::tempdir().unwrap();
        let lib = library(dir.path());
        let kept = full(&lib);
        let verse = saved::Verse { n: 1, text: "made up".into() };
        lib.keep_fetched("ESV", &john(1), &[verse], std::slice::from_ref(&kept)).unwrap();
        assert!(!lib.verses("ESV", &john(1)).unwrap().is_empty(), "held in memory");
        let list = [("ESV".to_string(), john(1)), kept];
        let (first, _) = gateway_stopped(&lib, Duration::ZERO);
        save_ahead(&first, &list);
        assert_eq!(ready(&first), [false, true]);
        drop((first, lib));
        let (again, _) = gateway_stopped(&library(dir.path()), Duration::ZERO);
        assert_eq!(ready(&again), [false, true]);
    }

    #[tokio::test]
    async fn looking_through_what_is_saved_ahead_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let lib = library(dir.path());
        let kept = full(&lib);
        let (gateway, _) = gateway(&lib, Duration::ZERO, false);
        save_ahead(&gateway, &[kept]);
        let changes = || lib.with(|db| Ok(db.total_changes())).unwrap();
        let before = changes();
        tokio::time::sleep(Duration::from_millis(1300)).await;
        assert_eq!(ready(&gateway), [true]);
        assert_eq!(changes(), before);
    }

    #[tokio::test]
    async fn the_first_request_after_a_start_waits_too() {
        let dir = tempfile::tempdir().unwrap();
        let lib = library(dir.path());
        let pause = Duration::from_millis(500);
        let started = Instant::now();
        let (gateway, calls) = gateway(&lib, pause, false);
        save_ahead(&gateway, &[("ESV".to_string(), john(1))]);
        until(|| !calls.lock().unwrap().is_empty()).await;
        assert!(calls.lock().unwrap()[0] - started >= pause);
    }

    #[tokio::test]
    async fn a_page_without_a_passage_rests_saving_ahead() {
        let dir = tempfile::tempdir().unwrap();
        let lib = library(dir.path());
        let count = Arc::new(Mutex::new(0));
        let seen = count.clone();
        let fetch: Fetch = Arc::new(move |_: &str| {
            *seen.lock().unwrap() += 1;
            Ok(b"<html>Are you a person?</html>".to_vec())
        });
        let hub = Arc::new(Hub::load(lib.clone()).unwrap());
        let gateway = Gateway::new(lib.clone(), hub.clone(), fetch, Duration::from_millis(50));
        gateway.start(&Stage::new(hub, None, Duration::ZERO));
        save_ahead(&gateway, &wanted());
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(*count.lock().unwrap(), 1);
    }

    #[tokio::test]
    async fn an_error_while_settling_a_show_reaches_its_phone() {
        let dir = tempfile::tempdir().unwrap();
        let lib = library(dir.path());
        let (gateway, _) = gateway(&lib, Duration::ZERO, false);
        let nowhere = Passage { chapter: 4, ..john(1) };
        let ticket = gateway.show(nowhere, vec!["ESV".into()], 0, gateway.hub.act());
        let why = Status::Dropped("There are no verses in that passage.".into());
        until(|| gateway.status(ticket) == why).await;
    }

    #[test]
    fn the_wait_told_counts_the_requests_in_front() {
        let dir = tempfile::tempdir().unwrap();
        let lib = library(dir.path());
        let (gateway, _) = gateway_stopped(&lib, Duration::from_secs(10));
        let seconds = |ticket| match gateway.status(ticket) {
            Status::Waiting { seconds, .. } => seconds,
            other => panic!("{other:?}"),
        };
        let older = gateway.preview(john(1), vec!["ESV".into()]);
        let newer = gateway.preview(john(2), vec!["ESV".into()]);
        assert_eq!((seconds(newer), seconds(older)), (10, 20));
        let show = gateway.show(john(3), vec!["ESV".into()], 0, gateway.hub.act());
        assert_eq!((seconds(show), seconds(newer), seconds(older)), (10, 20, 30));
    }

    /// Without a worker.
    fn gateway_stopped(lib: &Arc<Library>, pause: Duration) -> (Arc<Gateway>, Arc<Hub>) {
        let hub = Arc::new(Hub::load(lib.clone()).unwrap());
        let fetch: Fetch = Arc::new(|_: &str| Err("no network".into()));
        (Gateway::new(lib.clone(), hub.clone(), fetch, pause), hub)
    }

    #[test]
    fn a_permitted_copy_wins_over_what_is_held_in_memory() {
        let dir = tempfile::tempdir().unwrap();
        let lib = library(dir.path());
        let kept = full(&lib);
        let verse = saved::Verse { n: 1, text: "fetched".into() };
        lib.keep_fetched("ESV", &john(1), &[verse], &[kept]).unwrap();
        let copy = r#"[{"book": 43, "chapter": 3, "verse": 1, "text": "permitted"}]"#;
        lib.with(|db| saved::import_permitted(db, "ESV", copy, "a letter")).unwrap();
        assert_eq!(lib.verses("ESV", &john(1)).unwrap()[0].text, "permitted");
    }

    type Asked = Arc<Mutex<Vec<String>>>;

    /// Asks for John 5:4 alone while 250 less `free` kept verses fill ESV, from an edition that
    /// `has` it or leaves it out. Returns the gateway, its hub and the addresses asked.
    fn full_of_kept(
        dir: &std::path::Path,
        has: bool,
        free: u16,
    ) -> (Arc<Gateway>, Arc<Hub>, Asked, Key) {
        let lib = library(dir);
        let kept = lib
            .with(|db| {
                for v in 1..=36 {
                    db.execute("INSERT INTO verse VALUES ('KJV', 43, 5, ?1, 'x')", [v])?;
                }
                for v in 1..=250 - free {
                    db.execute("INSERT INTO saved_verse VALUES ('ESV', 19, 119, ?1, ?1, 'old', ?1)", [v])?;
                }
                Ok(Passage { book: 19, chapter: 119, start: 1, end: 250 - free })
            })
            .unwrap();
        let calls = Asked::default();
        let seen = calls.clone();
        let fetch: Fetch = Arc::new(move |url: &str| {
            seen.lock().unwrap().push(url.to_string());
            let place = url.split("John+").nth(1).unwrap().split('&').next().unwrap();
            let (chapter, range) = place.split_once("%3A").unwrap();
            let (a, b) = range.split_once('-').unwrap_or((range, range));
            let spans: String = (a.parse::<u16>().unwrap()..=b.parse().unwrap())
                .filter(|&v| has || (chapter, v) != ("5", 4))
                .map(|v| format!("<span class=\"text John-{chapter}-{v}\">made up {v}</span>"))
                .collect();
            Ok(format!("<div class=\"version-ESV\">{spans}</div>").into_bytes())
        });
        let hub = Arc::new(Hub::load(lib.clone()).unwrap());
        let gateway = Gateway::new(lib, hub.clone(), fetch, Duration::from_millis(20));
        gateway.start(&Stage::new(hub.clone(), None, Duration::ZERO));
        let kept = ("ESV".to_string(), kept);
        save_ahead(&gateway, std::slice::from_ref(&kept));
        (gateway, hub, calls, kept)
    }

    const FIVE_FOUR: Passage = Passage { book: 43, chapter: 5, start: 4, end: 4 };

    #[tokio::test]
    async fn a_listed_verse_that_cannot_be_stored_is_fetched_once() {
        for (has, free) in [(false, 0), (false, 1), (true, 0), (true, 1)] {
            let dir = tempfile::tempdir().unwrap();
            let (gateway, hub, calls, _) = full_of_kept(dir.path(), has, free);
            let ticket = gateway.show(FIVE_FOUR, vec!["ESV".into()], 0, gateway.hub.act());
            until(|| !matches!(gateway.status(ticket), Status::Waiting { .. })).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert_eq!(calls.lock().unwrap().len(), 1, "{has} {free}");
            let screen = hub.current();
            if has {
                assert_eq!(gateway.status(ticket), Status::Shown(true));
                let verses: Vec<_> = screen.columns[0].verses.iter().map(|v| (v.n, v.text.as_str())).collect();
                assert_eq!(verses, [(4, "made up 4")]);
            } else {
                let why = Status::Dropped("The ESV leaves out John 5:4.".into());
                assert_eq!(gateway.status(ticket), why);
                assert_eq!(screen.kind, "empty");
            }
        }
    }

    #[tokio::test]
    async fn saving_ahead_takes_a_listed_verse_once_and_goes_on() {
        for (has, free) in [(false, 0), (false, 1), (true, 0), (true, 1)] {
            let dir = tempfile::tempdir().unwrap();
            let (gateway, _, calls, kept) = full_of_kept(dir.path(), has, free);
            let esv = |p| ("ESV".to_string(), p);
            save_ahead(&gateway, &[kept, esv(FIVE_FOUR), esv(john(1))]);
            until(|| calls.lock().unwrap().len() >= 2).await;
            tokio::time::sleep(Duration::from_millis(1300)).await;
            let calls = calls.lock().unwrap();
            assert_eq!(calls.len(), 2, "{has} {free}: {calls:?}");
            assert!(calls[1].contains("John+3%3A1&"), "{calls:?}");
        }
    }

    #[tokio::test]
    async fn an_idle_worker_looks_again_only_after_a_change() {
        let dir = tempfile::tempdir().unwrap();
        let lib = library(dir.path());
        let (gateway, calls) = gateway(&lib, Duration::ZERO, false);
        save_ahead(&gateway, &[("ESV".to_string(), john(1))]);
        until(|| ready(&gateway) == [true]).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        // behind its back: nothing says so, so it does not look
        lib.with(|db| Ok(db.execute("DELETE FROM saved_verse", [])?)).unwrap();
        tokio::time::sleep(Duration::from_millis(1300)).await;
        assert_eq!(calls.lock().unwrap().len(), 1);
        gateway.verses_changed();
        until(|| calls.lock().unwrap().len() == 2).await;
    }

    #[tokio::test]
    async fn rests_a_minute_without_network_and_five_after_a_refusal_or_check_page() {
        for (failure, seconds) in [("network", 60), ("403", 300), ("check page", 300)] {
            let dir = tempfile::tempdir().unwrap();
            let lib = library(dir.path());
            let fetch: Fetch = Arc::new(move |_: &str| match failure {
                "network" => Err("no network".into()),
                "403" => Err(ureq::Error::StatusCode(403).into()),
                _ => Ok(b"<p>Are you a person?</p>".to_vec()),
            });
            let hub = Arc::new(Hub::load(lib.clone()).unwrap());
            let gateway = Gateway::new(lib.clone(), hub.clone(), fetch, Duration::ZERO);
            gateway.start(&Stage::new(hub.clone(), None, Duration::ZERO));
            save_ahead(&gateway, &[("ESV".to_string(), john(1))]);
            until(|| gateway.lock().ahead_after.is_some()).await;
            let rest = gateway.lock().ahead_after.unwrap().saturating_duration_since(Instant::now());
            assert!(rest <= Duration::from_secs(seconds) && rest > Duration::from_secs(seconds - 5), "{failure}: {rest:?}");
            assert!(gateway.resting().is_some());
            // over: pages are told, without anyone asking for anything
            let told = hub.queue_number();
            gateway.lock().ahead_after = Some(Instant::now());
            until(|| hub.queue_number() > told).await;
        }
    }

}
