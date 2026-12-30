//! Start-up: the library, the web server, then the projector.

use easypresenter::Result;
use easypresenter::auth::Auth;
use easypresenter::import::{WordsImport, ensure_library, ensure_words, fetch, fetch_page};
use easypresenter::library::Library;
use easypresenter::live::Hub;
use easypresenter::platform::{self, ProjectorHandle};
use easypresenter::server::{App, router};
use easypresenter::stage::{Kiosk, Player};
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, UdpSocket};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const USAGE: &str = "usage: easypresenter [--data DIR] [--port N] [--no-projector] [--new-pin]";
const VERSES: usize = 31_102;
const NO_BROWSER: &str = "No browser for the projector was found. Install Chromium \
    (Ubuntu: sudo snap install chromium), or on Windows use Chromium or Microsoft Edge. \
    Then start this program again.";

struct Options {
    data: PathBuf,
    port: u16,
    projector: bool,
    new_pin: bool,
}

fn options() -> Result<Options> {
    let mut args = std::env::args_os().skip(1);
    let (mut data, mut port, mut projector, mut new_pin) = (None, 7777, true, false);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--data") => data = Some(PathBuf::from(args.next().ok_or(USAGE)?)),
            Some("--port") => {
                let value = args.next().and_then(|v| v.to_str()?.parse().ok());
                // port 0 would pick a port that the printed addresses do not name
                port = value.filter(|p| *p != 0).ok_or(USAGE)?;
            }
            Some("--no-projector") => projector = false,
            Some("--new-pin") => new_pin = true,
            _ => return Err(USAGE.into()),
        }
    }
    let data = data.unwrap_or_else(platform::data_dir);
    Ok(Options { data, port, projector, new_pin })
}

fn minimum_verses() -> usize {
    // only the start-up test uses a smaller Bible
    #[cfg(debug_assertions)]
    if let Some(n) = std::env::var("EP_TEST_MIN_VERSES").ok().and_then(|v| v.parse().ok()) {
        return n;
    }
    VERSES
}

/// Where the Greek and Hebrew files come from.
fn word_files() -> Vec<String> {
    let files = easypresenter::words::FILES.iter();
    // tests download only from a server of their own, or nothing
    #[cfg(debug_assertions)]
    if std::env::var_os("EP_TEST_MIN_VERSES").is_some() {
        let Ok(base) = std::env::var("EP_TEST_WORDS_URL") else {
            return Vec::new();
        };
        let own = |url: &&str| format!("{base}{}", &url[url.rfind('/').unwrap_or(0)..]);
        return files.map(own).collect();
    }
    files.map(|url| url.to_string()).collect()
}

/// The address phones on the same network reach this computer at. Connecting UDP sends nothing.
fn local_ip() -> IpAddr {
    let found = UdpSocket::bind("0.0.0.0:0").and_then(|socket| {
        socket.connect("192.0.2.1:9")?;
        socket.local_addr()
    });
    found.map_or(Ipv4Addr::LOCALHOST.into(), |address| address.ip())
}

/// Opens the window on the saved screen, else the usual one.
fn open_projector(projector: &ProjectorHandle, lib: &Library) -> Result<()> {
    let monitors = platform::monitors();
    // "monitor" is the setting the control page saves
    let saved = lib.setting("monitor")?;
    let monitor = monitors
        .iter()
        .find(|m| Some(&m.name) == saved.as_ref())
        .or_else(|| platform::default_monitor(&monitors));
    projector.open(monitor.cloned())
}

fn run() -> Result<()> {
    let Options { data, port, projector, new_pin } = options()?;
    std::fs::create_dir_all(&data)
        .map_err(|e| format!("cannot use the folder {}: {e}", data.display()))?;
    let listener = TcpListener::bind(("0.0.0.0", port)).map_err(|e| match e.kind() {
        ErrorKind::AddrInUse => format!(
            "Port {port} is already in use. Is the program already running? \
             Close it, or start with --port and another number."
        ),
        _ => format!("cannot listen on port {port}: {e}"),
    })?;
    listener.set_nonblocking(true)?;

    let file = data.join("library.db");
    let unusable = |cause| {
        format!(
            "Cannot use the library {} ({cause}). Check that the disk is not full. \
             Daily copies are in the backups folder.",
            file.display()
        )
    };
    let lib = Arc::new(Library::open(&file).map_err(unusable)?);
    let today = lib.today().map_err(unusable)?;
    // the church service matters more than today's copy
    if let Err(e) = lib.backup(&data.join("backups"), &today) {
        eprintln!("easypresenter: the backup failed: {e}");
    }
    ensure_library(&lib, minimum_verses(), |message| println!("{message}")).map_err(|e| {
        // its other errors, such as no internet, already say what to do
        if e.is::<rusqlite::Error>() {
            unusable(e).into()
        } else {
            e
        }
    })?;
    let hub = Arc::new(Hub::load(lib.clone()).map_err(unusable)?);

    // in the background: everything else works without them
    let words = Arc::new(Mutex::<WordsImport>::default());
    let (other, progress) = (lib.clone(), words.clone());
    std::thread::spawn(move || {
        let files = word_files();
        let files: Vec<&str> = files.iter().map(String::as_str).collect();
        ensure_words(&other, &files, &fetch, &progress);
    });

    let ip = local_ip();
    let here = format!("http://127.0.0.1:{port}");
    let projector =
        projector.then(|| ProjectorHandle::new(format!("{here}/projector"), data.clone()));
    // the browser is found once; NO_BROWSER below already asks for a restart
    let player = projector.clone().zip(platform::find_browser()).map(|(window, browser)| {
        let profile = platform::profile_dir(&browser, &data);
        let open = move || window.is_open();
        Arc::new(Kiosk::new(profile, here.clone(), open)) as Arc<dyn Player>
    });
    let app = App {
        lib: lib.clone(),
        hub,
        projector: projector.clone(),
        follow_url: Arc::new(move || format!("http://{}:{port}/", local_ip())),
        data: data.clone(),
        fetch: Arc::new(fetch),
        // HymnSite is asked for one file at a time, this far apart
        pause: Duration::from_secs(3),
        words,
        player,
        settle: Duration::from_secs(5),
        pages: Arc::new(fetch_page),
        // Bible Gateway is asked at most this often
        page_pause: Duration::from_secs(15),
    };
    let auth = Auth::new(lib.clone());
    if new_pin {
        auth.forget().map_err(unusable)?;
    }
    let pin_needed = auth.setup_needed().map_err(unusable)?;
    // outside the runtime: the sleep blocker makes blocking calls of its own
    let _awake = platform::keep_awake();

    let runtime = tokio::runtime::Runtime::new()?;
    let served: Result<()> = runtime.block_on(async {
        let listener = tokio::net::TcpListener::from_std(listener)?;
        let service = router(app).into_make_service_with_connect_info::<SocketAddr>();
        let server = axum::serve(listener, service);

        println!("Control page (needs the PIN): http://{ip}:{port}/control");
        println!("Follow along:                 http://{ip}:{port}/");
        if pin_needed {
            println!("First choose the PIN on this computer: {here}/control");
        }
        println!("Press Ctrl+C to stop.");

        if let Some(projector) = projector.clone() {
            if platform::find_browser().is_none() {
                eprintln!("{NO_BROWSER}");
            }
            // both can take seconds, and the server must answer meanwhile
            tokio::task::spawn_blocking(move || {
                if pin_needed {
                    // setting the PIN opens the projector
                    if let Err(e) = platform::open_url(&format!("{here}/control")) {
                        eprintln!("easypresenter: cannot open a browser: {e}");
                    }
                } else if let Err(e) = open_projector(&projector, &lib) {
                    eprintln!("easypresenter: cannot open the projector: {e}");
                }
            });
        }

        // no graceful shutdown: event streams never end, so it would wait for ever
        tokio::select! {
            served = server => Ok(served?),
            stop = tokio::signal::ctrl_c() => Ok(stop?),
        }
    });
    if let Some(projector) = &projector {
        projector.close();
    }
    runtime.shutdown_background();
    served
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("easypresenter: {e}");
            platform::wait_for_enter();
            ExitCode::FAILURE
        }
    }
}
