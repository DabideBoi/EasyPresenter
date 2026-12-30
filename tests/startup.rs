//! The built program: it starts, answers, refuses a busy port and stops on Ctrl+C.
// EP_TEST_MIN_VERSES is read only in debug builds; without it the program would download.
#![cfg(debug_assertions)]

use easypresenter::import::{import_bible, import_topics};
use easypresenter::library::Library;
use std::io::Read;
use std::net::TcpListener;
use std::path::Path;
use std::process::{Child, Command, Stdio};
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
        let child = Command::new(env!("CARGO_BIN_EXE_easypresenter"))
            .args(["--no-projector", "--port", &port.to_string(), "--data"])
            .arg(data)
            .env("EP_TEST_MIN_VERSES", "1")
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        Running(child)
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
    let port = TcpListener::bind("0.0.0.0:0").unwrap().local_addr().unwrap().port();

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

    let mut second = Running::start(dir.path(), port);
    assert_eq!(second.exit_code(), Some(1));
    let mut said = String::new();
    second.0.stderr.take().unwrap().read_to_string(&mut said).unwrap();
    assert!(said.contains(&port.to_string()), "{said}");

    // an open event stream never ends, and must not keep the program alive
    #[cfg(unix)]
    {
        let _events = ureq::get(format!("{url}api/events")).call().unwrap();
        let pid = first.0.id().to_string();
        assert!(Command::new("kill").args(["-INT", &pid]).status().unwrap().success());
        assert_eq!(first.exit_code(), Some(0));
    }
}
