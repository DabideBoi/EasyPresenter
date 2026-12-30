//! Browser control against stand-in pages in headless Chromium. No network.
use std::{path::Path, process::{Child, Command, Stdio}, sync::{Arc, Mutex}, time::Duration};

use axum::{Router, extract::{Path as Seg, State}, response::Html, routing::get};
use easypresenter::media::{Browser, Media, Video};
use tokio::time::{Instant, sleep};

type Log = Arc<Mutex<Vec<String>>>;

/// `?nocounter` has no counter element, only `#n`; `?freeze` hangs on the first key.
const SLIDES: &str = r#"<!DOCTYPE html><button aria-label="Go to page">1 / 3</button><p>Lesson 3/4</p><video muted></video><canvas></canvas><script>
let n = 1, over = false;
const say = s => fetch('/report/' + s), counter = document.querySelector('button');
if (location.search === '?nocounter') counter.remove();
addEventListener('keydown', e => {
  if (location.search === '?freeze') for (;;);
  if (e.key === 'ArrowRight') { if (over) return; if (n < 3) location.hash = ++n; else { over = true; say('overlay'); } }
  if (e.key === 'ArrowLeft') { if (over) { over = false; say('closed'); } else if (n > 1) location.hash = --n; }
  counter.textContent = n + ' / 3';
  say('at-' + n);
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

/// Stands in for YouTube's player inside the real `web/youtube.js`: it answers the messages
/// the page posts. The id picks how it behaves.
const FAKE_PLAYER: &str = r#"<script>
{ // its names must not clash with youtube.js
const port = new MessageChannel().port1;
Object.defineProperty(HTMLIFrameElement.prototype, 'contentWindow', { get: () => port });
const id = new URLSearchParams(location.search).get('v');
const say = s => fetch('/report/' + encodeURIComponent(s));
const send = (data, origin = 'https://www.youtube.com', source = port) =>
  dispatchEvent(new MessageEvent('message', { data: JSON.stringify(data), origin, source }));
port.postMessage = (text, origin) => {
  const m = JSON.parse(text);
  say('post ' + origin + ' ' + text);
  if (id === 'silent00000') return;
  if (m.event === 'listening') {
    send({ event: 'onError', info: 150 }, 'https://evil.example');
    send({ event: 'onError', info: 150 }, undefined, window);
    send({ event: 'onReady', info: null });
  }
  if (id === 'forbidden00' && m.func === 'addEventListener' && m.args[0] === 'onError') send({ event: 'onError', info: 150 });
  if (id === 'removed0000' && m.func === 'addEventListener' && m.args[0] === 'onError') send({ event: 'onError', info: 100 });
  if (m.func === 'playVideo') send({ event: 'onStateChange', info: 1 });
  if (m.func === 'pauseVideo') send({ event: 'infoDelivery', info: { playerState: 2 } });
};
window.leave = url => { say(url); location.replace('/watch'); };
}
</script>"#;

/// The normal watch page as YouTube behaves: it wants to start by itself, loads nothing while
/// in the background, and tries again if stopped.
const WATCH: &str = r#"<!DOCTYPE html><video muted></video><canvas></canvas><script>
const say = s => fetch('/report/' + s);
const v = document.querySelector('video'), cv = document.querySelector('canvas');
cv.getContext('2d').fillRect(0, 0, 9, 9);
Object.defineProperty(v, 'currentTime', { set: t => say('watch-seek-' + t) });
v.onplaying = () => v.paused || say('watch-playing');
v.onpause = () => say('watch-paused');
const show = () => { if (document.visibilityState === 'visible') v.srcObject ??= cv.captureStream(5); };
document.onvisibilitychange = show;
v.play();
setTimeout(() => v.play(), 2500);
show();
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
        .route("/youtube.html", get(|| async {
            let page = include_str!("../web/youtube.html");
            Html(page.replace("<script src=", &format!("{FAKE_PLAYER}<script src=")))
        }))
        .route("/youtube.js", get(|| async {
            ([("content-type", "text/javascript")], include_str!("../web/youtube.js"))
        }))
        .route("/watch", get(|| async { Html(WATCH) }))
        .route("/hang", get(std::future::pending::<()>))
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
    assert_eq!(b.video().await.unwrap(), None);

    // an address that is neither Canva nor ours is refused, and a dead one is an error
    assert!(b.load(&Media::Canva { url: "file:///etc/passwd".into() }, &local).await.is_err());
    assert!(b.load(&Media::Canva { url: "https://www.canva.com/x".into() }, &local).await.is_err());
    // only what parse_link itself would give
    let raw = Media::Canva { url: "https://www.canva.com/design/a/b/edit".into() };
    assert_eq!(b.load(&raw, &local).await.unwrap_err().to_string(), "not a Canva or YouTube link");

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

fn video(id: &str) -> Media {
    Media::YouTube { id: id.into(), start: 30 }
}

/// Addresses of the open tabs.
fn tabs(profile: &Path) -> Vec<String> {
    let file = std::fs::read_to_string(profile.join("DevToolsActivePort")).unwrap();
    let port = file.lines().next().unwrap();
    let list = ureq::get(format!("http://127.0.0.1:{port}/json/list")).call().unwrap().body_mut().read_to_string().unwrap();
    let list: Vec<serde_json::Value> = serde_json::from_str(&list).unwrap();
    list.iter().filter(|t| t["type"] == "page").map(|t| t["url"].as_str().unwrap().into()).collect()
}

async fn wait_video(b: &Browser, want: Video) {
    for _ in 0..30 {
        if b.video().await.unwrap() == Some(want.clone()) {
            return;
        }
        sleep(Duration::from_millis(100)).await;
    }
    panic!("never {want:?}: {:?}", b.video().await);
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn without_a_counter_next_never_leaves_the_end_screen() {
    let (local, log) = serve().await;
    let profile = tempfile::tempdir().unwrap();
    let _chromium = chromium(profile.path(), &format!("{local}/projector?screen=1#top"));
    let b = connect(profile.path()).await;
    b.load(&Media::Canva { url: format!("{local}/slides?nocounter") }, &local).await.unwrap();
    b.show_media().await.unwrap();
    for _ in 0..2 {
        b.next().await.unwrap();
    }
    wait_for(&log, "at-3").await;
    assert!(!log.lock().unwrap().iter().any(|s| s == "overlay"));
    assert_eq!(b.slide().await.unwrap(), None);
    b.next().await.unwrap();
    wait_for(&log, "overlay").await;
    wait_for(&log, "closed").await;
    log.lock().unwrap().clear();
    b.back().await.unwrap();
    wait_for(&log, "at-2").await;
    // the projector page is found whatever its query and fragment
    b.show_projector().await.unwrap();
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn youtube_states_and_the_watch_page() {
    let (local, log) = serve().await;
    let profile = tempfile::tempdir().unwrap();
    let _chromium = chromium(profile.path(), &format!("{local}/projector"));
    let b = connect(profile.path()).await;

    b.load(&video("aqz-KE-bpKQ"), &local).await.unwrap();
    b.show_media().await.unwrap();
    wait_video(&b, Video::Paused).await;
    b.play().await.unwrap();
    wait_video(&b, Video::Playing).await;
    b.pause().await.unwrap();
    wait_video(&b, Video::Paused).await;
    b.seek(75.5).await.unwrap();
    for message in [
        r#"{"event":"listening","id":1,"channel":"widget"}"#,
        r#"{"event":"command","func":"addEventListener","args":["onStateChange"]}"#,
        r#"{"event":"command","func":"playVideo","args":[]}"#,
        r#"{"event":"command","func":"pauseVideo","args":[]}"#,
        r#"{"event":"command","func":"seekTo","args":[75.5,true]}"#,
    ] {
        wait_for(&log, &format!("post https://www.youtube.com {message}")).await;
    }
    assert_eq!(b.slide().await.unwrap(), None);
    b.next().await.unwrap(); // nothing to do for a video

    // a video that cannot be played is not put up, and the last one stays
    let error = b.load(&video("removed0000"), &local).await.unwrap_err().to_string();
    assert!(error.contains("100"), "{error}");
    let started = Instant::now();
    let error = b.load(&video("silent00000"), &local).await.unwrap_err().to_string();
    assert_eq!(error, "YouTube did not answer. Check the internet.");
    assert!(started.elapsed() < Duration::from_secs(23));
    assert_eq!(tabs(profile.path()).len(), 2, "{:?}", tabs(profile.path()));

    // embedding forbidden: the watch page, paused until asked
    log.lock().unwrap().clear();
    b.load(&video("forbidden00"), &local).await.unwrap();
    wait_for(&log, "https://www.youtube.com/watch?v=forbidden00&t=30s").await;
    wait_video(&b, Video::Paused).await;
    b.show_media().await.unwrap();
    sleep(Duration::from_secs(2)).await;
    // nothing starts until Play is pressed
    assert_eq!(b.video().await.unwrap(), Some(Video::Paused));
    assert!(!log.lock().unwrap().iter().any(|s| s == "watch-playing"));
    log.lock().unwrap().clear();
    b.play().await.unwrap();
    wait_for(&log, "watch-playing").await;
    wait_video(&b, Video::Playing).await;
    b.pause().await.unwrap();
    wait_for(&log, "watch-paused").await;
    b.seek(75.0).await.unwrap();
    wait_for(&log, "watch-seek-75").await;
    b.play().await.unwrap();
    wait_video(&b, Video::Playing).await;
    log.lock().unwrap().clear();
    b.show_projector().await.unwrap();
    wait_for(&log, "watch-paused").await;
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_slow_or_stuck_page_does_not_stop_the_service() {
    let (local, log) = serve().await;
    let profile = tempfile::tempdir().unwrap();
    let _chromium = chromium(profile.path(), "about:blank");
    let b = connect(profile.path()).await;
    let error = b.show_projector().await.unwrap_err().to_string();
    assert_eq!(error, "The projector page is not open.");
    drop(_chromium);

    let _chromium = chromium(profile.path(), &format!("{local}/projector"));
    connect(profile.path()).await;
    let loading = tokio::spawn({
        let (b, local) = (b.clone(), local.clone());
        async move { b.load(&Media::Canva { url: format!("{local}/hang") }, &local).await }
    });
    sleep(Duration::from_secs(1)).await;
    let started = Instant::now();
    b.show_projector().await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(loading.await.unwrap().is_err());
    sleep(Duration::from_millis(500)).await; // a closed tab is listed a moment longer
    assert_eq!(tabs(profile.path()), [format!("{local}/projector")]);
    assert!(b.show_media().await.is_err(), "nothing was switched");

    b.load(&Media::Canva { url: format!("{local}/slides?freeze") }, &local).await.unwrap();
    b.show_media().await.unwrap();
    let started = Instant::now();
    assert!(b.next().await.is_err());
    assert!(started.elapsed() < Duration::from_millis(5500));
    log.lock().unwrap().clear();
    let started = Instant::now();
    b.show_projector().await.unwrap();
    assert!(started.elapsed() < Duration::from_millis(2500), "{:?}", started.elapsed());
    wait_for(&log, "projector-visible").await;
}

#[tokio::test]
#[ignore = "needs Chromium"]
async fn a_restarted_program_closes_leftover_video() {
    let (local, _) = serve().await;
    let profile = tempfile::tempdir().unwrap();
    let _chromium = chromium(profile.path(), &format!("{local}/projector"));
    let b = connect(profile.path()).await;
    b.load(&video("aqz-KE-bpKQ"), &local).await.unwrap();
    assert_eq!(tabs(profile.path()).len(), 2);
    drop(b);
    connect(profile.path()).await;
    sleep(Duration::from_millis(500)).await;
    assert_eq!(tabs(profile.path()), [format!("{local}/projector")]);
}
