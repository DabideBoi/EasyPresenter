use std::path::PathBuf;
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

/// Query the OS for connected monitors.
pub fn monitors() -> Vec<Monitor> {
    match desktop() {
        Desktop::Hyprland => {
            let out = std::process::Command::new("hyprctl")
                .args(["monitors", "-j"])
                .output();
            if let Ok(o) = out {
                let v = parse_hyprctl(&String::from_utf8_lossy(&o.stdout));
                if !v.is_empty() {
                    return v;
                }
            }
            xrandr_monitors()
        }
        Desktop::Linux => xrandr_monitors(),
        Desktop::Windows => win_monitors(),
    }
}

#[cfg(target_os = "linux")]
fn xrandr_monitors() -> Vec<Monitor> {
    let out = std::process::Command::new("xrandr")
        .arg("--listmonitors")
        .output();
    if let Ok(o) = out {
        let text = String::from_utf8_lossy(&o.stdout);
        return parse_xrandr(&text);
    }
    Vec::new()
}

#[cfg(not(target_os = "linux"))]
fn xrandr_monitors() -> Vec<Monitor> {
    Vec::new()
}

#[cfg(target_os = "windows")]
fn win_monitors() -> Vec<Monitor> {
    let script = r#"Add-Type -AssemblyName System.Windows.Forms; [System.Windows.Forms.Screen]::AllScreens | ForEach-Object { "$($_.DeviceName)|$($_.Bounds.X)|$($_.Bounds.Y)|$($_.Bounds.Width)|$($_.Bounds.Height)|$($_.Primary)" }"#;
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", script])
        .output();
    if let Ok(o) = out {
        let text = String::from_utf8_lossy(&o.stdout);
        return parse_windows(&text);
    }
    Vec::new()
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
            if let Ok(out) = std::process::Command::new("which").arg(name).output()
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

pub fn data_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
        PathBuf::from(local).join("EasyPresenter")
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            PathBuf::from(xdg).join("easypresenter")
        } else {
            dirs_home().join(".local/share/easypresenter")
        }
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
pub fn profile_dir(browser: &std::path::Path, data: &std::path::Path) -> PathBuf {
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

fn is_snap_browser(browser: &std::path::Path) -> bool {
    // Check if the path itself is under /snap/
    if browser.starts_with("/snap/") {
        return true;
    }
    // Resolve symlink
    if let Ok(resolved) = std::fs::canonicalize(browser)
        && resolved.starts_with("/snap/")
    {
        return true;
    }
    // Check if it's a script mentioning /snap/bin/chromium (Ubuntu's chromium-browser wrapper)
    if let Ok(contents) = std::fs::read_to_string(browser)
        && contents.contains("/snap/bin/chromium")
    {
        return true;
    }
    false
}

// ── Launch args ──────────────────────────────────────────────────────────────

pub fn launch_args(
    desktop: Desktop,
    monitor: Option<&Monitor>,
    profile: &std::path::Path,
    url: &str,
) -> Vec<String> {
    let mut args = vec![
        format!("--user-data-dir={}", profile.display()),
        "--kiosk".to_string(),
        "--class=ep-proj".to_string(),
        "--no-first-run".to_string(),
        "--no-default-browser-check".to_string(),
        "--autoplay-policy=no-user-gesture-required".to_string(),
        "--remote-debugging-port=0".to_string(),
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
}

struct ProjectorInner {
    url: String,
    data: PathBuf,
    child: Option<std::process::Child>,
    monitor: Option<Monitor>,
    closed: bool,
}

impl ProjectorHandle {
    pub fn new(url: String, data: PathBuf) -> Self {
        Self {
            inner: Arc::new(Mutex::new(ProjectorInner {
                url,
                data,
                child: None,
                monitor: None,
                closed: false,
            })),
        }
    }

    pub fn open(&self, monitor: Option<Monitor>) -> Result<()> {
        let mut inner = self.inner.lock().unwrap();
        inner.closed = false;
        inner.monitor = monitor;
        // Kill any existing child
        if let Some(child) = inner.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        inner.child = None;
        drop(inner);

        // Launch and start watcher
        let handle = self.clone();
        launch_and_watch(handle);
        Ok(())
    }

    pub fn close(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.closed = true;
        if let Some(child) = inner.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        inner.child = None;
    }

    pub fn is_open(&self) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if inner.closed {
            return false;
        }
        if let Some(child) = inner.child.as_mut() {
            match child.try_wait() {
                Ok(None) => return true,   // still running
                Ok(Some(_)) => {}          // exited
                Err(_) => {}
            }
        }
        false
    }
}

fn spawn_browser(inner: &mut ProjectorInner) -> std::result::Result<std::process::Child, std::io::Error> {
    let browser = find_browser().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::NotFound, "no browser found")
    })?;
    let profile = profile_dir(&browser, &inner.data);
    let desktop = desktop();

    // Hyprland: set windowrules before launch
    #[cfg(target_os = "linux")]
    if desktop == Desktop::Hyprland {
        if let Some(m) = &inner.monitor {
            let _ = std::process::Command::new("hyprctl")
                .args(["keyword", "windowrule", &format!("monitor {}, class:^(ep-proj)$", m.name)])
                .status();
        }
        let _ = std::process::Command::new("hyprctl")
            .args(["keyword", "windowrule", "fullscreen, class:^(ep-proj)$"])
            .status();
    }

    let args = launch_args(desktop, inner.monitor.as_ref(), &profile, &inner.url);
    std::process::Command::new(&browser).args(&args).spawn()
}

fn launch_and_watch(handle: ProjectorHandle) {
    std::thread::spawn(move || {
        let mut exit_times: Vec<Instant> = Vec::new();

        loop {
            // Launch
            {
                let mut inner = handle.inner.lock().unwrap();
                if inner.closed {
                    break;
                }
                match spawn_browser(&mut inner) {
                    Ok(child) => inner.child = Some(child),
                    Err(e) => {
                        eprintln!("easypresenter: browser launch failed: {e}");
                        break;
                    }
                }
            }

            // Wait for exit
            loop {
                std::thread::sleep(Duration::from_millis(200));
                let mut inner = handle.inner.lock().unwrap();
                if inner.closed {
                    return;
                }
                if let Some(child) = inner.child.as_mut() {
                    match child.try_wait() {
                        Ok(None) => continue,
                        _ => break,
                    }
                } else {
                    break;
                }
            }

            {
                let inner = handle.inner.lock().unwrap();
                if inner.closed {
                    return;
                }
            }

            let now = Instant::now();
            exit_times.push(now);
            // Keep only exits within the last minute
            exit_times.retain(|t| now.duration_since(*t) < Duration::from_secs(60));

            if exit_times.len() >= 5 {
                eprintln!(
                    "easypresenter: browser exited 5 times in one minute; giving up"
                );
                break;
            }

            std::thread::sleep(Duration::from_secs(2));
        }
    });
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

        let hypr_args = launch_args(Desktop::Hyprland, Some(&monitor), &profile, url);
        assert!(!hypr_args.iter().any(|a| a.contains("ozone-platform")));
        assert!(!hypr_args.iter().any(|a| a.contains("window-position")));
        assert_eq!(hypr_args.last().unwrap().as_str(), url);

        let linux_args = launch_args(Desktop::Linux, Some(&monitor), &profile, url);
        assert!(linux_args.iter().any(|a| a == "--ozone-platform=x11"));
        assert!(linux_args.iter().any(|a| a == "--window-position=1920,0"));
        assert_eq!(linux_args.last().unwrap().as_str(), url);

        let win_args = launch_args(Desktop::Windows, Some(&monitor), &profile, url);
        assert!(!win_args.iter().any(|a| a.contains("ozone-platform")));
        assert!(win_args.iter().any(|a| a == "--window-position=1920,0"));
        assert_eq!(win_args.last().unwrap().as_str(), url);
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
}
