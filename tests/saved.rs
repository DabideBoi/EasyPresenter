//! The saved translations through the real server, with a fake Bible Gateway.

use easypresenter::import::import_bible;
use easypresenter::library::Library;
use easypresenter::live::Hub;
use easypresenter::server::{App, router};
use serde_json::{Value, json};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Fake {
    calls: Mutex<Vec<(Instant, String)>>,
    offline: AtomicBool,
    /// Held by a test to keep a fetch waiting.
    hang: Mutex<()>,
    running: AtomicUsize,
    most: AtomicUsize,
    /// "layout" or "403": how Bible Gateway fails.
    broken: Mutex<&'static str>,
}

impl Fake {
    /// An invented page for `?search=Book+3%3A16-18&version=X`.
    fn get(&self, url: &str) -> easypresenter::Result<Vec<u8>> {
        self.calls.lock().unwrap().push((Instant::now(), url.into()));
        let now = self.running.fetch_add(1, Ordering::SeqCst) + 1;
        self.most.fetch_max(now, Ordering::SeqCst);
        drop(self.hang.lock().unwrap());
        std::thread::sleep(Duration::from_millis(30));
        self.running.fetch_sub(1, Ordering::SeqCst);
        if self.offline.load(Ordering::SeqCst) {
            return Err("no network".into());
        }
        match *self.broken.lock().unwrap() {
            "403" => return Err(ureq::Error::StatusCode(403).into()),
            "layout" => return Ok(b"<div class=\"passage-new\">invented</div>".to_vec()),
            _ => {}
        }
        let (search, version) = url.split_once("?search=").unwrap().1.split_once("&version=").unwrap();
        let (book, place) = search.rsplit_once('+').unwrap();
        let (chapter, range) = place.split_once("%3A").map_or((place, None), |(c, r)| (c, Some(r)));
        let chapter: u16 = chapter.parse().unwrap();
        let osis = match book { "John" => "John", "Mark" => "Mark", "Psalms" => "Ps", "Jude" => "Jude", other => panic!("{other}") };
        let mut length = length(osis, chapter);
        // a translation whose chapter is one verse shorter
        if version == "LSB" {
            length -= 1;
        }
        let (start, end) = match range {
            None => (1, length),
            Some(r) => match r.split_once('-') {
                Some((a, b)) => (a.parse().unwrap(), b.parse().unwrap()),
                None => (r.parse().unwrap(), r.parse().unwrap()),
            },
        };
        let mut page = format!("<div class=\"version-{version}\">");
        for n in start..=end {
            // verses the editions leave out; AMP's is one that no edition should
            if matches!((version, osis, chapter, n), ("ESV", "John", 5, 4) | ("ESV", "Mark", 9, 44 | 46) | ("AMP", "John", 5, 7)) {
                continue;
            }
            // NASB joins John 3:16 and 17
            if version == "NASB" && osis == "John" && n == 17 {
                continue;
            }
            let mut class = format!("{osis}-{chapter}-{n}");
            if version == "NASB" && osis == "John" && n == 16 {
                class += &format!(" {osis}-{chapter}-17");
            }
            // long enough that a screen would break right after verse 16
            let long = if version == "NASB" { "made up ".repeat(if n == 16 { 45 } else { 20 }) } else { String::new() };
            page += &format!("<span class=\"text {class}\">{version} invented {n} {long}</span>");
        }
        Ok((page + "</div>").into_bytes())
    }

    fn calls(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

fn length(osis: &str, chapter: u16) -> u16 {
    match (osis, chapter) {
        ("John", 3) => 36,
        ("John", 5) => 47,
        ("Mark", 9) => 50,
        ("Jude", 1) => 25,
        ("Ps", 119) => 176,
        ("Ps", 78) => 72,
        ("Ps", 89) => 52,
        other => panic!("{other:?}"),
    }
}

fn bible() -> String {
    let chapter = |osis, n: u16| {
        let verses: Vec<_> = (1..=length(osis, n))
            .map(|v| json!({"verse": v, "text": format!("King James {v}")}))
            .collect();
        json!({"chapter": n, "verses": verses})
    };
    json!({"books": [
        {"name": "John", "chapters": [chapter("John", 3), chapter("John", 5)]},
        {"name": "Mark", "chapters": [chapter("Mark", 9)]},
        {"name": "Jude", "chapters": [chapter("Jude", 1)]},
        {"name": "Psalms", "chapters": [chapter("Ps", 78), chapter("Ps", 89), chapter("Ps", 119)]},
    ]})
    .to_string()
}

struct Server {
    base: String,
    agent: ureq::Agent,
    cookie: String,
    hub: Arc<Hub>,
    lib: Arc<Library>,
    fake: Arc<Fake>,
    _runtime: tokio::runtime::Runtime,
}

fn server(dir: &Path, pause: Duration) -> Server {
    let lib = Arc::new(Library::open(&dir.join("library.db")).unwrap());
    if lib.verse_count("KJV").unwrap() == 0 {
        import_bible(&lib, "KJV", &bible()).unwrap();
    }
    let hub = Arc::new(Hub::load(lib.clone()).unwrap());
    let fake = Arc::new(Fake::default());
    let pages = fake.clone();
    let app = App {
        lib: lib.clone(),
        hub: hub.clone(),
        projector: None,
        follow_url: Arc::new(String::new),
        data: dir.into(),
        fetch: Arc::new(|_| Err("no network".into())),
        pause: Duration::ZERO,
        words: Arc::default(),
        player: None,
        settle: Duration::ZERO,
        pages: Arc::new(move |url| pages.get(url)),
        page_pause: pause,
    };
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let service = router(app).into_make_service_with_connect_info::<SocketAddr>();
    runtime.spawn(async move { axum::serve(listener, service).await.unwrap() });
    let config = ureq::Agent::config_builder()
        .max_idle_connections(0)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(5)));
    let mut s = Server { base, agent: config.build().into(), cookie: String::new(), hub, lib, fake, _runtime: runtime };
    // refused when the PIN is there already, after a restart
    s.post("/api/setup", json!({"pin": "123456"}));
    let url = format!("{}/api/login", s.base);
    let r = s.agent.post(url).header("content-type", "application/json").send(json!({"pin": "123456"}).to_string()).unwrap();
    s.cookie = r.headers()["set-cookie"].to_str().unwrap().split(';').next().unwrap().into();
    s
}

fn passage(book: u8, chapter: u16, start: u16, end: u16) -> Value {
    json!({"book": book, "chapter": chapter, "start": start, "end": end})
}

fn john(start: u16, end: u16) -> Value {
    passage(43, 3, start, end)
}

impl Server {
    fn get(&self, path: &str) -> (u16, Value) {
        let url = format!("{}{path}", self.base);
        let mut r = self.agent.get(url).header("cookie", &self.cookie).call().unwrap();
        let text = r.body_mut().read_to_string().unwrap();
        (r.status().as_u16(), serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    fn post(&self, path: &str, body: Value) -> (u16, Value) {
        let url = format!("{}{path}", self.base);
        let request = self.agent.post(url).header("cookie", &self.cookie);
        let mut r = request.header("content-type", "application/json").send(body.to_string()).unwrap();
        let text = r.body_mut().read_to_string().unwrap();
        (r.status().as_u16(), serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    fn show(&self, passage: Value, translations: &[&str]) -> Value {
        let (status, body) = self.post("/api/show", json!({"passage": passage, "translations": translations}));
        assert_eq!(status, 200, "{body}");
        body
    }

    /// One look at a preview; `ticket` is from the look before.
    fn look(&self, p: &Value, translations: &str, ticket: Option<u64>) -> Value {
        let ticket = ticket.map_or(String::new(), |t| format!("&ticket={t}"));
        let (status, body) = self.get(&format!(
            "/api/preview?book={}&chapter={}&start={}&end={}&translations={translations}{ticket}",
            p["book"], p["chapter"], p["start"], p["end"]
        ));
        assert_eq!(status, 200, "{body}");
        body
    }

    /// Looks as the page does until the preview is there or given up.
    fn preview(&self, p: Value, translations: &str) -> Value {
        let mut body = self.look(&p, translations, None);
        let ticket = body["waiting"]["ticket"].as_u64();
        for _ in 0..1000 {
            if body["waiting"].is_null() {
                return body;
            }
            std::thread::sleep(Duration::from_millis(10));
            body = self.look(&p, translations, ticket);
        }
        panic!("still waiting: {body}");
    }

    /// Follows a Show that had to be fetched to its end.
    fn wait(&self, body: &Value) -> Value {
        let ticket = body["waiting"]["ticket"].as_u64().unwrap_or_else(|| panic!("not waiting: {body}"));
        for _ in 0..500 {
            let (status, body) = self.get(&format!("/api/saved/wait?ticket={ticket}"));
            assert_eq!(status, 200, "{body}");
            if body["waiting"].is_null() {
                return body;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("still waiting");
    }

    fn held(&self, translation: &str) -> usize {
        let count = self.lib.with(|db| {
            let sql = "SELECT count(*) FROM saved_verse WHERE translation=?1";
            Ok(db.query_row(sql, [translation], |r| r.get::<_, i64>(0))?)
        });
        count.unwrap() as usize
    }
}

fn texts(screen: &Value, column: usize) -> Vec<String> {
    let verses = screen["columns"][column]["verses"].as_array().unwrap();
    verses.iter().map(|v| v["text"].as_str().unwrap().into()).collect()
}

fn until(mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(8);
    while !done() {
        assert!(Instant::now() < end, "never happened");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_saved_passage_is_shown_at_once_and_offline() {
    let dir = tempfile::tempdir().unwrap();
    let s = server(dir.path(), Duration::from_millis(100));
    let body = s.show(john(16, 16), &["ESV"]);
    assert_eq!(s.wait(&body)["shown"], true);
    assert_eq!(texts(&serde_json::to_value(s.hub.current()).unwrap(), 0), ["ESV invented 16"]);
    s.fake.offline.store(true, Ordering::SeqCst);
    s.show(john(1, 1), &["KJV"]);
    let preview = s.preview(john(16, 16), "ESV");
    assert_eq!(texts(&preview, 0), ["ESV invented 16"]);
    let shown = s.show(john(16, 16), &["ESV"]);
    assert_eq!((shown["title"].as_str(), texts(&shown, 0).len()), (Some("John 3:16"), 1));
    assert_eq!(s.fake.calls(), 1, "nothing asked twice");
}

#[test]
fn not_saved_and_offline_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let s = server(dir.path(), Duration::ZERO);
    s.show(john(1, 1), &["KJV"]);
    s.fake.offline.store(true, Ordering::SeqCst);
    let body = s.show(john(16, 16), &["ESV"]);
    let end = s.wait(&body);
    assert_eq!(end["unsaved"]["translation"], "ESV", "{end}");
    assert_eq!(end["unsaved"]["sentence"], "This passage isn't saved in ESV. Show it in KJV or ADB1905?");
    let preview = s.preview(john(16, 16), "ESV");
    assert_eq!(preview["unsaved"]["sentence"], end["unsaved"]["sentence"]);
    let now = s.hub.current();
    assert_eq!((now.title.as_str(), now.columns[0].translation.as_str()), ("John 3:1", "KJV"));
    assert_eq!(s.held("ESV"), 0);
}

#[test]
fn requests_keep_apart_however_many_phones_ask() {
    let dir = tempfile::tempdir().unwrap();
    let pause = Duration::from_millis(300);
    let s = server(dir.path(), pause);
    std::thread::scope(|scope| {
        for (verse, name) in [(1, "ESV"), (2, "AMP")] {
            let s = &s;
            scope.spawn(move || s.preview(john(verse, verse), name));
        }
        let body = s.show(john(3, 3), &["NASB", "LSB"]);
        assert_eq!(s.wait(&body)["shown"], true);
    });
    until(|| s.fake.calls() == 4);
    let calls = s.fake.calls.lock().unwrap();
    for pair in calls.windows(2) {
        assert!(pair[1].0 - pair[0].0 >= pause, "{:?}", pair[1].0 - pair[0].0);
    }
    assert_eq!(s.fake.most.load(Ordering::SeqCst), 1);
}

#[test]
fn the_wait_is_told_and_a_show_overtakes_a_waiting_preview() {
    let dir = tempfile::tempdir().unwrap();
    let s = server(dir.path(), Duration::from_secs(2));
    s.preview(john(1, 1), "ESV");
    let waiting = s.look(&john(2, 2), "ESV", None);
    let ticket = waiting["waiting"]["ticket"].as_u64();
    assert_eq!(waiting["waiting"]["seconds"], 2, "{waiting}");
    let show = s.show(john(3, 3), &["ESV"]);
    until(|| {
        s.look(&john(2, 2), "ESV", ticket);
        s.fake.calls() == 2
    });
    assert!(s.fake.calls.lock().unwrap()[1].1.contains("3%3A3&"), "the Show goes first");
    assert_eq!(s.wait(&show)["shown"], true);
}

#[test]
fn a_preview_nobody_is_looking_at_is_not_fetched_and_the_latest_wins() {
    let dir = tempfile::tempdir().unwrap();
    let s = server(dir.path(), Duration::from_secs(5));
    s.preview(john(1, 1), "ESV");
    s.look(&john(2, 2), "ESV", None);
    let third = s.look(&john(3, 3), "ESV", None);
    let ticket = third["waiting"]["ticket"].as_u64();
    // only the newest is still looked at: it is the one fetched
    until(|| s.look(&john(3, 3), "ESV", ticket)["waiting"].is_null());
    assert_eq!(s.fake.calls(), 2);
    assert!(s.fake.calls.lock().unwrap()[1].1.contains("3%3A3&"));
    s.look(&john(4, 4), "ESV", None);
    std::thread::sleep(Duration::from_secs(6));
    assert_eq!(s.fake.calls(), 2);
}

#[test]
fn blank_next_and_another_show_do_not_wait_and_win() {
    let dir = tempfile::tempdir().unwrap();
    let s = server(dir.path(), Duration::ZERO);
    s.show(passage(19, 119, 1, 30), &["KJV"]);
    for (verse, action) in [(1, "blank"), (2, "next"), (3, "show")] {
        let held = s.fake.hang.lock().unwrap();
        let body = s.show(john(verse, verse), &["ESV"]);
        until(|| s.fake.calls() == verse as usize);
        let asked = Instant::now();
        match action {
            "show" => drop(s.show(john(20, 20), &["KJV"])),
            _ => assert_eq!(s.post(&format!("/api/{action}"), json!({})).0, 200),
        }
        assert!(asked.elapsed() < Duration::from_secs(2), "{action} waited");
        let before = serde_json::to_string(&s.hub.current()).unwrap();
        drop(held);
        let end = s.wait(&body);
        assert!(end["dropped"].is_string(), "{action}: {end}");
        until(|| s.held("ESV") == verse as usize);
        assert_eq!(serde_json::to_string(&s.hub.current()).unwrap(), before, "{action}");
    }
}

#[test]
fn never_more_than_250_verses_nor_a_whole_book_also_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    {
        let s = server(dir.path(), Duration::ZERO);
        for p in [passage(19, 119, 1, 999), passage(19, 78, 1, 999), passage(19, 89, 1, 999)] {
            let shown = s.preview(p, "ESV");
            assert_eq!(shown["kind"], "passage", "{shown}");
            assert!(s.held("ESV") <= 250);
        }
        // the whole book is shown, but not all of it is kept
        let shown = s.show(passage(65, 1, 1, 999), &["ESV"]);
        assert_eq!(s.wait(&shown)["shown"], true);
        assert_eq!(s.hub.current().title, "Jude 1");
        let mut verses = Vec::new();
        for _ in 0..s.hub.current().pages {
            verses.extend(s.hub.current().columns[0].verses.iter().map(|v| v.n));
            s.post("/api/next", json!({}));
        }
        assert_eq!(verses, (1..=25).collect::<Vec<u16>>());
        let jude = s.lib.with(|db| Ok(db.query_row(
            "SELECT count(*) FROM saved_verse WHERE book=65", [], |r| r.get::<_, i64>(0))?));
        assert_eq!(jude.unwrap(), 24);
        assert!(s.held("ESV") <= 250);
        let (_, list) = s.get("/api/saved");
        let esv = &list.as_array().unwrap()[1];
        assert_eq!((esv["translation"].as_str(), esv["limit"].as_u64()), (Some("ESV"), Some(250)));
        assert_eq!(esv["used"].as_u64(), Some(s.held("ESV") as u64));
    }
    let s = server(dir.path(), Duration::ZERO);
    assert!(s.held("ESV") <= 250);
    for p in [passage(19, 119, 1, 999), passage(19, 78, 1, 999), passage(65, 1, 1, 999), passage(19, 89, 1, 999)] {
        s.preview(p, "ESV");
        assert!(s.held("ESV") <= 250);
    }
}

#[test]
fn a_joined_verse_beside_another_translation() {
    let dir = tempfile::tempdir().unwrap();
    let s = server(dir.path(), Duration::ZERO);
    let both = s.preview(john(16, 18), "NASB,KJV");
    let numbers = |c: usize| -> Vec<u64> {
        both["columns"][c]["verses"].as_array().unwrap().iter().map(|v| v["n"].as_u64().unwrap()).collect()
    };
    // the page holds the whole group, and the other column the same verses
    assert_eq!((numbers(0), numbers(1)), (vec![16, 17], vec![16, 17]), "{both}");
    assert_eq!(texts(&both, 0)[1], "");
    // asking for the follower alone brings the group, in both columns and the title
    s.preview(john(16, 16), "NASB");
    let seventeen = s.preview(john(17, 17), "KJV,NASB");
    assert_eq!(seventeen["title"], "John 3:16-17");
    assert_eq!(texts(&seventeen, 0), ["King James 16", "King James 17"]);
}

#[test]
fn a_joined_group_is_asked_of_the_other_saved_translation_too() {
    let dir = tempfile::tempdir().unwrap();
    let s = server(dir.path(), Duration::ZERO);
    s.preview(john(16, 16), "ESV");
    s.preview(john(16, 16), "NASB");
    // ESV has verse 16 only, and NASB's group runs to 17: no column may be left empty
    let both = s.preview(john(16, 16), "ESV,NASB");
    assert_eq!(texts(&both, 0), ["ESV invented 16", "ESV invented 17"], "{both}");
    assert_eq!(s.fake.calls(), 3);
    // a verse the chapter does not have is not sent for, again and again
    let (status, error) = s.get("/api/preview?book=43&chapter=3&start=40&end=40&translations=ESV");
    assert_eq!(status, 400, "{error}");
    assert_eq!(s.fake.calls(), 3);
}

#[test]
fn a_chapter_with_another_verse_count_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let s = server(dir.path(), Duration::ZERO);
    let lsb = s.preview(john(1, 999), "LSB");
    let warning = lsb["warning"].as_str().unwrap_or_default();
    assert!(warning.contains("35") && warning.contains("36"), "{lsb}");
    assert!(s.preview(john(1, 999), "ESV")["warning"].is_null());
    assert!(s.preview(john(1, 2), "LSB")["warning"].is_null());
}

#[test]
fn an_older_library_gains_the_saved_tables() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("library.db");
    {
        let lib = Library::open(&path).unwrap();
        import_bible(&lib, "KJV", &bible()).unwrap();
        lib.set_setting("monitor", "kept").unwrap();
        lib.with(|db| Ok(db.execute_batch("DROP TABLE saved_verse; DROP TABLE saved_permission")?)).unwrap();
    }
    {
        let s = server(dir.path(), Duration::ZERO);
        assert_eq!(s.lib.setting("monitor").unwrap().as_deref(), Some("kept"));
        assert_eq!(s.lib.verse_count("KJV").unwrap(), 458);
        assert_eq!(texts(&s.preview(john(16, 16), "ESV"), 0), ["ESV invented 16"]);
    }
    let _again = Library::open(&path).unwrap();
    let log = std::fs::metadata(dir.path().join("library.db-wal")).map_or(0, |m| m.len());
    assert_eq!(log, 0, "bytes written by opening");
}

#[test]
fn a_permitted_copy_needs_its_note() {
    let dir = tempfile::tempdir().unwrap();
    let s = server(dir.path(), Duration::ZERO);
    s.fake.offline.store(true, Ordering::SeqCst);
    let mut verses: Vec<Value> = (1..=300)
        .map(|v| json!({"book": 19, "chapter": 119, "verse": v, "text": format!("permitted {v} {}", "x".repeat(9000))}))
        .collect();
    verses.push(json!({"book": 43, "chapter": 3, "verse": 16, "text": "permitted sixteen"}));
    let json = Value::Array(verses).to_string();
    let copy = |note: &str| json!({"translation": "MBBTAG", "permission": note, "json": json});
    let (status, error) = s.post("/api/saved/import", copy("  "));
    assert_eq!(status, 400, "{error}");
    assert_eq!(s.held("MBBTAG"), 0);
    let (status, done) = s.post("/api/saved/import", copy("Letter of 1 May"));
    assert_eq!((status, done["verses"].as_u64()), (200, Some(301)), "{done}");
    assert_eq!(s.held("MBBTAG"), 301);
    assert_eq!(texts(&s.show(john(16, 16), &["MBBTAG"]), 0), ["permitted sixteen"]);
    assert_eq!(s.hub.current().title, "Juan 3:16");
    let (_, list) = s.get("/api/saved");
    assert_eq!(list[4]["permitted"], true, "{list}");
    // a whole chapter of a copy that leaves verses out is not sent for
    assert_eq!(texts(&s.preview(john(1, 999), "MBBTAG"), 0), ["permitted sixteen"]);
    assert_eq!(s.fake.calls(), 0);
}

#[test]
fn the_new_routes_need_the_pin_and_info_lists_the_translations() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = server(dir.path(), Duration::ZERO);
    let (_, info) = s.get("/api/info");
    assert_eq!(info["saved"], json!(["AMP", "ESV", "NASB", "LSB", "MBBTAG"]));
    s.cookie.clear();
    for path in ["/api/saved", "/api/saved/wait?ticket=1",
        "/api/preview?book=43&chapter=3&start=1&end=1&translations=ESV"] {
        assert_eq!(s.get(path).0, 401, "{path}");
    }
    let copy = json!({"translation": "ESV", "permission": "x", "json": "[]"});
    assert_eq!(s.post("/api/saved/import", copy).0, 401);
    assert_eq!(s.post("/api/show", json!({"passage": john(1, 1), "translations": ["ESV"]})).0, 401);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(s.fake.calls(), 0);
}

fn live(s: &Server) -> Value {
    serde_json::to_value(s.hub.current()).unwrap()
}

fn numbers(screen: &Value, column: usize) -> Vec<u64> {
    let verses = screen["columns"][column]["verses"].as_array().unwrap();
    verses.iter().map(|v| v["n"].as_u64().unwrap()).collect()
}

#[test]
fn blank_next_and_back_do_not_need_the_library_again() {
    let dir = tempfile::tempdir().unwrap();
    let s = server(dir.path(), Duration::ZERO);
    // a whole book: shown, but held only in memory
    let shown = s.show(passage(65, 1, 1, 999), &["ESV"]);
    assert_eq!(s.wait(&shown)["shown"], true);
    let first = numbers(&live(&s), 0);
    // four more of the kind push it out
    for start in 21..=24 {
        s.preview(passage(65, 1, start, 25), "ESV");
    }
    let (status, body) = s.post("/api/blank", json!({}));
    assert_eq!((status, body["blank"].as_bool()), (200, Some(true)), "{body}");
    s.post("/api/blank", json!({}));
    let (status, next) = s.post("/api/next", json!({}));
    assert_eq!((status, next["page"].as_u64()), (200, Some(1)), "{next}");
    assert_eq!(numbers(&next, 0).last(), Some(&25));
    let (_, back) = s.post("/api/back", json!({}));
    assert_eq!(numbers(&back, 0), first);
    // nor after the store has lost it
    s.lib.with(|db| Ok(db.execute("DELETE FROM saved_verse", [])?)).unwrap();
    s.hub.refresh();
    assert_eq!(numbers(&live(&s), 0), first);
    assert_eq!(s.post("/api/blank", json!({})).0, 200);
}

const LEFT_OUT: &str = "The ESV leaves out John 5:4.";

#[test]
fn a_verse_the_edition_leaves_out_is_said_and_the_rest_shown() {
    let dir = tempfile::tempdir().unwrap();
    let without = [1, 2, 3, 5, 6, 7, 8, 9];
    {
        let s = server(dir.path(), Duration::ZERO);
        let body = s.show(passage(43, 5, 1, 9), &["ESV"]);
        assert_eq!(s.wait(&body)["shown"], true);
        let now = live(&s);
        assert_eq!((numbers(&now, 0), now["warning"].as_str()), (without.to_vec(), Some(LEFT_OUT)), "{now}");
        assert!(texts(&now, 0).iter().all(|t| t.starts_with("ESV invented")), "{now}");
        assert_eq!(s.preview(passage(43, 5, 1, 9), "ESV")["warning"], LEFT_OUT);
        // ending at it, the title still says what was asked
        assert_eq!(s.preview(passage(43, 5, 3, 4), "ESV")["title"], "John 5:3-4");
    }
    let s = server(dir.path(), Duration::ZERO);
    s.fake.offline.store(true, Ordering::SeqCst);
    let preview = s.preview(passage(43, 5, 1, 9), "ESV");
    assert_eq!((numbers(&preview, 0), preview["warning"].as_str()), (without.to_vec(), Some(LEFT_OUT)), "{preview}");
    // beside an edition that has it, which shows it
    let both = s.show(passage(43, 5, 1, 9), &["KJV", "ESV"]);
    assert_eq!((numbers(&both, 0), numbers(&both, 1)), ((1..=9).collect(), without.to_vec()), "{both}");
    assert_eq!(both["warning"], LEFT_OUT);
    // alone it is only said, and nothing changes
    let before = live(&s);
    for (status, body) in [
        s.post("/api/show", json!({"passage": passage(43, 5, 4, 4), "translations": ["ESV"]})),
        s.get("/api/preview?book=43&chapter=5&start=4&end=4&translations=ESV"),
    ] {
        assert_eq!((status, body["error"].as_str()), (400, Some(LEFT_OUT)));
    }
    assert_eq!(live(&s), before);
    assert_eq!(s.fake.calls(), 0);
}

#[test]
fn a_left_out_verse_asked_alone_before_it_is_saved() {
    let dir = tempfile::tempdir().unwrap();
    let s = server(dir.path(), Duration::ZERO);
    s.show(john(1, 1), &["KJV"]);
    let body = s.show(passage(43, 5, 4, 4), &["ESV"]);
    let end = s.wait(&body);
    assert_eq!(end["dropped"], LEFT_OUT, "{end}");
    assert_eq!(s.hub.current().title, "John 3:1");
    let two = s.preview(passage(41, 9, 43, 48), "ESV");
    assert_eq!(two["warning"], "The ESV leaves out Mark 9:44 and Mark 9:46.", "{two}");
}

#[test]
fn any_other_absent_verse_or_a_failing_site_saves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let s = server(dir.path(), Duration::ZERO);
    for (broken, translation, says) in [
        ("", "AMP", "John 5:7 is missing from the AMP page. Show it"),
        ("layout", "ESV", "did not return a ESV passage; the page may have changed. Show it"),
        ("403", "LSB", "Bible Gateway answered with error 403. This passage isn't saved in LSB."),
    ] {
        *s.fake.broken.lock().unwrap() = broken;
        let body = s.show(passage(43, 5, 1, 9), &[translation]);
        let end = s.wait(&body);
        let sentence = end["unsaved"]["sentence"].as_str().unwrap_or_default();
        assert!(sentence.contains(says), "{end}");
        assert_eq!(s.held(translation), 0);
        assert_eq!(s.hub.current().kind, "empty");
    }
}

#[test]
fn play_cancels_a_pending_show() {
    let dir = tempfile::tempdir().unwrap();
    let s = server(dir.path(), Duration::ZERO);
    s.lib.with(|db| Ok(db.execute(
        "INSERT INTO hymns(id, title, author, composer, tune, meter, source, lyrics, music)
         VALUES (1, 'made up', '', '', '', '', '', 'la la', x'00')", [])?)).unwrap();
    assert_eq!(s.post("/api/show", json!({"hymn": 1})).0, 200);
    let play = json!({"hymn": 1, "verses": 1, "instrument": "piano"});
    for (verse, path, body) in [(1, "/api/music", play), (2, "/api/media/play", json!({"serial": 0}))] {
        let held = s.fake.hang.lock().unwrap();
        let waiting = s.show(john(verse, verse), &["ESV"]);
        until(|| s.fake.calls() == verse as usize);
        s.post(path, body);
        drop(held);
        let end = s.wait(&waiting);
        assert!(end["dropped"].is_string(), "{path}: {end}");
        assert_eq!(s.hub.current().kind, "hymn", "{path}");
    }
}

// ── The queue ──

fn add(s: &Server, p: Value, translations: &[&str]) {
    let (status, body) = s.post("/api/queue/add", json!({"passage": p, "translations": translations}));
    assert_eq!(status, 200, "{body}");
}

fn queue(s: &Server) -> Value {
    s.get("/api/queue").1
}

fn id(s: &Server, row: usize) -> i64 {
    queue(s)["items"][row]["id"].as_i64().unwrap()
}

fn press(s: &Server, row: usize) -> (u16, Value) {
    s.post("/api/queue/show", json!({"id": id(s, row)}))
}

fn rows(s: &Server) -> Vec<String> {
    let items = queue(s)["items"].as_array().unwrap().clone();
    let of = |i: &Value| format!("{} | {}", i["name"].as_str().unwrap(), i["about"].as_str().unwrap());
    items.iter().map(of).collect()
}

fn asked(s: &Server) -> Vec<String> {
    let calls = s.fake.calls.lock().unwrap();
    calls.iter().map(|c| c.1.split_once("?search=").unwrap().1.to_string()).collect()
}

#[test]
fn an_unsaved_passage_is_queued_offline_and_saved_when_it_can_be() {
    let dir = tempfile::tempdir().unwrap();
    {
        let s = server(dir.path(), Duration::ZERO);
        s.fake.offline.store(true, Ordering::SeqCst);
        add(&s, john(16, 18), &["ESV", "AMP"]);
        add(&s, john(1, 2), &["KJV"]);
        assert_eq!(rows(&s), [
            "John 3:16-18 · ESV + AMP | Verses · needs internet",
            "John 3:1-2 · KJV | Verses · ready offline",
        ]);
    }
    // after a restart it is saved by itself, and pages are told
    let s = server(dir.path(), Duration::ZERO);
    let told = s.hub.queue_number();
    add(&s, passage(43, 5, 1, 2), &["LSB"]);
    until(|| rows(&s).iter().all(|r| r.ends_with("ready offline")));
    assert!(s.hub.queue_number() >= told + 4, "one for the add and one for each download");
    // in queue order
    assert_eq!(asked(&s), ["John+3%3A16-18&version=ESV", "John+3%3A16-18&version=AMP", "John+5%3A1-2&version=LSB"]);
}

#[test]
fn a_queued_passage_is_shown_fetched_first_or_offered_in_kjv() {
    let dir = tempfile::tempdir().unwrap();
    let s = server(dir.path(), Duration::ZERO);
    add(&s, john(16, 16), &["ESV"]);
    until(|| rows(&s)[0].ends_with("ready offline"));
    s.fake.offline.store(true, Ordering::SeqCst);
    add(&s, john(17, 17), &["ESV"]);
    add(&s, john(18, 18), &["ESV"]);
    add(&s, john(19, 19), &["KJV"]);
    until(|| s.fake.calls() == 2);

    let (status, shown) = press(&s, 0);
    assert_eq!((status, shown["title"].as_str()), (200, Some("John 3:16")), "{shown}");
    assert_eq!(queue(&s)["on"], id(&s, 0));

    let (status, body) = press(&s, 1);
    assert_eq!(status, 200);
    assert_eq!(body["sends"]["translations"], json!(["ESV"]), "{body}");
    assert_eq!(queue(&s)["next"]["id"], id(&s, 2), "the place moves at once");
    let end = s.wait(&body);
    assert_eq!(end["unsaved"]["sentence"], "This passage isn't saved in ESV. Show it in KJV or ADB1905?");
    assert_eq!(s.hub.current().title, "John 3:16");
    assert_eq!(queue(&s)["on"], id(&s, 0));

    s.fake.offline.store(false, Ordering::SeqCst);
    let (_, body) = press(&s, 2);
    assert_eq!(s.wait(&body)["shown"], true);
    assert_eq!(s.hub.current().title, "John 3:18");
    assert_eq!(queue(&s)["on"], id(&s, 2));
    assert_eq!(queue(&s)["next"]["id"], id(&s, 3));
}

#[test]
fn every_press_in_the_queue_beats_an_earlier_fetch() {
    let dir = tempfile::tempdir().unwrap();
    let s = server(dir.path(), Duration::ZERO);
    add(&s, john(1, 1), &["KJV"]);
    let gone = json!({"id": 999});
    let held = s.fake.hang.lock().unwrap();
    let body = s.show(john(2, 2), &["ESV"]);
    until(|| s.fake.calls() == 1);
    assert_eq!(s.post("/api/queue/show", gone).0, 400);
    drop(held);
    assert!(s.wait(&body)["dropped"].is_string());
    assert_eq!(s.hub.current().kind, "empty");

    let held = s.fake.hang.lock().unwrap();
    let body = s.show(john(3, 3), &["ESV"]);
    until(|| s.fake.calls() == 2);
    assert_eq!(press(&s, 0).0, 200);
    drop(held);
    assert!(s.wait(&body)["dropped"].is_string());
    assert_eq!(s.hub.current().title, "John 3:1");
}

#[test]
fn a_long_queue_does_not_get_around_the_250() {
    let dir = tempfile::tempdir().unwrap();
    let s = server(dir.path(), Duration::ZERO);
    add(&s, passage(19, 119, 1, 150), &["ESV"]);
    add(&s, passage(19, 78, 1, 72), &["ESV"]);
    add(&s, passage(19, 89, 1, 52), &["ESV"]);
    add(&s, john(1, 1), &["ESV"]);
    until(|| s.fake.calls() == 4);
    std::thread::sleep(Duration::from_millis(200));
    // the third takes what room is left without fitting, so the fourth has none
    let ends: Vec<_> = rows(&s).iter().map(|r| r.ends_with("ready offline")).collect();
    assert_eq!(ends, [true, true, false, false]);
    assert!(s.held("ESV") <= 250);
    // a move asks for nothing again
    let third = id(&s, 2);
    assert_eq!(s.post("/api/queue/move", json!({"id": third, "up": true})).0, 200);
    std::thread::sleep(Duration::from_millis(1300));
    assert_eq!(s.fake.calls(), 4);
    // removed from the queue, the first makes room for the one that did not fit
    let first = id(&s, 0);
    assert_eq!(s.post("/api/queue/remove", json!({"ids": [first]})).0, 200);
    until(|| rows(&s).iter().all(|r| r.ends_with("ready offline")));
    assert!(s.held("ESV") <= 250);
}

#[test]
fn a_side_by_side_row_is_ready_when_both_have_the_joined_verses() {
    let dir = tempfile::tempdir().unwrap();
    let s = server(dir.path(), Duration::ZERO);
    add(&s, john(16, 16), &["ESV", "NASB"]);
    until(|| rows(&s)[0].ends_with("ready offline"));
    assert_eq!(asked(&s), [
        "John+3%3A16&version=ESV",
        "John+3%3A16&version=NASB",
        "John+3%3A16-17&version=ESV",
    ]);
    s.fake.offline.store(true, Ordering::SeqCst);
    let (status, shown) = press(&s, 0);
    assert_eq!((status, numbers(&shown, 0)), (200, vec![16, 17]), "{shown}");
}

#[test]
fn a_left_out_verse_is_said_when_pressed_in_the_queue() {
    let dir = tempfile::tempdir().unwrap();
    let s = server(dir.path(), Duration::ZERO);
    add(&s, passage(43, 5, 3, 5), &["ESV"]);
    until(|| rows(&s)[0].ends_with("ready offline"));
    let (status, shown) = press(&s, 0);
    assert_eq!((status, shown["warning"].as_str()), (200, Some("The ESV leaves out John 5:4.")));
}

#[test]
fn kjv_chosen_while_fetching_is_shown_at_once_and_marks_the_queue_row() {
    let dir = tempfile::tempdir().unwrap();
    let s = server(dir.path(), Duration::ZERO);
    let held = s.fake.hang.lock().unwrap();
    add(&s, john(16, 16), &["ESV"]);
    let (_, body) = press(&s, 0);
    let choice = json!({"passage": john(16, 16), "translations": ["KJV"], "queued": id(&s, 0)});
    let (status, shown) = s.post("/api/show", choice);
    assert_eq!((status, texts(&shown, 0)), (200, vec!["King James 16".to_string()]), "{shown}");
    assert_eq!(queue(&s)["on"], id(&s, 0));
    drop(held);
    assert!(s.wait(&body)["dropped"].is_string());
    assert_eq!(s.hub.current().columns[0].translation, "KJV");
    assert!(rows(&s)[0].starts_with("John 3:16 · ESV"), "{:?}", rows(&s));
}

#[test]
fn another_phones_press_during_a_queue_press_wins() {
    let dir = tempfile::tempdir().unwrap();
    let s = server(dir.path(), Duration::ZERO);
    add(&s, john(16, 16), &["ESV"]);
    until(|| rows(&s)[0].ends_with("ready offline"));
    s.lib.with(|db| Ok(db.execute("DELETE FROM saved_verse", [])?)).unwrap();
    let row = id(&s, 0);
    let before = s.hub.mark();
    let screens = s.hub.subscribe();
    let body = std::thread::scope(|scope| {
        // the press waits to tell the pages of the queue, after it has marked itself
        let held = screens.borrow();
        let pressed = scope.spawn(|| s.post("/api/queue/show", json!({"id": row})));
        until(|| s.hub.mark() != before);
        s.hub.act();
        drop(held);
        pressed.join().unwrap().1
    });
    let end = if body["waiting"].is_null() { body } else { s.wait(&body) };
    assert!(end["dropped"].is_string(), "{end}");
    assert_eq!(s.hub.current().kind, "empty");
}

#[test]
fn removing_the_row_being_fetched_cancels_its_show() {
    let dir = tempfile::tempdir().unwrap();
    let s = server(dir.path(), Duration::ZERO);
    for (asked, verse) in [(1, 16), (2, 17)] {
        let held = s.fake.hang.lock().unwrap();
        add(&s, john(verse, verse), &["ESV"]);
        until(|| s.fake.calls() == asked);
        let (_, body) = press(&s, 0);
        // the second time round it is Clear all, which sends every id
        let ids = vec![id(&s, 0)];
        assert_eq!(s.post("/api/queue/remove", json!({"ids": ids})).0, 200);
        drop(held);
        let end = s.wait(&body);
        assert!(end["dropped"].is_string(), "{end}");
        assert_eq!(s.hub.current().kind, "empty");
    }
}

#[test]
fn adding_to_the_queue_does_not_ask_again_for_what_did_not_fit() {
    let dir = tempfile::tempdir().unwrap();
    let s = server(dir.path(), Duration::ZERO);
    s.lib.with(|db| Ok(db.execute(
        "INSERT INTO hymns(id, title, author, composer, tune, meter, source, lyrics, music)
         VALUES (1, 'made up', '', '', '', '', '', 'la la', x'00')", [])?)).unwrap();
    add(&s, passage(19, 119, 1, 150), &["ESV"]);
    add(&s, passage(19, 78, 1, 72), &["ESV"]);
    add(&s, passage(19, 89, 1, 52), &["ESV"]);
    until(|| s.fake.calls() == 3);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(s.post("/api/queue/add", json!({"hymn": 1})).0, 200);
    std::thread::sleep(Duration::from_millis(1300));
    assert_eq!(s.fake.calls(), 3, "{:?}", asked(&s));
}

#[test]
fn the_queue_says_that_saving_ahead_rests() {
    let dir = tempfile::tempdir().unwrap();
    let s = server(dir.path(), Duration::ZERO);
    s.fake.offline.store(true, Ordering::SeqCst);
    assert!(queue(&s)["resting"].is_null());
    let told = s.hub.queue_number();
    add(&s, john(16, 16), &["ESV"]);
    until(|| queue(&s)["resting"] == "Could not reach Bible Gateway. Trying again soon.");
    assert!(s.hub.queue_number() > told + 1, "pages are told after the request too");
    // a change in the queue ends this rest
    s.fake.offline.store(false, Ordering::SeqCst);
    add(&s, john(17, 17), &["ESV"]);
    until(|| rows(&s).iter().all(|r| r.ends_with("ready offline")));
    assert!(queue(&s)["resting"].is_null());
}

#[test]
fn a_refusal_rests_whatever_happens_to_the_queue() {
    for broken in ["403", "layout"] {
        let dir = tempfile::tempdir().unwrap();
        let s = server(dir.path(), Duration::ZERO);
        *s.fake.broken.lock().unwrap() = broken;
        let says = "Bible Gateway would not send the passage. Trying again in a few minutes.";
        add(&s, john(16, 16), &["ESV"]);
        until(|| queue(&s)["resting"] == says);
        add(&s, john(17, 17), &["ESV"]);
        let second = id(&s, 1);
        assert_eq!(s.post("/api/queue/move", json!({"id": second, "up": true})).0, 200);
        assert_eq!(s.post("/api/queue/remove", json!({"ids": [second]})).0, 200);
        add(&s, john(18, 18), &["ESV"]);
        std::thread::sleep(Duration::from_millis(1300));
        assert_eq!((s.fake.calls(), queue(&s)["resting"].as_str()), (1, Some(says)), "{broken}");
        // the operator may still try, and a lost network then does not shorten the rest
        s.fake.offline.store(true, Ordering::SeqCst);
        s.preview(john(1, 1), "ESV");
        add(&s, john(19, 19), &["ESV"]);
        std::thread::sleep(Duration::from_millis(1300));
        assert_eq!((s.fake.calls(), queue(&s)["resting"].as_str()), (2, Some(says)), "{broken}");
    }
}
