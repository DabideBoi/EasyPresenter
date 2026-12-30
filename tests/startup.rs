//! The built program: it starts, answers, refuses a busy port and stops on Ctrl+C.
// EP_TEST_MIN_VERSES is read only in debug builds; without it the program would download.
#![cfg(debug_assertions)]

use easypresenter::auth::Auth;
use easypresenter::hymns::{self, Hymn};
use easypresenter::import::{import_bible, import_topics};
use easypresenter::library::Library;
use std::io::Read;
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Running {
    fn start(data: &Path, port: u16) -> Running {
        Running::start_with(data, port, &[])
    }

    fn start_with(data: &Path, port: u16, more: &[&str]) -> Running {
        let child = Command::new(env!("CARGO_BIN_EXE_easypresenter"))
            .args(["--no-projector", "--port", &port.to_string(), "--data"])
            .arg(data)
            .args(more)
            .env("EP_TEST_MIN_VERSES", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        Running(child)
    }

    fn stderr(&mut self) -> String {
        let mut said = String::new();
        self.0.stderr.take().unwrap().read_to_string(&mut said).unwrap();
        said
    }

    fn exit_code(&mut self) -> Option<i32> {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = self.0.try_wait().unwrap() {
                return status.code();
            }
            assert!(Instant::now() < end, "the program did not exit");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn free_port() -> u16 {
    TcpListener::bind("0.0.0.0:0").unwrap().local_addr().unwrap().port()
}

#[test]
fn a_damaged_library_is_explained_and_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("library.db");
    let junk = "this is not a database\n".repeat(100);
    std::fs::write(&file, &junk).unwrap();

    let mut program = Running::start(dir.path(), free_port());
    assert_eq!(program.exit_code(), Some(1));
    let said = program.stderr();
    assert!(said.contains("Cannot use the library") && said.contains("backups folder"), "{said}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), junk);
}

#[test]
fn starts_answers_refuses_a_busy_port_and_stops() {
    let dir = tempfile::tempdir().unwrap();
    {
        let lib = Library::open(&dir.path().join("library.db")).unwrap();
        let bible = r#"{"books":[{"name":"John","chapters":[{"chapter":3,"verses":[
            {"verse":16,"text":"For God so loved the world"}]}]}]}"#;
        import_bible(&lib, "KJV", bible).unwrap();
        import_bible(&lib, "ADB1905", bible).unwrap();
        import_topics(&lib, "Topic\tVerse\tScore\nlove\tJohn.3.16\t5\n").unwrap();
    }
    let port = free_port();

    #[cfg_attr(not(unix), allow(unused))] // Ctrl+C is only tried on unix
    let mut first = Running::start(dir.path(), port);
    let url = format!("http://127.0.0.1:{port}/");
    let end = Instant::now() + Duration::from_secs(10);
    let status = loop {
        match ureq::get(&url).call() {
            Ok(response) => break response.status().as_u16(),
            Err(e) => assert!(Instant::now() < end, "no answer: {e}"),
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(status, 200);

    // a folder of its own: it must stop before it makes or fetches anything
    let other = tempfile::tempdir().unwrap();
    let mut second = Running::start(other.path(), port);
    assert_eq!(second.exit_code(), Some(1));
    let said = second.stderr();
    assert!(said.contains(&port.to_string()), "{said}");
    assert!(!other.path().join("library.db").exists());

    // an open event stream never ends, and must not keep the program alive
    #[cfg(unix)]
    {
        let _events = ureq::get(format!("{url}api/events")).call().unwrap();
        let pid = first.0.id().to_string();
        assert!(Command::new("kill").args(["-INT", &pid]).status().unwrap().success());
        assert_eq!(first.exit_code(), Some(0));
    }
}

#[test]
fn new_pin_forgets_the_pin_and_the_phones_and_nothing_else() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("library.db");
    let here = "127.0.0.1".parse().unwrap();
    let token = {
        let lib = Arc::new(Library::open(&file).unwrap());
        let bible = r#"{"books":[{"name":"John","chapters":[{"chapter":3,"verses":[
            {"verse":16,"text":"For God so loved the world"}]}]}]}"#;
        import_bible(&lib, "KJV", bible).unwrap();
        import_bible(&lib, "ADB1905", bible).unwrap();
        import_topics(&lib, "Topic\tVerse\tScore\nlove\tJohn.3.16\t5\n").unwrap();
        lib.set_setting("monitor", "kept").unwrap();
        let hymn = Hymn { title: "Song".into(), lyrics: "1. words".into(), ..Default::default() };
        lib.with(|db| hymns::save(db, &hymn)).unwrap();
        let auth = Auth::new(lib);
        auth.setup(here, "123456").unwrap();
        auth.login(here, "123456", Instant::now()).unwrap()
    };
    let port = free_port();
    let _program = Running::start_with(dir.path(), port, &["--new-pin"]);
    let url = format!("http://127.0.0.1:{port}/");
    let end = Instant::now() + Duration::from_secs(10);
    while let Err(e) = ureq::get(&url).call() {
        assert!(Instant::now() < end, "no answer: {e}");
        std::thread::sleep(Duration::from_millis(50));
    }
    let lib = Arc::new(Library::open(&file).unwrap());
    let auth = Auth::new(lib.clone());
    assert!(auth.setup_needed().unwrap());
    assert!(!auth.signed_in(&token).unwrap());
    assert_eq!(lib.setting("monitor").unwrap().as_deref(), Some("kept"));
    let count = |db: &rusqlite::Connection| db.query_row("SELECT count(*) FROM hymns", [], |r| r.get::<_, i64>(0));
    assert_eq!(lib.with(|db| Ok(count(db)?)).unwrap(), 1);
}
