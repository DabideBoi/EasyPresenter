//! Canva and YouTube: the real server and live state, with a fake in place of the browser.

use easypresenter::import::import_bible;
use easypresenter::library::Library;
use easypresenter::live::Hub;
use easypresenter::media::{Media, Slide, Video};
use easypresenter::server::{App, router};
use easypresenter::stage::{Player, Stage, Work};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;

#[derive(Default)]
struct Knobs {
    calls: Vec<String>,
    /// Calls with these names do not end until released.
    held: Vec<&'static str>,
    /// The calls now waiting to be released.
    waiting: Vec<&'static str>,
    /// A load that is past being stopped, as one that is settling is.
    deaf_load: bool,
    fail_load: bool,
    fail_projector: bool,
    fail_show_media: bool,
    offline: bool,
    video: Option<Result<Video, String>>,
    slide: Option<(u32, u32)>,
    window: String,
    closed: bool,
    /// What the browser's media tab holds, and which tab is in front.
    tab: &'static str,
    front: &'static str,
    /// How the fake Bible Gateway answers: "ok", "broken", or anything else for no network.
    pages: &'static str,
}

/// Records what it is asked. A held load ends, as the real one does, when the projector is asked for.
/// A switch takes effect when its call ends, so a late one lands late.
struct Fake {
    knobs: Mutex<Knobs>,
    stop: watch::Sender<()>,
}

impl Fake {
    fn set<T>(&self, change: impl FnOnce(&mut Knobs) -> T) -> T {
        change(&mut self.knobs.lock().unwrap())
    }
    fn call(&self, name: &str) {
        self.set(|k| k.calls.push(name.into()));
    }
    fn calls(&self) -> Vec<String> {
        self.set(|k| k.calls.clone())
    }
    fn count(&self, name: &str) -> usize {
        self.calls().iter().filter(|c| *c == name).count()
    }
    fn front(&self) -> &'static str {
        self.set(|k| k.front)
    }
    fn hold(&self, name: &'static str) {
        self.set(|k| k.held.push(name));
    }
    fn release(&self, name: &str) {
        self.set(|k| k.held.retain(|h| *h != name));
    }
    /// Waits here while `name` is held.
    async fn gate(&self, name: &'static str) {
        if !self.set(|k| k.held.contains(&name)) {
            return;
        }
        self.set(|k| k.waiting.push(name));
        while self.set(|k| k.held.contains(&name)) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        self.set(|k| k.waiting.retain(|w| *w != name));
    }
    fn held_call<'a, T: Send + 'a>(
        &'a self,
        name: &'static str,
        end: impl FnOnce(&mut Knobs) -> easypresenter::Result<T> + Send + 'a,
    ) -> Work<'a, T> {
        Box::pin(async move {
            self.gate(name).await;
            self.set(end)
        })
    }
}

fn done<'a, T: Send + 'a>(value: easypresenter::Result<T>) -> Work<'a, T> {
    Box::pin(async move { value })
}

impl Player for Fake {
    fn window(&self) -> Option<String> {
        self.set(|k| (!k.closed).then(|| k.window.clone()))
    }
    fn load<'a>(&'a self, media: &'a Media) -> Work<'a, ()> {
        let mut stop = self.stop.subscribe();
        Box::pin(async move {
            self.call("load");
            tokio::select! {
                biased;
                _ = stop.changed(), if !self.set(|k| k.deaf_load) => {
                    self.call("load stopped");
                    return Err("loading was stopped".into());
                }
                _ = self.gate("load") => {}
            }
            self.call("loaded");
            if self.set(|k| k.fail_load) {
                return Err("Could not open the page. Is the internet working?".into());
            }
            self.set(|k| k.tab = match media {
                Media::Canva { .. } => "canva",
                Media::YouTube { .. } => "youtube",
            });
            Ok(())
        })
    }
    fn show_media(&self) -> Work<'_, ()> {
        self.call("show_media");
        self.held_call("show_media", |k| match k.fail_show_media {
            true => Err("The video could not be shown full screen.".into()),
            false => {
                k.front = k.tab;
                Ok(())
            }
        })
    }
    fn show_projector(&self) -> Work<'_, ()> {
        self.call("show_projector");
        self.stop.send_replace(());
        self.held_call("show_projector", |k| match k.fail_projector {
            true => Err("the projector browser refused".into()),
            false => {
                k.front = "projector";
                Ok(())
            }
        })
    }
    fn next(&self) -> Work<'_, ()> {
        self.call("next");
        self.held_call("next", |k| {
            k.slide = k.slide.map(|(n, of)| (of.min(n + 1), of));
            Ok(())
        })
    }
    fn back(&self) -> Work<'_, ()> {
        self.call("back");
        done(Ok(()))
    }
    fn slide(&self) -> Work<'_, Option<Slide>> {
        done(Ok(self.set(|k| k.slide).map(|(current, total)| Slide { current, total })))
    }
    fn picture(&self) -> Work<'_, Vec<u8>> {
        done(Ok(format!("jpeg {:?}", self.set(|k| k.slide)).into_bytes()))
    }
    fn online(&self) -> Work<'_, bool> {
        done(Ok(!self.set(|k| k.offline)))
    }
    fn video(&self) -> Work<'_, Option<Video>> {
        self.held_call("video", |k| match k.video.clone() {
            Some(Ok(video)) => Ok(Some(video)),
            Some(Err(why)) => Err(why.into()),
            None => Ok(None),
        })
    }
    fn play(&self) -> Work<'_, ()> {
        self.call("play");
        self.held_call("play", |_| Ok(()))
    }
    fn pause(&self) -> Work<'_, ()> {
        self.call("pause");
        done(Ok(()))
    }
    fn seek(&self, seconds: f64) -> Work<'_, ()> {
        self.call(&format!("seek {seconds}"));
        done(Ok(()))
    }
}

struct Server {
    base: String,
    agent: ureq::Agent,
    cookie: String,
    hub: Arc<Hub>,
    lib: Arc<Library>,
    fake: Arc<Fake>,
    _runtime: tokio::runtime::Runtime,
    _dir: tempfile::TempDir,
}

/// An invented page for the range asked for in `?search=John+3%3A16&version=ESV`.
fn page(fake: &Fake, url: &str) -> easypresenter::Result<Vec<u8>> {
    // gives up, or a failed test would never end
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(8) && fake.set(|k| k.held.contains(&"page")) {
        std::thread::sleep(Duration::from_millis(5));
    }
    match fake.set(|k| k.pages) {
        "ok" => {}
        "broken" => return Ok(b"<div>invented</div>".to_vec()),
        _ => return Err("no network".into()),
    }
    let (search, version) = url.split_once("?search=").unwrap().1.split_once("&version=").unwrap();
    let range = search.split_once("%3A").map_or("1-36", |(_, r)| r);
    let (start, end) = range.split_once('-').unwrap_or((range, range));
    let verses: String = (start.parse::<u16>().unwrap()..=end.parse().unwrap())
        .map(|n| format!("<span class=\"text John-3-{n}\">invented {n}</span>"))
        .collect();
    Ok(format!("<div class=\"version-{version}\">{verses}</div>").into_bytes())
}

fn server() -> Server {
    server_settling(Duration::from_millis(50))
}

fn server_settling(settle: Duration) -> Server {
    let dir = tempfile::tempdir().unwrap();
    let lib = Arc::new(Library::open(&dir.path().join("library.db")).unwrap());
    let bible = json!({"books": [{"name": "John", "chapters": [{"chapter": 3, "verses": [
        {"verse": 16, "text": "For God so loved the world"}]}]}]});
    import_bible(&lib, "KJV", &bible.to_string()).unwrap();
    let hub = Arc::new(Hub::load(lib.clone()).unwrap());
    let fake = Arc::new(Fake { knobs: Mutex::default(), stop: watch::Sender::new(()) });
    fake.set(|k| (k.slide, k.video) = (Some((1, 3)), Some(Ok(Video::Paused))));
    let app = App {
        lib: lib.clone(),
        hub: hub.clone(),
        projector: None,
        follow_url: Arc::new(String::new),
        data: dir.path().into(),
        fetch: Arc::new(|_| Err("no network".into())),
        pause: Duration::ZERO,
        player: Some(fake.clone()),
        settle,
        words: Default::default(),
        pages: {
            let fake = fake.clone();
            Arc::new(move |url| page(&fake, url))
        },
        page_pause: Duration::ZERO,
    };
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let service = router(app).into_make_service_with_connect_info::<SocketAddr>();
    runtime.spawn(async move { axum::serve(listener, service).await.unwrap() });
    let config = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(5)));
    let mut server = Server {
        base,
        agent: config.build().into(),
        cookie: String::new(),
        hub,
        lib,
        fake,
        _runtime: runtime,
        _dir: dir,
    };
    server.post("/api/setup", json!({"pin": "123456"}));
    let url = format!("{}/api/login", server.base);
    let r = server.agent.post(url).header("content-type", "application/json");
    let r = r.send(json!({"pin": "123456"}).to_string()).unwrap();
    server.cookie = r.headers()["set-cookie"].to_str().unwrap().split(';').next().unwrap().into();
    server
}

#[track_caller]
fn until(what: &str, done: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < end, "never: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

const VIDEO: &str = "https://youtu.be/aqz-KE-bpKQ";
const DESIGN: &str = "https://www.canva.com/design/DAF1/abc/view";

impl Server {
    fn post(&self, path: &str, body: Value) -> (u16, Value) {
        let url = format!("{}{path}", self.base);
        let request = self.agent.post(url).header("cookie", &self.cookie);
        let mut r = request.header("content-type", "application/json").send(body.to_string()).unwrap();
        let text = r.body_mut().read_to_string().unwrap();
        (r.status().as_u16(), serde_json::from_str(&text).unwrap_or(Value::Null))
    }
    fn slide(&self) -> (u16, String) {
        let mut r = self.agent.get(format!("{}/slide.jpg?v=1", self.base)).call().unwrap();
        (r.status().as_u16(), r.body_mut().read_to_string().unwrap())
    }
    fn screen(&self) -> Value {
        serde_json::to_value(self.hub.current()).unwrap()
    }
    fn media(&self) -> Value {
        self.screen()["media"].clone()
    }
    /// Asks for a link and waits until it is on screen.
    fn put_up(&self, link: &str) {
        assert_eq!(self.post("/api/media", json!({"link": link, "name": "Sermon"})).0, 200);
        until("on screen", || self.media()["up"] == true);
    }
    fn verse(&self) -> (u16, Value) {
        let passage = json!({"book": 43, "chapter": 3, "start": 16, "end": 16});
        self.post("/api/show", json!({"passage": passage, "translations": ["KJV"]}))
    }
    fn play(&self) -> u16 {
        self.post("/api/media/play", json!({"serial": self.media()["serial"]})).0
    }
}

#[test]
fn shows_after_loading_and_commands_reach_the_browser() {
    let s = server();
    s.put_up(VIDEO);
    assert_eq!(s.fake.calls(), ["show_projector", "load", "loaded", "show_media"]);
    let screen = s.screen();
    assert_eq!((&screen["kind"], &screen["title"]), (&json!("media"), &json!("Sermon")));
    // a video never starts by itself
    assert!(!s.fake.calls().contains(&"play".into()));
    assert_eq!(s.play(), 200);
    let serial = s.media()["serial"].clone();
    assert_eq!(s.post("/api/media/pause", json!({"serial": serial})).0, 200);
    assert_eq!(s.post("/api/media/seek", json!({"serial": serial, "seconds": 90})).0, 200);
    assert_eq!(s.post("/api/next", json!({})).0, 200);
    for call in ["play", "pause", "seek 90", "next"] {
        assert!(s.fake.calls().contains(&call.into()), "{call}");
    }
    // another phone's button for an item that has gone
    assert_eq!(s.post("/api/media/play", json!({"serial": 1})).0, 400);
}

#[test]
fn a_definition_replaces_the_slides_and_next_walks_its_parts() {
    let s = server();
    s.define();
    s.put_up(DESIGN);
    s.fake.set(|k| k.calls.clear());
    assert_eq!(s.post("/api/show", json!({"definition": "G25"})).0, 200);
    assert_eq!(s.fake.front(), "projector");
    assert_eq!(s.screen()["kind"], "definition");
    assert_eq!(s.media(), Value::Null);
    assert_eq!(s.post("/api/next", json!({})).0, 200);
    assert_eq!(s.screen()["page"], 1);
    assert_eq!(s.post("/api/back", json!({})).0, 200);
    assert_eq!(s.screen()["page"], 0);
    assert_eq!((s.fake.count("next"), s.fake.count("back")), (0, 0));
}

#[test]
fn a_bad_link_is_refused() {
    let s = server();
    for link in ["http://youtu.be/aqz-KE-bpKQ", "https://evil.example/x", ""] {
        assert_eq!(s.post("/api/media", json!({"link": link, "name": ""})).0, 400, "{link}");
    }
    assert!(s.fake.calls().is_empty());
}

#[test]
fn a_failed_load_leaves_the_screen_unchanged() {
    let s = server();
    s.verse();
    s.fake.set(|k| k.fail_load = true);
    s.post("/api/media", json!({"link": VIDEO, "name": "Sermon"}));
    until("a reason", || s.media()["note"].as_str().is_some_and(|n| n.contains("internet")));
    assert_eq!(s.screen()["title"], "John 3:16");
    assert!(!s.fake.calls().contains(&"show_media".into()));
    // with a video on screen, it comes back
    s.fake.set(|k| k.fail_load = false);
    s.put_up(VIDEO);
    s.fake.set(|k| (k.fail_load, k.calls) = (true, Vec::new()));
    s.post("/api/media", json!({"link": DESIGN, "name": "Other"}));
    until("back", || s.media()["up"] == true && s.media()["note"] != Value::Null);
    assert_eq!(s.screen()["title"], "Sermon");
    assert_eq!(s.fake.calls(), ["show_projector", "load", "loaded", "show_media"]);
}

#[test]
fn leaving_media_returns_to_the_projector_even_when_the_browser_reports_an_error() {
    let s = server();
    s.put_up(VIDEO);
    s.fake.set(|k| (k.fail_projector, k.calls) = (true, Vec::new()));
    assert_eq!(s.verse().0, 200);
    assert_eq!(s.screen()["title"], "John 3:16");
    // at once, and again in turn
    until("twice", || s.fake.calls() == ["show_projector", "show_projector"]);
    until("said so", || s.media()["note"] != Value::Null);
}

#[test]
fn play_after_blank_or_a_verse_is_refused() {
    let s = server();
    s.put_up(VIDEO);
    let serial = s.media()["serial"].clone();
    s.post("/api/blank", json!({}));
    assert_eq!(s.play(), 400);
    assert_eq!(s.fake.calls().last().unwrap(), "show_projector");
    // blank lifted: the video's tab comes back
    s.post("/api/blank", json!({}));
    assert_eq!(s.fake.calls().last().unwrap(), "show_media");
    assert_eq!(s.play(), 200);
    s.verse();
    assert_eq!(s.post("/api/media/play", json!({"serial": serial})).0, 400);
}

#[test]
fn blank_and_a_verse_do_not_wait_for_a_load() {
    let s = server();
    s.fake.hold("load");
    s.post("/api/media", json!({"link": VIDEO, "name": "Sermon"}));
    until("loading", || s.fake.calls().contains(&"load".into()));
    assert_eq!(s.media()["loading"], "Sermon");
    // nothing to play yet
    assert_eq!(s.play(), 400);
    let began = Instant::now();
    s.post("/api/blank", json!({}));
    assert!(began.elapsed() < Duration::from_secs(2));
    until("stopped", || s.fake.calls().contains(&"load stopped".into()));
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(s.hub.current().kind, "empty");
    assert!(!s.fake.calls().contains(&"show_media".into()));
}

#[test]
fn a_verse_asked_for_while_a_video_settles_wins() {
    let s = server();
    s.fake.set(|k| k.deaf_load = true);
    s.fake.hold("load");
    s.post("/api/media", json!({"link": VIDEO, "name": "Sermon"}));
    until("loading", || s.fake.calls().contains(&"load".into()));
    s.verse();
    s.fake.release("load");
    until("loaded", || s.fake.calls().contains(&"loaded".into()));
    std::thread::sleep(Duration::from_millis(300)); // longer than the settling
    assert_eq!(s.screen()["title"], "John 3:16");
    assert!(!s.fake.calls().contains(&"show_media".into()));
}

#[test]
fn media_is_answered_before_the_load_has_finished() {
    let s = server();
    s.fake.hold("load");
    assert_eq!(s.post("/api/media", json!({"link": DESIGN, "name": "Sermon"})).0, 200);
    s.fake.release("load");
    until("shown", || s.media()["up"] == true);
}

/// What the operator can press to leave Canva or YouTube.
#[derive(Clone, Copy, Debug)]
enum Leave {
    Verse,
    Blank,
    Hymn(i64),
    Definition,
}

impl Server {
    /// A word whose meaning takes several screens.
    fn define(&self) {
        let meaning = "to love and to esteem\n".repeat(60);
        self.lib
            .with(|db| {
                db.execute(
                    "INSERT OR REPLACE INTO definitions VALUES ('G0025', 'ἀγαπάω', 'agapaō', 'to love', ?1)",
                    [&meaning],
                )?;
                Ok(())
            })
            .unwrap();
    }
    fn leave(&self, how: Leave) {
        let code = match how {
            Leave::Verse => self.verse().0,
            Leave::Blank => self.post("/api/blank", json!({})).0,
            Leave::Hymn(id) => self.post("/api/show", json!({"hymn": id})).0,
            Leave::Definition => self.post("/api/show", json!({"definition": "G25"})).0,
        };
        assert_eq!(code, 200);
    }
    fn left(&self, how: Leave) {
        std::thread::sleep(Duration::from_millis(300)); // for anything late to land
        match how {
            Leave::Verse => assert_eq!(self.screen()["title"], "John 3:16"),
            Leave::Blank => assert_eq!(self.screen()["blank"], true),
            Leave::Hymn(_) => assert_eq!(self.screen()["title"], "Song"),
            Leave::Definition => assert_eq!(self.screen()["title"], "to love · G0025"),
        }
        assert_eq!(self.fake.front(), "projector", "{how:?} {:?}", self.fake.calls());
    }
    fn waiting(&self, name: &str) {
        until(name, || self.fake.set(|k| k.waiting.contains(&name)));
    }
    /// The projector is asked for while `held` still has not ended.
    fn asked_at_once(&self, held: &str) {
        until("show_projector", || self.fake.calls().contains(&"show_projector".into()));
        assert!(self.fake.set(|k| k.held.contains(&held)));
    }
}

#[test]
fn a_verse_blank_hymn_or_definition_during_the_switch_to_media_wins() {
    for n in 0..4 {
        let s = server();
        let hymn = json!({"title": "Song", "lyrics": "1. words"});
        let id = s.post("/api/hymns", hymn).1["id"].as_i64().unwrap();
        s.define();
        let how = [Leave::Verse, Leave::Blank, Leave::Hymn(id), Leave::Definition][n];
        s.fake.hold("show_media");
        s.post("/api/media", json!({"link": VIDEO, "name": "Sermon"}));
        s.waiting("show_media");
        s.fake.set(|k| k.calls.clear());
        std::thread::scope(|scope| {
            scope.spawn(|| s.leave(how));
            s.asked_at_once("show_media");
            s.fake.release("show_media");
        });
        s.left(how);
        assert!(s.media().is_null() || s.media()["up"] == false, "{how:?}");
    }
}

#[test]
fn blank_does_not_wait_for_play() {
    let s = server();
    s.put_up(VIDEO);
    s.fake.hold("play");
    std::thread::scope(|scope| {
        scope.spawn(|| s.play());
        s.waiting("play");
        s.fake.set(|k| k.calls.clear());
        // answered too: the BLANK button takes no second tap until then
        s.leave(Leave::Blank);
        s.asked_at_once("play");
        s.fake.release("play");
    });
    s.left(Leave::Blank);
}

#[test]
fn blank_does_not_wait_for_the_video_poll() {
    let s = server();
    s.put_up(VIDEO);
    s.fake.hold("video");
    s.waiting("video");
    s.fake.set(|k| k.calls.clear());
    std::thread::scope(|scope| {
        scope.spawn(|| s.leave(Leave::Blank));
        s.asked_at_once("video");
        s.fake.release("video");
    });
    s.left(Leave::Blank);
}

#[test]
fn blank_does_not_wait_for_queued_slide_presses_and_they_are_dropped() {
    let s = server();
    s.put_up(DESIGN);
    s.fake.hold("next");
    std::thread::scope(|scope| {
        let next = || s.post("/api/next", json!({})).0;
        let first = scope.spawn(next);
        s.waiting("next");
        let queued = [scope.spawn(next), scope.spawn(next), scope.spawn(next)];
        std::thread::sleep(Duration::from_millis(300)); // nothing says they have arrived
        s.fake.set(|k| k.calls.clear());
        scope.spawn(|| s.leave(Leave::Blank));
        s.asked_at_once("next");
        s.fake.release("next");
        first.join().unwrap();
        for press in queued {
            assert_eq!(press.join().unwrap(), 400);
        }
    });
    assert_eq!(s.fake.count("next"), 0);
    s.left(Leave::Blank);
}

#[test]
fn a_slide_press_queued_before_blank_and_unblank_is_dropped() {
    let s = server();
    s.put_up(DESIGN);
    s.fake.hold("next");
    std::thread::scope(|scope| {
        let next = || s.post("/api/next", json!({})).0;
        scope.spawn(next);
        s.waiting("next");
        let queued = scope.spawn(next);
        std::thread::sleep(Duration::from_millis(300));
        scope.spawn(|| s.leave(Leave::Blank));
        until("blank", || s.screen()["blank"] == true);
        scope.spawn(|| s.post("/api/blank", json!({})));
        until("unblank", || s.screen()["blank"] == false);
        s.fake.release("next");
        assert_eq!(queued.join().unwrap(), 400);
    });
    assert_eq!(s.fake.count("next"), 1);
}

#[test]
fn a_first_load_that_fails_late_does_not_touch_the_second() {
    let s = server();
    s.fake.set(|k| k.fail_show_media = true);
    s.fake.hold("show_media");
    s.post("/api/media", json!({"link": VIDEO, "name": "First"}));
    s.waiting("show_media");
    s.fake.hold("load");
    s.post("/api/media", json!({"link": DESIGN, "name": "Second"}));
    s.fake.release("show_media");
    s.waiting("load");
    assert_eq!(s.media()["loading"], "Second");
    assert_eq!(s.media()["note"], Value::Null);
    s.fake.set(|k| k.fail_show_media = false);
    s.fake.release("load");
    until("second up", || s.media()["up"] == true);
    assert_eq!((s.screen()["title"].clone(), s.fake.front()), (json!("Second"), "canva"));
}

#[test]
fn unblank_during_a_held_switch_ends_on_the_media() {
    let s = server();
    s.put_up(VIDEO);
    s.fake.hold("show_projector");
    s.fake.set(|k| k.calls.clear());
    std::thread::scope(|scope| {
        scope.spawn(|| s.leave(Leave::Blank));
        s.waiting("show_projector");
        scope.spawn(|| s.post("/api/blank", json!({})));
        until("brought back", || s.media()["up"] == true);
        s.fake.release("show_projector");
    });
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!((s.screen()["blank"].clone(), s.fake.front()), (json!(false), "youtube"));
    assert_eq!(s.media()["up"], true);
}

#[test]
fn blank_while_the_media_is_coming_back_wins() {
    let s = server();
    s.put_up(VIDEO);
    s.leave(Leave::Blank);
    s.fake.hold("show_media");
    std::thread::scope(|scope| {
        scope.spawn(|| s.post("/api/blank", json!({})));
        s.waiting("show_media");
        s.fake.set(|k| k.calls.clear());
        scope.spawn(|| s.leave(Leave::Blank));
        s.asked_at_once("show_media");
        s.fake.release("show_media");
    });
    s.left(Leave::Blank);
}

#[test]
fn no_internet_under_canva_is_said_and_unsaid() {
    let s = server();
    s.put_up(DESIGN);
    s.fake.set(|k| k.offline = true);
    until("said", || s.media()["note"].as_str().is_some_and(|n| n.contains("internet")));
    assert_eq!(s.media()["up"], true);
    s.fake.set(|k| k.offline = false);
    until("unsaid", || s.media()["note"] == Value::Null);
}

#[test]
fn a_projector_that_would_not_switch_is_said_until_it_does() {
    let s = server();
    s.put_up(VIDEO);
    s.fake.set(|k| (k.fail_projector, k.video) = (true, Some(Ok(Video::Ended))));
    until("both", || {
        let note = s.media()["note"].as_str().unwrap_or_default().to_string();
        note.contains("ended") && note.contains("may still show")
    });
    s.fake.set(|k| (k.fail_projector, k.video) = (false, Some(Ok(Video::Paused))));
    s.put_up(VIDEO);
    assert_eq!(s.media()["note"], Value::Null);
    s.leave(Leave::Verse);
    assert!(s.media().is_null());
}

#[test]
fn a_projector_that_would_not_switch_is_tried_again_without_a_press() {
    let s = server();
    s.put_up(VIDEO);
    s.fake.set(|k| k.fail_projector = true);
    s.leave(Leave::Verse);
    until("said", || s.media()["note"].as_str().is_some_and(|n| n.contains("may still show")));
    s.fake.set(|k| k.fail_projector = false);
    until("switched", || s.media().is_null());
    assert_eq!(s.fake.front(), "projector");
    // and then it is left alone
    let calls = s.fake.count("show_projector");
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(s.fake.count("show_projector"), calls);
}

#[test]
fn a_page_is_not_chosen_in_slides_or_in_an_item_that_is_gone() {
    let s = server();
    s.put_up(DESIGN);
    assert_eq!(s.post("/api/page", json!({"page": 1, "title": "Sermon"})).0, 400);
    assert_eq!(s.verse().0, 200);
    assert_eq!(s.post("/api/page", json!({"page": 1, "title": "Sermon"})).0, 400);
    let (status, screen) = s.post("/api/page", json!({"page": 9, "title": "John 3:16"}));
    assert_eq!((status, &screen["page"]), (200, &json!(0)));
}

#[test]
fn a_video_that_ends_or_fails_goes_to_the_black_page() {
    let s = server();
    for video in [Video::Ended, Video::Failed("YouTube says: no".into())] {
        s.fake.set(|k| k.video = Some(Ok(Video::Paused)));
        s.put_up(VIDEO);
        s.fake.set(|k| (k.video, k.calls) = (Some(Ok(video)), Vec::new()));
        until("black", || s.media()["up"] == false);
        assert_eq!(s.fake.calls(), ["show_projector"]);
        assert!(s.media()["note"] != Value::Null);
        assert_eq!(s.play(), 400);
    }
}

#[test]
fn an_error_from_the_video_state_does_not() {
    let s = server();
    s.put_up(VIDEO);
    s.fake.set(|k| (k.video, k.calls) = (Some(Err("busy".into())), Vec::new()));
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(s.media()["up"], true);
    assert!(s.fake.calls().is_empty());
}

#[test]
fn a_closed_or_restarted_projector_offers_show_again() {
    let s = server();
    s.put_up(VIDEO);
    s.fake.set(|k| k.closed = true);
    until("said so", || s.media()["up"] == false && s.media()["note"] != Value::Null);
    // one try only, and Show again is refused while the window is closed
    assert_eq!(s.post("/api/media/again", json!({})).0, 400);
    s.fake.set(|k| (k.closed, k.window) = (false, "2".into()));
    assert_eq!(s.post("/api/media/again", json!({})).0, 200);
    until("up", || s.media()["up"] == true);
    s.fake.set(|k| (k.window, k.calls) = ("3".into(), Vec::new()));
    until("restart seen", || s.media()["up"] == false);
    std::thread::sleep(Duration::from_millis(1500));
    assert!(s.fake.calls().is_empty(), "{:?}", s.fake.calls());
}

#[test]
fn a_show_media_error_goes_back_to_the_projector_with_the_reason() {
    let s = server();
    s.fake.set(|k| k.fail_show_media = true);
    s.post("/api/media", json!({"link": VIDEO, "name": "Sermon"}));
    until("reason", || s.media()["note"].as_str().is_some_and(|n| n.contains("full screen")));
    assert_eq!(s.fake.calls().last().unwrap(), "show_projector");
    assert_eq!(s.hub.current().kind, "empty");
}

#[test]
fn the_slide_picture_is_only_the_slide_on_screen() {
    let s = server();
    assert_eq!(s.slide().0, 404);
    s.put_up(DESIGN);
    until("a picture", || s.slide().0 == 200);
    let first = s.media()["picture"].clone();
    assert_eq!(s.media()["slide"], json!({"current": 1, "total": 3}));
    s.post("/api/next", json!({}));
    until("the next", || s.slide().1.contains("2, 3"));
    assert_ne!(s.media()["picture"], first);
    s.post("/api/blank", json!({}));
    assert_eq!(s.slide().0, 404);
    s.post("/api/blank", json!({}));
    until("back", || s.slide().0 == 200);
    s.fake.hold("load");
    s.post("/api/media", json!({"link": VIDEO, "name": "Video"}));
    assert_eq!(s.slide().0, 404, "a design or video is loading");
    s.fake.release("load");
    until("video", || s.media()["up"] == true);
    assert_eq!(s.slide().0, 404);
    // the sign-in page has no slide counter, and is never sent even if it seems to
    s.post("/api/media/signin", json!({}));
    until("sign-in", || s.media()["up"] == true);
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(s.slide().0, 404);
}

#[test]
fn after_a_restart_the_projector_is_black_and_the_item_can_be_shown_again() {
    let s = server();
    s.put_up(DESIGN);
    let hub = Hub::load(s.lib.clone()).unwrap();
    let screen = serde_json::to_value(hub.current()).unwrap();
    assert_eq!(screen["kind"], "media");
    assert_eq!(screen["title"], "Sermon");
    assert_eq!(screen["media"]["up"], false);
    assert!(screen["media"]["note"].as_str().unwrap().contains("restarted"));
}

#[test]
fn hymn_music_stops_when_media_is_shown() {
    let s = server();
    let hymn = json!({"title": "Song", "lyrics": "1. words"});
    let id = s.post("/api/hymns", hymn).1["id"].as_i64().unwrap();
    s.post("/api/show", json!({"hymn": id}));
    s.hub.prepare(id, 1, easypresenter::music::Instrument::Piano).unwrap();
    s.put_up(VIDEO);
    assert_eq!(s.screen()["music"], Value::Null);
}

// ── Queue ──

impl Server {
    fn add(&self, what: Value) {
        assert_eq!(self.post("/api/queue/add", what).0, 200);
    }
    fn queue(&self) -> Value {
        let url = format!("{}/api/queue", self.base);
        let mut r = self.agent.get(url).header("cookie", &self.cookie).call().unwrap();
        serde_json::from_str(&r.body_mut().read_to_string().unwrap()).unwrap()
    }
    fn next_item(&self) -> u16 {
        let id = self.queue()["next"]["id"].clone();
        self.post("/api/queue/show", json!({"id": id})).0
    }
}

fn passage_16() -> Value {
    json!({"passage": {"book": 43, "chapter": 3, "start": 16, "end": 16}, "translations": ["KJV"]})
}

#[test]
fn next_item_while_media_is_getting_ready_goes_to_the_one_after() {
    let s = server();
    s.add(json!({"link": VIDEO, "name": "Welcome"}));
    s.add(json!({"link": DESIGN, "name": "Notices"}));
    s.add(passage_16());
    s.fake.hold("load");
    assert_eq!(s.next_item(), 200);
    until("loading", || s.media()["loading"] == "Welcome");
    assert_eq!(s.queue()["next"]["name"], "Notices");
    assert_eq!(s.next_item(), 200);
    until("loading", || s.media()["loading"] == "Notices");
    assert_eq!(s.next_item(), 200);
    s.fake.release("load");
    assert_eq!(s.screen()["kind"], "passage");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!((&s.screen()["kind"], s.fake.front()), (&json!("passage"), "projector"));
}

#[test]
fn a_queued_item_that_cannot_load_leaves_the_screen_and_next_goes_on() {
    let s = server();
    s.verse();
    s.add(json!({"link": VIDEO, "name": "Welcome"}));
    s.add(passage_16());
    s.fake.set(|k| k.fail_load = true);
    assert_eq!(s.next_item(), 200);
    until("said", || s.media()["note"].as_str().is_some_and(|n| n.starts_with("Could not show Welcome")));
    assert_eq!(s.screen()["kind"], "passage");
    // the verse on screen is not the queue's: nothing is marked
    assert_eq!(s.queue()["on"], Value::Null);
    assert_eq!(s.queue()["next"]["name"], "John 3:16 · KJV");
    // once it works it is on screen, marked, and the video waits for Play
    s.fake.set(|k| k.fail_load = false);
    let first = s.queue()["items"][0]["id"].clone();
    s.post("/api/queue/show", json!({"id": first}));
    until("on screen", || s.media()["up"] == true);
    assert_eq!(s.queue()["on"], first);
    assert!(!s.fake.calls().contains(&"play".into()));
}

#[test]
fn the_item_on_screen_keeps_its_mark_until_something_else_is_shown() {
    let s = server();
    s.add(passage_16());
    s.add(json!({"link": VIDEO, "name": "Welcome"}));
    let ids: Vec<Value> = s.queue()["items"].as_array().unwrap().iter().map(|i| i["id"].clone()).collect();
    assert_eq!(s.next_item(), 200);
    assert_eq!(s.queue()["on"], ids[0]);
    // while the next one loads, and after it failed
    s.fake.hold("load");
    s.fake.set(|k| k.fail_load = true);
    assert_eq!(s.next_item(), 200);
    until("loading", || s.media()["loading"] == "Welcome");
    assert_eq!((&s.queue()["on"], &s.media()["queue"]), (&ids[0], &ids[1]));
    s.fake.release("load");
    until("said", || s.media()["note"].is_string());
    assert_eq!(s.queue()["on"], ids[0]);
    // the same verse shown by its own button is not the queue's
    let before = s.hub.queue_number();
    s.verse();
    assert_eq!(s.queue()["on"], Value::Null);
    assert!(s.hub.queue_number() > before, "phones are not told");
}

#[test]
fn a_load_names_the_queue_item_only_when_it_came_from_the_queue() {
    let s = server();
    s.add(json!({"link": VIDEO, "name": "Sermon"}));
    let id = s.queue()["items"][0]["id"].clone();
    s.fake.hold("load");
    assert_eq!(s.post("/api/media", json!({"link": VIDEO, "name": "Sermon"})).0, 200);
    until("loading", || s.media()["loading"] == "Sermon");
    assert_eq!(s.media()["queue"], Value::Null);
    assert_eq!(s.post("/api/queue/show", json!({"id": id})).0, 200);
    until("loading", || s.media()["queue"] == id);
    s.fake.release("load");
    until("on screen", || s.media()["up"] == true);
    assert_eq!(s.queue()["on"], id);
    // Show again keeps it
    s.fake.set(|k| k.window = "restarted".into());
    until("closed", || s.media()["up"] == false);
    assert_eq!(s.post("/api/media/again", json!({})).0, 200);
    until("on screen", || s.media()["up"] == true);
    assert_eq!(s.queue()["on"], id);
}

#[test]
fn the_queue_goes_from_media_to_a_file_and_back() {
    let s = server();
    std::fs::create_dir_all(s._dir.path().join("files")).unwrap();
    std::fs::write(s._dir.path().join("files/p.png"), b"bytes").unwrap();
    let listed = "INSERT INTO files(file, name) VALUES ('p.png', 'Picnic')";
    s.lib.with(|db| Ok(db.execute_batch(listed)?)).unwrap();
    assert_eq!(s.post("/api/queue/add", json!({"link": VIDEO, "name": "Sermon"})).0, 200);
    assert_eq!(s.post("/api/queue/add", json!({"file": "p.png"})).0, 200);
    let show = |id: u32| assert_eq!(s.post("/api/queue/show", json!({"id": id})).0, 200);
    show(1);
    until("video up", || s.media()["up"] == true);
    show(2);
    until("the projector page is back", || s.fake.front() == "projector");
    let screen = s.screen();
    assert_eq!((&screen["kind"], &screen["media"]), (&json!("file"), &Value::Null));
    show(1);
    until("video up again", || s.media()["up"] == true);
    assert_eq!(s.screen()["file"], Value::Null);
}

// ── A load that is no longer wanted ──

fn esv_16() -> Value {
    json!({"passage": {"book": 43, "chapter": 3, "start": 16, "end": 16}, "translations": ["ESV"]})
}

impl Server {
    fn hymn(&self) -> Value {
        let hymn = json!({"title": "Song", "lyrics": "1. words\n\n2. more"});
        self.post("/api/hymns", hymn).1["id"].clone()
    }
    fn loading_video(&self) {
        self.fake.hold("load");
        assert_eq!(self.post("/api/media", json!({"link": VIDEO, "name": "Sermon"})).0, 200);
        until("loading", || self.fake.calls().contains(&"load".into()));
    }
}

#[test]
fn a_passage_still_to_be_fetched_stops_a_load() {
    for (queued, pages) in [false, true].into_iter().flat_map(|q| ["ok", "broken", "offline"].map(|p| (q, p))) {
        let s = server();
        let id = s.hymn();
        s.post("/api/show", json!({"hymn": id}));
        s.fake.hold("page");
        s.fake.set(|k| k.pages = pages);
        if queued {
            s.add(esv_16());
        }
        s.loading_video();
        let (status, _) = match queued {
            true => s.post("/api/queue/show", json!({"id": s.queue()["items"][0]["id"]})),
            false => s.post("/api/show", esv_16()),
        };
        assert_eq!(status, 200, "{queued} {pages}");
        // stopped by the press itself, not by what the fetch brings
        until("stopped", || s.fake.calls().contains(&"load stopped".into()));
        assert_eq!(s.media()["loading"], Value::Null);
        s.fake.release("page");
        let title = if pages == "ok" { "John 3:16" } else { "Song" };
        until("settled", || s.screen()["title"] == title);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(s.screen()["title"], title, "{queued} {pages}");
        assert!(!s.fake.calls().contains(&"show_media".into()), "{queued} {pages}");
    }
}

#[test]
fn a_passage_still_to_be_fetched_brings_the_older_video_back() {
    let s = server();
    s.put_up(VIDEO);
    s.fake.hold("page");
    // a load past being stopped, as one that is settling is
    s.fake.set(|k| (k.deaf_load, k.calls) = (true, Vec::new()));
    s.fake.hold("load");
    s.post("/api/media", json!({"link": DESIGN, "name": "Notices"}));
    until("loading", || s.fake.calls().contains(&"load".into()));
    assert_eq!(s.post("/api/show", esv_16()).0, 200);
    until("back", || s.media()["up"] == true);
    assert_eq!((s.screen()["title"].clone(), s.fake.front()), (json!("Sermon"), "youtube"));
    s.fake.release("load");
    s.fake.release("page");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!((s.screen()["title"].clone(), s.fake.front()), (json!("Sermon"), "youtube"));
}

#[test]
fn a_video_already_in_the_tab_is_not_brought_back_as_the_older_one() {
    let s = server_settling(Duration::from_millis(1500));
    s.put_up(DESIGN);
    s.fake.set(|k| k.calls.clear());
    s.fake.hold("page");
    s.post("/api/media", json!({"link": VIDEO, "name": "Sermon"}));
    until("settling", || s.fake.calls().contains(&"loaded".into()));
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(s.post("/api/show", esv_16()).0, 200);
    s.fake.release("page");
    std::thread::sleep(Duration::from_millis(1800));
    assert_eq!(s.fake.front(), "projector");
    assert!(!s.fake.calls().contains(&"show_media".into()), "{:?}", s.fake.calls());
}

#[test]
fn next_and_back_on_a_hymn_stop_a_load() {
    for path in ["/api/next", "/api/back"] {
        let s = server();
        let id = s.hymn();
        s.post("/api/show", json!({"hymn": id}));
        s.loading_video();
        assert_eq!(s.post(path, json!({})).0, 200);
        until("stopped", || s.fake.calls().contains(&"load stopped".into()));
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!((s.screen()["title"].clone(), s.fake.front()), (json!("Song"), "projector"));
        assert_eq!(s.media()["loading"], Value::Null);
    }
}

#[test]
fn next_on_canva_leaves_a_load_alone() {
    let s = server();
    s.put_up(DESIGN);
    s.loading_video();
    assert_eq!(s.post("/api/next", json!({})).0, 400);
    assert_eq!(s.media()["loading"], "Sermon");
    s.fake.release("load");
    until("video up", || s.media()["up"] == true);
    assert_eq!(s.fake.front(), "youtube");
}

#[test]
fn a_load_that_ends_before_the_browser_hears_the_stop_does_not_come_back() {
    let s = server();
    s.put_up(DESIGN);
    s.fake.set(|k| (k.deaf_load, k.calls) = (true, Vec::new()));
    s.loading_video();
    s.fake.hold("page");
    s.fake.hold("show_projector");
    std::thread::scope(|scope| {
        let press = scope.spawn(|| s.post("/api/show", esv_16()).0);
        until("stopping", || s.fake.set(|k| k.waiting.contains(&"show_projector")));
        s.fake.release("load");
        until("loaded", || s.fake.calls().contains(&"loaded".into()));
        std::thread::sleep(Duration::from_millis(100));
        s.fake.release("show_projector");
        assert_eq!(press.join().unwrap(), 200);
    });
    std::thread::sleep(Duration::from_millis(300));
    assert!(!s.fake.calls().contains(&"show_media".into()), "{:?}", s.fake.calls());
    assert_eq!(s.fake.front(), "projector");
    s.fake.release("page");
}

#[test]
fn a_late_stop_leaves_a_newer_load_alone() {
    let s = server();
    s.loading_video();
    let stage = Stage::new(s.hub.clone(), Some(s.fake.clone()), Duration::ZERO);
    s._runtime.block_on(stage.stopped());
    std::thread::sleep(Duration::from_millis(100));
    assert!(!s.fake.calls().contains(&"load stopped".into()));
    s.fake.release("load");
    until("on screen", || s.media()["up"] == true);
}
