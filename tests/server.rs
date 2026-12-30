//! The real server on port 0, driven with `ureq`.

use easypresenter::import::import_bible;
use easypresenter::library::Library;
use easypresenter::live::Hub;
use easypresenter::server::{App, router};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

struct Server {
    base: String,
    agent: ureq::Agent,
    hub: Arc<Hub>,
    _runtime: tokio::runtime::Runtime,
    _dir: tempfile::TempDir,
}

fn server() -> Server {
    let dir = tempfile::tempdir().unwrap();
    let lib = Arc::new(Library::open(&dir.path().join("library.db")).unwrap());
    let bible = json!({"books": [{"name": "John", "chapters": [{"chapter": 3, "verses": [
        {"verse": 16, "text": "For God so loved the world"},
        {"verse": 17, "text": "See John 3:16 above"}]}]}]});
    import_bible(&lib, "KJV", &bible.to_string()).unwrap();
    let hub = Arc::new(Hub::load(lib.clone()).unwrap());
    let app = App {
        lib,
        hub: hub.clone(),
        projector: None,
        follow_url: "http://192.168.1.2:8080/".into(),
    };
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let listener = runtime
        .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let service = router(app).into_make_service_with_connect_info::<SocketAddr>();
    runtime.spawn(async move { axum::serve(listener, service).await.unwrap() });
    let config = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(5)));
    Server {
        base,
        agent: config.build().into(),
        hub,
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
        assert_eq!(self.post("/api/setup", "", json!({"pin": "1234"})).0, 200);
        let (status, _, set) = self.post("/api/login", "", json!({"pin": "1234"}));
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
    let (status, body, set) = s.post("/api/login", "", json!({"pin": "1234"}));
    assert_eq!((status, set.as_str()), (429, ""));
    assert!(body["error"].is_string());
}

#[test]
fn setup_only_once() {
    let s = server();
    for bad in ["123", "123456789", "12a4", "１２３４"] {
        assert_eq!(
            s.post("/api/setup", "", json!({"pin": bad})).0,
            400,
            "{bad}"
        );
    }
    assert_eq!(s.post("/api/login", "", json!({"pin": "1234"})).0, 409);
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
        let text = std::fs::read_to_string(&path).unwrap();
        for banned in ["http://", "https://", "innerHTML"] {
            assert!(!text.contains(banned), "{path:?} has {banned}");
        }
    }
}
