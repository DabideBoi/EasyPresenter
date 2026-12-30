use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::Result;

// ── Monitor ─────────────────────────────────────────────────────────────────

#[derive(Serialize, Clone, PartialEq, Debug)]
pub struct Monitor {
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
}

/// Parse `xrandr --listmonitors` output.
pub fn parse_xrandr(text: &str) -> Vec<Monitor> {
    let mut monitors = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        // Lines look like: "0: +*eDP-1 1920/344x1080/194+0+0  eDP-1"
        let Some((_, after_colon)) = line.split_once(": +") else {
            continue;
        };
        let primary = after_colon.starts_with('*');
        let rest = if primary { &after_colon[1..] } else { after_colon };
        // rest: "eDP-1 1920/344x1080/194+0+0  eDP-1"
        let mut parts = rest.splitn(2, ' ');
        let Some(name) = parts.next() else { continue };
        let Some(geom) = parts.next().map(|s| s.trim()) else { continue };
        // geom: "1920/344x1080/194+0+0  ..."  (take first token)
        let geom = geom.split_whitespace().next().unwrap_or(geom);
        // Split on 'x'
        let Some(x_idx) = geom.find('x') else { continue };
        let w_part = &geom[..x_idx]; // "1920/344"
        let rest2 = &geom[x_idx + 1..]; // "1080/194+0+0"
        let Some(width) = w_part.split('/').next().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        // Split rest2 on '+': ["1080/194", "0", "0"]
        let mut hxy = rest2.splitn(3, '+');
        let h_part = hxy.next().unwrap_or("");
        let Some(height) = h_part.split('/').next().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        let x: i32 = hxy.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        let y: i32 = hxy.next().and_then(|s| s.parse().ok()).unwrap_or(0);
        monitors.push(Monitor {
            name: name.to_string(),
            x,
            y,
            width,
            height,
            primary,
        });
    }
    monitors
}

#[derive(Deserialize)]
struct HyprMonitor {
    name: String,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

/// Parse `hyprctl monitors -j` output.
pub fn parse_hyprctl(text: &str) -> Vec<Monitor> {
    let Ok(raw): std::result::Result<Vec<HyprMonitor>, _> = serde_json::from_str(text) else {
        return Vec::new();
    };
    raw.into_iter()
        .map(|m| Monitor {
            primary: m.x == 0 && m.y == 0,
            name: m.name,
            x: m.x,
            y: m.y,
            width: m.width,
            height: m.height,
        })
        .collect()
}

/// Parse PowerShell `System.Windows.Forms.Screen` output: `name|x|y|width|height|Primary`.
pub fn parse_windows(text: &str) -> Vec<Monitor> {
    let mut monitors = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let cols: Vec<&str> = line.splitn(6, '|').collect();
        if cols.len() < 6 {
            continue;
        }
        let Some(name) = cols.first().map(|s| s.to_string()) else {
            continue;
        };
        let (Ok(x), Ok(y), Ok(width), Ok(height)): (
            std::result::Result<i32, _>,
            std::result::Result<i32, _>,
            std::result::Result<u32, _>,
            std::result::Result<u32, _>,
        ) = (cols[1].parse(), cols[2].parse(), cols[3].parse(), cols[4].parse()) else {
            continue;
        };
        let primary = cols[5].trim().eq_ignore_ascii_case("true");
        monitors.push(Monitor { name, x, y, width, height, primary });
    }
    monitors
}

/// Run a helper program and return its output, or None if it fails to start or takes too long.
// shortcut: output is read after exit, so it must fit the pipe buffer (64 KB).
fn output_within(command: &mut Command, limit: Duration) -> Option<String> {
    let mut child = command.stdout(Stdio::piped()).spawn().ok()?;
    let end = Instant::now() + limit;
    while matches!(child.try_wait(), Ok(None)) {
        if Instant::now() >= end {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut out = Vec::new();
    child.stdout.take()?.read_to_end(&mut out).ok()?;
    Some(String::from_utf8_lossy(&out).into_owned())
}

const HELPER_LIMIT: Duration = Duration::from_secs(3);

/// Query the OS for connected monitors.
pub fn monitors() -> Vec<Monitor> {
    match desktop() {
        Desktop::Hyprland => {
            let mut hyprctl = Command::new("hyprctl");
            let out = output_within(hyprctl.args(["monitors", "-j"]), HELPER_LIMIT);
            let v = out.map(|o| parse_hyprctl(&o)).unwrap_or_default();
            if v.is_empty() { xrandr_monitors() } else { v }
        }
        Desktop::Linux => xrandr_monitors(),
        Desktop::Windows => win_monitors(),
    }
}

#[cfg(target_os = "linux")]
fn xrandr_monitors() -> Vec<Monitor> {
    let mut xrandr = Command::new("xrandr");
    output_within(xrandr.arg("--listmonitors"), HELPER_LIMIT)
        .map(|o| parse_xrandr(&o))
        .unwrap_or_default()
}

#[cfg(not(target_os = "linux"))]
fn xrandr_monitors() -> Vec<Monitor> {
    Vec::new()
}

#[cfg(target_os = "windows")]
fn win_monitors() -> Vec<Monitor> {
    let script = r#"Add-Type -AssemblyName System.Windows.Forms; [System.Windows.Forms.Screen]::AllScreens | ForEach-Object { "$($_.DeviceName)|$($_.Bounds.X)|$($_.Bounds.Y)|$($_.Bounds.Width)|$($_.Bounds.Height)|$($_.Primary)" }"#;
    let mut powershell = Command::new("powershell");
    output_within(powershell.args(["-NoProfile", "-Command", script]), HELPER_LIMIT)
        .map(|o| parse_windows(&o))
        .unwrap_or_default()
}

#[cfg(not(target_os = "windows"))]
fn win_monitors() -> Vec<Monitor> {
    Vec::new()
}

/// First non-primary monitor, or the first monitor if all are primary.
pub fn default_monitor(monitors: &[Monitor]) -> Option<&Monitor> {
    monitors.iter().find(|m| !m.primary).or_else(|| monitors.first())
}

// ── Desktop detection ────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Desktop {
    Hyprland,
    Linux,
    Windows,
}

pub fn desktop() -> Desktop {
    #[cfg(target_os = "windows")]
    return Desktop::Windows;
    #[cfg(not(target_os = "windows"))]
    {
        if std::env::var("HYPRLAND_INSTANCE_SIGNATURE").is_ok() {
            Desktop::Hyprland
        } else {
            Desktop::Linux
        }
    }
}

// ── Browser and paths ────────────────────────────────────────────────────────

pub fn find_browser() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        for name in &["chromium", "chromium-browser"] {
            if let Ok(out) = Command::new("which").arg(name).output()
                && out.status.success()
            {
                let path = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim().to_string());
                if path.exists() {
                    return Some(path);
                }
            }
        }
        let snap = PathBuf::from("/snap/bin/chromium");
        if snap.exists() {
            return Some(snap);
        }
        None
    }
    #[cfg(target_os = "windows")]
    {
        let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
        let pf = std::env::var("ProgramFiles").unwrap_or_default();
        let pf86 = std::env::var("ProgramFiles(x86)").unwrap_or_default();
        let candidates = [
            format!(r"{local}\Chromium\Application\chrome.exe"),
            format!(r"{pf}\Chromium\Application\chrome.exe"),
            format!(r"{pf86}\Chromium\Application\chrome.exe"),
            format!(r"{pf}\Microsoft\Edge\Application\msedge.exe"),
            format!(r"{pf86}\Microsoft\Edge\Application\msedge.exe"),
        ];
        for c in &candidates {
            let p = PathBuf::from(c);
            if p.exists() {
                return Some(p);
            }
        }
        None
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        None
    }
}

/// Opens the address in the person's usual browser.
pub fn open_url(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut c = Command::new("rundll32");
        c.args(["url.dll,FileProtocolHandler", url]);
        c
    };
    #[cfg(not(target_os = "windows"))]
    let mut command = {
        use std::os::unix::process::CommandExt;
        let mut c = Command::new("xdg-open");
        // its own group, so Ctrl+C here does not close the browser it starts
        c.arg(url).process_group(0);
        c
    };
    command.stdout(Stdio::null()).stderr(Stdio::null()).spawn().map(drop)
}

/// Windows closes a double-clicked program's window when it ends, so wait until it is read.
pub fn wait_for_enter() {
    #[cfg(target_os = "windows")]
    {
        println!("Press Enter to close this window.");
        // returns at once when stdin is closed or empty
        let _ = std::io::stdin().read_line(&mut String::new());
    }
}

pub fn data_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
        PathBuf::from(local).join("EasyPresenter")
    }
    #[cfg(not(target_os = "windows"))]
    {
        linux_data_dir(std::env::var("XDG_DATA_HOME").ok(), dirs_home())
    }
}

#[cfg(not(target_os = "windows"))]
fn linux_data_dir(xdg: Option<String>, home: PathBuf) -> PathBuf {
    match xdg.filter(|x| !x.is_empty()) {
        Some(x) => PathBuf::from(x).join("easypresenter"),
        None => home.join(".local/share/easypresenter"),
    }
}

#[cfg(not(target_os = "windows"))]
fn dirs_home() -> PathBuf {
    if let Ok(h) = std::env::var("HOME") {
        PathBuf::from(h)
    } else {
        PathBuf::from("/tmp")
    }
}

/// Returns the browser profile directory, using the snap path if the browser is snap-based.
pub fn profile_dir(browser: &Path, data: &Path) -> PathBuf {
    if is_snap_browser(browser) {
        #[cfg(not(target_os = "windows"))]
        {
            dirs_home().join("snap/chromium/common/easypresenter")
        }
        #[cfg(target_os = "windows")]
        {
            data.join("browser")
        }
    } else {
        data.join("browser")
    }
}

fn is_snap_browser(browser: &Path) -> bool {
    // One link at a time: /snap/bin/chromium itself links on to /usr/bin/snap.
    let mut path = browser.to_path_buf();
    for _ in 0..40 {
        if path.starts_with("/snap/") {
            return true;
        }
        let Ok(target) = std::fs::read_link(&path) else { break };
        path = path.parent().map(|dir| dir.join(&target)).unwrap_or(target);
    }
    // Ubuntu's chromium-browser is a script that starts the snap.
    let mut head = Vec::new();
    if let Ok(file) = std::fs::File::open(&path) {
        let _ = file.take(4096).read_to_end(&mut head);
    }
    head.starts_with(b"#!") && String::from_utf8_lossy(&head).contains("/snap/bin/chromium")
}

// ── Launch args ──────────────────────────────────────────────────────────────

/// In the profile folder: the DevTools port of the browser started last.
pub const PORT_FILE: &str = "devtools-port";

/// We choose the port: with `--remote-debugging-port=0` Chromium says it is automated
/// (`navigator.webdriver`) and YouTube stops every video after about a minute.
// shortcut: another program can take the port before Chromium does, leaving it without DevTools
// until the next launch picks another; retry here if that is ever seen.
fn free_port() -> std::io::Result<u16> {
    Ok(std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

pub fn launch_args(
    desktop: Desktop,
    monitor: Option<&Monitor>,
    profile: &Path,
    port: u16,
    url: &str,
) -> Vec<String> {
    let mut args = vec![
        format!("--user-data-dir={}", profile.display()),
        "--kiosk".to_string(),
        "--class=ep-proj".to_string(),
        "--no-first-run".to_string(),
        "--no-default-browser-check".to_string(),
        "--autoplay-policy=no-user-gesture-required".to_string(),
        format!("--remote-debugging-port={port}"),
        "--hide-crash-restore-bubble".to_string(),
    ];

    match desktop {
        Desktop::Linux => {
            args.push("--ozone-platform=x11".to_string());
            if let Some(m) = monitor {
                args.push(format!("--window-position={},{}", m.x, m.y));
            }
        }
        Desktop::Hyprland => {
            // Hyprland positions via windowrule; no --ozone-platform, no --window-position
        }
        Desktop::Windows => {
            if let Some(m) = monitor {
                args.push(format!("--window-position={},{}", m.x, m.y));
            }
        }
    }

    args.push(url.to_string());
    args
}

// ── ProjectorHandle ──────────────────────────────────────────────────────────

#[derive(Clone)]
pub struct ProjectorHandle {
    inner: Arc<Mutex<ProjectorInner>>,
    /// One launch at a time, so a stale one cannot end a newer browser. close never takes it.
    launching: Arc<Mutex<()>>,
}

struct ProjectorInner {
    url: String,
    data: PathBuf,
    child: Option<Child>,
    monitor: Option<Monitor>,
    /// Bumped by open and close. A watcher or launch holding an older number stops.
    generation: u64,
    /// Monitor name the Hyprland rules were last added for.
    ruled: Option<Option<String>>,
    /// None: search for one. Tests set a stand-in program.
    browser: Option<PathBuf>,
    desktop: Desktop,
}

impl ProjectorInner {
    fn stop(&mut self) {
        self.generation += 1;
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl ProjectorHandle {
    pub fn new(url: String, data: PathBuf) -> Self {
        Self {
            inner: Arc::new(Mutex::new(ProjectorInner {
                url,
                data,
                child: None,
                monitor: None,
                generation: 0,
                ruled: None,
                browser: None,
                desktop: desktop(),
            })),
            launching: Arc::default(),
        }
    }

    pub fn open(&self, monitor: Option<Monitor>) -> Result<()> {
        let generation = {
            let mut inner = self.inner.lock().unwrap();
            // restarting a running browser would show the desktop on every screen
            let running = inner.child.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None)));
            if running && inner.monitor == monitor {
                return Ok(());
            }
            inner.stop();
            inner.monitor = monitor;
            inner.generation
        };
        if self.launch(generation)? {
            let handle = self.clone();
            std::thread::spawn(move || handle.watch(generation));
        }
        Ok(())
    }

    pub fn close(&self) {
        self.inner.lock().unwrap().stop();
    }

    pub fn is_open(&self) -> bool {
        let mut inner = self.inner.lock().unwrap();
        inner.child.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None)))
    }

    /// Start the browser. Ok(false): a later open or close took over, so nothing was started.
    fn launch(&self, generation: u64) -> Result<bool> {
        let _one = self.launching.lock().unwrap();
        // Everything slow happens before taking the state lock for the spawn.
        let (browser, data, url, monitor, desktop, ruled) = {
            let i = self.inner.lock().unwrap();
            if i.generation != generation {
                return Ok(false);
            }
            (i.browser.clone(), i.data.clone(), i.url.clone(), i.monitor.clone(), i.desktop, i.ruled.clone())
        };
        let browser = browser.or_else(find_browser).ok_or("no browser found")?;
        let profile = profile_dir(&browser, &data);
        let pid_file = data.join("browser.pid");
        end_left_over(&pid_file, &profile);
        let _ = std::fs::remove_file(profile.join("DevToolsActivePort"));
        let name = monitor.as_ref().map(|m| m.name.clone());
        if desktop == Desktop::Hyprland && ruled.as_ref() != Some(&name) {
            add_hyprland_rules(name.as_deref());
            self.inner.lock().unwrap().ruled = Some(name);
        }
        let port = free_port()?;
        std::fs::create_dir_all(&profile)
            .and_then(|()| std::fs::write(profile.join(PORT_FILE), port.to_string()))
            .map_err(|e| format!("cannot write in {}: {e}", profile.display()))?;
        let args = launch_args(desktop, monitor.as_ref(), &profile, port, &url);

        let mut inner = self.inner.lock().unwrap();
        if inner.generation != generation {
            return Ok(false);
        }
        let child = Command::new(&browser)
            .args(&args)
            .spawn()
            .map_err(|e| format!("cannot start {}: {e}", browser.display()))?;
        let saved = std::fs::create_dir_all(&data)
            .and_then(|()| std::fs::write(&pid_file, child.id().to_string()));
        if let Err(e) = saved {
            eprintln!("easypresenter: cannot save the browser's process id: {e}");
        }
        inner.child = Some(child);
        Ok(true)
    }

    /// Restart the browser when it exits by itself, until open or close is called.
    fn watch(&self, generation: u64) {
        let mut exits: Vec<Instant> = Vec::new();
        loop {
            std::thread::sleep(Duration::from_millis(200));
            let status = {
                let mut inner = self.inner.lock().unwrap();
                if inner.generation != generation {
                    return;
                }
                match inner.child.as_mut().map(Child::try_wait) {
                    Some(Ok(Some(status))) => status,
                    _ => continue,
                }
            };
            exits.push(Instant::now());
            exits.retain(|t| t.elapsed() < Duration::from_secs(60));
            if exits.len() >= 5 {
                eprintln!("easypresenter: browser exited 5 times in one minute ({status}); giving up");
                return;
            }
            std::thread::sleep(Duration::from_secs(2));
            // A failed restart leaves the exited child, so it counts as another exit.
            if let Err(e) = self.launch(generation) {
                eprintln!("easypresenter: browser restart failed: {e}");
            }
        }
    }
}

/// A browser left running by a killed program would swallow the next launch, so end it.
#[cfg(target_os = "linux")]
fn end_left_over(pid_file: &Path, profile: &Path) {
    let Some(pid) = std::fs::read_to_string(pid_file).ok().and_then(|s| s.trim().parse::<u32>().ok())
    else {
        return;
    };
    // The id may belong to another program by now; only our profile folder proves it is ours.
    let ours = || {
        let marker = format!("--user-data-dir={}", profile.display());
        std::fs::read(format!("/proc/{pid}/cmdline"))
            .is_ok_and(|c| String::from_utf8_lossy(&c).contains(&marker))
    };
    if !ours() {
        return;
    }
    let _ = Command::new("kill").args(["-KILL", &pid.to_string()]).status();
    let end = Instant::now() + HELPER_LIMIT;
    while ours() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
}

// shortcut: a browser left by a killed program is not ended here, so close it by hand;
// check the saved id and its command line when Windows becomes a real target.
#[cfg(not(target_os = "linux"))]
fn end_left_over(_pid_file: &Path, _profile: &Path) {}

/// These rules last until Hyprland reloads.
fn add_hyprland_rules(monitor: Option<&str>) {
    let rule = |rule: String| {
        let mut hyprctl = Command::new("hyprctl");
        output_within(hyprctl.args(["keyword", "windowrule", &rule]), HELPER_LIMIT);
    };
    if let Some(name) = monitor {
        rule(format!("monitor {name}, class:^(ep-proj)$"));
    }
    rule("fullscreen, class:^(ep-proj)$".to_string());
}

// ── Keep awake ───────────────────────────────────────────────────────────────

pub fn keep_awake() -> Option<keepawake::KeepAwake> {
    keepawake::Builder::default()
        .display(true)
        .idle(true)
        .sleep(false)
        .create()
        .ok()
}

// ── Tests ────────────────────────────────────────────────────────────────────

// ── Free disk space ──

/// Bytes this user may still write where `path` is; `None` when the system will not say.
#[cfg(unix)]
pub fn free_space(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: an all-zero statvfs is a valid value, and both pointers live across the call
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let done = unsafe { libc::statvfs(path.as_ptr(), &mut stat) };
    // the casts matter on systems where these are 32 bits wide
    #[allow(clippy::unnecessary_cast)]
    (done == 0).then(|| (stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64))
}

#[cfg(target_os = "windows")]
pub fn free_space(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    // SAFETY: the path ends in a zero, and the unused results may be null
    let done = unsafe {
        GetDiskFreeSpaceExW(path.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut())
    };
    (done != 0).then_some(free)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xrandr_two_monitors() {
        let text = "Monitors: 2\n 0: +*eDP-1 1920/344x1080/194+0+0  eDP-1\n 1: +HDMI-1 1280/600x720/340+1920+0  HDMI-1";
        let monitors = parse_xrandr(text);
        assert_eq!(monitors.len(), 2);
        let edp = monitors.iter().find(|m| m.name == "eDP-1").unwrap();
        assert_eq!(edp.x, 0);
        assert_eq!(edp.y, 0);
        assert_eq!(edp.width, 1920);
        assert_eq!(edp.height, 1080);
        assert!(edp.primary);
        let hdmi = monitors.iter().find(|m| m.name == "HDMI-1").unwrap();
        assert_eq!(hdmi.x, 1920);
        assert_eq!(hdmi.y, 0);
        assert_eq!(hdmi.width, 1280);
        assert_eq!(hdmi.height, 720);
        assert!(!hdmi.primary);
        assert_eq!(default_monitor(&monitors), Some(hdmi));
    }

    #[test]
    fn windows_negative_x() {
        let text = r"\\.\DISPLAY2|-1280|0|1280|720|False";
        let monitors = parse_windows(text);
        assert_eq!(monitors.len(), 1);
        let m = &monitors[0];
        assert_eq!(m.x, -1280);
        assert_eq!(m.width, 1280);
        assert_eq!(m.height, 720);
        assert!(!m.primary);
    }

    #[test]
    fn hyprctl_two_monitors() {
        let json = r#"[
            {"name":"eDP-1","x":0,"y":0,"width":1920,"height":1080,"refreshRate":60.0},
            {"name":"HDMI-1","x":1920,"y":0,"width":1280,"height":720,"refreshRate":60.0}
        ]"#;
        let monitors = parse_hyprctl(json);
        assert_eq!(monitors.len(), 2);
        let edp = monitors.iter().find(|m| m.name == "eDP-1").unwrap();
        assert!(edp.primary);
        let hdmi = monitors.iter().find(|m| m.name == "HDMI-1").unwrap();
        assert!(!hdmi.primary);
        assert_eq!(default_monitor(&monitors), Some(hdmi));
    }

    #[test]
    fn garbage_gives_no_monitors() {
        assert!(parse_xrandr("").is_empty());
        assert!(parse_xrandr("error").is_empty());
        assert!(parse_hyprctl("").is_empty());
        assert!(parse_hyprctl("error").is_empty());
        assert!(parse_windows("").is_empty());
        assert!(parse_windows("error").is_empty());
    }

    #[test]
    fn args_per_desktop() {
        let profile = PathBuf::from("/tmp/profile");
        let monitor = Monitor {
            name: "HDMI-1".into(),
            x: 1920,
            y: 0,
            width: 1280,
            height: 720,
            primary: false,
        };
        let url = "http://localhost:8080/projector";

        let hypr_args = launch_args(Desktop::Hyprland, Some(&monitor), &profile, 40000, url);
        assert!(!hypr_args.iter().any(|a| a.contains("ozone-platform")));
        assert!(!hypr_args.iter().any(|a| a.contains("window-position")));
        assert_eq!(hypr_args.last().unwrap().as_str(), url);

        let linux_args = launch_args(Desktop::Linux, Some(&monitor), &profile, 40000, url);
        assert!(linux_args.iter().any(|a| a == "--ozone-platform=x11"));
        assert!(linux_args.iter().any(|a| a == "--window-position=1920,0"));
        assert_eq!(linux_args.last().unwrap().as_str(), url);

        assert!(linux_args.iter().any(|a| a == "--hide-crash-restore-bubble"));

        let win_args = launch_args(Desktop::Windows, Some(&monitor), &profile, 40000, url);
        assert!(!win_args.iter().any(|a| a.contains("ozone-platform")));
        assert!(win_args.iter().any(|a| a == "--window-position=1920,0"));
        assert_eq!(win_args.last().unwrap().as_str(), url);

        // port 0 makes Chromium say it is automated, and YouTube then stops the video
        for args in [hypr_args, linux_args, win_args] {
            assert!(args.iter().any(|a| a == "--remote-debugging-port=40000"), "{args:?}");
            assert!(!args.iter().any(|a| a == "--remote-debugging-port=0"), "{args:?}");
        }
    }

    #[test]
    fn snap_profile() {
        let data = PathBuf::from("/home/user/.local/share/easypresenter");

        // Browser directly under /snap/
        let snap_browser = PathBuf::from("/snap/bin/chromium");
        let p = profile_dir(&snap_browser, &data);
        assert!(p.to_string_lossy().contains("snap/chromium/common/easypresenter"));

        // Browser not under /snap/
        let normal_browser = PathBuf::from("/usr/bin/chromium");
        let p2 = profile_dir(&normal_browser, &data);
        assert_eq!(p2, data.join("browser"));
    }

    #[cfg(unix)]
    #[test]
    fn snap_through_links_and_scripts() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name);
        symlink("/snap/bin/chromium", path("direct")).unwrap();
        symlink("direct", path("chain")).unwrap();
        std::fs::write(path("script"), "#!/bin/sh\nexec /snap/bin/chromium \"$@\"\n").unwrap();
        std::fs::write(path("binary"), "ELF /snap/bin/chromium").unwrap();
        let late = format!("#!/bin/sh\n{}/snap/bin/chromium", " ".repeat(5000));
        std::fs::write(path("late"), late).unwrap();
        symlink("script", path("to-script")).unwrap();
        for name in ["direct", "chain", "script", "to-script"] {
            assert!(is_snap_browser(&path(name)), "{name}");
        }
        for name in ["binary", "late", "missing"] {
            assert!(!is_snap_browser(&path(name)), "{name}");
        }
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn empty_xdg_data_home_is_ignored() {
        let home = PathBuf::from("/home/u");
        let fallback = home.join(".local/share/easypresenter");
        assert_eq!(linux_data_dir(Some(String::new()), home.clone()), fallback);
        assert_eq!(linux_data_dir(None, home.clone()), fallback);
        assert_eq!(linux_data_dir(Some("/d".into()), home), PathBuf::from("/d/easypresenter"));
    }

    #[cfg(unix)]
    #[test]
    fn slow_helper_is_given_up() {
        let start = Instant::now();
        let out = output_within(Command::new("sleep").arg("10"), Duration::from_millis(100));
        assert!(out.is_none() && start.elapsed() < Duration::from_secs(2));
        let out = output_within(Command::new("echo").arg("hi"), HELPER_LIMIT);
        assert_eq!(out.as_deref(), Some("hi\n"));
    }

    #[cfg(target_os = "linux")]
    mod lifecycle {
        use super::*;
        use std::os::unix::process::CommandExt;

        /// Stays up with its arguments still on its command line, as a browser does.
        const STAY: &str = "while :; do sleep 0.2; done";

        /// A shell script standing in for the browser: logs its pid, then runs `body`.
        fn stand_in(dir: &Path, body: &str) -> (ProjectorHandle, PathBuf) {
            let (script, log) = (dir.join("fake"), dir.join("log"));
            let text = format!("#!/bin/sh\nLOG='{}'\necho $$ >> \"$LOG\"\n{body}\n", log.display());
            // Written by another process, so no write handle of ours can cause "text file busy".
            let ok = Command::new("sh")
                .args(["-c", "printf %s \"$1\" > \"$2\" && chmod +x \"$2\"", "sh", &text])
                .arg(&script)
                .status()
                .unwrap();
            assert!(ok.success());
            let h = ProjectorHandle::new("http://127.0.0.1:1/".into(), dir.join("data"));
            let mut inner = h.inner.lock().unwrap();
            inner.browser = Some(script);
            inner.desktop = Desktop::Linux; // never touches hyprctl
            drop(inner);
            (h, log)
        }

        fn pids(log: &Path) -> Vec<u32> {
            let text = std::fs::read_to_string(log).unwrap_or_default();
            text.lines().filter_map(|l| l.parse().ok()).collect()
        }

        fn alive(log: &Path) -> usize {
            pids(log).iter().filter(|p| Path::new(&format!("/proc/{p}")).exists()).count()
        }

        fn wait_for_launches(log: &Path, n: usize) {
            let end = Instant::now() + Duration::from_secs(20);
            while pids(log).len() < n {
                assert!(Instant::now() < end, "only {} launches", pids(log).len());
                std::thread::sleep(Duration::from_millis(20));
            }
        }

        /// Longer than the restart wait.
        fn settle() {
            std::thread::sleep(Duration::from_millis(3000));
        }

        fn monitor(name: &str) -> Option<Monitor> {
            Some(Monitor { name: name.into(), x: 0, y: 0, width: 1920, height: 1080, primary: true })
        }

        #[test]
        fn open_again_keeps_the_browser_unless_the_monitor_differs() {
            let dir = tempfile::tempdir().unwrap();
            let (h, log) = stand_in(dir.path(), "exec sleep 30");
            h.open(monitor("one")).unwrap();
            wait_for_launches(&log, 1);
            let first = h.inner.lock().unwrap().child.as_ref().map(Child::id);
            h.open(monitor("one")).unwrap();
            assert_eq!(h.inner.lock().unwrap().child.as_ref().map(Child::id), first);
            h.open(monitor("two")).unwrap();
            assert_ne!(h.inner.lock().unwrap().child.as_ref().map(Child::id), first);
            wait_for_launches(&log, 2);
            settle();
            assert_eq!((pids(&log).len(), alive(&log)), (2, 1));
            assert!(h.is_open());
            h.close();
            assert_eq!(alive(&log), 0);
            assert!(!h.is_open());
        }

        #[test]
        fn open_during_the_restart_wait_starts_the_browser_at_once() {
            let dir = tempfile::tempdir().unwrap();
            let (h, log) = stand_in(dir.path(), &format!("[ $(wc -l < \"$LOG\") -gt 1 ] || exit 1\n{STAY}"));
            h.open(None).unwrap();
            wait_for_launches(&log, 1);
            std::thread::sleep(Duration::from_millis(600));
            h.open(None).unwrap();
            assert!(h.is_open());
            wait_for_launches(&log, 2);
            settle();
            assert_eq!((pids(&log).len(), alive(&log)), (2, 1));
            h.close();
        }

        #[test]
        fn close_then_open_during_restart_wait_leaves_one_child() {
            let dir = tempfile::tempdir().unwrap();
            let (h, log) = stand_in(dir.path(), &format!("[ $(wc -l < \"$LOG\") -gt 1 ] || exit 1\n{STAY}"));
            h.open(None).unwrap();
            wait_for_launches(&log, 1);
            std::thread::sleep(Duration::from_millis(600));
            h.close();
            h.open(None).unwrap();
            settle();
            assert_eq!((pids(&log).len(), alive(&log)), (2, 1));
            h.close();
            assert_eq!(alive(&log), 0);
        }

        #[test]
        fn close_stops_restarts() {
            let dir = tempfile::tempdir().unwrap();
            let (h, log) = stand_in(dir.path(), "exit 1");
            h.open(None).unwrap();
            wait_for_launches(&log, 1);
            std::thread::sleep(Duration::from_millis(600));
            let start = Instant::now();
            h.close();
            assert!(start.elapsed() < Duration::from_millis(500));
            settle();
            assert_eq!(pids(&log).len(), 1);
        }

        #[test]
        fn five_quick_exits_give_up() {
            let dir = tempfile::tempdir().unwrap();
            let (h, log) = stand_in(dir.path(), "exit 3");
            h.open(None).unwrap();
            wait_for_launches(&log, 5);
            settle();
            assert_eq!(pids(&log).len(), 5);
            assert!(!h.is_open());
        }

        #[test]
        fn every_launch_writes_the_port_it_passes() {
            let dir = tempfile::tempdir().unwrap();
            let (h, log) = stand_in(dir.path(), STAY);
            let file = dir.path().join("data/browser").join(PORT_FILE);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            for launch in 1..=2 {
                std::fs::write(&file, "old").unwrap();
                h.open(None).unwrap();
                wait_for_launches(&log, launch);
                let port: u16 = std::fs::read_to_string(&file).unwrap().parse().unwrap();
                assert_ne!(port, 0);
                let line = std::fs::read(format!("/proc/{}/cmdline", pids(&log)[launch - 1])).unwrap();
                let wanted = format!("\0--remote-debugging-port={port}\0");
                assert!(String::from_utf8_lossy(&line).contains(&wanted));
                h.close(); // opening an open projector launches nothing
            }
        }

        #[test]
        fn missing_program_is_an_error() {
            let dir = tempfile::tempdir().unwrap();
            let (h, _) = stand_in(dir.path(), "");
            h.inner.lock().unwrap().browser = Some(dir.path().join("nope"));
            assert!(h.open(None).is_err());
            assert!(!h.is_open());
        }

        /// A `sleep` whose command line is `first_arg 30`.
        fn sleeper(first_arg: &str) -> std::process::Child {
            Command::new("sleep").arg0(first_arg).arg("30").spawn().unwrap()
        }

        #[test]
        fn saved_pid_is_ended_only_when_it_is_our_browser() {
            let dir = tempfile::tempdir().unwrap();
            let (h, log) = stand_in(dir.path(), "exec sleep 30");
            let data = dir.path().join("data");
            std::fs::create_dir_all(data.join("browser")).unwrap();
            std::fs::write(data.join("browser/DevToolsActivePort"), "old").unwrap();

            let mut unrelated = sleeper("unrelated");
            std::fs::write(data.join("browser.pid"), unrelated.id().to_string()).unwrap();
            h.open(None).unwrap();
            wait_for_launches(&log, 1);
            assert!(unrelated.try_wait().unwrap().is_none());
            assert!(!data.join("browser/DevToolsActivePort").exists());
            let saved = std::fs::read_to_string(data.join("browser.pid")).unwrap();
            assert_eq!(saved, pids(&log)[0].to_string());
            h.close();
            let _ = unrelated.kill();
            let _ = unrelated.wait();

            let mut left_over = sleeper(&format!("--user-data-dir={}", data.join("browser").display()));
            std::fs::write(data.join("browser.pid"), left_over.id().to_string()).unwrap();
            std::thread::sleep(Duration::from_millis(100));
            h.open(None).unwrap();
            std::thread::sleep(Duration::from_millis(100));
            let ended = left_over.try_wait().unwrap().is_some();
            let _ = left_over.kill();
            let _ = left_over.wait();
            h.close();
            assert!(ended);
        }
    }
}
