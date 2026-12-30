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
/// Over all addresses together, so a stranger with many of them does not get many guesses.
const TOTAL_TRIES: usize = 30;
const TOTAL_FOR: Duration = Duration::from_secs(600);

#[derive(Debug)]
pub enum Refused {
    NotThisComputer,
    AlreadySet,
    NotDigits,
    NoPin,
    Wrong,
    Locked,
    TooMany,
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
    /// Also keeps changes to the settings apart.
    wrong: Mutex<Wrongs>,
    /// Sign-ins that could not be saved, as on a full disk: they last until a restart.
    unsaved: Mutex<Vec<String>>,
}

#[derive(Default)]
struct Wrongs {
    /// Wrong tries and the last one's time, per address.
    each: HashMap<IpAddr, (u8, Instant)>,
    /// When the other computers' wrong tries were made.
    all: Vec<Instant>,
}

impl Auth {
    pub fn new(lib: Arc<Library>) -> Auth {
        Auth {
            lib,
            wrong: Mutex::default(),
            unsaved: Mutex::default(),
        }
    }

    pub fn setup_needed(&self) -> Result<bool> {
        Ok(self.lib.setting(PIN)?.is_none())
    }

    /// Forgets the PIN and every signed-in phone, so the next start asks for a PIN again.
    pub fn forget(&self) -> Result<()> {
        self.lib.with(|db| {
            db.execute("DELETE FROM setting WHERE key IN (?1, ?2)", [PIN, SESSIONS])?;
            Ok(())
        })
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
        if !(6..=8).contains(&pin.len()) || !pin.bytes().all(|b| b.is_ascii_digit()) {
            return Err(Refused::NotDigits);
        }
        // shortcut: stored as typed, since hashing 6-8 digits adds no real protection here;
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
        let since = |then: Instant| now.saturating_duration_since(then);
        wrong.each.retain(|_, (_, last)| since(*last) < LOCKED_FOR);
        wrong.all.retain(|then| since(*then) < TOTAL_FOR);
        let tries = wrong.each.get(&from).map_or(0, |w| w.0);
        if tries >= TRIES {
            return Err(Refused::Locked);
        }
        // the church computer is never shut out by what others try
        let here = is_this_computer(from);
        if !here && wrong.all.len() >= TOTAL_TRIES {
            return Err(Refused::TooMany);
        }
        let right = self.lib.setting(PIN)?.ok_or(Refused::NoPin)?;
        if !same(pin, &right) {
            wrong.each.insert(from, (tries + 1, now));
            if !here {
                wrong.all.push(now);
            }
            return Err(Refused::Wrong);
        }
        wrong.each.remove(&from);
        let token = format!("{:032x}", rand::random::<u128>());
        let saved = self.lib.setting(SESSIONS)?.unwrap_or_default();
        // shortcut: the newest 200 sign-ins stay; older phones type the PIN again
        let mut tokens: Vec<&str> = saved.split_whitespace().collect();
        tokens.push(&token);
        let first = tokens.len().saturating_sub(SESSIONS_KEPT);
        if let Err(e) = self.lib.set_setting(SESSIONS, &tokens[first..].join(" ")) {
            eprintln!("could not save the sign-in: {e}");
            let mut unsaved = self.unsaved.lock().unwrap_or_else(PoisonError::into_inner);
            let extra = (unsaved.len() + 1).saturating_sub(SESSIONS_KEPT);
            unsaved.drain(..extra);
            unsaved.push(token.clone());
        }
        Ok(token)
    }

    pub fn signed_in(&self, token: &str) -> Result<bool> {
        let unsaved = self.unsaved.lock().unwrap_or_else(PoisonError::into_inner);
        if unsaved.iter().any(|t| same(t, token)) {
            return Ok(true);
        }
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
        auth.setup(ip("127.0.0.1"), "123456").unwrap();
        let (phone, now) = (ip("192.168.1.7"), Instant::now());
        for _ in 0..5 {
            assert!(matches!(
                auth.login(phone, "0000", now),
                Err(Refused::Wrong)
            ));
        }
        let later = |s| now + Duration::from_secs(s);
        for (from, at) in [(phone, 0), (ip("::ffff:192.168.1.7"), 59)] {
            let refused = auth.login(from, "123456", later(at));
            assert!(matches!(refused, Err(Refused::Locked)));
        }
        auth.login(ip("192.168.1.8"), "123456", now).unwrap();
        let token = auth.login(phone, "123456", later(61)).unwrap();
        assert_eq!(token.len(), 32);
        assert!(auth.signed_in(&token).unwrap());
        assert!(!auth.signed_in("").unwrap());
        assert!(Auth::new(auth.lib.clone()).signed_in(&token).unwrap());
    }

    #[test]
    fn tables_stay_small() {
        let (_dir, auth) = auth();
        auth.setup(ip("::1"), "123456").unwrap();
        let now = Instant::now();
        for n in 0..1100u32 {
            let _ = auth.login(IpAddr::from(n.to_be_bytes()), "0000", now);
        }
        assert_eq!(auth.wrong.lock().unwrap().each.len(), TOTAL_TRIES);
        let many = vec!["x"; 300].join(" ");
        auth.lib.set_setting(SESSIONS, &many).unwrap();
        let later = now + TOTAL_FOR;
        let token = auth.login(ip("10.0.0.1"), "123456", later).unwrap();
        assert!(auth.wrong.lock().unwrap().each.is_empty());
        let saved = auth.lib.setting(SESSIONS).unwrap().unwrap();
        assert_eq!(saved.split(' ').count(), SESSIONS_KEPT);
        assert!(auth.signed_in(&token).unwrap());
    }

    #[test]
    fn setup_only_once() {
        let (_dir, auth) = auth();
        assert!(auth.setup_needed().unwrap());
        auth.setup(ip("127.0.0.1"), "123456").unwrap();
        let again = auth.setup(ip("127.0.0.1"), "567890");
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
            let refused = auth.setup(ip(away), "123456");
            assert!(matches!(refused, Err(Refused::NotThisComputer)));
        }
        assert!(auth.setup_needed().unwrap());
    }

    #[test]
    fn many_addresses_share_one_total() {
        let (_dir, auth) = auth();
        auth.setup(ip("127.0.0.1"), "123456").unwrap();
        let now = Instant::now();
        let signed_in = auth.login(ip("192.168.1.9"), "123456", now).unwrap();
        for n in 0..30u32 {
            let from = IpAddr::from((0x0a00_0000 + n / 2).to_be_bytes());
            assert!(matches!(auth.login(from, "000000", now), Err(Refused::Wrong)), "{n}");
        }
        let later = |s| now + Duration::from_secs(s);
        for (from, at) in [("10.9.9.9", 0), ("192.168.1.9", 599), ("fe80::1", 599)] {
            let refused = auth.login(ip(from), "123456", later(at));
            assert!(matches!(refused, Err(Refused::TooMany)), "{from}");
        }
        // the church computer itself, and phones signed in already
        for here in ["127.0.0.1", "::1", "::ffff:127.0.0.1"] {
            auth.login(ip(here), "123456", now).unwrap();
        }
        assert!(auth.signed_in(&signed_in).unwrap());
        auth.login(ip("10.9.9.9"), "123456", later(600)).unwrap();
    }

    #[test]
    fn wrong_tries_on_this_computer_do_not_count_towards_the_total() {
        let (_dir, auth) = auth();
        auth.setup(ip("127.0.0.1"), "123456").unwrap();
        let now = Instant::now();
        for n in 0..40u8 {
            let _ = auth.login(ip(&format!("127.0.0.{n}")), "000000", now);
        }
        auth.login(ip("10.0.0.1"), "123456", now).unwrap();
    }

    #[test]
    fn a_new_pin_needs_six_digits_and_an_old_one_still_works() {
        let (_dir, auth) = auth();
        for short in ["1234", "12345", "123456789"] {
            let refused = auth.setup(ip("127.0.0.1"), short);
            assert!(matches!(refused, Err(Refused::NotDigits)), "{short}");
        }
        auth.lib.set_setting(PIN, "1234").unwrap();
        auth.login(ip("10.0.0.1"), "1234", Instant::now()).unwrap();
    }

    #[test]
    fn a_phone_still_signs_in_when_nothing_can_be_saved() {
        let (_dir, auth) = auth();
        auth.setup(ip("127.0.0.1"), "123456").unwrap();
        // every write fails, as on a full disk
        auth.lib.with(|db| Ok(db.execute_batch("PRAGMA query_only = 1")?)).unwrap();
        let token = auth.login(ip("10.0.0.1"), "123456", Instant::now()).unwrap();
        assert!(auth.signed_in(&token).unwrap());
        assert!(!auth.signed_in("").unwrap());
    }
}
