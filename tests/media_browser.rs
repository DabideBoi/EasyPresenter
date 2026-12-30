//! Browser control against stand-in pages in headless Chromium. No network.
use std::{path::Path, process::{Child, Command, Stdio}, sync::{Arc, Mutex}, time::Duration};

use axum::{Router, extract::{Path as Seg, State}, response::Html, routing::get};
use easypresenter::media::{Browser, Media};
use tokio::time::sleep;

type Log = Arc<Mutex<Vec<String>>>;

const SLIDES: &str = r#"<!DOCTYPE html><p id="c">1 / 3</p><video muted></video><canvas></canvas><script>
let n = 1, over = false;
const say = s => fetch('/report/' + s);
addEventListener('keydown', e => {
  if (e.key === 'ArrowRight') { if (n < 3) n++; else { over = true; say('overlay'); } }
  if (e.key === 'ArrowLeft') { if (over) over = false; else if (n > 1) n--; }
  c.textContent = n + ' / 3';
});
document.onvisibilitychange = () => say('slides-' + document.visibilityState);
const v = document.querySelector('video'), cv = document.querySelector('canvas');
cv.getContext('2d').fillRect(0, 0, 9, 9);
v.srcObject = cv.captureStream(5);
v.onplaying = () => say('playing');
v.onpause = () => say('paused');
v.play();
</script>"#;

const PROJECTOR: &str = r#"<!DOCTYPE html><script>
document.onvisibilitychange = () => fetch('/report/projector-' + document.visibilityState);
</script>"#;

const PLAYER: &str = r#"<!DOCTYPE html><script>
window.command = (func, args = []) => fetch('/report/' + [func, ...args].join(','));
</script>"#;

struct Chromium(Child);
impl Drop for Chromium {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn chromium(profile: &Path, url: &str) -> Chromium {
    let _ = std::fs::remove_file(profile.join("DevToolsActivePort"));
    let child = Command::new("chromium")
        .args(["--headless=new", "--remote-debugging-port=0", "--no-first-run"])
        .args(["--autoplay-policy=no-user-gesture-required", "--password-store=basic"])
        // nothing but this computer can be reached
        .arg("--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1")
        .arg(format!("--user-data-dir={}", profile.display()))
        .arg(url)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("chromium");
    Chromium(child)
}

async fn connect(profile: &Path) -> Browser {
    for _ in 0..50 {
        if let Ok(b) = Browser::connect(profile).await {
            return b;
        }
        sleep(Duration::from_millis(200)).await;
    }
    panic!("no browser");
}

/// Serves the stand-ins; the real YouTube page is under /real/.
async fn serve() -> (String, Log) {
    let log = Log::default();
    let app = Router::new()
        .route("/projector", get(|| async { Html(PROJECTOR) }))
        .route("/slides", get(|| async { Html(SLIDES) }))
        .route("/youtube.html", get(|| async { Html(PLAYER) }))
        .route("/real/youtube.html", get(|| async { Html(include_str!("../web/youtube.html")) }))
        .route("/real/youtube.js", get(|| async {
            ([("content-type", "text/javascript")], include_str!("../web/youtube.js"))
        }))
        .route("/report/{what}", get(|State(log): State<Log>, Seg(what): Seg<String>| async move {
            log.lock().unwrap().push(what);
        }))
        .with_state(log.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let local = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (local, log)
}

async fn wait_for(log: &Log, what: &str) {
    for _ in 0..50 {
        if log.lock().unwrap().iter().any(|s| s == what) {
            return;
        }
        sleep(Duration::from_millis(100)).await;
    }
    panic!("never reported {what}: {:?}", log.lock().unwrap());
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn drives_slides_video_and_tabs() {
    let (local, log) = serve().await;
    let profile = tempfile::tempdir().unwrap();
    let first = chromium(profile.path(), &format!("{local}/projector"));
    let b = connect(profile.path()).await;
    assert!(b.show_media().await.is_err(), "nothing loaded yet");

    let slides = Media::Canva { url: format!("{local}/slides") };
    b.load(&slides, &local).await.unwrap();
    wait_for(&log, "playing").await;
    b.show_media().await.unwrap();
    wait_for(&log, "slides-visible").await;
    wait_for(&log, "projector-hidden").await;

    let at = async |b: &Browser| b.slide().await.unwrap().map(|s| (s.current, s.total));
    assert_eq!(at(&b).await, Some((1, 3)));
    b.next().await.unwrap();
    assert_eq!(at(&b).await, Some((2, 3)));
    b.back().await.unwrap();
    assert_eq!(at(&b).await, Some((1, 3)));
    for _ in 0..5 {
        b.next().await.unwrap();
    }
    assert_eq!(at(&b).await, Some((3, 3)));
    sleep(Duration::from_millis(300)).await;
    assert!(!log.lock().unwrap().iter().any(|s| s == "overlay"));

    assert_eq!(b.picture().await.unwrap()[..3], [0xff, 0xd8, 0xff]);

    log.lock().unwrap().clear();
    b.show_projector().await.unwrap();
    wait_for(&log, "paused").await;
    wait_for(&log, "projector-visible").await;
    wait_for(&log, "slides-hidden").await;

    let video = Media::YouTube { id: "aqz-KE-bpKQ".into(), start: 0 };
    b.load(&video, &local).await.unwrap();
    b.show_media().await.unwrap();
    b.play().await.unwrap();
    wait_for(&log, "playVideo").await;
    b.pause().await.unwrap();
    wait_for(&log, "pauseVideo").await;
    b.seek(75.5).await.unwrap();
    wait_for(&log, "seekTo,75.5,true").await;
    assert_eq!(b.slide().await.unwrap(), None);

    // an address that is neither Canva nor ours is refused, and a dead one is an error
    assert!(b.load(&Media::Canva { url: "file:///etc/passwd".into() }, &local).await.is_err());
    assert!(b.load(&Media::Canva { url: "https://www.canva.com/x".into() }, &local).await.is_err());

    drop(first);
    assert!(b.slide().await.is_err());
    let _second = chromium(profile.path(), &format!("{local}/projector"));
    connect(profile.path()).await; // wait until it is up
    b.load(&slides, &local).await.unwrap();
    b.show_media().await.unwrap();
    assert_eq!(at(&b).await, Some((1, 3)));
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn youtube_page_takes_only_an_id() {
    let (local, _) = serve().await;
    let dump = async |query: &str| {
        let profile = tempfile::tempdir().unwrap();
        let out = tokio::process::Command::new("chromium")
            .args(["--headless=new", "--dump-dom", "--password-store=basic"])
            .arg("--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1")
            .arg(format!("--user-data-dir={}", profile.path().display()))
            .arg(format!("{local}/real/youtube.html?{query}"))
            .kill_on_drop(true)
            .output();
        let out = tokio::time::timeout(Duration::from_secs(30), out).await.unwrap().unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    let good = dump("v=aqz-KE-bpKQ&start=90").await;
    assert!(
        good.contains(r#"src="https://www.youtube.com/embed/aqz-KE-bpKQ?enablejsapi=1&amp;start=90""#),
        "{good}"
    );
    for bad in ["v=%22%3E%3Cimg%20src%3Dx%3E", "v=aqz-KE-bpK", "v=../../watch01", ""] {
        let dom = dump(bad).await;
        assert!(!dom.contains("<iframe") && !dom.contains("<img"), "{bad}: {dom}");
    }
}
