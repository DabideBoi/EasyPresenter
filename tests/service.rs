//! A whole service without internet, on the full data: cargo test --test service -- --ignored
//!
//! Where `unshare -rn` works, the test runs itself and the program in a network of their own.

use easypresenter::import::{import_bible, import_topics};
use easypresenter::library::Library;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

struct Program {
    child: Child,
    base: String,
    agent: ureq::Agent,
}

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Program {
    fn start(data: &Path, port: u16) -> Program {
        let mut command = Command::new(env!("CARGO_BIN_EXE_easypresenter"));
        command
            .args(["--no-projector", "--port", &port.to_string(), "--data"])
            .arg(data)
            .env_remove("no_proxy")
            .env_remove("NO_PROXY")
            .stdin(Stdio::null())
            .stdout(Stdio::piped());
        // nothing listens on port 1
        for name in ["http_proxy", "https_proxy", "all_proxy"] {
            command.env(name, "http://127.0.0.1:1");
            command.env(name.to_uppercase(), "http://127.0.0.1:1");
        }
        let config = ureq::Agent::config_builder()
            .proxy(None)
            .timeout_global(Some(Duration::from_secs(10)));
        let mut program = Program {
            child: command.spawn().unwrap(),
            base: format!("http://127.0.0.1:{port}"),
            agent: config.build().into(),
        };

        // the last line comes once the library is ready; read aside, so a hang can be given up
        let (sender, lines) = mpsc::channel();
        let out = BufReader::new(program.child.stdout.take().unwrap());
        std::thread::spawn(move || {
            out.lines()
                .map_while(Result::ok)
                .for_each(|line| drop(sender.send(line)));
        });
        let end = Instant::now() + Duration::from_secs(60);
        let mut said = String::new();
        while !said.ends_with("Press Ctrl+C to stop.\n") {
            // a panic here drops `program`, which stops it
            let line = lines
                .recv_timeout(end.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|e| panic!("did not start ({e}): {said}"));
            said.push_str(&line);
            said.push('\n');
        }
        assert!(!said.contains("Downloading"), "{said}");
        let end = Instant::now() + Duration::from_secs(10);
        while let Err(e) = program.agent.get(&program.base).call() {
            assert!(Instant::now() < end, "no answer: {e}");
            std::thread::sleep(Duration::from_millis(50));
        }
        program
    }

    fn get(&self, path: &str, cookie: &str) -> String {
        let request = self.agent.get(format!("{}{path}", self.base));
        let mut response = request.header("cookie", cookie).call().unwrap();
        response.body_mut().read_to_string().unwrap()
    }

    /// The answer and, after a login, the cookie.
    fn post(&self, path: &str, cookie: &str, body: Value) -> (Value, String) {
        let request = self.agent.post(format!("{}{path}", self.base));
        let mut response = request
            .header("cookie", cookie)
            .header("content-type", "application/json")
            .send(body.to_string())
            .unwrap();
        let set = response.headers().get("set-cookie");
        let set = set.map_or("", |v| v.to_str().unwrap());
        let set = set.split(';').next().unwrap().to_string();
        let text = response.body_mut().read_to_string().unwrap();
        (serde_json::from_str(&text).unwrap(), set)
    }

    /// What a page that connects now is told.
    fn screen(&self) -> Value {
        let response = self
            .agent
            .get(format!("{}/api/events", self.base))
            .call()
            .unwrap();
        for line in BufReader::new(response.into_body().into_reader()).lines() {
            if let Some(data) = line.unwrap().strip_prefix("data: ") {
                return serde_json::from_str(data).unwrap();
            }
        }
        panic!("no screen was sent");
    }
}

fn fill(data: &Path) {
    let lib = Library::open(&data.join("library.db")).unwrap();
    let testdata = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
    for (translation, file) in [("KJV", "KJV"), ("ADB1905", "TagAngBiblia")] {
        let json = std::fs::read_to_string(testdata.join(format!("{file}.json"))).unwrap();
        assert_eq!(import_bible(&lib, translation, &json).unwrap(), 31_102);
    }
    let zip = std::fs::File::open(testdata.join("topic-scores.zip")).unwrap();
    let mut tsv = String::new();
    zip::ZipArchive::new(zip)
        .unwrap()
        .by_index(0)
        .unwrap()
        .read_to_string(&mut tsv)
        .unwrap();
    import_topics(&lib, &tsv).unwrap();
}

const INSIDE: &str = "EP_TEST_OWN_NETWORK";
const LO_UP: &str = "ip link set lo up";

/// Runs this test again in a network with nothing but `lo`. False: that has to be done here.
// println! would be hidden by the harness
#[allow(clippy::explicit_write)]
fn ran_without_network() -> bool {
    let say = |how: &str| writeln!(std::io::stderr(), "no internet by: {how}").unwrap();
    if std::env::var_os(INSIDE).is_some() {
        say("a network namespace of its own");
        return false;
    }
    let works = Command::new("unshare")
        .args(["-rn", "sh", "-c", LO_UP])
        .output()
        .is_ok_and(|o| o.status.success());
    if !works {
        // shortcut: the proxy settings only stop clients that obey them, as ureq does; run this
        // where `unshare -rn` works, or in a container without network, to be sure
        say("proxy settings only, as `unshare -rn` does not work here");
        return false;
    }
    let status = Command::new("unshare")
        .args(["-rn", "sh", "-c", &format!("{LO_UP} && exec \"$0\" \"$@\"")])
        .arg(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "a_service_without_internet",
            "--ignored",
            "--nocapture",
        ])
        .env(INSIDE, "1")
        .status()
        .unwrap();
    assert!(status.success(), "failed without network: {status}");
    true
}

#[test]
#[ignore = "needs testdata/"]
fn a_service_without_internet() {
    if ran_without_network() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    fill(dir.path());
    let port = TcpListener::bind("0.0.0.0:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let program = Program::start(dir.path(), port);

    // the pages ask for nothing from outside
    for path in [
        "/",
        "/control",
        "/projector",
        "/web/app.css",
        "/web/common.js",
        "/web/control.js",
        "/web/follow.js",
        "/web/projector.js",
    ] {
        let page = program.get(path, "");
        assert!(
            !page.contains("http://") && !page.contains("https://"),
            "{path}"
        );
    }

    program.post("/api/setup", "", json!({"pin": "1234"}));
    let (_, cookie) = program.post("/api/login", "", json!({"pin": "1234"}));

    let found: Value =
        serde_json::from_str(&program.get("/api/search?q=God%20loves%20the%20world", &cookie))
            .unwrap();
    assert_eq!(found[0]["title"], "John 3:16", "{found}");

    let show = |passage: &Value| {
        let body = json!({"passage": passage, "translations": ["KJV", "ADB1905"]});
        program.post("/api/show", &cookie, body);
        program.screen()
    };
    let shown = show(&found[0]["passage"]);
    assert_eq!(shown["title"], "John 3:16");
    for (column, translation, start) in [
        (0, "KJV", "For God so loved the world"),
        (1, "ADB1905", "Sapagka't gayon na lamang"),
    ] {
        let column = &shown["columns"][column];
        assert_eq!(column["translation"], translation);
        let text = column["verses"][0]["text"].as_str().unwrap();
        assert!(text.starts_with(start), "{text}");
    }
    // one screen only, so next stays
    program.post("/api/next", &cookie, json!({}));
    assert_eq!(program.screen(), shown);

    // a longer reading, to have a second screen to come back to
    let first = show(&json!({"book": 43, "chapter": 3, "start": 16, "end": 18}));
    program.post("/api/next", &cookie, json!({}));
    program.post("/api/blank", &cookie, json!({}));
    let left = program.screen();
    assert_eq!((&left["page"], &left["blank"]), (&json!(1), &json!(true)));
    assert_ne!(left["columns"], first["columns"]);

    // killed, as by a power cut
    drop(program);
    let program = Program::start(dir.path(), port);
    let mut back = program.screen();
    // the queue's change stamp is new after a start, so that phones read the list again
    assert_ne!(back["queue"], left["queue"]);
    back["queue"] = left["queue"].clone();
    assert_eq!(back, left);
    // the phone is still signed in
    let (screen, _) = program.post("/api/blank", &cookie, json!({}));
    assert_eq!(screen["blank"], false);
    assert_eq!(screen["columns"], left["columns"]);
}
