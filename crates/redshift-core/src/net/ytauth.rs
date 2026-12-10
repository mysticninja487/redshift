//! The person's YouTube Music account.
//!
//! Signing in happens in a window on Google's own page (see the app); what Redshift keeps from it
//! is the session cookies, the same ones a browser would send to music.youtube.com. This module is
//! what happens to them afterwards:
//!
//! * [`YtAuth`] holds them, checks their shape, and signs a request the way the web page does
//!   (`Authorization: SAPISIDHASH <time>_<sha1>`).
//! * They are kept on disk protected by Windows for this user account only (DPAPI), never as plain
//!   text, and never written to the request log or the diagnostic file.
//! * Asking YouTube Music for the account's name checks that the session still works.
//!
//! Redshift never sees a password: that is typed into Google's page.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::Net;
use crate::{Error, Result};

/// Cookies are a few dozen at most; anything bigger is not a cookie jar.
const MAX_COOKIES: usize = 80;
const MAX_HEADER: usize = 16 * 1024;
const MAX_FILE: u64 = 64 * 1024;
const FILE_MAGIC: &[u8; 4] = b"RSA1";
/// Cookies a response may refresh even if they were not in the jar (Google rotates these).
const ROTATING: [&str; 5] = ["__Secure-1PSIDTS", "__Secure-3PSIDTS", "__Secure-1PSIDCC", "__Secure-3PSIDCC", "SIDCC"];
pub const ORIGIN: &str = "https://music.youtube.com";

/// Who is signed in, as YouTube Music says.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct YtAccount {
    pub name: String,
    pub handle: String,
    /// A picture address on Google's picture servers (empty when there is none).
    pub photo: String,
}

/// The cookies of a signed-in session.
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct YtAuth {
    pub cookies: Vec<(String, String)>,
}

// Never print values: they are the keys to the account.
impl std::fmt::Debug for YtAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "YtAuth({} cookies)", self.cookies.len())
    }
}

fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 120 && n.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

fn valid_value(v: &str) -> bool {
    v.len() <= 4096 && v.bytes().all(|b| (0x21..=0x7e).contains(&b) && b != b';')
}

impl YtAuth {
    /// From name/value pairs (what the sign-in window read). Anything that could not sit in a
    /// `Cookie` header is refused rather than repaired.
    pub fn from_pairs(pairs: Vec<(String, String)>) -> Result<YtAuth> {
        let mut cookies: Vec<(String, String)> = Vec::new();
        for (n, v) in pairs {
            let v = v.trim().to_string();
            if !valid_name(&n) {
                return Err(Error::Network("a cookie has a name that cannot be sent".into()));
            }
            if !valid_value(&v) {
                return Err(Error::Network(format!("the cookie {n} has a value that cannot be sent")));
            }
            match cookies.iter_mut().find(|(k, _)| *k == n) {
                Some(slot) => slot.1 = v,
                None => cookies.push((n, v)),
            }
        }
        if cookies.len() > MAX_COOKIES {
            return Err(Error::Network("that is too many cookies".into()));
        }
        let auth = YtAuth { cookies };
        if auth.header_value().len() > MAX_HEADER {
            return Err(Error::Network("those cookies are too long".into()));
        }
        Ok(auth)
    }

    /// From the cookies a sign-in window read: any cookie that could not sit in a `Cookie` header
    /// (an odd tracking cookie, say) is left out instead of failing the whole sign-in.
    pub fn from_window_cookies(pairs: Vec<(String, String)>) -> Result<YtAuth> {
        YtAuth::from_pairs(pairs.into_iter().filter(|(n, v)| valid_name(n) && valid_value(v.trim())).collect())
    }

    /// From pasted text: the `Cookie:` line a browser sends (`a=1; b=2`, with or without the
    /// `Cookie:` in front), or a cookies.txt file (tab separated, name and value last).
    pub fn from_text(text: &str) -> Result<YtAuth> {
        let mut pairs = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') && !line.starts_with("#HttpOnly_") {
                continue;
            }
            let fields: Vec<&str> = line.split('\t').collect();
            if fields.len() >= 7 {
                pairs.push((fields[5].trim().to_string(), fields[6].trim().to_string()));
                continue;
            }
            let body = line.strip_prefix("Cookie:").or_else(|| line.strip_prefix("cookie:")).unwrap_or(line);
            for part in body.split(';') {
                let part = part.trim();
                if part.is_empty() {
                    continue;
                }
                let (n, v) = part.split_once('=').ok_or_else(|| Error::Network("that is not a list of cookies (name=value; name=value)".into()))?;
                pairs.push((n.trim().to_string(), v.trim().to_string()));
            }
        }
        if pairs.is_empty() {
            return Err(Error::Network("no cookies found in that text".into()));
        }
        YtAuth::from_pairs(pairs)
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.cookies.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    /// The value of the `Cookie` header.
    pub fn header_value(&self) -> String {
        self.cookies.iter().map(|(n, v)| format!("{n}={v}")).collect::<Vec<_>>().join("; ")
    }

    /// The cookie the request signature is made from.
    pub fn sapisid(&self) -> Option<&str> {
        ["SAPISID", "__Secure-3PAPISID", "__Secure-1PAPISID"].iter().find_map(|n| self.get(n)).filter(|v| !v.is_empty())
    }

    /// Has what a signed-in session has: a signing cookie and a session cookie.
    pub fn looks_signed_in(&self) -> bool {
        self.sapisid().is_some() && ["SID", "__Secure-3PSID", "__Secure-1PSID"].iter().any(|n| self.get(n).is_some_and(|v| !v.is_empty()))
    }

    /// `SAPISIDHASH <seconds>_<sha1 of "<seconds> <sapisid> <origin>">`, as the page sends it.
    pub fn authorization(&self, origin: &str, seconds: u64) -> Option<String> {
        let sapisid = self.sapisid()?;
        Some(format!("SAPISIDHASH {seconds}_{}", sha1_hex(format!("{seconds} {sapisid} {origin}").as_bytes())))
    }

    /// Takes in one `Set-Cookie` line of a reply: Google rotates some session cookies as it goes,
    /// and a jar that never follows them would be refused after a while. Only cookies already in
    /// the jar (and the rotating ones) are touched, and a deletion is not followed (a session that
    /// was signed out is found when the account is asked for). True when something changed.
    pub fn take_set_cookie(&mut self, line: &str) -> bool {
        let first = line.split(';').next().unwrap_or("");
        let Some((n, v)) = first.split_once('=') else { return false };
        let (n, v) = (n.trim(), v.trim());
        let deleting = line.split(';').skip(1).any(|a| {
            let a = a.trim().to_ascii_lowercase();
            a == "max-age=0" || a.starts_with("max-age=-")
        });
        if v.is_empty() || deleting || !valid_name(n) || !valid_value(v) {
            return false;
        }
        if let Some(slot) = self.cookies.iter_mut().find(|(k, _)| k == n) {
            if slot.1 == v {
                return false;
            }
            slot.1 = v.to_string();
            return true;
        }
        if ROTATING.contains(&n) && self.cookies.len() < MAX_COOKIES {
            self.cookies.push((n.to_string(), v.to_string()));
            return true;
        }
        false
    }

    /// Writes the cookies protected for this Windows user.
    pub fn save(&self, path: &Path) -> Result<()> {
        let plain = serde_json::to_vec(self).map_err(|e| Error::Network(e.to_string()))?;
        let sealed = protect(&plain)?;
        let mut file = FILE_MAGIC.to_vec();
        file.extend_from_slice(&sealed);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| Error::Network(format!("could not save the sign-in: {e}")))?;
        }
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, &file).map_err(|e| Error::Network(format!("could not save the sign-in: {e}")))?;
        std::fs::rename(&tmp, path).map_err(|e| Error::Network(format!("could not save the sign-in: {e}")))
    }

    /// Reads what [`YtAuth::save`] wrote. `None` for no file, a file from another user or
    /// computer, or anything damaged.
    pub fn load(path: &Path) -> Option<YtAuth> {
        if std::fs::metadata(path).ok()?.len() > MAX_FILE {
            return None;
        }
        let file = std::fs::read(path).ok()?;
        let sealed = file.strip_prefix(FILE_MAGIC.as_slice())?;
        let plain = unprotect(sealed).ok()?;
        let auth: YtAuth = serde_json::from_slice(&plain).ok()?;
        YtAuth::from_pairs(auth.cookies).ok()
    }
}

// ---- protection on disk ----

#[cfg(windows)]
mod dpapi {
    use std::ffi::c_void;

    #[repr(C)]
    pub struct Blob {
        pub len: u32,
        pub data: *mut u8,
    }

    #[link(name = "crypt32")]
    extern "system" {
        fn CryptProtectData(input: *const Blob, descr: *const u16, entropy: *const Blob, reserved: *mut c_void, prompt: *mut c_void, flags: u32, output: *mut Blob) -> i32;
        fn CryptUnprotectData(input: *const Blob, descr: *mut *mut u16, entropy: *const Blob, reserved: *mut c_void, prompt: *mut c_void, flags: u32, output: *mut Blob) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(mem: *mut c_void) -> *mut c_void;
    }

    /// Added to every protection so another program that asks Windows for this user's data
    /// protection does not get this file's content for free.
    const ENTROPY: &[u8] = b"redshift-youtube-music-account";
    const UI_FORBIDDEN: u32 = 1;

    fn run(data: &[u8], seal: bool) -> Option<Vec<u8>> {
        let input = Blob { len: u32::try_from(data.len()).ok()?, data: data.as_ptr() as *mut u8 };
        let entropy = Blob { len: ENTROPY.len() as u32, data: ENTROPY.as_ptr() as *mut u8 };
        let mut out = Blob { len: 0, data: std::ptr::null_mut() };
        // SAFETY: the blobs point at memory that outlives the call, Windows only reads the input and
        // the entropy, and the output it allocates is copied and then freed with LocalFree.
        unsafe {
            let ok = if seal {
                CryptProtectData(&input, std::ptr::null(), &entropy, std::ptr::null_mut(), std::ptr::null_mut(), UI_FORBIDDEN, &mut out)
            } else {
                CryptUnprotectData(&input, std::ptr::null_mut(), &entropy, std::ptr::null_mut(), std::ptr::null_mut(), UI_FORBIDDEN, &mut out)
            };
            if ok == 0 || out.data.is_null() {
                return None;
            }
            let bytes = std::slice::from_raw_parts(out.data, out.len as usize).to_vec();
            LocalFree(out.data as *mut c_void);
            Some(bytes)
        }
    }

    pub fn protect(data: &[u8]) -> Option<Vec<u8>> {
        run(data, true)
    }
    pub fn unprotect(data: &[u8]) -> Option<Vec<u8>> {
        run(data, false)
    }
}

/// Redshift is a Windows app and keeps the account sealed with the Windows data protection. On
/// other systems (where only the tests run) the stand-in below keeps the bytes as they are.
#[cfg(windows)]
pub(crate) fn protect(plain: &[u8]) -> Result<Vec<u8>> {
    dpapi::protect(plain).ok_or_else(|| Error::Network("Windows would not protect the sign-in, so it was not saved".into()))
}
#[cfg(windows)]
pub(crate) fn unprotect(sealed: &[u8]) -> Result<Vec<u8>> {
    dpapi::unprotect(sealed).ok_or_else(|| Error::Network("the saved sign-in cannot be opened by this Windows user".into()))
}
#[cfg(not(windows))]
pub(crate) fn protect(plain: &[u8]) -> Result<Vec<u8>> {
    Ok(plain.to_vec())
}
#[cfg(not(windows))]
pub(crate) fn unprotect(sealed: &[u8]) -> Result<Vec<u8>> {
    Ok(sealed.to_vec())
}

// ---- SHA-1 (the page's request signature uses it; it is not used for anything that needs to be secure on its own) ----

pub fn sha1_hex(data: &[u8]) -> String {
    let mut h: [u32; 5] = [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476, 0xC3D2_E1F0];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&((data.len() as u64) * 8).to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 80];
        for (i, word) in chunk.chunks(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6u32),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        for (slot, v) in h.iter_mut().zip([a, b, c, d, e]) {
            *slot = slot.wrapping_add(v);
        }
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}

// ---- the account, as the rest of the app sees it ----

fn find<'a>(v: &'a Value, key: &str, depth: u8) -> Option<&'a Value> {
    if depth == 0 {
        return None;
    }
    match v {
        Value::Object(m) => m.get(key).or_else(|| m.values().find_map(|c| find(c, key, depth - 1))),
        Value::Array(a) => a.iter().find_map(|c| find(c, key, depth - 1)),
        _ => None,
    }
}

fn text(v: Option<&Value>) -> String {
    let Some(v) = v else { return String::new() };
    if let Some(s) = v["simpleText"].as_str() {
        return s.trim().to_string();
    }
    v["runs"].as_array().map(|r| r.iter().filter_map(|x| x["text"].as_str()).collect::<String>().trim().to_string()).unwrap_or_default()
}

/// The account out of the reply to the account menu; `None` when the reply is a signed-out one.
pub fn parse_account(reply: &Value) -> Option<YtAccount> {
    let head = find(reply, "activeAccountHeaderRenderer", 12)?;
    let name = text(head.get("accountName"));
    if name.is_empty() {
        return None;
    }
    let photo = head["accountPhoto"]["thumbnails"]
        .as_array()
        .and_then(|t| t.last())
        .and_then(|t| t["url"].as_str())
        .filter(|u| u.starts_with("https://"))
        .unwrap_or("")
        .to_string();
    Some(YtAccount { name, handle: text(head.get("channelHandle")), photo })
}

impl Net {
    /// Points the account at its file and loads what is saved there.
    pub fn ytm_load_account(&self, file: PathBuf) {
        *self.ytm.auth_file.write() = Some(file.clone());
        if let Some(auth) = YtAuth::load(&file) {
            if auth.looks_signed_in() {
                *self.ytm.auth.write() = Some(auth);
            }
        }
    }

    /// A sign-in is kept (in memory; the file as well when there is one).
    pub fn ytm_signed_in(&self) -> bool {
        self.ytm.auth.read().is_some()
    }

    /// What the last check said about who is signed in (no request).
    pub fn ytm_account_known(&self) -> Option<YtAccount> {
        self.ytm.account.lock().clone()
    }

    /// Asks YouTube Music who the session belongs to.
    pub fn ytm_account(&self) -> Result<YtAccount> {
        if !self.ytm_signed_in() {
            return Err(Error::Network("not signed in".into()));
        }
        let reply = self.ytm_post("account/account_menu", json!({}), "", "YouTube Music: who is signed in")?;
        match parse_account(&reply) {
            Some(a) => {
                *self.ytm.account.lock() = Some(a.clone());
                Ok(a)
            }
            None => {
                *self.ytm.account.lock() = None;
                Err(Error::Network("YouTube Music does not recognise this sign-in (it may have ended). Sign in again".into()))
            }
        }
    }

    /// Takes a session that was just made (or pasted): it is used only if YouTube Music accepts it as
    /// a signed-in account, and then it is saved.
    pub fn ytm_set_account(&self, auth: YtAuth) -> Result<YtAccount> {
        if !auth.looks_signed_in() {
            return Err(Error::Network("these cookies do not look like a signed-in YouTube session (no SAPISID and session cookie)".into()));
        }
        let before = self.ytm.auth.write().replace(auth.clone());
        match self.ytm_account() {
            Ok(account) => {
                // The reply may have refreshed cookies already; save what is in use now.
                let now = self.ytm.auth.read().clone().unwrap_or(auth);
                if let Some(file) = self.ytm.auth_file.read().clone() {
                    now.save(&file)?;
                }
                Ok(account)
            }
            Err(e) => {
                *self.ytm.auth.write() = before;
                Err(e)
            }
        }
    }

    pub fn ytm_assume_signed_in_for_tests(&self, cookies: &str) {
        *self.ytm.auth.write() = Some(YtAuth::from_text(cookies).unwrap());
    }

    /// Forgets the session, in memory and on disk.
    pub fn ytm_sign_out(&self) {
        *self.ytm.auth.write() = None;
        *self.ytm.account.lock() = None;
        if let Some(file) = self.ytm.auth_file.read().clone() {
            let _ = std::fs::remove_file(file);
        }
    }

    /// The `Cookie` value and the `Authorization` header for a request now.
    pub(super) fn ytm_credentials(&self) -> (String, Option<String>) {
        let guard = self.ytm.auth.read();
        match guard.as_ref() {
            Some(auth) => {
                let mut cookie = auth.header_value();
                if auth.get("SOCS").is_none() {
                    cookie.push_str("; SOCS=CAI");
                }
                (cookie, auth.authorization(ORIGIN, super::now_secs()))
            }
            None => ("SOCS=CAI".to_string(), None),
        }
    }

    /// Follows the cookies a reply refreshed, and saves the jar when one changed.
    pub(super) fn ytm_take_cookies(&self, lines: &[String]) {
        if lines.is_empty() {
            return;
        }
        let changed = {
            let mut guard = self.ytm.auth.write();
            match guard.as_mut() {
                Some(auth) => lines.iter().fold(false, |c, l| auth.take_set_cookie(l) || c),
                None => false,
            }
        };
        if changed {
            if let (Some(file), Some(auth)) = (self.ytm.auth_file.read().clone(), self.ytm.auth.read().clone()) {
                let _ = auth.save(&file);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_cookies_skip_the_unsendable_ones() {
        let a = YtAuth::from_window_cookies(vec![
            ("SID".into(), "a".into()),
            ("SAPISID".into(), "b".into()),
            ("odd".into(), "has space; and semicolon".into()),
            ("bad name".into(), "x".into()),
        ])
        .unwrap();
        assert_eq!(a.header_value(), "SID=a; SAPISID=b");
        assert!(a.looks_signed_in());
    }

    #[test]
    fn sha1_matches_the_published_values() {
        assert_eq!(sha1_hex(b""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(sha1_hex(b"The quick brown fox jumps over the lazy dog"), "2fd4e1c67a2d28fced849ee1bb76e7391b93eb12");
        assert_eq!(sha1_hex(&[b'a'; 1000]), "291e9a6c66994949b57ba5e650361e98fc36b1ba", "more than one block");
    }

    fn jar() -> YtAuth {
        YtAuth::from_pairs(vec![
            ("SID".into(), "sid-value".into()),
            ("SAPISID".into(), "AbCdEf123/xyz".into()),
            ("__Secure-3PSID".into(), "three".into()),
        ])
        .unwrap()
    }

    #[test]
    fn a_request_is_signed_the_way_the_page_does() {
        let a = jar();
        assert!(a.looks_signed_in());
        assert_eq!(a.authorization(ORIGIN, 1_700_000_000).unwrap(), "SAPISIDHASH 1700000000_fb7e7344fffa0c8b6b093033a60a4d0b5176ba80");
        let only_secure = YtAuth::from_pairs(vec![("__Secure-3PAPISID".into(), "k".into()), ("__Secure-3PSID".into(), "s".into())]).unwrap();
        assert!(only_secure.looks_signed_in() && only_secure.authorization(ORIGIN, 5).is_some(), "the secure copies are enough");
        let signed_out = YtAuth::from_pairs(vec![("SOCS".into(), "CAI".into()), ("VISITOR_INFO1_LIVE".into(), "x".into())]).unwrap();
        assert!(!signed_out.looks_signed_in() && signed_out.authorization(ORIGIN, 5).is_none());
    }

    #[test]
    fn pasted_text_is_read_as_a_cookie_line_or_a_cookies_file_and_junk_is_refused() {
        let line = YtAuth::from_text("Cookie: SID=a; SAPISID=b/c; HSID=d").unwrap();
        assert_eq!(line.header_value(), "SID=a; SAPISID=b/c; HSID=d");
        let txt = "# Netscape HTTP Cookie File\n.youtube.com\tTRUE\t/\tTRUE\t1893456000\tSAPISID\tzzz\n#HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t0\tSID\tyyy\n";
        let file = YtAuth::from_text(txt).unwrap();
        assert_eq!((file.get("SAPISID"), file.get("SID")), (Some("zzz"), Some("yyy")));
        assert!(YtAuth::from_text("").is_err());
        assert!(YtAuth::from_text("just some words").is_err());
        assert!(YtAuth::from_text("a=b\r\nX-Injected: 1").is_err(), "a second header cannot ride along");
        assert!(YtAuth::from_pairs(vec![("bad name".into(), "x".into())]).is_err());
        assert!(YtAuth::from_pairs(vec![("a".into(), "x y".into())]).is_err());
        assert!(YtAuth::from_pairs(vec![("a".into(), "é".into())]).is_err());
        assert!(YtAuth::from_pairs(vec![("a".into(), "x".repeat(5000))]).is_err());
    }

    #[test]
    fn refreshed_cookies_are_followed_and_deletions_are_not() {
        let mut a = jar();
        assert!(a.take_set_cookie("SID=new-sid; Domain=.youtube.com; Path=/; Secure; HttpOnly"));
        assert_eq!(a.get("SID"), Some("new-sid"));
        assert!(!a.take_set_cookie("SID=new-sid; Path=/"), "same value, nothing changed");
        assert!(a.take_set_cookie("__Secure-3PSIDTS=ts1; Path=/; Secure"), "a rotating cookie may be new");
        assert!(!a.take_set_cookie("random=1; Path=/"), "unknown cookies are left out");
        assert!(!a.take_set_cookie("SID=gone; Max-Age=0; Path=/"), "a deletion is not followed");
        assert!(!a.take_set_cookie("SID=; Path=/") && a.get("SID") == Some("new-sid"));
        assert!(!a.take_set_cookie("SID=x\r\ny; Path=/"));
    }

    #[test]
    fn the_file_round_trips_and_damage_means_signed_out() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("account.bin");
        let a = jar();
        a.save(&p).unwrap();
        assert_eq!(YtAuth::load(&p), Some(a));
        assert!(std::fs::read(&p).unwrap().starts_with(b"RSA1"));
        std::fs::write(&p, b"RSA1garbage").unwrap();
        assert_eq!(YtAuth::load(&p), None, "damage is not an error, it is a signed-out state");
        std::fs::write(&p, b"nonsense").unwrap();
        assert_eq!(YtAuth::load(&p), None);
        assert_eq!(YtAuth::load(&d.path().join("missing")), None);
        assert_eq!(format!("{:?}", jar()), "YtAuth(3 cookies)", "values never reach a log");
    }

    #[test]
    fn the_account_is_read_from_the_menu_and_a_signed_out_menu_is_not_an_account() {
        let signed_in = json!({"actions": [{"openPopupAction": {"popup": {"multiPageMenuRenderer": {"header": {"activeAccountHeaderRenderer": {
            "accountName": {"runs": [{"text": "Mira Solano"}]},
            "channelHandle": {"runs": [{"text": "@mira"}]},
            "accountPhoto": {"thumbnails": [{"url": "https://yt3.ggpht.com/small=s48"}, {"url": "https://yt3.ggpht.com/big=s88"}]}}}}}}}]});
        assert_eq!(parse_account(&signed_in), Some(YtAccount { name: "Mira Solano".into(), handle: "@mira".into(), photo: "https://yt3.ggpht.com/big=s88".into() }));
        assert_eq!(parse_account(&json!({"actions": [{"openPopupAction": {"popup": {"multiPageMenuRenderer": {"sections": []}}}}]})), None);
        let plain = json!({"x": {"activeAccountHeaderRenderer": {"accountName": {"simpleText": "Someone"}, "accountPhoto": {"thumbnails": [{"url": "http://insecure/x"}]}}}});
        let a = parse_account(&plain).unwrap();
        assert_eq!((a.name.as_str(), a.photo.as_str()), ("Someone", ""), "only https pictures are kept");
    }
}
