//! The PIN, the signed-in phones, and the lockout after wrong guesses.

use crate::Result;
use crate::library::Library;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

type Error = Box<dyn std::error::Error + Send + Sync>;

const PIN: &str = "pin";
/// Every signed-in token, so deleting this one setting signs everyone out.
const SESSIONS: &str = "sessions";
const SESSIONS_KEPT: usize = 200;
const TRIES: u8 = 5;
const LOCKED_FOR: Duration = Duration::from_secs(60);
const ADDRESSES_KEPT: usize = 1024;

#[derive(Debug)]
pub enum Refused {
    NotThisComputer,
    AlreadySet,
    NotDigits,
    NoPin,
    Wrong,
    Locked,
    Failed(Error),
}

impl From<Error> for Refused {
    fn from(e: Error) -> Refused {
        Refused::Failed(e)
    }
}

/// Loopback, also as an IPv6-mapped IPv4 address. Pass the connection's address, never a header.
pub fn is_this_computer(ip: IpAddr) -> bool {
    ip.to_canonical().is_loopback()
}

/// Takes the same time wherever two strings of one length differ.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

pub struct Auth {
    lib: Arc<Library>,
    /// Wrong tries and the last one's time, per address. Also keeps changes to the settings apart.
    // shortcut: a device with many addresses gets five tries for each; add a total limit if the
    // Wi-Fi is ever open to strangers
    wrong: Mutex<HashMap<IpAddr, (u8, Instant)>>,
}

impl Auth {
    pub fn new(lib: Arc<Library>) -> Auth {
        Auth {
            lib,
            wrong: Mutex::default(),
        }
    }

    pub fn setup_needed(&self) -> Result<bool> {
        Ok(self.lib.setting(PIN)?.is_none())
    }

    /// Sets the first PIN.
    pub fn setup(&self, from: IpAddr, pin: &str) -> std::result::Result<(), Refused> {
        if !is_this_computer(from) {
            return Err(Refused::NotThisComputer);
        }
        let _one_at_a_time = self.wrong.lock().unwrap_or_else(PoisonError::into_inner);
        if !self.setup_needed()? {
            return Err(Refused::AlreadySet);
        }
        if !(4..=8).contains(&pin.len()) || !pin.bytes().all(|b| b.is_ascii_digit()) {
            return Err(Refused::NotDigits);
        }
        // shortcut: stored as typed, since hashing 4-8 digits adds no real protection here;
        // hash it if the database ever leaves this computer
        Ok(self.lib.set_setting(PIN, pin)?)
    }

    /// A new session token for the right PIN.
    pub fn login(
        &self,
        from: IpAddr,
        pin: &str,
        now: Instant,
    ) -> std::result::Result<String, Refused> {
        let from = from.to_canonical();
        // held while comparing, so guesses sent together are still counted one by one
        let mut wrong = self.wrong.lock().unwrap_or_else(PoisonError::into_inner);
        wrong.retain(|_, (_, last)| now.saturating_duration_since(*last) < LOCKED_FOR);
        let tries = wrong.get(&from).map_or(0, |w| w.0);
        if tries >= TRIES {
            return Err(Refused::Locked);
        }
        let right = self.lib.setting(PIN)?.ok_or(Refused::NoPin)?;
        if !same(pin, &right) {
            if wrong.len() >= ADDRESSES_KEPT && !wrong.contains_key(&from) {
                let oldest = wrong.iter().min_by_key(|(_, w)| w.1).map(|(ip, _)| *ip);
                oldest.and_then(|ip| wrong.remove(&ip));
            }
            wrong.insert(from, (tries + 1, now));
            return Err(Refused::Wrong);
        }
        wrong.remove(&from);
        let token = format!("{:032x}", rand::random::<u128>());
        let saved = self.lib.setting(SESSIONS)?.unwrap_or_default();
        // shortcut: the newest 200 sign-ins stay; older phones type the PIN again
        let mut tokens: Vec<&str> = saved.split_whitespace().collect();
        tokens.push(&token);
        let first = tokens.len().saturating_sub(SESSIONS_KEPT);
        self.lib.set_setting(SESSIONS, &tokens[first..].join(" "))?;
        Ok(token)
    }

    pub fn signed_in(&self, token: &str) -> Result<bool> {
        let saved = self.lib.setting(SESSIONS)?.unwrap_or_default();
        Ok(saved.split_whitespace().any(|t| same(t, token)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn auth() -> (tempfile::TempDir, Auth) {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open(&dir.path().join("library.db")).unwrap();
        (dir, Auth::new(Arc::new(lib)))
    }

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn lockout() {
        let (_dir, auth) = auth();
        auth.setup(ip("127.0.0.1"), "1234").unwrap();
        let (phone, now) = (ip("192.168.1.7"), Instant::now());
        for _ in 0..5 {
            assert!(matches!(
                auth.login(phone, "0000", now),
                Err(Refused::Wrong)
            ));
        }
        let later = |s| now + Duration::from_secs(s);
        for (from, at) in [(phone, 0), (ip("::ffff:192.168.1.7"), 59)] {
            let refused = auth.login(from, "1234", later(at));
            assert!(matches!(refused, Err(Refused::Locked)));
        }
        auth.login(ip("192.168.1.8"), "1234", now).unwrap();
        let token = auth.login(phone, "1234", later(61)).unwrap();
        assert_eq!(token.len(), 32);
        assert!(auth.signed_in(&token).unwrap());
        assert!(!auth.signed_in("").unwrap());
        assert!(Auth::new(auth.lib.clone()).signed_in(&token).unwrap());
    }

    #[test]
    fn tables_stay_small() {
        let (_dir, auth) = auth();
        auth.setup(ip("::1"), "1234").unwrap();
        let now = Instant::now();
        for n in 0..1100u32 {
            let _ = auth.login(IpAddr::from(n.to_be_bytes()), "0000", now);
        }
        assert_eq!(auth.wrong.lock().unwrap().len(), ADDRESSES_KEPT);
        let many = vec!["x"; 300].join(" ");
        auth.lib.set_setting(SESSIONS, &many).unwrap();
        let later = now + LOCKED_FOR;
        let token = auth.login(ip("10.0.0.1"), "1234", later).unwrap();
        assert!(auth.wrong.lock().unwrap().is_empty());
        let saved = auth.lib.setting(SESSIONS).unwrap().unwrap();
        assert_eq!(saved.split(' ').count(), SESSIONS_KEPT);
        assert!(auth.signed_in(&token).unwrap());
    }

    #[test]
    fn setup_only_once() {
        let (_dir, auth) = auth();
        assert!(auth.setup_needed().unwrap());
        auth.setup(ip("127.0.0.1"), "1234").unwrap();
        let again = auth.setup(ip("127.0.0.1"), "5678");
        assert!(matches!(again, Err(Refused::AlreadySet)));
    }

    #[test]
    fn setup_refused_from_other_address() {
        for here in ["127.0.0.1", "127.8.9.1", "::1", "::ffff:127.0.0.1"] {
            assert!(is_this_computer(ip(here)), "{here}");
        }
        let (_dir, auth) = auth();
        for away in ["192.168.1.7", "::ffff:192.168.1.7", "fe80::1", "0.0.0.0"] {
            assert!(!is_this_computer(ip(away)), "{away}");
            let refused = auth.setup(ip(away), "1234");
            assert!(matches!(refused, Err(Refused::NotThisComputer)));
        }
        assert!(auth.setup_needed().unwrap());
    }
}
