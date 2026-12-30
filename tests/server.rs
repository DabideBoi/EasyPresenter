//! The real server on port 0, driven with `ureq`.

use easypresenter::import::{WordsImport, import_bible};
use easypresenter::library::Library;
use easypresenter::live::{Hub, State};
use easypresenter::music;
use easypresenter::server::{App, router};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

struct Server {
    base: String,
    agent: ureq::Agent,
    hub: Arc<Hub>,
    lib: Arc<Library>,
    words: Arc<Mutex<WordsImport>>,
    _runtime: tokio::runtime::Runtime,
    _dir: tempfile::TempDir,
}

fn server() -> Server {
    server_with(Duration::ZERO)
}

fn server_with(pause: Duration) -> Server {
    server_on(pause, web)
}

fn server_on(pause: Duration, fetch: fn(&str) -> easypresenter::Result<Vec<u8>>) -> Server {
    let dir = tempfile::tempdir().unwrap();
    let lib = Arc::new(Library::open(&dir.path().join("library.db")).unwrap());
    let bible = json!({"books": [{"name": "John", "chapters": [{"chapter": 3, "verses": [
        {"verse": 16, "text": "For God so loved the world"},
        {"verse": 17, "text": "See John 3:16 above"}]}]}]});
    import_bible(&lib, "KJV", &bible.to_string()).unwrap();
    let hub = Arc::new(Hub::load(lib.clone()).unwrap());
    let words = Arc::new(Mutex::default());
    let app = App {
        lib: lib.clone(),
        words: Arc::clone(&words),
        hub: hub.clone(),
        projector: None,
        follow_url: Arc::new(|| "http://192.168.1.2:8080/".into()),
        data: dir.path().into(),
        fetch: Arc::new(fetch),
        pause,
        player: None,
        settle: Duration::ZERO,
        pages: Arc::new(|_| Err("no network".into())),
        page_pause: Duration::ZERO,
    };
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let service = router(app).into_make_service_with_connect_info::<SocketAddr>();
    runtime.spawn(async move { axum::serve(listener, service).await.unwrap() });
    let config = ureq::Agent::config_builder()
        // a refused request may close its connection, so none is used twice
        .max_idle_connections(0)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(5)));
    Server {
        base,
        agent: config.build().into(),
        hub,
        lib,
        words,
        _runtime: runtime,
        _dir: dir,
    }
}

impl Server {
    fn get(&self, path: &str, cookie: &str) -> (u16, String) {
        let url = format!("{}{path}", self.base);
        let mut r = self.agent.get(url).header("cookie", cookie).call().unwrap();
        (r.status().as_u16(), r.body_mut().read_to_string().unwrap())
    }

    fn post(&self, path: &str, cookie: &str, body: Value) -> (u16, Value, String) {
        let url = format!("{}{path}", self.base);
        let request = self.agent.post(url).header("cookie", cookie);
        let mut r = request
            .header("content-type", "application/json")
            .send(body.to_string())
            .unwrap();
        let set = r.headers().get("set-cookie");
        let set = set.map_or(String::new(), |v| v.to_str().unwrap().into());
        let text = r.body_mut().read_to_string().unwrap();
        let value = serde_json::from_str(&text).unwrap_or(Value::Null);
        (r.status().as_u16(), value, set)
    }

    fn sign_in(&self) -> String {
        assert_eq!(self.post("/api/setup", "", json!({"pin": "123456"})).0, 200);
        let (status, _, set) = self.post("/api/login", "", json!({"pin": "123456"}));
        assert_eq!(status, 200);
        for part in ["HttpOnly", "SameSite=Strict", "Max-Age=31536000", "Path=/"] {
            assert!(set.contains(part), "{set}");
        }
        set.split(';').next().unwrap().into()
    }

    fn events(&self) -> impl FnMut() -> Value + use<> {
        let url = format!("{}/api/events", self.base);
        let response = self.agent.get(url).call().unwrap();
        assert_eq!(response.headers()["content-type"], "text/event-stream");
        let mut lines = BufReader::new(response.into_body().into_reader()).lines();
        move || loop {
            let line = lines.next().unwrap().unwrap();
            // unnamed, or the pages' `onmessage` would not see it
            assert!(!line.starts_with("event:"), "{line}");
            if let Some(data) = line.strip_prefix("data: ") {
                return serde_json::from_str(data).unwrap();
            }
        }
    }
}

fn show_16() -> Value {
    json!({"passage": {"book": 43, "chapter": 3, "start": 16, "end": 16}, "translations": ["KJV"]})
}

const PREVIEW: &str = "/api/preview?book=43&chapter=3&start=16&end=16&translations=";

#[test]
fn commands_need_pin() {
    let s = server();
    s.sign_in();
    let before = serde_json::to_string(&s.hub.current()).unwrap();
    for cookie in ["", "ep=", "ep=0123456789abcdef0123456789abcdef"] {
        let preview = format!("{PREVIEW}KJV");
        for path in ["/api/search?q=god", &preview, "/api/info", "/qr.svg"] {
            let (status, body) = s.get(path, cookie);
            assert_eq!(status, 401, "{path}");
            assert!(body.contains("\"error\""), "{body}");
        }
        for (path, body) in [
            ("/api/show", show_16()),
            ("/api/next", Value::Null),
            ("/api/page", json!({"page": 0, "title": ""})),
            ("/api/back", Value::Null),
            ("/api/blank", Value::Null),
            ("/api/projector", json!({"open": false})),
        ] {
            assert_eq!(s.post(path, cookie, body).0, 401, "{path}");
        }
    }
    assert_eq!(serde_json::to_string(&s.hub.current()).unwrap(), before);
}

#[test]
fn login_then_show() {
    let s = server();
    assert_eq!(
        s.get("/api/me", "").1,
        r#"{"setup_needed":true,"signed_in":false}"#
    );
    let cookie = s.sign_in();
    assert_eq!(
        s.get("/api/me", &cookie).1,
        r#"{"setup_needed":false,"signed_in":true}"#
    );
    let (status, screen, _) = s.post("/api/show", &cookie, show_16());
    assert_eq!((status, screen["title"].as_str()), (200, Some("John 3:16")));
    assert_eq!(s.events()()["title"], "John 3:16");
    assert_eq!(s.post("/api/blank", &cookie, Value::Null).1["blank"], true);
    assert_eq!(s.post("/api/next", &cookie, Value::Null).0, 200);
    assert_eq!(s.post("/api/back", &cookie, Value::Null).0, 200);
}

#[test]
fn late_joiner_gets_current_screen() {
    let s = server();
    let cookie = s.sign_in();
    let mut early = s.events();
    assert_eq!(early()["kind"], "empty");
    s.post("/api/show", &cookie, show_16());
    s.post("/api/blank", &cookie, Value::Null);
    let mut late = s.events();
    let first = late();
    assert_eq!(
        (&first["title"], &first["blank"]),
        (&json!("John 3:16"), &json!(true))
    );
    // and an open page is told of the next change
    s.post("/api/blank", &cookie, Value::Null);
    assert_eq!(late()["blank"], false);
}

#[test]
fn lockout() {
    let s = server();
    s.sign_in();
    for _ in 0..5 {
        assert_eq!(s.post("/api/login", "", json!({"pin": "9999"})).0, 401);
    }
    let (status, body, set) = s.post("/api/login", "", json!({"pin": "123456"}));
    assert_eq!((status, set.as_str()), (429, ""));
    assert!(body["error"].is_string());
}

#[test]
fn setup_only_once() {
    let s = server();
    for bad in ["123", "1234", "12345", "123456789", "12a456", "１２３４５６"] {
        assert_eq!(
            s.post("/api/setup", "", json!({"pin": bad})).0,
            400,
            "{bad}"
        );
    }
    assert_eq!(s.post("/api/login", "", json!({"pin": "123456"})).0, 409);
    s.sign_in();
    assert_eq!(s.post("/api/setup", "", json!({"pin": "5678"})).0, 409);
    assert_eq!(s.post("/api/login", "", json!({"pin": "5678"})).0, 401);
}

#[test]
fn reference_beats_phrase() {
    let s = server();
    let cookie = s.sign_in();
    let (status, body) = s.get("/api/search?q=John%203:16", &cookie);
    assert_eq!(status, 200);
    let found: Vec<Value> = serde_json::from_str(&body).unwrap();
    assert_eq!(found[0]["title"], "John 3:16");
    assert_eq!(found[0]["preview"], "For God so loved the world");
    assert_eq!(found[0]["passage"], show_16()["passage"]);
    // the phrase search follows, without repeating the reference
    assert_eq!(found.len(), 2, "{body}");
    assert_eq!(found[1]["title"], "John 3:17");
    assert_eq!(s.get("/api/search?q=%22*", &cookie), (200, "[]".into()));
}

#[test]
fn bad_translation_is_400() {
    let s = server();
    let cookie = s.sign_in();
    for names in [vec![], vec!["KJV", "KJV", "KJV"], vec!["NOPE"]] {
        let mut body = show_16();
        body["translations"] = json!(names);
        let (status, error, _) = s.post("/api/show", &cookie, body);
        assert_eq!(status, 400, "{names:?}");
        assert!(error["error"].is_string());
        let (status, _) = s.get(&format!("{PREVIEW}{}", names.join(",")), &cookie);
        assert_eq!(status, 400, "{names:?}");
    }
    assert_eq!(s.hub.current().kind, "empty");
}

#[test]
fn bad_requests_get_a_json_error() {
    let s = server();
    let cookie = s.sign_in();
    let mut gone = show_16();
    gone["passage"]["chapter"] = json!(99);
    for body in [gone, json!({"passage": 1})] {
        let (status, error, _) = s.post("/api/show", &cookie, body);
        assert!((400..500).contains(&status) && error["error"].is_string());
    }
    let (status, body) = s.get("/api/preview?book=x", &cookie);
    assert!(status == 400 && body.contains("\"error\""), "{body}");
}

#[test]
fn preview_info_qr_and_projector() {
    let s = server();
    let cookie = s.sign_in();
    let (status, body) = s.get(&format!("{PREVIEW}KJV"), &cookie);
    assert!(status == 200 && body.contains("loved the world"), "{body}");
    assert_eq!(s.hub.current().kind, "empty");

    let (status, body) = s.get("/api/info", &cookie);
    let info: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(status, 200);
    assert_eq!(info["follow_url"], "http://192.168.1.2:8080/");
    assert_eq!(info["translations"], json!(["KJV"]));
    assert_eq!(info["projector_open"], false);
    assert!(info["monitors"].is_array() && info["monitor"].is_null());

    assert_eq!(
        s.post("/api/projector", &cookie, json!({"open": false})).0,
        200
    );
    assert_eq!(
        s.post("/api/projector", &cookie, json!({"open": true})).0,
        400
    );
    let (status, body) = s.get("/qr.svg", &cookie);
    assert!(status == 200 && body.contains("<svg"), "{body}");
}

#[test]
fn pages_are_served() {
    let s = server();
    let check = |path: &str, name: &str| {
        let url = format!("{}{path}", s.base);
        let mut r = s.agent.get(url).call().unwrap();
        assert_eq!(r.status().as_u16(), 200, "{path}");
        let kind = match name.rsplit_once('.').unwrap().1 {
            "html" => "text/html",
            "js" => "text/javascript",
            _ => "text/css",
        };
        let sent = r.headers()["content-type"].to_str().unwrap();
        assert_eq!(sent, format!("{kind}; charset=utf-8"), "{path}");
        let want = std::fs::read_to_string(format!("web/{name}")).unwrap();
        assert_eq!(r.body_mut().read_to_string().unwrap(), want, "{path}");
    };
    check("/", "follow.html");
    check("/projector", "projector.html");
    check("/control", "control.html");
    check("/musicians", "musicians.html");
    check("/about", "about.html");
    for entry in std::fs::read_dir("web").unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        check(&format!("/web/{name}"), &name);
    }
    assert_eq!(s.get("/web/nope.js", "").0, 404);
}

#[test]
fn other_web_sites_are_refused() {
    let s = server();
    let url = format!("{}/api/me", s.base);
    let status = |name: &str, value: &str| {
        let request = s.agent.get(&url).header(name, value);
        request.call().unwrap().status().as_u16()
    };
    for (name, value) in [
        ("host", "evil.example:8080"),
        ("host", "localhost.evil.example"),
        ("origin", "http://evil.example"),
        ("origin", "http://localhost@evil.example"),
        ("origin", "null"),
    ] {
        assert_eq!(status(name, value), 403, "{name}: {value}");
    }
    for (name, value) in [
        ("host", "localhost:8080"),
        ("host", "[::1]:8080"),
        ("host", "192.168.1.2"),
        ("origin", "http://192.168.1.2:8080"),
    ] {
        assert_eq!(status(name, value), 200, "{name}: {value}");
    }
}

#[test]
fn pages_load_nothing_external() {
    for entry in std::fs::read_dir("web").unwrap() {
        let path = entry.unwrap().path();
        let mut text = std::fs::read_to_string(&path).unwrap();
        // the credits must link to their sources; a link loads nothing
        if path.ends_with("about.html") {
            text = text.replace("<a href=\"https://", "<a href=\"");
        }
        for banned in ["http://", "https://", "innerHTML"] {
            assert!(!text.contains(banned), "{path:?} has {banned}");
        }
    }
}

// ── Hymns and music ──

const SITEMAP: &str = "https://www.hymnsite.com/sitemap.xml";

/// HymnSite and the sound bank's home, made from the module's small samples.
fn web(url: &str) -> easypresenter::Result<Vec<u8>> {
    let base = "https://www.hymnsite.com/baptist/";
    Ok(match url {
        SITEMAP => {
            format!("<loc>{base}tbh007.shtml</loc><loc>{base}tbh008.shtml</loc>").into_bytes()
        }
        url if url.ends_with(".shtml") => std::fs::read("tests/samples/hymns/page.html")?,
        url if url.ends_with(".txt") => std::fs::read("tests/samples/hymns/joyful.txt")?,
        url if url.ends_with(".mid") => tiny_midi(),
        url if url.ends_with(".pdf") => b"%PDF-1.4 made up".to_vec(),
        music::BANK_URL => tiny_bank(),
        _ => return Err(format!("unexpected {url}").into()),
    })
}

/// One C4 for half a second.
fn tiny_midi() -> Vec<u8> {
    b"MThd\0\0\0\x06\0\0\0\x01\x01\xe0MTrk\0\0\0\x0d\0\x90\x3c\x64\x83\x60\x80\x3c\0\0\xff\x2f\0"
        .to_vec()
}

fn chunk(name: &str, body: &[u8]) -> Vec<u8> {
    let mut out = name.as_bytes().to_vec();
    out.extend((body.len() as u32).to_le_bytes());
    out.extend(body);
    out
}

fn list(kind: &str, chunks: &[Vec<u8>]) -> Vec<u8> {
    chunk("LIST", &[kind.as_bytes(), &chunks.concat()].concat())
}

/// A made-up SoundFont with one square wave, padded to the size the real bank has.
fn tiny_bank() -> Vec<u8> {
    let name = |text: &str| {
        let mut out = text.as_bytes().to_vec();
        out.resize(20, 0);
        out
    };
    let words = |values: &[u16]| {
        values
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<u8>>()
    };
    let dwords = |values: &[u32]| {
        values
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<u8>>()
    };
    let preset = |n: &str, bag: u16| [name(n), words(&[0, 0, bag]), dwords(&[0, 0, 0])].concat();
    let instrument = |n: &str, bag: u16| [name(n), words(&[bag])].concat();
    let sample =
        |n: &str, ends: [u32; 5]| [name(n), dwords(&ends), vec![60, 0], words(&[0, 1])].concat();
    let pdta = list(
        "pdta",
        &[
            chunk("phdr", &[preset("p", 0), preset("EOP", 1)].concat()),
            chunk("pbag", &words(&[0, 0, 1, 0])),
            chunk("pmod", &[0; 10]),
            // generator 41: the instrument
            chunk("pgen", &words(&[41, 0, 0, 0])),
            chunk("inst", &[instrument("i", 0), instrument("EOI", 1)].concat()),
            chunk("ibag", &words(&[0, 0, 1, 0])),
            chunk("imod", &[0; 10]),
            // generator 53: the sample
            chunk("igen", &words(&[53, 0, 0, 0])),
            chunk(
                "shdr",
                &[
                    sample("s", [0, 1000, 100, 900, 44100]),
                    sample("EOS", [0; 5]),
                ]
                .concat(),
            ),
        ],
    );
    let info = list("INFO", &[chunk("ifil", &words(&[2, 1]))]);
    let fixed = 12 + info.len() + pdta.len() + 12 + 8;
    let mut wave = vec![0_u8; music::BANK_SIZE - fixed];
    for (i, s) in wave.chunks_exact_mut(2).take(1000).enumerate() {
        s.copy_from_slice(&(if i / 50 % 2 == 0 { 8000_i16 } else { -8000 }).to_le_bytes());
    }
    let sdta = list("sdta", &[chunk("smpl", &wave)]);
    let bank = chunk("RIFF", &[b"sfbk".to_vec(), info, sdta, pdta].concat());
    assert_eq!(bank.len(), music::BANK_SIZE);
    bank
}

fn save_hymn(s: &Server, cookie: &str, number: u32, title: &str, lyrics: &str) -> i64 {
    let body = json!({"title": title, "lyrics": lyrics});
    let (status, saved, _) = s.post("/api/hymns", cookie, body);
    assert_eq!(status, 200, "{saved}");
    let id = saved["id"].as_i64().unwrap();
    // as an imported hymn has
    s.lib
        .with(|db| {
            db.execute(
                &format!("UPDATE hymns SET number = {number} WHERE id = {id}"),
                [],
            )?;
            Ok(())
        })
        .unwrap();
    id
}

fn number_of(s: &Server, id: i64) -> Option<u32> {
    s.lib
        .with(|db| {
            let sql = "SELECT number FROM hymns WHERE id = ?1";
            Ok(db.query_row(sql, [id], |r| r.get(0))?)
        })
        .unwrap()
}

fn json_of(s: &Server, path: &str, cookie: &str) -> Value {
    let (status, body) = s.get(path, cookie);
    assert_eq!(status, 200, "{path}: {body}");
    serde_json::from_str(&body).unwrap()
}

fn until(mut done: impl FnMut() -> bool) {
    let end = std::time::Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(std::time::Instant::now() < end, "gave up waiting");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn search_marks_hymns_apart_from_verses() {
    let s = server();
    let cookie = s.sign_in();
    let id = save_hymn(
        &s,
        &cookie,
        7,
        "God So Loved",
        "1. God loved the world, we sing",
    );
    let found = json_of(&s, "/api/search?q=God%20loved%20the%20world", &cookie);
    assert_eq!(found[0]["title"], "John 3:16", "{found}");
    assert!(found[0]["hymn"].is_null());
    let found = json_of(&s, "/api/search?q=God%20loved%20the%20world&in=hymn&lyrics=1", &cookie);
    assert_eq!(found[0]["hymn"], id, "{found}");
    assert!(found[0]["passage"].is_null());
    assert_eq!(found[0]["title"], "God So Loved");

    assert_eq!(
        json_of(&s, "/api/search?q=John%203:16", &cookie)[0]["title"],
        "John 3:16"
    );
}

#[test]
fn hymns_are_previewed_shown_edited_and_deleted() {
    let s = server();
    let cookie = s.sign_in();
    let id = save_hymn(&s, &cookie, 7, "Joyful", "1. [G]one\n\n2. two");
    let preview = json_of(&s, &format!("/api/preview?hymn={id}"), &cookie);
    assert_eq!(preview["song"]["sections"].as_array().unwrap().len(), 2);
    assert_eq!(s.hub.current().kind, "empty");
    let (status, screen, _) = s.post("/api/show", &cookie, json!({"hymn": id}));
    assert_eq!(
        (status, screen["note"].as_str()),
        (200, Some("stanza 1 of 2"))
    );

    let body = json!({"id": id, "number": null, "title": "New <b>", "lyrics": "1. new"});
    assert_eq!(s.post("/api/hymns", &cookie, body).0, 200);
    assert_eq!(s.hub.current().title, "New <b>");
    let stored = json_of(&s, &format!("/api/hymns/{id}"), &cookie);
    assert_eq!(
        (stored["lyrics"].as_str(), stored["imported"].as_bool()),
        (Some("1. new"), Some(false))
    );

    for bad in [
        json!({"title": " ", "lyrics": "x"}),
        json!({"title": "x", "lyrics": " \n "}),
        json!({"title": "x", "lyrics": "x".repeat(30_000)}),
        json!({"id": 999, "title": "x", "lyrics": "x"}),
    ] {
        assert_eq!(s.post("/api/hymns", &cookie, bad).0, 400);
    }
    assert_eq!(
        s.post("/api/hymns/delete", &cookie, json!({"id": id})).0,
        200
    );
    assert_eq!(s.hub.current().kind, "empty");
    assert_eq!(s.get(&format!("/api/hymns/{id}"), &cookie).0, 404);
    assert_eq!(s.post("/api/show", &cookie, json!({"hymn": id})).0, 400);
}

#[test]
fn hymn_commands_need_the_pin() {
    let s = server();
    s.sign_in();
    for path in ["/api/hymns/1", "/api/import", "/api/preview?hymn=1"] {
        assert_eq!(s.get(path, "").0, 401, "{path}");
    }
    for (path, body) in [
        ("/api/hymns", json!({"title": "x", "lyrics": "x"})),
        ("/api/hymns/delete", json!({"id": 1})),
        ("/api/import", json!({"run": true})),
        (
            "/api/music",
            json!({"hymn": 1, "verses": 1, "instrument": "piano"}),
        ),
        ("/api/music/stop", Value::Null),
    ] {
        assert_eq!(s.post(path, "", body).0, 401, "{path}");
    }
}

#[test]
fn import_runs_once_at_a_time_stops_and_continues() {
    let s = server_with(Duration::from_millis(100));
    let cookie = s.sign_in();
    let status = || json_of(&s, "/api/import", &cookie);
    assert_eq!(status()["running"], false);
    assert_eq!(s.post("/api/import", &cookie, json!({"run": true})).0, 200);
    let (code, error, _) = s.post("/api/import", &cookie, json!({"run": true}));
    assert_eq!(code, 409);
    assert!(error["error"].as_str().unwrap().contains("already"));
    assert_eq!(s.post("/api/import", &cookie, json!({"run": false})).0, 200);
    until(|| status()["running"] == false);
    assert!(
        status()["message"].as_str().unwrap().contains("Stopped"),
        "{}",
        status()
    );
    assert!(status()["hymns"].as_u64().unwrap() < 2);

    assert_eq!(s.post("/api/import", &cookie, json!({"run": true})).0, 200);
    until(|| status()["running"] == false);
    let done = status();
    assert_eq!(
        (done["hymns"].as_u64(), done["total"].as_u64()),
        (Some(2), done["tried"].as_u64()),
        "{done}"
    );
    assert!(done["message"].as_str().unwrap().contains("Done"), "{done}");
    // the sound bank came with the hymns, and an imported hymn says so
    assert_eq!(json_of(&s, "/api/info", &cookie)["sounds"], true);
    let found = json_of(&s, "/api/search?q=shall&in=hymn", &cookie);
    let id = found[0]["hymn"].as_i64().unwrap();
    let path = format!("/api/hymns/{id}");
    assert_eq!(json_of(&s, &path, &cookie)["imported"], true);
    // editing keeps where it came from, so it is not imported twice
    let body = json!({"id": id, "number": 99, "title": "Ours", "lyrics": "1. ours"});
    assert_eq!(s.post("/api/hymns", &cookie, body).0, 200);
    assert_eq!(json_of(&s, &path, &cookie)["imported"], true);
    let (code, pdf) = s.get(&format!("/score/{id}.pdf"), "");
    assert!(code == 200 && pdf.starts_with("%PDF"), "{pdf}");
    assert_eq!(s.get("/score/999.pdf", "").0, 404);
}

#[test]
fn stop_does_not_wait_for_the_pause_between_downloads() {
    let s = server_with(Duration::from_secs(5));
    let cookie = s.sign_in();
    let status = || json_of(&s, "/api/import", &cookie);
    assert_eq!(s.post("/api/import", &cookie, json!({"run": true})).0, 200);
    until(|| status()["message"] == "Importing hymns");
    let pressed = std::time::Instant::now();
    assert_eq!(s.post("/api/import", &cookie, json!({"run": false})).0, 200);
    until(|| status()["running"] == false);
    assert!(pressed.elapsed() < Duration::from_secs(2), "{:?}", pressed.elapsed());
    assert!(status()["message"].as_str().unwrap().contains("Stopped"));
    assert_eq!(s.post("/api/import", &cookie, json!({"run": true})).0, 200);
    s.post("/api/import", &cookie, json!({"run": false}));
}

#[test]
fn an_import_backs_up_first_and_leaves_edits_alone() {
    let s = server();
    let cookie = s.sign_in();
    let import = || {
        assert_eq!(s.post("/api/import", &cookie, json!({"run": true})).0, 200);
        until(|| json_of(&s, "/api/import", &cookie)["running"] == false);
    };
    import();
    let id = json_of(&s, "/api/search?q=shall&in=hymn", &cookie)[0]["hymn"]
        .as_i64()
        .unwrap();
    let body = json!({"id": id, "number": 7, "title": "Ours", "lyrics": "1. our own words"});
    assert_eq!(s.post("/api/hymns", &cookie, body).0, 200);
    import();
    let path = format!("/api/hymns/{id}");
    assert_eq!(json_of(&s, &path, &cookie)["lyrics"], "1. our own words");
    // the copy is from just before this import, not from the first one of the day
    let copy = std::fs::read_dir(s._dir.path().join("backups"))
        .unwrap()
        .next()
        .expect("no backup")
        .unwrap()
        .path();
    let copy = Library::open(&copy).unwrap();
    let lyrics: String = copy
        .with(|db| {
            let sql = "SELECT lyrics FROM hymns WHERE id = ?1";
            Ok(db.query_row(sql, [id], |r| r.get(0))?)
        })
        .unwrap();
    assert_eq!(lyrics, "1. our own words");
}

/// Runs an import to its end.
fn run_import(s: &Server, cookie: &str) {
    assert_eq!(s.post("/api/import", cookie, json!({"run": true})).0, 200);
    until(|| json_of(s, "/api/import", cookie)["running"] == false);
}

/// How many hymns the copy from before the import holds.
fn hymns_before_import(s: &Server) -> i64 {
    let copy = s._dir.path().join("backups/library-before-import.db");
    assert!(copy.is_file(), "no copy from before the import");
    let count = |db: &mut rusqlite::Connection| {
        Ok(db.query_row("SELECT count(*) FROM hymns", [], |r| r.get(0))?)
    };
    Library::open(&copy).unwrap().with(count).unwrap()
}

#[test]
fn what_can_never_be_fetched_does_not_freeze_the_backup() {
    let no_music: fn(&str) -> _ = |url| match url {
        url if url.ends_with(".mid") => Err("gone".into()),
        url => web(url),
    };
    let no_page: fn(&str) -> _ = |url| match url {
        url if url.ends_with("tbh008.shtml") => Err("gone".into()),
        url => web(url),
    };
    for (fetch, stored) in [(no_music, 2), (no_page, 1)] {
        let s = server_on(Duration::ZERO, fetch);
        let cookie = s.sign_in();
        run_import(&s, &cookie);
        // the run that fills in still keeps the copy
        run_import(&s, &cookie);
        assert_eq!(hymns_before_import(&s), 0);
        run_import(&s, &cookie);
        assert_eq!(hymns_before_import(&s), stored);
    }
}

#[test]
fn a_run_that_imported_nothing_does_not_keep_its_backup() {
    static ONLINE: AtomicBool = AtomicBool::new(false);
    let s = server_on(Duration::ZERO, |url| {
        if !ONLINE.load(Ordering::Relaxed) {
            return Err("no internet".into());
        }
        web(url)
    });
    let cookie = s.sign_in();
    run_import(&s, &cookie);
    let song = json!({"title": "Ours", "lyrics": "1. ours"});
    assert_eq!(s.post("/api/hymns", &cookie, song).0, 200);
    ONLINE.store(true, Ordering::Relaxed);
    run_import(&s, &cookie);
    assert_eq!(hymns_before_import(&s), 1);
}

#[test]
fn a_stopped_import_that_added_a_hymn_keeps_the_backup() {
    static ASKED: AtomicBool = AtomicBool::new(false);
    static RELEASE: AtomicBool = AtomicBool::new(false);
    let s = server_on(Duration::ZERO, |url| {
        if url.ends_with("tbh008.shtml") {
            ASKED.store(true, Ordering::Relaxed);
            for _ in 0..400 {
                if RELEASE.load(Ordering::Relaxed) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        web(url)
    });
    let cookie = s.sign_in();
    assert_eq!(s.post("/api/import", &cookie, json!({"run": true})).0, 200);
    until(|| ASKED.load(Ordering::Relaxed));
    assert_eq!(s.post("/api/import", &cookie, json!({"run": false})).0, 200);
    RELEASE.store(true, Ordering::Relaxed);
    until(|| json_of(&s, "/api/import", &cookie)["running"] == false);
    assert_eq!(json_of(&s, "/api/import", &cookie)["hymns"], 1);
    run_import(&s, &cookie);
    assert_eq!(hymns_before_import(&s), 0);
}

#[test]
fn an_import_given_up_after_adding_a_hymn_keeps_the_backup() {
    let s = server_on(Duration::ZERO, |url| {
        if url == SITEMAP {
            let locs: String = (7..13)
                .map(|n| format!("<loc>https://www.hymnsite.com/baptist/tbh{n:03}.shtml</loc>"))
                .collect();
            return Ok(locs.into_bytes());
        }
        if url.ends_with(".shtml") && !url.ends_with("tbh007.shtml") {
            return Err("refused".into());
        }
        web(url)
    });
    let cookie = s.sign_in();
    run_import(&s, &cookie);
    let status = json_of(&s, "/api/import", &cookie);
    assert!(status["message"].as_str().unwrap().contains("not answering"), "{status}");
    assert_eq!(status["hymns"], 1);
    run_import(&s, &cookie);
    assert_eq!(hymns_before_import(&s), 0);
}

#[test]
fn an_import_does_not_start_without_a_backup() {
    let s = server();
    let cookie = s.sign_in();
    std::fs::write(s._dir.path().join("backups"), "in the way").unwrap();
    assert_eq!(s.post("/api/import", &cookie, json!({"run": true})).0, 200);
    until(|| json_of(&s, "/api/import", &cookie)["running"] == false);
    let status = json_of(&s, "/api/import", &cookie);
    assert_eq!(status["hymns"], 0, "{status}");
    let message = status["message"].as_str().unwrap();
    assert!(message.contains("backed up"), "{message}");
}

#[test]
fn stop_ends_an_import_that_is_downloading_the_sound_bank() {
    static RELEASE: AtomicBool = AtomicBool::new(false);
    // a download that goes on for up to 20 s
    let s = server_on(Duration::ZERO, |url| {
        if url == music::BANK_URL {
            for _ in 0..400 {
                if RELEASE.load(Ordering::Relaxed) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            return Err("cut off".into());
        }
        web(url)
    });
    let cookie = s.sign_in();
    let status = || json_of(&s, "/api/import", &cookie);
    assert_eq!(s.post("/api/import", &cookie, json!({"run": true})).0, 200);
    until(|| status()["message"] == "Getting the sound bank");
    std::thread::sleep(Duration::from_millis(300));
    let asked = Instant::now();
    assert_eq!(s.post("/api/import", &cookie, json!({"run": false})).0, 200);
    until(|| status()["running"] == false);
    let waited = asked.elapsed();
    RELEASE.store(true, Ordering::Relaxed);
    assert!(waited < Duration::from_secs(5), "{waited:?}");
    assert!(status()["message"].as_str().unwrap().contains("Stopped"));
    assert!(!music::bank_path(s._dir.path()).exists());
}

#[test]
fn music_plays_only_what_was_asked_for() {
    let s = server();
    let cookie = s.sign_in();
    assert_eq!(s.post("/api/import", &cookie, json!({"run": true})).0, 200);
    until(|| json_of(&s, "/api/import", &cookie)["running"] == false);
    let id = json_of(&s, "/api/search?q=shall&in=hymn", &cookie)[0]["hymn"]
        .as_i64()
        .unwrap();
    let play = json!({"hymn": id, "verses": 2, "instrument": "organ"});
    assert_eq!(
        s.post("/api/music", &cookie, play.clone()).0,
        400,
        "not on screen"
    );
    assert_eq!(s.post("/api/show", &cookie, json!({"hymn": id})).0, 200);
    for bad in [0, 13] {
        let body = json!({"hymn": id, "verses": bad, "instrument": "organ"});
        assert_eq!(s.post("/api/music", &cookie, body).0, 400);
    }
    let url = format!("/music/{id}.wav?verses=2&instrument=organ");
    assert_eq!(s.get(&url, "").0, 404);
    assert_eq!(s.post("/api/music", &cookie, play).0, 200);
    until(|| {
        s.hub
            .current()
            .music
            .is_some_and(|m| m.state == State::Starting)
    });
    let mut wav = s.agent.get(format!("{}{url}", s.base)).call().unwrap();
    assert_eq!(wav.headers()["content-type"], "audio/wav");
    assert!(wav.body_mut().read_to_vec().unwrap().starts_with(b"RIFF"));
    for other in [
        format!("/music/{id}.wav?verses=3&instrument=organ"),
        format!("/music/{id}.wav?verses=2&instrument=piano"),
        "/music/999.wav?verses=2&instrument=organ".into(),
        "/music/..%2Flibrary.db?verses=2&instrument=organ".into(),
    ] {
        assert_eq!(s.get(&other, "").0, 404, "{other}");
    }
    let serial = s.hub.current().music.unwrap().serial;
    assert_eq!(
        s.post(
            "/api/report",
            "",
            json!({"serial": serial, "state": "playing"})
        )
        .0,
        200
    );
    assert_eq!(s.hub.current().music.unwrap().state, State::Playing);
    assert_eq!(s.post("/api/music/stop", &cookie, Value::Null).0, 200);
    assert_eq!(s.hub.current().music.unwrap().state, State::Stopped);
    assert_eq!(s.get(&url, "").0, 404);
}

#[test]
fn without_the_sound_bank_hymns_still_work() {
    let s = server_on(Duration::ZERO, |url| {
        if url == music::BANK_URL {
            return Ok(b"short".to_vec());
        }
        web(url)
    });
    let cookie = s.sign_in();
    assert_eq!(s.post("/api/import", &cookie, json!({"run": true})).0, 200);
    until(|| json_of(&s, "/api/import", &cookie)["running"] == false);
    assert_eq!(json_of(&s, "/api/info", &cookie)["sounds"], false);
    let id = json_of(&s, "/api/search?q=shall&in=hymn", &cookie)[0]["hymn"]
        .as_i64()
        .unwrap();
    assert_eq!(s.post("/api/show", &cookie, json!({"hymn": id})).0, 200);
    let play = json!({"hymn": id, "verses": 1, "instrument": "piano"});
    assert_eq!(s.post("/api/music", &cookie, play).0, 200);
    until(|| {
        s.hub
            .current()
            .music
            .is_some_and(|m| m.state == State::Stopped)
    });
    assert!(s.hub.current().music.unwrap().note.contains("sound bank"));
}

// ── Greek and Hebrew ──

const WORDS: &str = "/api/words?book=43&chapter=3&start=16&end=17";

#[test]
fn greek_words_are_listed_defined_and_shown() {
    let s = server();
    let cookie = s.sign_in();
    for path in [WORDS, "/api/definition?strongs=G25", "/api/words/status"] {
        assert_eq!(s.get(path, "").0, 401, "{path}");
    }
    assert_eq!(s.post("/api/show", "", json!({"definition": "G25"})).0, 401);
    // the credits need no PIN
    let (status, about) = s.get("/about", "");
    assert!(status == 200 && about.contains("STEPBible.github.io/STEPBible-Data"), "{about}");

    s.words.lock().unwrap().running = true;
    let list = json_of(&s, WORDS, &cookie);
    assert!(list["note"].as_str().unwrap().contains("still being downloaded"), "{list}");
    s.words.lock().unwrap().running = false;
    let list = json_of(&s, WORDS, &cookie);
    assert!(list["note"].as_str().unwrap().contains("not downloaded yet"), "{list}");
    let (status, body) = s.get("/api/definition?strongs=G25", &cookie);
    assert!(status == 404 && body.contains("not downloaded yet"), "{body}");

    s.lib
        .with(|db| {
            db.execute_batch(
                "INSERT INTO words VALUES (43, 3, 16, 1, 'ἠγάπησεν', 'ēgapēsen', 'loved', 'G0025');
                 INSERT INTO definitions VALUES ('G0025', 'ἀγαπάω', 'agapaō', 'to love', '<i>as is</i>');",
            )?;
            Ok(())
        })
        .unwrap();
    s.words.lock().unwrap().complete = true;
    let list = json_of(&s, WORDS, &cookie);
    assert_eq!(list["note"], "");
    assert_eq!(list["verses"][0]["n"], 16);
    assert_eq!(list["verses"][0]["words"][0]["original"], "ἠγάπησεν");
    // a verse without words is listed, so the page can say so
    assert_eq!(list["verses"][1], json!({"n": 17, "words": []}));

    let love = json_of(&s, "/api/definition?strongs=G25", &cookie);
    assert_eq!((love["strongs"].as_str(), love["meaning"].as_str()), (Some("G0025"), Some("<i>as is</i>")));
    assert_eq!(s.get("/api/definition?strongs=G9999", &cookie).0, 404);

    let (status, screen, _) = s.post("/api/show", &cookie, json!({"definition": "G25"}));
    assert_eq!((status, screen["title"].as_str()), (200, Some("to love · G0025")), "{screen}");
    assert_eq!(screen["lines"], json!(["<i>as is</i>"]));
    assert_eq!(s.post("/api/show", &cookie, json!({"definition": "nope"})).0, 400);
    assert_eq!(json_of(&s, "/api/words/status", &cookie)["complete"], true);
}

#[test]
fn the_search_takes_one_category_at_a_time() {
    let s = server();
    let cookie = s.sign_in();
    save_hymn(&s, &cookie, 16, "Love divine", "1. all loves excelling");
    let find = |q: &str, within: &str| -> Vec<Value> {
        let path = format!("/api/search?q={q}{within}");
        serde_json::from_value(json_of(&s, &path, &cookie)).unwrap()
    };
    let titles = |found: Vec<Value>| -> Vec<String> {
        found.iter().map(|f| f["title"].as_str().unwrap().into()).collect()
    };

    // nothing downloaded: Dictionary says so, the others work as before
    let (status, body) = s.get("/api/search?q=love&in=dictionary", &cookie);
    assert!(status == 400 && body.contains("not downloaded yet"), "{body}");

    s.lib
        .with(|db| {
            for n in 1..=5 {
                db.execute(
                    "INSERT INTO definitions VALUES (?1, 'ἀγάπη', 'agapē', 'love', '')",
                    [format!("G000{n}")],
                )?;
            }
            db.execute("INSERT INTO definitions VALUES ('H0016', 'אָב', 'av', 'father', '')", [])?;
            Ok(())
        })
        .unwrap();
    s.words.lock().unwrap().complete = true;

    // without `in` it is the Bible; neither brings in the others
    assert_eq!(titles(find("love", "")), ["John 3:16"]);
    assert_eq!(titles(find("love", "&in=bible")), ["John 3:16"]);
    assert_eq!(titles(find("love", "&in=hymn")), ["Love divine"]);
    let words = find("love", "&in=dictionary");
    assert_eq!(words.len(), 5);
    assert_eq!(
        words[0],
        json!({"definition": "G0001", "lemma": "ἀγάπη", "title": "agapē · G0001", "preview": "love"})
    );
    // a number is the Strong's number in Dictionary, no hymn anywhere
    assert!(find("16", "&in=hymn").is_empty());
    assert_eq!(titles(find("16", "&in=dictionary")), ["av · H0016"]);
    assert!(find("16", "&in=bible").iter().all(|f| f["hymn"].is_null()));
    assert_eq!(titles(find("John%203:16", "")), ["John 3:16", "John 3:17"]);
    assert_eq!(find("zzz", "&in=dictionary"), Vec::<Value>::new());
    for bad in ["films", "all", ""] {
        assert_eq!(s.get(&format!("/api/search?q=love&in={bad}"), &cookie).0, 400, "{bad}");
    }
}

#[test]
fn hymns_go_by_title_and_their_numbers_stay_hidden() {
    let s = server();
    let cookie = s.sign_in();
    let lyrics = "1. first line\n[G]a quiet middle line\n\n2. two";
    let id = save_hymn(&s, &cookie, 731, "Still Waters", lyrics);
    let search = |q: &str| json_of(&s, &format!("/api/search?q={q}"), &cookie);

    // a number or a line of the words finds nothing until Lyrics is on
    for q in ["731&in=hymn", "quiet%20middle&in=hymn", "731&in=hymn&lyrics=1"] {
        assert_eq!(search(q), json!([]), "{q}");
    }
    let found = search("quiet%20middle&in=hymn&lyrics=1");
    assert_eq!(
        found,
        json!([{"hymn": id, "title": "Still Waters", "preview": "a quiet middle line"}])
    );
    assert_eq!(search("still&in=hymn")[0]["preview"], "first line");

    let body = json!({"id": id, "title": "Still Water", "lyrics": lyrics});
    assert_eq!(s.post("/api/hymns", &cookie, body).0, 200);
    assert_eq!(number_of(&s, id), Some(731), "editing keeps it");

    let (_, screen, _) = s.post("/api/show", &cookie, json!({"hymn": id}));
    assert_eq!(screen["title"], "Still Water");
    let shown = [
        screen.to_string(),
        search("still&in=hymn").to_string(),
        s.get(&format!("/api/preview?hymn={id}"), &cookie).1,
        s.get(&format!("/api/hymns/{id}"), &cookie).1,
    ];
    for text in shown {
        assert!(!text.contains("731") && !text.contains("number"), "{text}");
    }
}

// ── Queue ──

fn queue(s: &Server, cookie: &str) -> Value {
    json_of(s, "/api/queue", cookie)
}

fn queued(s: &Server, cookie: &str) -> Vec<(i64, String)> {
    let items = queue(s, cookie)["items"].as_array().unwrap().clone();
    let of = |i: &Value| (i["id"].as_i64().unwrap(), i["name"].as_str().unwrap().into());
    items.iter().map(of).collect()
}

fn add(s: &Server, cookie: &str, what: Value) {
    let (status, body, _) = s.post("/api/queue/add", cookie, what);
    assert_eq!(status, 200, "{body}");
}

/// Presses Next item: shows the one the list names.
fn next_item(s: &Server, cookie: &str) -> (u16, Value) {
    let id = queue(s, cookie)["next"]["id"].clone();
    let (status, body, _) = s.post("/api/queue/show", cookie, json!({"id": id}));
    (status, body)
}

#[test]
fn a_service_is_queued_reordered_shown_and_cleared() {
    let s = server();
    let cookie = s.sign_in();
    let hymn = save_hymn(&s, &cookie, 7, "Joyful", "1. one\n\n2. two");
    s.lib
        .with(|db| {
            db.execute("INSERT INTO definitions VALUES ('G0025', 'ἀγαπάω', 'agapaō', 'to love', 'to love')", [])?;
            Ok(())
        })
        .unwrap();
    s.words.lock().unwrap().complete = true;
    let mut events = s.events();
    let first = events()["queue"].as_u64().unwrap();

    add(&s, &cookie, show_16());
    add(&s, &cookie, json!({"hymn": hymn}));
    add(&s, &cookie, json!({"definition": "G25"}));
    add(&s, &cookie, json!({"link": "https://youtu.be/aqz-KE-bpKQ", "name": "Welcome"}));
    add(&s, &cookie, json!({"link": "https://www.canva.com/design/DAF1/abc/view"}));
    // every phone is told, and nothing went on the projector
    until(|| events()["queue"].as_u64().unwrap() >= first + 5);
    assert_eq!(s.hub.current().kind, "empty");

    let names: Vec<_> = queued(&s, &cookie).into_iter().map(|(_, n)| n).collect();
    assert_eq!(names, ["John 3:16 · KJV", "Joyful", "to love · G0025", "Welcome", "Canva"]);
    let list = queue(&s, &cookie);
    assert_eq!(list["items"][1]["about"], "Hymn · ready offline");
    assert_eq!(list["items"][4]["about"], "Canva · needs internet");
    assert_eq!((&list["on"], &list["next"]["name"]), (&Value::Null, &json!("John 3:16 · KJV")));

    // the second goes first; the ends stay put
    let ids: Vec<i64> = queued(&s, &cookie).into_iter().map(|(id, _)| id).collect();
    for (id, up) in [(ids[1], true), (ids[1], true), (ids[4], false)] {
        assert_eq!(s.post("/api/queue/move", &cookie, json!({"id": id, "up": up})).0, 200);
    }
    let order: Vec<i64> = queued(&s, &cookie).into_iter().map(|(id, _)| id).collect();
    assert_eq!(order, [ids[1], ids[0], ids[2], ids[3], ids[4]]);

    assert_eq!(next_item(&s, &cookie).1["title"], "Joyful");
    assert_eq!(queue(&s, &cookie)["on"], ids[1]);
    // NEXT moves inside the item; the queue stays where it was
    assert_eq!(s.post("/api/next", &cookie, Value::Null).1["page"], 1);
    assert_eq!(next_item(&s, &cookie).1["title"], "John 3:16");
    // something else on screen: no mark, and Next item goes on from the last one
    s.post("/api/show", &cookie, json!({"hymn": hymn}));
    assert_eq!(queue(&s, &cookie)["on"], Value::Null);
    assert_eq!(queue(&s, &cookie)["next"]["id"], ids[2]);
    // the place goes with the last shown item when it is moved
    for (up, next) in [(true, ids[1]), (false, ids[2])] {
        s.post("/api/queue/move", &cookie, json!({"id": ids[0], "up": up}));
        assert_eq!(queue(&s, &cookie)["next"]["id"], next);
    }

    assert_eq!(s.post("/api/queue/remove", &cookie, json!({"ids": [ids[0]]})).0, 200);
    assert_eq!(queue(&s, &cookie)["next"]["id"], ids[2], "removing the last shown");
    // a tap on an outdated list shows and removes nothing
    let before = s.hub.current().title;
    let (status, body, _) = s.post("/api/queue/show", &cookie, json!({"id": ids[0]}));
    assert!(status == 400 && body["error"].as_str().unwrap().contains("no longer"), "{body}");
    assert_eq!(s.post("/api/queue/remove", &cookie, json!({"ids": [ids[0]]})).0, 200);
    assert_eq!((s.hub.current().title, queued(&s, &cookie).len()), (before, 4));
    // clearing an outdated list leaves what another phone added since
    let seen: Vec<i64> = queued(&s, &cookie).into_iter().map(|(id, _)| id).collect();
    add(&s, &cookie, show_16());
    assert_eq!(s.post("/api/queue/remove", &cookie, json!({"ids": seen})).0, 200);
    assert_eq!(queued(&s, &cookie).len(), 1);
}

#[test]
fn next_item_goes_past_one_that_cannot_be_shown_and_stops_at_the_end() {
    let s = server();
    let cookie = s.sign_in();
    let hymn = save_hymn(&s, &cookie, 7, "Joyful", "1. one");
    add(&s, &cookie, json!({"hymn": hymn}));
    add(&s, &cookie, json!({"link": "https://youtu.be/aqz-KE-bpKQ"}));
    add(&s, &cookie, show_16());
    assert_eq!(s.post("/api/hymns/delete", &cookie, json!({"id": hymn})).0, 200);
    // the next hymn gets the same number in the library, and must not take its place
    assert_eq!(save_hymn(&s, &cookie, 8, "Another", "1. x"), hymn);
    assert_eq!(queue(&s, &cookie)["items"][0]["note"], "This song was deleted.");

    let (status, body) = next_item(&s, &cookie);
    assert_eq!((status, body["error"].as_str()), (400, Some("This song was deleted.")));
    assert_eq!(s.hub.current().kind, "empty");
    // no projector window here
    let (status, body) = next_item(&s, &cookie);
    assert!(status == 400 && body["error"].as_str().unwrap().contains("no projector window"), "{body}");
    assert_eq!(next_item(&s, &cookie).1["title"], "John 3:16");
    assert_eq!(queue(&s, &cookie)["next"], Value::Null);
    assert_eq!(queued(&s, &cookie).len(), 3, "nothing is skipped or thrown away");
}

#[test]
fn the_queue_needs_the_pin_and_holds_200() {
    let s = server();
    let cookie = s.sign_in();
    assert_eq!(s.get("/api/queue", "").0, 401);
    for (path, body) in [
        ("/api/queue/add", show_16()),
        ("/api/queue/show", json!({"id": 1})),
        ("/api/queue/move", json!({"id": 1, "up": true})),
        ("/api/queue/remove", json!({"ids": [1]})),
    ] {
        assert_eq!(s.post(path, "", body).0, 401, "{path}");
    }
    for bad in [json!({}), json!({"link": "https://evil.example/x"}), json!({"hymn": 9})] {
        assert_eq!(s.post("/api/queue/add", &cookie, bad).0, 400);
    }
    for _ in 0..200 {
        add(&s, &cookie, show_16());
    }
    let (status, body, _) = s.post("/api/queue/add", &cookie, show_16());
    assert!(status == 400 && body["error"].as_str().unwrap().contains("200"), "{body}");
    assert_eq!(queued(&s, &cookie).len(), 200);
}

#[test]
fn hymns_of_one_title_are_told_apart_by_their_tunes() {
    let s = server();
    let cookie = s.sign_in();
    let tune = |id: i64, tune: &str, composer: &str| {
        s.lib
            .with(|db| {
                let sql = "UPDATE hymns SET tune = ?1, composer = ?2 WHERE id = ?3";
                db.execute(sql, rusqlite::params![tune, composer, id])?;
                Ok(())
            })
            .unwrap()
    };
    let a = save_hymn(&s, &cookie, 301, "All Hail", "1. power");
    let b = save_hymn(&s, &cookie, 302, "ALL HAIL", "1. power");
    let c = save_hymn(&s, &cookie, 303, "All Hail", "1. power");
    let d = save_hymn(&s, &cookie, 304, "Unique", "1. power");
    tune(a, "MILES LANE", "William Shrubsole");
    tune(b, "ST. ANNE-DOWN", "");
    tune(c, "", "Oliver Holden");
    tune(d, "DIADEM", "James Ellor");

    let found = json_of(&s, "/api/search?q=hail&in=hymn", &cookie);
    let mut titles: Vec<_> = found.as_array().unwrap().iter().map(|f| f["title"].as_str().unwrap()).collect();
    titles.sort();
    assert_eq!(
        titles,
        ["ALL HAIL · tune: St. Anne-Down", "All Hail · music: Oliver Holden", "All Hail · tune: Miles Lane"]
    );
    assert_eq!(json_of(&s, "/api/search?q=unique&in=hymn", &cookie)[0]["title"], "Unique");

    let preview = json_of(&s, &format!("/api/preview?hymn={a}"), &cookie);
    assert_eq!(preview["song"]["which"], "tune: Miles Lane");
    let (_, screen, _) = s.post("/api/show", &cookie, json!({"hymn": a}));
    // the projector and the follow-along page draw the title alone
    assert_eq!(screen["title"], "All Hail");
    assert_eq!(screen["song"]["which"], "tune: Miles Lane");
    assert_eq!(screen["song"]["tune"], "Miles Lane");
    // the musicians are told the tune of any hymn
    let (_, screen, _) = s.post("/api/show", &cookie, json!({"hymn": d}));
    assert_eq!((&screen["song"]["tune"], &screen["song"]["which"]), (&json!("Diadem"), &Value::Null));

    add(&s, &cookie, json!({"hymn": a}));
    add(&s, &cookie, json!({"hymn": d}));
    let names: Vec<_> = queued(&s, &cookie).into_iter().map(|(_, n)| n).collect();
    assert_eq!(names, ["All Hail · tune: Miles Lane", "Unique"]);
    assert_eq!(queue(&s, &cookie)["next"]["name"], "All Hail · tune: Miles Lane");
}

/// Makes one kind of write fail, as a full disk would.
fn broken_write(s: &Server, when: &str) {
    let sql = format!("CREATE TRIGGER full BEFORE {when} BEGIN SELECT RAISE(ABORT, 'disk full'); END");
    s.lib.with(|db| Ok(db.execute_batch(&sql)?)).unwrap();
}

#[test]
fn a_place_that_cannot_be_saved_still_shows_the_item_and_is_said_once() {
    let s = server();
    let cookie = s.sign_in();
    let hymn = save_hymn(&s, &cookie, 7, "Joyful", "1. one");
    add(&s, &cookie, show_16());
    add(&s, &cookie, json!({"hymn": hymn}));
    add(&s, &cookie, show_16());
    broken_write(&s, "INSERT ON setting WHEN NEW.key = 'queue_at'");
    let (status, first) = next_item(&s, &cookie);
    assert_eq!((status, &first["title"]), (200, &json!("John 3:16")), "{first}");
    assert!(first["warning"].as_str().is_some_and(|w| w.contains("not saved")), "{first}");
    let (status, second) = next_item(&s, &cookie);
    assert_eq!((status, &second["title"]), (200, &json!("Joyful")), "{second}");
    assert_eq!(second["warning"], Value::Null, "said once");
    // removing still knows where Next is
    let ids: Vec<i64> = queued(&s, &cookie).into_iter().map(|(id, _)| id).collect();
    assert_eq!(queue(&s, &cookie)["next"]["id"], ids[2]);
    s.lib.with(|db| Ok(db.execute_batch("DROP TRIGGER full")?)).unwrap();
    assert_eq!(s.post("/api/queue/remove", &cookie, json!({"ids": [ids[1]]})).0, 200);
    assert_eq!(queue(&s, &cookie)["next"]["id"], ids[2], "removing the last shown");
}

#[test]
fn a_queued_hymn_is_listed_under_its_current_title() {
    let s = server();
    let cookie = s.sign_in();
    let hymn = save_hymn(&s, &cookie, 7, "Joyful", "1. one");
    add(&s, &cookie, json!({"hymn": hymn}));
    let edit = json!({"id": hymn, "title": "Joyful, Joyful", "lyrics": "1. one"});
    assert_eq!(s.post("/api/hymns", &cookie, edit).0, 200);
    assert_eq!(queue(&s, &cookie)["items"][0]["name"], "Joyful, Joyful");
    assert_eq!(queue(&s, &cookie)["next"]["name"], "Joyful, Joyful");
}

#[test]
fn a_hymn_is_not_deleted_unless_its_queued_copies_are_marked() {
    let s = server();
    let cookie = s.sign_in();
    let hymn = save_hymn(&s, &cookie, 7, "Joyful", "1. one");
    add(&s, &cookie, json!({"hymn": hymn}));
    broken_write(&s, "UPDATE ON queue");
    assert_ne!(s.post("/api/hymns/delete", &cookie, json!({"id": hymn})).0, 200);
    assert_eq!(s.get(&format!("/api/hymns/{hymn}"), &cookie).0, 200, "the song is still there");
}

// ── Files ──

const PICTURE: &[u8] = b"\x89PNG\r\n\x1a\n0123456789";
const CLIP: &[u8] = b"\0\0\0\x20ftypisom\0\0\0\0 and the frames";

/// Sends a file as the control page does; the status and the answer.
fn upload(s: &Server, cookie: &str, name: &str, bytes: &[u8]) -> (u16, Value) {
    let url = format!("{}/api/files?name={name}", s.base);
    let mut r = s.agent.post(url).header("cookie", cookie).send(bytes).unwrap();
    let text = r.body_mut().read_to_string().unwrap();
    (r.status().as_u16(), serde_json::from_str(&text).unwrap_or(Value::Null))
}

fn stored_files(s: &Server) -> usize {
    let dir = std::fs::read_dir(s._dir.path().join("files"));
    dir.map_or(0, |entries| entries.count())
}

fn fetch_range(s: &Server, file: &str, range: &str) -> (u16, String, Vec<u8>) {
    let url = format!("{}/file/{file}", s.base);
    let request = s.agent.get(url);
    let request = if range.is_empty() { request } else { request.header("range", range) };
    let mut r = request.call().unwrap();
    if r.status().as_u16() < 300 {
        assert_eq!(r.headers()["x-content-type-options"], "nosniff");
        assert_eq!(r.headers()["accept-ranges"], "bytes");
    }
    let said = r.headers().get("content-range");
    let said = said.map_or(String::new(), |v| v.to_str().unwrap().into());
    (r.status().as_u16(), said, r.body_mut().read_to_vec().unwrap())
}

#[test]
fn a_file_is_copied_listed_named_shown_and_deleted() {
    let s = server();
    let cookie = s.sign_in();
    let (status, added) = upload(&s, &cookie, "Church%20picnic.jpeg", PICTURE);
    assert_eq!(status, 200, "{added}");
    let file = added["file"].as_str().unwrap().to_string();
    // by its content, and never the device's name
    assert!(file.ends_with(".png") && !file.contains("picnic"), "{file}");
    let listed = json_of(&s, "/api/files", &cookie);
    assert_eq!(listed[0]["name"], "Church picnic");
    assert_eq!((&listed[0]["video"], &listed[0]["missing"]), (&json!(false), &json!(false)));

    let rename = json!({"file": file, "name": " Picnic "});
    assert_eq!(s.post("/api/files/rename", &cookie, rename).0, 200);
    let (status, screen, _) = s.post("/api/show", &cookie, json!({"file": file}));
    assert_eq!((status, &screen["kind"], &screen["title"]), (200, &json!("file"), &json!("Picnic")));
    assert_eq!(screen["file"]["video"], false);
    let rename = json!({"file": file, "name": "Fair"});
    s.post("/api/files/rename", &cookie, rename);
    assert_eq!(s.hub.current().title, "Fair");

    let gone = json!({"file": file});
    for _ in 0..2 {
        let (status, why, _) = s.post("/api/files/delete", &cookie, gone.clone());
        assert_eq!(status, 400);
        assert!(why["error"].as_str().unwrap().contains("on the projector"), "{why}");
        s.post("/api/blank", &cookie, Value::Null);
    }
    s.post("/api/show", &cookie, show_16());
    assert_eq!(s.post("/api/files/delete", &cookie, gone.clone()).0, 200);
    assert_eq!(stored_files(&s), 0);
    assert_eq!(json_of(&s, "/api/files", &cookie), json!([]));
    assert_eq!(s.post("/api/show", &cookie, gone).0, 400);
}

#[test]
fn a_file_missing_from_the_disk_is_said() {
    let s = server();
    let cookie = s.sign_in();
    let file = upload(&s, &cookie, "a.png", PICTURE).1["file"].as_str().unwrap().to_string();
    std::fs::remove_file(s._dir.path().join("files").join(&file)).unwrap();
    assert_eq!(json_of(&s, "/api/files", &cookie)[0]["missing"], true);
    let (status, why, _) = s.post("/api/show", &cookie, json!({"file": file}));
    assert_eq!(status, 400);
    assert!(why["error"].as_str().unwrap().contains("missing"), "{why}");
    assert_eq!(s.hub.current().kind, "empty");
    assert_eq!(fetch_range(&s, &file, "").0, 404);
}

#[test]
fn other_files_are_refused_and_leave_nothing() {
    let s = server();
    let cookie = s.sign_in();
    for (name, bytes, word) in [
        ("photo.jpg", &b"<svg onload=alert(1)></svg>"[..], "JPG and PNG"),
        ("movie.mp4", b"\0\0\0\x14ftypqt  \0\0\0\0", "MOV"),
        ("IMG_1.png", b"\0\0\0\x18ftypheic\0\0\0\0", "HEIC"),
    ] {
        let (status, why) = upload(&s, &cookie, name, bytes);
        assert_eq!(status, 400, "{name}");
        assert!(why["error"].as_str().unwrap().contains(word), "{why}");
        let head = json!({"size": bytes.len(), "head": bytes});
        let (status, why, _) = s.post("/api/files/check", &cookie, head);
        assert_eq!(status, 400);
        assert!(why["error"].as_str().unwrap().contains(word), "{why}");
    }
    assert_eq!(stored_files(&s), 0);
    let head = json!({"size": 5u64 << 30, "head": PICTURE});
    let (status, why, _) = s.post("/api/files/check", &cookie, head);
    assert_eq!(status, 400);
    assert!(why["error"].as_str().unwrap().contains("4 GB"), "{why}");
    let head = json!({"size": 100, "head": PICTURE});
    assert_eq!(s.post("/api/files/check", &cookie, head).0, 200);
}

/// The head of an upload saying `length` bytes, then `sent`, on a bare connection.
fn half_upload(s: &Server, cookie: &str, length: u64, sent: &[u8]) -> std::net::TcpStream {
    use std::io::Write;
    let address = s.base.strip_prefix("http://").unwrap();
    let mut stream = std::net::TcpStream::connect(address).unwrap();
    let head = format!(
        "POST /api/files?name=x HTTP/1.1\r\nhost: {address}\r\ncookie: {cookie}\r\n\
         content-length: {length}\r\n\r\n"
    );
    stream.write_all(head.as_bytes()).unwrap();
    stream.write_all(sent).unwrap();
    stream
}

#[test]
fn a_cut_off_upload_leaves_nothing() {
    let s = server();
    let cookie = s.sign_in();
    let mut sent = CLIP.to_vec();
    sent.resize(100_000, 7);
    let stream = half_upload(&s, &cookie, 1_000_000, &sent);
    until(|| stored_files(&s) == 1);
    drop(stream);
    until(|| stored_files(&s) == 0);
    assert_eq!(json_of(&s, "/api/files", &cookie), json!([]));
}

#[test]
fn a_video_is_played_paused_and_sought_like_youtube() {
    let s = server();
    let cookie = s.sign_in();
    let file = upload(&s, &cookie, "v.mp4", CLIP).1["file"].as_str().unwrap().to_string();
    let (_, screen, _) = s.post("/api/show", &cookie, json!({"file": file}));
    assert_eq!(screen["file"]["state"], "paused");
    let serial = screen["file"]["serial"].as_u64().unwrap();
    let press = |what: &str, seconds: f64| {
        let body = json!({"serial": serial, "seconds": seconds});
        s.post(&format!("/api/media/{what}"), &cookie, body)
    };
    let (status, screen, _) = press("play", 0.0);
    assert_eq!((status, &screen["file"]["state"]), (200, &json!("starting")));
    let heard = json!({"serial": serial, "order": screen["file"]["order"],
        "state": "playing", "at": 2.5, "length": 8.0});
    assert_eq!(s.post("/api/report/file", "", heard).0, 200);
    let now = s.hub.current().file.unwrap();
    assert_eq!((now.at, now.length), (2.5, 8.0));
    assert_eq!(press("seek", 6.0).1["file"]["at"], 6.0);
    assert_eq!(press("pause", 0.0).1["file"]["state"], "paused");
    s.post("/api/blank", &cookie, Value::Null);
    assert_eq!(press("play", 0.0).0, 400);
}

#[test]
fn a_stored_file_is_served_in_parts() {
    let s = server();
    let cookie = s.sign_in();
    let file = upload(&s, &cookie, "a.png", PICTURE).1["file"].as_str().unwrap().to_string();
    let len = PICTURE.len();
    let all = fetch_range(&s, &file, "");
    assert_eq!((all.0, all.2.as_slice()), (200, PICTURE));
    for (range, from, to) in [("bytes=0-3", 0, 3), ("bytes=8-11", 8, 11), ("bytes=14-", 14, len - 1), ("bytes=-2", len - 2, len - 1)] {
        let (status, said, body) = fetch_range(&s, &file, range);
        assert_eq!((status, said), (206, format!("bytes {from}-{to}/{len}")), "{range}");
        assert_eq!(body, PICTURE[from..=to]);
    }
    let (status, said, _) = fetch_range(&s, &file, "bytes=99-");
    assert_eq!((status, said), (416, format!("bytes */{len}")));
    assert_eq!(fetch_range(&s, &file, "bytes=x").0, 200);
    for path in ["nope.png", "..%2Flibrary.db", "library.db"] {
        assert_eq!(fetch_range(&s, path, "").0, 404, "{path}");
    }
}

#[test]
fn file_commands_need_the_pin() {
    let s = server();
    let cookie = s.sign_in();
    let file = upload(&s, &cookie, "a.png", PICTURE).1["file"].as_str().unwrap().to_string();
    assert_eq!(upload(&s, "", "b.png", PICTURE).0, 401);
    assert_eq!(s.get("/api/files", "").0, 401);
    for (path, body) in [
        ("/api/files/check", json!({"size": 1, "head": [1]})),
        ("/api/files/rename", json!({"file": file, "name": "x"})),
        ("/api/files/delete", json!({"file": file})),
        ("/api/show", json!({"file": file})),
        ("/api/media/play", json!({"serial": 1})),
    ] {
        assert_eq!(s.post(path, "", body).0, 401, "{path}");
    }
    assert_eq!(stored_files(&s), 1);
    assert_eq!(s.hub.current().kind, "empty");
}

// ── Files in the queue ──

/// Uploads a file and returns its stored name.
fn stored(s: &Server, cookie: &str, name: &str, bytes: &[u8]) -> String {
    let (status, added) = upload(s, cookie, name, bytes);
    assert_eq!(status, 200, "{added}");
    added["file"].as_str().unwrap().into()
}

#[test]
fn a_queued_file_is_shown_like_show_and_next_goes_past_it() {
    let s = server();
    let cookie = s.sign_in();
    let video = stored(&s, &cookie, "Baptism", CLIP);
    let picture = stored(&s, &cookie, "Picnic", PICTURE);
    add(&s, &cookie, json!({"file": video}));
    add(&s, &cookie, json!({"file": picture}));
    add(&s, &cookie, show_16());
    assert_eq!(s.post("/api/queue/add", &cookie, json!({"file": "no.png"})).0, 400);
    let list = queue(&s, &cookie);
    let about = |i: usize| (list["items"][i]["name"].clone(), list["items"][i]["about"].clone());
    assert_eq!(about(0), (json!("Baptism"), json!("Video · ready offline")));
    assert_eq!(about(1), (json!("Picnic"), json!("Picture · ready offline")));

    let (status, screen) = next_item(&s, &cookie);
    assert_eq!((status, &screen["kind"], &screen["title"]), (200, &json!("file"), &json!("Baptism")));
    assert_eq!((&screen["file"]["state"], &screen["file"]["at"]), (&json!("paused"), &json!(0.0)));
    assert_eq!(queue(&s, &cookie)["on"], list["items"][0]["id"]);
    // NEXT and BACK have nothing to move in a file
    for path in ["/api/next", "/api/back"] {
        let (status, after, _) = s.post(path, &cookie, Value::Null);
        assert_eq!((status, &after["file"], &after["page"]), (200, &screen["file"], &json!(0)));
    }
    assert_eq!(queue(&s, &cookie)["next"]["name"], "Picnic");
    assert_eq!(next_item(&s, &cookie).1["file"]["video"], false);
    // the video that was before is off the screen
    let (_, verse) = next_item(&s, &cookie);
    assert_eq!((&verse["kind"], &verse["file"]), (&json!("passage"), &Value::Null));
}

#[test]
fn a_renamed_or_deleted_file_is_so_in_the_queue() {
    let s = server();
    let cookie = s.sign_in();
    let file = stored(&s, &cookie, "Picnic", PICTURE);
    add(&s, &cookie, json!({"file": file}));
    let mut events = s.events();
    let first = events()["queue"].as_u64().unwrap();
    let rename = json!({"file": file, "name": "Fair"});
    assert_eq!(s.post("/api/files/rename", &cookie, rename).0, 200);
    until(|| events()["queue"].as_u64().unwrap() > first);
    assert_eq!(queue(&s, &cookie)["items"][0]["name"], "Fair");
    assert_eq!(queue(&s, &cookie)["next"]["name"], "Fair");

    let second = s.hub.queue_number();
    assert_eq!(s.post("/api/files/delete", &cookie, json!({"file": file})).0, 200);
    until(|| events()["queue"].as_u64().unwrap() > second);
    let list = queue(&s, &cookie);
    assert_eq!(list["items"][0]["note"], "This file was deleted.");
    // the operator decides: it stays, and says why it cannot be shown
    let (status, why) = next_item(&s, &cookie);
    assert_eq!((status, &why["error"]), (400, &json!("This file was deleted.")));
}

#[test]
fn a_file_is_not_deleted_unless_its_queued_copies_are_marked() {
    let s = server();
    let cookie = s.sign_in();
    let file = stored(&s, &cookie, "Picnic", PICTURE);
    add(&s, &cookie, json!({"file": file}));
    broken_write(&s, "UPDATE ON queue");
    assert_ne!(s.post("/api/files/delete", &cookie, json!({"file": file})).0, 200);
    assert_eq!(json_of(&s, "/api/files", &cookie)[0]["missing"], false, "the file is still there");
}

#[test]
fn a_queued_file_missing_from_the_disk_is_said_and_the_screen_stays() {
    let s = server();
    let cookie = s.sign_in();
    let file = stored(&s, &cookie, "Picnic", PICTURE);
    add(&s, &cookie, json!({"file": file}));
    s.post("/api/show", &cookie, show_16());
    std::fs::remove_file(s._dir.path().join("files").join(&file)).unwrap();
    let (status, why) = next_item(&s, &cookie);
    assert_eq!(status, 400);
    assert!(why["error"].as_str().unwrap().contains("missing"), "{why}");
    assert_eq!(s.hub.current().title, "John 3:16");
}

// ── Two phones ──

#[test]
fn blank_sets_what_the_button_says() {
    let s = server();
    let cookie = s.sign_in();
    s.post("/api/show", &cookie, show_16());
    let blank = |body: Value| s.post("/api/blank", &cookie, body).1["blank"].clone();
    // two phones press BLANK together
    assert_eq!(blank(json!({"blank": true})), true);
    assert_eq!(blank(json!({"blank": true})), true);
    assert_eq!(blank(json!({"blank": false})), false);
    assert_eq!(blank(json!({"blank": false})), false);
    // without a word it still toggles
    assert_eq!(blank(json!({})), true);
    assert_eq!(blank(Value::Null), false);
}

#[test]
fn an_old_editor_does_not_overwrite_or_delete_another_phones_song() {
    let s = server();
    let cookie = s.sign_in();
    let opened = json!({"was_title": "Song", "was_lyrics": "1. one"});
    let edit = |id: i64, lyrics: &str, was: &Value| {
        let mut body = was.clone();
        (body["id"], body["title"], body["lyrics"]) = (json!(id), json!("Song"), json!(lyrics));
        s.post("/api/hymns", &cookie, body)
    };
    let id = save_hymn(&s, &cookie, 1, "Song", "1. one");
    // B adds a stanza, then A saves
    assert_eq!(edit(id, "1. one\n\n2. two", &opened).0, 200);
    let (status, body, _) = edit(id, "1. mine", &opened);
    assert_eq!(status, 409);
    assert!(body["error"].as_str().unwrap().contains("another phone"), "{body}");
    // the same words again, as after a lost answer
    assert_eq!(edit(id, "1. one\n\n2. two", &opened).0, 200);
    let mut gone = opened.clone();
    gone["id"] = json!(id);
    assert_eq!(s.post("/api/hymns/delete", &cookie, gone.clone()).0, 409);
    let path = format!("/api/hymns/{id}");
    assert_eq!(json_of(&s, &path, &cookie)["lyrics"], "1. one\n\n2. two");
    // B deletes the newest song and types a new one, which takes its number
    assert_eq!(s.post("/api/hymns/delete", &cookie, json!({"id": id})).0, 200);
    assert_eq!(save_hymn(&s, &cookie, 1, "Another", "1. new"), id);
    assert_eq!(edit(id, "1. mine", &opened).0, 409);
    assert_eq!(s.post("/api/hymns/delete", &cookie, gone).0, 409);
    assert_eq!(json_of(&s, &path, &cookie)["title"], "Another");
    // an editor that is up to date saves and deletes
    let now = json!({"was_title": "Another", "was_lyrics": "1. new"});
    assert_eq!(edit(id, "1. newer", &now).0, 200);
    let now = json!({"id": id, "was_title": "Song", "was_lyrics": "1. newer"});
    assert_eq!(s.post("/api/hymns/delete", &cookie, now).0, 200);
}

#[test]
fn hymnsite_gets_its_pause_after_the_sound_bank_too() {
    static ASKED: AtomicBool = AtomicBool::new(false);
    let s = server_on(Duration::from_secs(30), |url| {
        if url == SITEMAP {
            ASKED.store(true, Ordering::SeqCst);
        }
        web(url)
    });
    let cookie = s.sign_in();
    let status = || json_of(&s, "/api/import", &cookie);
    // Stop and Import again, as often as anyone likes
    assert_eq!(s.post("/api/import", &cookie, json!({"run": true})).0, 200);
    until(|| status()["message"] == "Importing hymns");
    std::thread::sleep(Duration::from_millis(300));
    s.post("/api/import", &cookie, json!({"run": false}));
    until(|| status()["running"] == false);
    assert!(!ASKED.load(Ordering::SeqCst), "asked without the pause");
}
