//! Canva and YouTube: the real server and live state, with a fake in place of the browser.

use easypresenter::import::import_bible;
use easypresenter::library::Library;
use easypresenter::live::Hub;
use easypresenter::media::{Media, Slide, Video};
use easypresenter::server::{App, router};
use easypresenter::stage::{Player, Work};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;

#[derive(Default)]
struct Knobs {
    calls: Vec<String>,
    fail_load: bool,
    hold_load: bool,
    fail_projector: bool,
    fail_show_media: bool,
    video: Option<Result<Video, String>>,
    slide: Option<(u32, u32)>,
    window: String,
    closed: bool,
}

/// Records what it is asked. A held load ends, as the real one does, when the projector is asked for.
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
}

fn done<'a, T: Send + 'a>(value: easypresenter::Result<T>) -> Work<'a, T> {
    Box::pin(async move { value })
}

impl Player for Fake {
    fn window(&self) -> Option<String> {
        self.set(|k| (!k.closed).then(|| k.window.clone()))
    }
    fn load<'a>(&'a self, _: &'a Media) -> Work<'a, ()> {
        let mut stop = self.stop.subscribe();
        Box::pin(async move {
            self.call("load");
            while self.set(|k| k.hold_load) {
                tokio::select! {
                    _ = stop.changed() => {
                        self.call("load stopped");
                        return Err("loading was stopped".into());
                    }
                    _ = tokio::time::sleep(Duration::from_millis(10)) => {}
                }
            }
            self.call("loaded");
            match self.set(|k| k.fail_load) {
                true => Err("Could not open the page. Is the internet working?".into()),
                false => Ok(()),
            }
        })
    }
    fn show_media(&self) -> Work<'_, ()> {
        self.call("show_media");
        done(match self.set(|k| k.fail_show_media) {
            true => Err("The video could not be shown full screen.".into()),
            false => Ok(()),
        })
    }
    fn show_projector(&self) -> Work<'_, ()> {
        self.call("show_projector");
        self.stop.send_replace(());
        done(match self.set(|k| k.fail_projector) {
            true => Err("the projector browser refused".into()),
            false => Ok(()),
        })
    }
    fn next(&self) -> Work<'_, ()> {
        self.call("next");
        self.set(|k| k.slide = k.slide.map(|(n, of)| (of.min(n + 1), of)));
        done(Ok(()))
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
    fn video(&self) -> Work<'_, Option<Video>> {
        done(match self.set(|k| k.video.clone()) {
            Some(Ok(video)) => Ok(Some(video)),
            Some(Err(why)) => Err(why.into()),
            None => Ok(None),
        })
    }
    fn play(&self) -> Work<'_, ()> {
        self.call("play");
        done(Ok(()))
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

fn server() -> Server {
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
        follow_url: String::new(),
        data: dir.path().into(),
        fetch: Arc::new(|_| Err("no network".into())),
        pause: Duration::ZERO,
        player: Some(fake.clone()),
        settle: Duration::from_millis(50),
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
    server.post("/api/setup", json!({"pin": "1234"}));
    let url = format!("{}/api/login", server.base);
    let r = server.agent.post(url).header("content-type", "application/json");
    let r = r.send(json!({"pin": "1234"}).to_string()).unwrap();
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
    assert_eq!(s.fake.calls(), ["show_projector"]);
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
    s.fake.set(|k| k.hold_load = true);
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
    s.post("/api/media", json!({"link": VIDEO, "name": "Sermon"}));
    until("loaded", || s.fake.calls().contains(&"loaded".into()));
    s.verse();
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(s.screen()["title"], "John 3:16");
    assert!(!s.fake.calls().contains(&"show_media".into()));
}

#[test]
fn a_phone_that_disconnects_during_load_leaves_no_tab_behind() {
    let s = server();
    s.fake.set(|k| k.hold_load = true);
    let phone: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_millis(300)))
        .build()
        .into();
    let request = phone.post(format!("{}/api/media", s.base)).header("cookie", &s.cookie);
    let body = json!({"link": DESIGN, "name": "Sermon"}).to_string();
    let _ = request.header("content-type", "application/json").send(body);
    drop(phone);
    std::thread::sleep(Duration::from_millis(400));
    // the load is still the program's to finish, and it does
    s.fake.set(|k| k.hold_load = false);
    until("shown", || s.fake.calls().contains(&"show_media".into()));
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
    s.fake.set(|k| k.hold_load = true);
    s.post("/api/media", json!({"link": VIDEO, "name": "Video"}));
    assert_eq!(s.slide().0, 404, "a design or video is loading");
    s.fake.set(|k| k.hold_load = false);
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
