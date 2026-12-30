//! Puts Canva and YouTube on the projector: connects the browser to the live state.
//!
//! Commands that switch or drive tabs take turns; a load does not, so Blank, a verse or a hymn
//! can always stop it, and they ask for the projector page before waiting for a turn. Whatever was
//! pressed last wins: work for an older `serial` writes nothing.

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::{Mutex, OnceCell};
use tokio::time::sleep;

use crate::Result;
use crate::live::{Hub, Item, Staged};
use crate::media::{Browser, Media, Slide, Video};
use crate::platform::PORT_FILE;

const SIGN_IN: &str = "https://www.canva.com/login";
const NO_WINDOW: &str = "This computer has no projector window.";
const CLOSED: &str = "The projector window is closed. Open it in Settings first.";

/// How often a switch to the projector page that failed is tried again.
const RETRY: Duration = Duration::from_secs(2);
/// A browser that has not answered for this long will not by itself.
const PATIENCE: Duration = Duration::from_secs(60);

pub type Work<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;

/// What [`Browser`] does; tests put a fake in its place.
pub trait Player: Send + Sync {
    /// Says which browser is running: `None` when closed, a new value after a restart.
    fn window(&self) -> Option<String>;
    fn load<'a>(&'a self, media: &'a Media) -> Work<'a, ()>;
    fn show_media(&self) -> Work<'_, ()>;
    fn show_projector(&self) -> Work<'_, ()>;
    fn next(&self) -> Work<'_, ()>;
    fn back(&self) -> Work<'_, ()>;
    fn slide(&self) -> Work<'_, Option<Slide>>;
    fn picture(&self) -> Work<'_, Vec<u8>>;
    fn online(&self) -> Work<'_, bool>;
    fn video(&self) -> Work<'_, Option<Video>>;
    fn play(&self) -> Work<'_, ()>;
    fn pause(&self) -> Work<'_, ()>;
    fn seek(&self, seconds: f64) -> Work<'_, ()>;
}

/// The real browser, connected to when first needed.
pub struct Kiosk {
    profile: PathBuf,
    /// This program's address.
    local: String,
    open: Box<dyn Fn() -> bool + Send + Sync>,
    browser: OnceCell<Browser>,
}

impl Kiosk {
    pub fn new(profile: PathBuf, local: String, open: impl Fn() -> bool + Send + Sync + 'static) -> Kiosk {
        Kiosk { profile, local, open: Box::new(open), browser: OnceCell::new() }
    }

    async fn browser(&self) -> Result<&Browser> {
        self.browser.get_or_try_init(|| Browser::connect(&self.profile)).await
    }
}

macro_rules! through {
    ($($name:ident($($arg:ident: $type:ty),*) -> $out:ty;)*) => {$(
        fn $name<'a>(&'a self $(, $arg: $type)*) -> Work<'a, $out> {
            Box::pin(async move { self.browser().await?.$name($($arg),*).await })
        }
    )*};
}

impl Player for Kiosk {
    fn window(&self) -> Option<String> {
        // every launch writes a new port
        (self.open)().then(|| std::fs::read_to_string(self.profile.join(PORT_FILE)).unwrap_or_default())
    }

    fn load<'a>(&'a self, media: &'a Media) -> Work<'a, ()> {
        Box::pin(async move { self.browser().await?.load(media, &self.local).await })
    }

    through! {
        show_media() -> ();
        show_projector() -> ();
        next() -> ();
        back() -> ();
        slide() -> Option<Slide>;
        picture() -> Vec<u8>;
        online() -> bool;
        video() -> Option<Video>;
        play() -> ();
        pause() -> ();
        seek(seconds: f64) -> ();
    }
}

#[derive(Clone, Copy)]
pub enum Press {
    Play,
    Pause,
    Seek(f64),
}

pub fn usual_name(media: &Media) -> &'static str {
    match media {
        Media::Canva { .. } => "Canva",
        Media::YouTube { .. } => "YouTube",
    }
}

fn is_youtube(item: &Item) -> bool {
    matches!(item, Item::Media { media: Media::YouTube { .. }, .. })
}

/// The picture for follow-along phones, only while that slide is on screen.
pub fn slide_on_screen(hub: &Hub) -> Option<Arc<Vec<u8>>> {
    hub.peek(|live, staged| {
        let canva = matches!(&live.item, Item::Media { media: Media::Canva { url }, .. } if url != SIGN_IN);
        (canva && staged.up && !live.blank)
            .then(|| staged.picture.as_ref().map(|p| p.1.clone()))
            .flatten()
    })
}

pub struct Stage {
    hub: Arc<Hub>,
    player: Option<Arc<dyn Player>>,
    settle: Duration,
    /// One tab switch or media command at a time, in the order asked.
    turns: Mutex<()>,
}

impl Stage {
    pub fn new(hub: Arc<Hub>, player: Option<Arc<dyn Player>>, settle: Duration) -> Arc<Stage> {
        Arc::new(Stage { hub, player, settle, turns: Mutex::new(()) })
    }

    fn current(&self, serial: u64) -> bool {
        self.hub.peek(|_, staged| staged.serial == serial)
    }

    fn serial(&self) -> u64 {
        self.hub.peek(|_, staged| staged.serial)
    }

    /// Before the media tab is put in front: a Blank from now on knows there is something to leave.
    /// False when it is no longer wanted.
    fn leaving_projector(&self, serial: u64) -> bool {
        self.hub.stage(|_, staged| {
            let wanted = staged.serial == serial;
            staged.away |= wanted;
            wanted
        })
    }

    /// Whether the item asked for with `serial` is in front.
    fn up(&self, serial: u64) -> bool {
        self.hub.peek(|live, staged| staged.serial == serial && staged.up && !live.blank)
    }

    /// The projector page in front; a failure is said on the control page and tried again.
    async fn to_projector(self: &Arc<Self>, player: &dyn Player) {
        let serial = self.serial();
        let failed = match player.show_projector().await {
            // nothing is in front of a closed window
            Err(e) if player.window().is_some() => Some(e),
            _ => None,
        };
        let first = self.hub.stage(|_, staged| match failed {
            Some(e) => {
                let first = staged.stuck.is_empty();
                if first {
                    staged.stuck_at = Some(Instant::now());
                }
                staged.stuck = format!("The projector may still show Canva or YouTube: {e}");
                if staged.stuck_at.is_some_and(|at| at.elapsed() > PATIENCE) {
                    staged.stuck += ". Press Close projector, then Open projector, under Settings.";
                }
                staged.stuck_at.filter(|_| first)
            }
            None => {
                staged.stuck.clear();
                // asked for again meanwhile, the newer item may be on its way to the front
                staged.away &= staged.serial != serial;
                None
            }
        });
        if let Some(at) = first {
            tokio::spawn(self.clone().unstick(at));
        }
    }

    /// Tries again until the failure that began `at` is over: a browser that was still starting
    /// answers by itself, and nobody may press anything for the rest of a sermon.
    // boxed: it and `to_projector` start each other
    fn unstick(self: Arc<Self>, at: Instant) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(async move {
            let Some(player) = self.player.clone() else { return };
            loop {
                sleep(RETRY).await;
                if !self.hub.peek(|_, staged| staged.stuck_at == Some(at) && !staged.stuck.is_empty()) {
                    return;
                }
                self.in_turn(&*player, false).await;
            }
        })
    }

    /// Loads `media` and shows it. Returns at once; the control page is told how it went.
    pub fn show(self: &Arc<Self>, media: Media, name: String, queued: i64) -> Result<()> {
        let player = self.player.clone().ok_or(NO_WINDOW)?;
        if player.window().is_none() {
            return Err(CLOSED.into());
        }
        let (serial, had) = self.hub.stage(|_, staged| {
            let had = staged.tab;
            staged.had = if staged.loading.is_some() { staged.had } else { had };
            staged.serial += 1;
            (staged.up, staged.tab, staged.away) = (false, false, true);
            staged.loading = Some(name.clone());
            staged.queue = queued;
            staged.note.clear();
            (staged.serial, had)
        });
        let stage = self.clone();
        // its own task: a phone that disconnects must not leave a half-loaded tab
        tokio::spawn(async move { stage.put_up(&*player, media, name, serial, had).await });
        Ok(())
    }

    /// Canva's sign-in page, as an item like any other; its picture is never sent.
    pub fn sign_in(self: &Arc<Self>) -> Result<()> {
        self.show(Media::Canva { url: SIGN_IN.into() }, "Canva sign-in".into(), 0)
    }

    async fn put_up(self: &Arc<Self>, player: &dyn Player, media: Media, name: String, serial: u64, had: bool) {
        {
            let _turn = self.turns.lock().await;
            if !self.current(serial) {
                return;
            }
            // a failure here shows again in the load
            let _ = player.show_projector().await;
        }
        if !self.current(serial) {
            return;
        }
        let loaded = player.load(&media).await;
        if loaded.is_ok() {
            // the older item's page is gone, so a stop from now on must not bring the tab back
            self.hub.stage(|_, staged| (staged.had, staged.tab) = (false, false));
        }
        if loaded.is_ok() && matches!(media, Media::YouTube { .. }) {
            sleep(self.settle).await;
        }
        let _turn = self.turns.lock().await;
        if !self.current(serial) {
            return;
        }
        if let Err(why) = loaded {
            let note = format!("Could not show {name}. {why}");
            // the browser still holds what was on screen before
            let again = self.hub.stage(|live, staged| {
                if staged.serial != serial {
                    return false;
                }
                (staged.loading, staged.note, staged.tab) = (None, note, had);
                had && !live.blank && matches!(live.item, Item::Media { .. })
            });
            if again {
                self.bring_back(player, serial).await;
            }
            return;
        }
        if !self.leaving_projector(serial) {
            return;
        }
        match player.show_media().await {
            Ok(()) => {
                let window = player.window();
                // if not wanted any more, `follow` for the newer press is waiting for this turn
                let applied = self.hub.stage(|live, staged| {
                    if staged.serial != serial {
                        return false;
                    }
                    let item = Item::Media { media, name };
                    *live = crate::live::Live { item, queued: staged.queue, ..Default::default() };
                    (staged.loading, staged.up, staged.tab) = (None, true, true);
                    (staged.video, staged.slide, staged.picture) = (None, None, None);
                    staged.stuck.clear();
                    true
                });
                if applied {
                    self.watch(serial, window);
                }
            }
            Err(why) => {
                self.to_projector(player).await;
                self.hub.stage(|_, staged| {
                    if staged.serial == serial {
                        staged.loading = None;
                        staged.note = format!("Could not show {name}. {why}");
                    }
                });
            }
        }
    }

    /// Puts the tab that holds the live item in front again. The caller has the turn.
    async fn bring_back(self: &Arc<Self>, player: &dyn Player, serial: u64) {
        if !self.leaving_projector(serial) {
            return;
        }
        match player.show_media().await {
            Ok(()) => {
                let window = player.window();
                let watch = self.hub.stage(|_, staged| {
                    if staged.serial != serial {
                        return false;
                    }
                    staged.stuck.clear();
                    // already up: its watch is still running
                    !std::mem::replace(&mut staged.up, true)
                });
                if watch {
                    self.watch(serial, window);
                }
            }
            Err(why) => {
                self.to_projector(player).await;
                self.hub.stage(|_, staged| {
                    if staged.serial == serial {
                        (staged.up, staged.tab) = (false, false);
                        staged.note = format!("Could not show it again. {why}");
                    }
                });
            }
        }
    }

    /// Whether the live item's tab should be brought back, or the media tab left, and the serial.
    /// `left`: the projector page was just asked for, so a tab that counts as up may not be.
    fn due(&self, left: bool) -> (bool, bool, u64) {
        self.hub.peek(|live, staged| {
            let wanted = matches!(live.item, Item::Media { .. }) && !live.blank && staged.tab;
            // a load in progress does its own switching
            let idle = staged.loading.is_none();
            (idle && wanted && (left || !staged.up), idle && !wanted && staged.away, staged.serial)
        })
    }

    /// After a verse, hymn or Blank: brings the tabs in line with what is live.
    pub async fn follow(self: &Arc<Self>) {
        let Some(player) = self.player.clone() else { return };
        let (back, leave, _) = self.due(false);
        if !back && !leave {
            return;
        }
        if !leave {
            return self.in_turn(&*player, false).await;
        }
        // not behind the turn: Blank must not wait for a poll or a key press
        let _ = player.show_projector().await;
        // answered now, so the button takes the next tap; the rest waits its turn
        let stage = self.clone();
        tokio::spawn(async move { stage.in_turn(&*player, true).await });
    }

    /// After a press for text stopped a load: tells the browser, and puts the older item back.
    pub async fn stopped(self: &Arc<Self>) {
        // a load asked for since the press must not be stopped with the older one
        if self.hub.peek(|_, staged| staged.loading.is_some()) {
            return;
        }
        let Some(player) = self.player.clone() else { return };
        // ends the load; not behind the turn, so the button takes the next tap
        let _ = player.show_projector().await;
        let stage = self.clone();
        tokio::spawn(async move { stage.in_turn(&*player, true).await });
    }

    /// Looks again with the turn. `left`: that call may have ended after the item was asked for
    /// again, and switched away from it.
    async fn in_turn(self: &Arc<Self>, player: &dyn Player, left: bool) {
        let _turn = self.turns.lock().await;
        let (back, leave, serial) = self.due(left);
        if back {
            self.bring_back(player, serial).await;
        } else if leave {
            self.to_projector(player).await;
        }
    }

    /// The player, if the live item is on screen.
    fn on_screen(&self) -> Result<Arc<dyn Player>> {
        let player = self.player.clone().ok_or(NO_WINDOW)?;
        let why = self.hub.peek(|live, staged| match staged {
            Staged { loading: Some(_), .. } => Some("Getting ready. Try again in a moment."),
            _ if live.blank || !staged.up => Some("That is not on the screen now."),
            _ => None,
        });
        why.map_or(Ok(player), |why| Err(why.into()))
    }

    pub async fn press(self: &Arc<Self>, serial: u64, press: Press) -> Result<()> {
        let _turn = self.turns.lock().await;
        let player = self.on_screen()?;
        if !self.current(serial) || !self.hub.peek(|live, _| is_youtube(&live.item)) {
            return Err("That video is not on the screen now.".into());
        }
        match press {
            Press::Play => player.play().await,
            Press::Pause => player.pause().await,
            Press::Seek(seconds) => player.seek(seconds).await,
        }
    }

    /// NEXT or BACK on the slides.
    pub async fn turn(self: &Arc<Self>, forward: bool) -> Result<()> {
        // pressed for what is on screen now, not for what is there when its turn comes
        let serial = self.serial();
        {
            let _turn = self.turns.lock().await;
            let player = self.on_screen()?;
            if !self.current(serial) {
                return Err("That is not on the screen now.".into());
            }
            if forward { player.next().await? } else { player.back().await? }
            self.snap(&*player, serial).await;
        }
        // once more when the slide's transition is over
        let stage = self.clone();
        tokio::spawn(async move {
            sleep(Duration::from_millis(1500)).await;
            let Some(player) = stage.player.clone() else { return };
            let _turn = stage.turns.lock().await;
            stage.snap(&*player, serial).await;
        });
        Ok(())
    }

    /// The slide's number and picture. A failure keeps the last ones. The caller has the turn.
    async fn snap(&self, player: &dyn Player, serial: u64) {
        if !self.up(serial) || self.hub.peek(|live, _| is_youtube(&live.item)) {
            return;
        }
        // no readable counter: it may not be a slide at all, so no picture is taken
        let Ok(Some(slide)) = player.slide().await else { return };
        let picture = player.picture().await.ok();
        // asked for again meanwhile, the picture may be of the newer tab
        if !self.up(serial) {
            return;
        }
        let (old_slide, old) = self.hub.peek(|_, staged| (staged.slide, staged.picture.clone()));
        let new = picture.filter(|jpeg| old.is_none_or(|(_, last)| *last != *jpeg));
        if new.is_none() && old_slide == Some(slide) {
            return;
        }
        self.hub.stage(|_, staged| {
            if staged.serial != serial {
                return;
            }
            staged.slide = Some(slide);
            if let Some(jpeg) = new {
                let number = staged.picture.as_ref().map_or(staged.serial, |p| p.0) + 1;
                staged.picture = Some((number, Arc::new(jpeg)));
            }
        });
    }

    /// Watches the item in front until something else is asked for.
    fn watch(self: &Arc<Self>, serial: u64, window: Option<String>) {
        let Some(player) = self.player.clone() else { return };
        let stage = self.clone();
        self.hub.stage(|_, staged| staged.offline = false);
        tokio::spawn(async move {
            let youtube = stage.hub.peek(|live, _| is_youtube(&live.item));
            for tick in 0u64.. {
                if !stage.up(serial) {
                    return;
                }
                {
                    let _turn = stage.turns.lock().await;
                    if !stage.up(serial) {
                        return;
                    }
                    if player.window() != window {
                        return stage.lost(serial, false);
                    }
                    if youtube {
                        let state = player.video().await;
                        // Blank or another item came while it was asked
                        if !stage.up(serial) {
                            return;
                        }
                        let why = match state {
                            Ok(Some(Video::Ended)) => "The video has ended.".into(),
                            Ok(Some(Video::Failed(why))) => why,
                            Ok(Some(state)) => {
                                if stage.hub.peek(|_, staged| staged.video.as_ref() != Some(&state)) {
                                    stage.hub.stage(|_, staged| {
                                        if staged.serial == serial {
                                            staged.video = Some(state);
                                        }
                                    });
                                }
                                String::new()
                            }
                            // the browser restarted and no longer knows the video
                            Ok(None) => return stage.lost(serial, true),
                            // ask again
                            Err(_) => String::new(),
                        };
                        if !why.is_empty() {
                            stage.to_projector(&*player).await;
                            stage.hub.stage(|_, staged| {
                                if staged.serial == serial {
                                    (staged.up, staged.tab, staged.video, staged.note) = (false, false, None, why);
                                }
                            });
                            return;
                        }
                    } else {
                        // an error: ask again
                        if let Ok(online) = player.online().await
                            && stage.hub.peek(|_, staged| staged.offline == online)
                        {
                            stage.hub.stage(|_, staged| {
                                if staged.serial == serial {
                                    staged.offline = !online;
                                }
                            });
                        }
                        if tick < 3 || stage.hub.peek(|_, staged| staged.slide.is_none()) {
                            stage.snap(&*player, serial).await;
                        }
                    }
                }
                sleep(Duration::from_secs(1)).await;
            }
        });
    }

    /// The browser was closed or restarted under the item. No retry: the operator decides.
    fn lost(&self, serial: u64, away: bool) {
        self.hub.stage(|_, staged| {
            if staged.serial != serial {
                return;
            }
            (staged.up, staged.tab, staged.away) = (false, false, away);
            (staged.video, staged.slide, staged.picture) = (None, None, None);
            staged.note = "The projector window was closed or restarted, so this is no longer on screen.".into();
        });
    }
}
