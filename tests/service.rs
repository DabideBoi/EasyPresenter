//! A whole service without internet, on the full data: cargo test --test service -- --ignored
//!
//! Where `unshare -rn` works, the test runs itself and the program in a network of their own.
//! The projector is the real one, in a headless Chromium: it needs Chromium, ffmpeg and
//! /usr/share/sounds/sf2/TimGM6mb.sf2 (package timgm6mb-soundfont). Every text is made up.
// it needs unshare and a stand-in browser script
#![cfg(unix)]

use easypresenter::auth::Auth;
use easypresenter::hymns::{self, Hymn};
use easypresenter::import::{import_bible, import_topics};
use easypresenter::library::Library;
use easypresenter::music::BANK_SIZE;
use easypresenter::platform::find_browser;
use easypresenter::reference::Passage;
use easypresenter::saved;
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
    // as Ctrl+C, so that the program closes its browser
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            let _ = Command::new("kill")
                .args(["-INT", &self.child.id().to_string()])
                .status();
            let end = Instant::now() + Duration::from_secs(5);
            while let Ok(None) = self.child.try_wait() {
                if Instant::now() > end {
                    let _ = self.child.kill();
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

impl Program {
    fn start(data: &Path, port: u16) -> Program {
        let mut command = Command::new(env!("CARGO_BIN_EXE_easypresenter"));
        let path = std::env::var("PATH").unwrap();
        command
            .args(["--port", &port.to_string(), "--data"])
            .arg(data)
            // the stand-in `chromium` of `headless_chromium`, and no desktop to draw on
            .env("PATH", format!("{}:{path}", data.display()))
            .env("HOME", data)
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("HYPRLAND_INSTANCE_SIGNATURE")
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
            .http_status_as_error(false)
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

    fn read(&self, path: &str, cookie: &str) -> Value {
        serde_json::from_str(&self.get(path, cookie)).unwrap()
    }

    /// Waits until the screen is as wanted, and gives it.
    fn until(&self, what: &str, wanted: impl Fn(&Value) -> bool) -> Value {
        let end = Instant::now() + Duration::from_secs(15);
        loop {
            let screen = self.screen();
            if wanted(&screen) {
                return screen;
            }
            assert!(Instant::now() < end, "waited for {what}: {screen}");
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn upload(&self, cookie: &str, name: &str, file: &Path) -> String {
        let request = self
            .agent
            .post(format!("{}/api/files?name={name}", self.base));
        let mut response = request
            .header("cookie", cookie)
            .send(std::fs::read(file).unwrap().as_slice())
            .unwrap();
        let text = response.body_mut().read_to_string().unwrap();
        let answer: Value = serde_json::from_str(&text).unwrap();
        answer["file"].as_str().expect(&text).to_string()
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

    let lib = std::sync::Arc::new(lib);
    Auth::new(lib.clone())
        .setup([127, 0, 0, 1].into(), "123456")
        .ok()
        .unwrap();
    let hymn = Hymn {
        title: "The Paper Lantern".into(),
        lyrics: "1. A paper lantern by the door\nshines on the wooden floor\n\n\
                 Refrain: Little light, stay bright\n\n\
                 2. A paper lantern on the stair\nshines on the empty chair"
            .into(),
        ..Hymn::default()
    };
    // one long note
    let midi: &[u8] = b"MThd\0\0\0\x06\0\0\0\x01\x01\xe0MTrk\0\0\0\x0d\0\x90\x3c\x64\xbc\0\x80\x3c\0\0\xff\x2f\0";
    lib.with(|db| {
        let id = hymns::save(db, &hymn)?;
        db.execute("UPDATE hymns SET music = ?1 WHERE id = ?2", (midi, id))?;
        db.execute(
            "INSERT INTO definitions VALUES ('G0026', 'ἀγάπη', 'agape', 'love', 'an invented meaning')",
            [],
        )?;
        let verses = [1, 2].map(|n| saved::Verse {
            n,
            text: format!("Invented saved line {n}"),
        });
        saved::save(db, "ESV", &psalm(), &verses, &[], 0)?;
        Ok(())
    })
    .unwrap();
    // only its size is checked: a small system bank, filled up to it
    let bank = data.join("GeneralUser_GS.sf2");
    std::fs::copy("/usr/share/sounds/sf2/TimGM6mb.sf2", &bank).unwrap();
    let bank = std::fs::File::options().write(true).open(bank).unwrap();
    bank.set_len(BANK_SIZE as u64).unwrap();
}

fn psalm() -> Passage {
    Passage {
        book: 19,
        chapter: 23,
        start: 1,
        end: 2,
    }
}

/// A `chromium` ahead of the real one in the PATH, which adds what keeps it off the desktop.
fn headless_chromium(dir: &Path) {
    let real = find_browser().expect("Chromium is needed");
    let script = dir.join("chromium");
    let text = format!(
        "#!/bin/sh\nexec '{}' --headless=new --no-sandbox --mute-audio \
         --proxy-server=http://127.0.0.1:1 \"$@\" >/dev/null 2>&1\n",
        real.display()
    );
    std::fs::write(&script, text).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn ffmpeg(args: &[&str], file: &Path) {
    let made = Command::new("ffmpeg")
        .args(["-loglevel", "error", "-f", "lavfi", "-i"])
        .args(args)
        .arg(file)
        .status()
        .expect("ffmpeg is needed");
    assert!(made.success());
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
    headless_chromium(dir.path());
    let picture = dir.path().join("picture.png");
    ffmpeg(&["color=blue:s=64x64", "-frames:v", "1"], &picture);
    let video = dir.path().join("video.mp4");
    ffmpeg(
        &["testsrc=s=64x64:d=30", "-pix_fmt", "yuv420p"],
        &video,
    );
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

    let (_, cookie) = program.post("/api/login", "", json!({"pin": "123456"}));

    let found = program.read("/api/search?q=God%20loves%20the%20world", &cookie);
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

    let send = |path: &str, body: Value| program.post(path, &cookie, body).0;
    let blank = || send("/api/blank", json!({}));
    let john = json!({"book": 43, "chapter": 3, "start": 16, "end": 16});

    // a picture and a video from a file; the video waits for Play
    let picture = program.upload(&cookie, "Notices", &picture);
    let video = program.upload(&cookie, "Welcome", &video);
    send("/api/show", json!({"file": picture}));
    let screen = program.screen();
    assert_eq!((&screen["kind"], &screen["title"]), (&json!("file"), &json!("Notices")));
    send("/api/show", json!({"file": video}));
    // its length comes from the projector page, so that page is there
    let ready = program.until("the video to be read", |s| {
        s["file"]["length"].as_f64().unwrap_or(0.0) > 0.0
    });
    assert_eq!(ready["file"]["state"], "paused", "{ready}");
    send("/api/media/play", json!({"serial": ready["file"]["serial"]}));
    program.until("the video to play", |s| s["file"]["state"] == "playing");
    blank();
    program.until("BLANK to pause it", |s| s["file"]["state"] == "paused");
    blank();

    // a hymn, Next and Back through its stanzas and refrain
    let found = program.read("/api/search?q=lantern&in=hymn", &cookie);
    let hymn = found[0]["hymn"].as_i64().expect("the hymn");
    send("/api/show", json!({"hymn": hymn}));
    let note = |n: &str| assert_eq!(program.screen()["note"], n);
    note("stanza 1 of 2");
    send("/api/next", json!({}));
    note("refrain");
    send("/api/next", json!({}));
    note("stanza 2 of 2");
    send("/api/back", json!({}));
    note("refrain");
    // its music starts only on Play, and goes on until something else is shown
    assert_eq!(program.screen().get("music"), None);
    send("/api/music", json!({"hymn": hymn, "verses": 4, "instrument": "piano"}));
    program.until("the music to sound", |s| s["music"]["state"] == "playing");
    blank();
    send("/api/next", json!({}));
    blank();
    assert_eq!(program.screen()["music"]["state"], "playing");
    let screen = show(&john);
    assert!(
        screen["music"].is_null() || screen["music"]["state"] == "stopped",
        "{screen}"
    );

    // a word from the dictionary
    let found = program.read("/api/search?q=love&in=dictionary", &cookie);
    send("/api/show", json!({"definition": found[0]["definition"]}));
    let screen = program.screen();
    assert_eq!(screen["title"], "love · G0026", "{screen}");
    assert_eq!(screen["word"]["lemma"], "ἀγάπη");

    // Canva and YouTube without internet: said, the projector keeps the verse, the next one works
    for (link, name) in [
        ("https://www.canva.com/design/DAFinvented/abc/view", "Canva"),
        ("https://youtu.be/invented000", "YouTube"),
    ] {
        show(&john);
        send("/api/media", json!({"link": link}));
        let screen = program.until("the failure to be said", |s| {
            s["media"]["loading"].is_null() && !s["media"]["note"].is_null()
        });
        let said = screen["media"]["note"].as_str().unwrap();
        assert!(said.starts_with(&format!("Could not show {name}. ")), "{said}");
        assert!(said.contains("internet"), "{said}");
        assert_eq!(screen["title"], "John 3:16", "{screen}");
        let screen = show(&json!({"book": 43, "chapter": 3, "start": 17, "end": 17}));
        assert_eq!(screen["title"], "John 3:17");
        assert_eq!(screen.get("media"), None, "{screen}");
    }

    // a saved passage in ESV needs no internet
    let esv = |passage: Value| send("/api/show", json!({"passage": passage, "translations": ["ESV"]}));
    esv(json!(psalm()));
    let screen = program.screen();
    assert_eq!(screen["columns"][0]["translation"], "ESV", "{screen}");
    assert_eq!(screen["columns"][0]["verses"][0]["text"], "Invented saved line 1");

    // an unsaved one is said, the projector stays, and KJV is there
    blank();
    let before = program.screen();
    let asked = esv(json!({"book": 43, "chapter": 1, "start": 1, "end": 1}));
    let ticket = asked["waiting"]["ticket"].as_u64().expect("a wait");
    // shortcut: the program leaves 15 s between two requests, and this waits for the first
    let end = Instant::now() + Duration::from_secs(20);
    let sentence = loop {
        let status = program.read(&format!("/api/saved/wait?ticket={ticket}"), &cookie);
        if let Some(sentence) = status["unsaved"]["sentence"].as_str() {
            break sentence.to_string();
        }
        assert!(Instant::now() < end && status.get("waiting").is_some(), "{status}");
        std::thread::sleep(Duration::from_millis(500));
    };
    assert_eq!(
        sentence,
        "This passage isn't saved in ESV. Show it in KJV or ADB1905?"
    );
    let mut after = program.screen();
    after["queue"] = before["queue"].clone();
    assert_eq!(after, before);
    assert_eq!(show(&json!({"book": 43, "chapter": 1, "start": 1, "end": 1}))["title"], "John 1:1");

    // a queue with one of each, walked with "Next"
    for body in [
        json!({"passage": john, "translations": ["KJV"]}),
        json!({"hymn": hymn}),
        json!({"definition": "G0026"}),
        json!({"link": "https://youtu.be/invented000", "name": "Clip"}),
        json!({"file": picture}),
        json!({"file": video}),
        json!({"passage": psalm(), "translations": ["ESV"]}),
    ] {
        assert_eq!(send("/api/queue/add", body), json!({}));
    }
    let queue = || program.read("/api/queue", &cookie);
    let next = || {
        let id = queue()["next"]["id"].clone();
        send("/api/queue/show", json!({"id": id}));
        program.screen()
    };
    for kind in ["passage", "hymn", "definition"] {
        assert_eq!(next()["kind"], kind);
    }
    // YouTube fails, and Next goes on to what follows it
    next();
    let screen = program.until("the failure to be said", |s| {
        s["media"]["loading"].is_null() && !s["media"]["note"].is_null()
    });
    assert_eq!(screen["kind"], "definition", "{screen}");
    let screen = next();
    assert_eq!((&screen["kind"], &screen["title"]), (&json!("file"), &json!("Notices")));
    let mut planned = queue();
    assert_eq!(planned["next"]["name"], "Welcome", "{planned}");

    // a longer reading, to have a second screen to come back to
    let first = show(&json!({"book": 43, "chapter": 3, "start": 16, "end": 18}));
    program.post("/api/next", &cookie, json!({}));
    program.post("/api/blank", &cookie, json!({}));
    let left = program.screen();
    assert_eq!((&left["page"], &left["blank"]), (&json!(1), &json!(true)));
    assert_ne!(left["columns"], first["columns"]);

    // killed, as by a power cut
    let mut program = program;
    program.child.kill().unwrap();
    program.child.wait().unwrap();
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

    // the queue and the place in it are still there
    planned["on"] = Value::Null;
    let queue = program.read("/api/queue", &cookie);
    assert_eq!(queue, planned);
    let send = |path: &str, body: Value| program.post(path, &cookie, body).0;
    send("/api/queue/show", json!({"id": queue["next"]["id"]}));
    let screen = program.screen();
    assert_eq!(screen["title"], "Welcome");
    assert_eq!(screen["file"]["state"], "paused");
    let queue = program.read("/api/queue", &cookie);
    send("/api/queue/show", json!({"id": queue["next"]["id"]}));
    let screen = program.screen();
    assert_eq!(screen["columns"][0]["verses"][1]["text"], "Invented saved line 2");
}
