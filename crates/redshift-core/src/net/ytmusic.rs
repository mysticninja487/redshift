//! YouTube Music: asking its web service for lists and pictures, and opening a song's audio.
//!
//! What is sent: ordinary HTTPS requests to `music.youtube.com` (searches, pages, "up next"), to
//! YouTube's picture servers, and to the audio servers (`*.googlevideo.com`) for the song being
//! played. The requests look like the ones the YouTube Music web page makes; no account, no
//! cookies from the person, nothing about the library. The address of a song's audio is found by
//! a separate program, yt-dlp (see [`super::ytdlp`]), which Redshift downloads and keeps up to date
//! itself only after the person has switched YouTube Music on.
//!
//! This is not an official YouTube API. It breaks YouTube's terms of service, it can stop working
//! whenever YouTube changes something, and the audio is lossy.

use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::time::Duration;

use parking_lot::{Condvar, Mutex, RwLock};
use serde_json::{json, Value};

use super::ytm_parse::{self, YtItem, YtPage, YtSection};
use super::{without_query, Net, RequestRecord, ServerBody};
use crate::error::{Error, Result};

pub const HOST: &str = "music.youtube.com";
const API: &str = "https://music.youtube.com/youtubei/v1";
/// The key the YouTube Music web page itself sends with every request.
const KEY: &str = "AIzaSyC9XL3ZjWddXya6X74dJoCTL-WEYFDNX30";
pub(super) const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:128.0) Gecko/20100101 Firefox/128.0";
/// The biggest page reply accepted.
const MAX_JSON: u64 = 12 * 1024 * 1024;
const MAX_IMAGE: u64 = 4 * 1024 * 1024;
/// Search filters of the web page ("songs", "videos", ...), as the page encodes them.
pub const FILTERS: [(&str, &str); 5] = [
    ("songs", "EgWKAQIIAWoMEA4QChADEAQQCRAF"),
    ("videos", "EgWKAQIQAWoMEA4QChADEAQQCRAF"),
    ("albums", "EgWKAQIYAWoMEA4QChADEAQQCRAF"),
    ("artists", "EgWKAQIgAWoMEA4QChADEAQQCRAF"),
    ("playlists", "Eg-KAQwIABAAGAAgACgBMABqChAEEAMQCRAFEAo%3D"),
];
/// How many resolutions of a stream address may run at once.
const RESOLVE_SLOTS: u32 = 2;
/// How many raw replies are kept for the "save a diagnostic" button.
const DEBUG_KEEP: u64 = 24;

/// Marks (in yt-dlp's folder) the version of Redshift whose own audio requests were refused.
const BLOCKED_MARK: &str = "direct-refused";
/// The same for addresses from Redshift's own song lookup (no yt-dlp).
const NATIVE_MARK: &str = "native-refused";
/// How long the own lookup stays off after trouble before it is tried again (a short while: every song
/// meanwhile takes yt-dlp, 6 to 19 s, so a long pause costs far more than another try).
const NATIVE_RETRY_SECS: u64 = 20;

/// What yt-dlp found out about a song's audio.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    pub url: String,
    /// Headers the audio server expects (a browser-like User-Agent and so on).
    pub headers: Vec<(String, String)>,
    pub ext: String,
    pub acodec: String,
    pub abr: Option<f64>,
    pub asr: Option<u32>,
    pub filesize: Option<u64>,
    pub duration: Option<f64>,
    /// Seconds since 1970 after which the address no longer works.
    pub expires: u64,
    /// How it was found, for the diagnostic file: no address values, only their shape.
    pub summary: Value,
    /// Seconds since 1970 when yt-dlp found it.
    pub at: u64,
    /// The address the page reports a listen to (from the song's own lookup), if it gave one.
    pub tracking: Option<String>,
}

#[derive(Default)]
pub(super) struct State {
    /// YouTube Music is switched on in Settings.
    pub on: AtomicBool,
    /// Tests point everything at a server on this computer.
    pub test_base: RwLock<Option<String>>,
    pub ytdlp: RwLock<Option<PathBuf>>,
    pub deno: RwLock<Option<PathBuf>>,
    /// Where yt-dlp may keep its own cache (the solved player scripts).
    pub cache_dir: RwLock<Option<PathBuf>>,
    pub resolved: Mutex<HashMap<String, Resolved>>,
    slots: Mutex<u32>,
    slots_free: Condvar,
    pub debug_dir: RwLock<Option<PathBuf>>,
    debug_n: AtomicU64,
    /// The audio server refused an address that was just found, so yt-dlp fetches the songs itself.
    pub blocked: AtomicBool,
    /// The audio server answers a range given in the address (`&range=a-b`), not one in a header.
    pub query_range: AtomicBool,
    /// The audio server answered Redshift's own request for a song, so songs are streamed, not saved.
    pub direct_works: AtomicBool,
    /// The first song's address is being tried (once per run), so nobody else tries it too.
    pub direct_check: AtomicBool,
    /// Redshift's own song lookup: 0 not tried yet, 1 works (songs start without yt-dlp), 2 not usable.
    pub native: AtomicU8,
    /// Songs in a row the audio server refused with new addresses; one odd song must not end the own lookup.
    pub native_strikes: AtomicU8,
    /// When the own lookup was last switched off (seconds), so it is tried again after a while.
    pub native_off_at: AtomicU64,
    /// The first block of songs that are about to be played (id -> bytes, whole size, content type), so a song starts without a wait.
    pub first_blocks: Mutex<std::collections::HashMap<String, (Vec<u8>, Option<u64>, String)>>,
    /// When the person last started a song (for the time from the click to the sound).
    pub clicked: Mutex<Option<std::time::Instant>>,
    /// Steps on the way from that click to the first sound.
    pub steps: Mutex<Vec<String>>,
    /// Whoever tries the own lookup first holds this, so the others wait for the answer.
    pub native_gate: Mutex<()>,
    /// The audio server wants the lookup client's own User-Agent rather than a browser's.
    pub native_client_ua: AtomicBool,
    /// The visitor id YouTube Music gave this run, sent with the song lookup too.
    pub visitor: RwLock<Option<String>>,
    /// The cookies of the signed-in account, if there is one (see `ytauth`).
    pub auth: RwLock<Option<super::ytauth::YtAuth>>,
    /// Where the account is kept on disk.
    pub auth_file: RwLock<Option<PathBuf>>,
    /// Who YouTube Music last said is signed in.
    pub account: Mutex<Option<super::ytauth::YtAccount>>,
    pub downloads: Mutex<HashMap<String, std::sync::Arc<Mutex<()>>>>,
    /// Songs yt-dlp is fetching (or has fetched) into the audio folder.
    pub fetches: Mutex<HashMap<String, std::sync::Arc<super::ytdlp::Fetch>>>,
}

/// Holds one of the resolution slots until dropped.
pub(super) struct Slot<'a>(&'a State);

impl State {
    pub(super) fn slot(&self) -> Slot<'_> {
        let mut n = self.slots.lock();
        while *n >= RESOLVE_SLOTS {
            self.slots_free.wait(&mut n);
        }
        *n += 1;
        Slot(self)
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        *self.0.slots.lock() -= 1;
        self.0.slots_free.notify_one();
    }
}

/// `1.YYYYMMDD.01.00`, the way the web page numbers its version (today's date).
fn client_version() -> String {
    let days = super::now_secs() / 86400;
    // Civil date from days since 1970 (Howard Hinnant's algorithm).
    let z = days as i64 + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("1.{y:04}{m:02}{d:02}.01.00")
}

fn context() -> Value {
    json!({"client": {"clientName": "WEB_REMIX", "clientVersion": client_version(), "hl": "en"}, "user": {}})
}

/// Which kind of address a request is for; each has its own list of places it may go.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    Api,
    /// The song lookup's own call (see `ytnative.rs`).
    Player,
    Image,
    Audio,
    /// The page's playback report (what makes a song show in the person's history).
    Tracking,
}

impl Net {
    pub fn set_ytmusic_on(&self, on: bool) {
        self.ytm.on.store(on, Ordering::Relaxed);
    }

    pub fn ytmusic_on(&self) -> bool {
        self.ytm.on.load(Ordering::Relaxed)
    }

    /// Where yt-dlp and Deno are, and where yt-dlp may keep its cache.
    pub fn set_ytmusic_tools(&self, ytdlp: Option<PathBuf>, deno: Option<PathBuf>, cache: Option<PathBuf>) {
        *self.ytm.ytdlp.write() = ytdlp;
        *self.ytm.deno.write() = deno;
        *self.ytm.cache_dir.write() = cache;
        self.ytm.resolved.lock().clear();
        // The audio server refused Redshift's own requests on an earlier run of this very version: do not ask again.
        let known = self.ytm.cache_dir.read().as_ref().and_then(|c| std::fs::read_to_string(c.join(BLOCKED_MARK)).ok()).is_some_and(|v| v.trim() == env!("CARGO_PKG_VERSION"));
        self.ytm.blocked.store(known, Ordering::Relaxed);
        // The own lookup is asked again on every run (an earlier "no" must not keep it off for good).
        if let Some(c) = self.ytm.cache_dir.read().as_ref() {
            let _ = std::fs::remove_file(c.join(NATIVE_MARK));
        }
        self.ytm.native.store(0, Ordering::Release);
        self.ytm.native_off_at.store(0, Ordering::Relaxed);
        self.ytm.native_strikes.store(0, Ordering::Relaxed);
        self.ytm.direct_works.store(false, Ordering::Relaxed);
        self.ytm.direct_check.store(false, Ordering::Relaxed);
    }

    /// Remembers (for this version of Redshift) that the audio server refuses its own requests.
    fn ytm_remember_blocked(&self) {
        self.ytm.blocked.store(true, Ordering::Relaxed);
        if let Some(c) = self.ytm.cache_dir.read().clone() {
            let _ = std::fs::create_dir_all(&c);
            let _ = std::fs::write(c.join(BLOCKED_MARK), env!("CARGO_PKG_VERSION"));
        }
    }

    /// Writes a line to the request log (so a diagnostic shows what happened) without sending anything.
    pub fn ytm_note(&self, text: &str) {
        self.record_ytm_public(text, "https://music.youtube.com/", None, None);
    }

    /// Switches the own song lookup off for a while (yt-dlp does the songs); it is tried again after a few minutes.
    pub(super) fn ytm_native_off(&self) {
        self.ytm.native_off_at.store(super::now_secs(), Ordering::Relaxed);
        self.ytm.native.store(2, Ordering::Release);
    }

    /// After a few minutes of being switched off the own lookup gets another try (the network may have been busy).
    pub(super) fn ytm_native_retry_due(&self) -> bool {
        if self.ytm.native.load(Ordering::Acquire) != 2 {
            return false;
        }
        let off = self.ytm.native_off_at.load(Ordering::Relaxed);
        let due = off != 0 && super::now_secs().saturating_sub(off) >= NATIVE_RETRY_SECS && self.ytm.native.compare_exchange(2, 0, Ordering::AcqRel, Ordering::Acquire).is_ok();
        if due {
            self.record_ytm_public("YouTube Music: trying the own song lookup again", "https://www.youtube.com/", None, None);
        }
        due
    }

    /// Asks the audio server directly again (the person pressed the test button, or yt-dlp was updated).
    /// The person just started a song: remember when, to say in the log how long it took to start.
    pub fn ytm_mark_click(&self) {
        self.ytm.steps.lock().clear();
        *self.ytm.clicked.lock() = Some(std::time::Instant::now());
    }

    /// A step on the way from the click to the first sound ("the player began opening it", "its address was ready"),
    /// with the time since the click, so the log says where the seconds went. Only the first few of a click are kept.
    pub(super) fn ytm_step(&self, what: &str) {
        let Some(t) = *self.ytm.clicked.lock() else { return };
        let mut steps = self.ytm.steps.lock();
        if steps.len() < 6 {
            steps.push(format!("{what} {:.1} s", t.elapsed().as_secs_f32()));
        }
    }

    /// A song started: writes how long it took after the click (once per click), and the steps on the way.
    pub fn ytm_report_start(&self) {
        if let Some(t) = self.ytm.clicked.lock().take() {
            let steps = std::mem::take(&mut *self.ytm.steps.lock());
            if t.elapsed().as_secs() < 30 {
                let detail = if steps.is_empty() { String::new() } else { format!(" ({})", steps.join(", ")) };
                self.record_ytm_public(&format!("YouTube Music: the song started {:.1} s after the click{detail}", t.elapsed().as_secs_f32()), "https://music.youtube.com/", None, None);
            }
        }
    }

    pub fn ytm_forget_blocked(&self) {
        self.ytm.blocked.store(false, Ordering::Relaxed);
        self.ytm.direct_works.store(false, Ordering::Relaxed);
        self.ytm.direct_check.store(false, Ordering::Relaxed);
        self.ytm.native.store(0, Ordering::Release);
        self.ytm.native_off_at.store(0, Ordering::Relaxed);
        self.ytm.native_strikes.store(0, Ordering::Relaxed);
        self.ytm.first_blocks.lock().clear();
        if let Some(c) = self.ytm.cache_dir.read().clone() {
            let _ = std::fs::remove_file(c.join(NATIVE_MARK));
            let _ = std::fs::remove_file(c.join(BLOCKED_MARK));
        }
    }

    /// Keeps the raw replies of the last requests in this folder (for the diagnostic button).
    pub fn set_ytmusic_debug_dir(&self, dir: Option<PathBuf>) {
        *self.ytm.debug_dir.write() = dir;
    }

    /// Pretends the address found for `id` is `secs` old. Never called by the app.
    #[doc(hidden)]
    pub fn ytm_age_resolved_for_tests(&self, id: &str, secs: u64) {
        if let Some(r) = self.ytm.resolved.lock().get_mut(id) {
            r.at = r.at.saturating_sub(secs);
        }
    }

    /// Behaves as if the audio server had already answered Redshift, so songs are streamed. Never called by the app.
    #[doc(hidden)]
    pub fn ytm_set_tracking_for_tests(&self, id: &str, url: &str) {
        let r = Resolved { url: String::new(), headers: vec![], ext: String::new(), acodec: String::new(), abr: None, asr: None, filesize: None, duration: None, expires: u64::MAX, summary: Value::Null, at: 0, tracking: Some(url.to_string()) };
        self.ytm.resolved.lock().insert(id.to_string(), r);
    }

    pub fn ytm_assume_direct_for_tests(&self) {
        self.ytm.direct_works.store(true, Ordering::Relaxed);
        self.ytm.direct_check.store(true, Ordering::Relaxed);
        self.ytm.native.store(2, Ordering::Release);
    }

    /// Points every YouTube Music request at a server on this computer. Never called by the app.
    #[doc(hidden)]
    pub fn set_ytmusic_base_for_tests(&self, base: &str) {
        *self.ytm.test_base.write() = Some(base.trim_end_matches('/').to_string());
        self.allow_local.store(true, Ordering::Relaxed);
    }

    fn ytm_api(&self) -> String {
        self.ytm.test_base.read().clone().map(|b| format!("{b}/youtubei/v1")).unwrap_or_else(|| API.to_string())
    }

    pub(super) fn require_ytm(&self) -> Result<()> {
        if !self.enabled() {
            return Err(Error::Offline);
        }
        if !self.ytmusic_on() {
            return Err(Error::Network("YouTube Music is switched off (Settings > Online > YouTube Music)".into()));
        }
        Ok(())
    }

    /// Only YouTube's own servers for each kind of request, over https.
    pub(super) fn check_ytm_url(&self, url: &str, kind: Kind) -> Result<()> {
        let uri: ureq::http::Uri = url.parse().map_err(|_| Error::Network("not a valid address".into()))?;
        let host = uri.host().unwrap_or("").to_ascii_lowercase();
        if uri.scheme_str() == Some("https") {
            let ok = match kind {
                Kind::Api => host == HOST,
                Kind::Player => host == super::ytnative::PLAYER_HOST && uri.path() == "/youtubei/v1/player",
                Kind::Image => host.ends_with(".googleusercontent.com") || host.ends_with(".ggpht.com") || host == "i.ytimg.com" || host.ends_with(".ytimg.com"),
                Kind::Audio => host.ends_with(".googlevideo.com"),
                Kind::Tracking => host == "s.youtube.com" && uri.path().starts_with("/api/stats/"),
            };
            if ok {
                return Ok(());
            }
        }
        if let Some(base) = self.ytm.test_base.read().as_ref() {
            if let Ok(b) = base.parse::<ureq::http::Uri>() {
                if b.authority() == uri.authority() && b.scheme() == uri.scheme() {
                    return Ok(());
                }
            }
        }
        Err(Error::Network("that address is not one of YouTube's".into()))
    }

    fn record_ytm(&self, purpose: &str, url: &str, status: Option<u16>, bytes: usize, error: Option<String>) {
        let url = without_query(url);
        let host = url.split("://").nth(1).and_then(|r| r.split('/').next()).unwrap_or("").to_string();
        let mut log = self.log.lock();
        if log.len() >= super::LOG_LEN {
            log.pop_front();
        }
        log.push_back(RequestRecord { time: super::now_secs(), purpose: purpose.to_string(), host, url, status, bytes, cached: false, error });
    }

    /// Keeps the result of the audio check for the diagnostic file.
    pub fn ytm_save_probe(&self, report: &Value) {
        self.save_debug("probe", &json!({"id": report.get("id")}), 200, &serde_json::to_string(report).unwrap_or_default());
    }

    pub(super) fn save_debug(&self, endpoint: &str, request: &Value, status: u16, body: &str) {
        let Some(dir) = self.ytm.debug_dir.read().clone() else { return };
        let n = self.ytm.debug_n.fetch_add(1, Ordering::Relaxed);
        if std::fs::create_dir_all(&dir).is_err() {
            return;
        }
        let name = format!("{:04}-{}.json", n % DEBUG_KEEP, endpoint.replace('/', "_"));
        let doc = json!({"endpoint": endpoint, "request": request, "status": status, "time": super::now_secs(), "response": serde_json::from_str::<Value>(body).unwrap_or(Value::String(body.chars().take(2000).collect()))});
        let _ = std::fs::write(dir.join(name), serde_json::to_vec_pretty(&doc).unwrap_or_default());
    }

    /// One call to the web service. `what` is the plain-words purpose shown in the request log.
    pub(super) fn ytm_post(&self, endpoint: &str, mut body: Value, query: &str, what: &str) -> Result<Value> {
        self.require_ytm()?;
        body["context"] = context();
        let url = format!("{}/{endpoint}?{query}prettyPrint=false&key={KEY}", self.ytm_api());
        let payload = serde_json::to_string(&body).map_err(|e| Error::Network(e.to_string()))?;
        let mut last = Error::Network("no answer".into());
        for attempt in 0..2 {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(1200));
            }
            self.check_ytm_url(&url, Kind::Api)?;
            // Signed in: the account's cookies and the page's request signature; otherwise the plain consent cookie.
            let (cookie, authorization) = self.ytm_credentials();
            let mut req = self
                .agent
                .post(&url)
                .header("User-Agent", USER_AGENT)
                .header("Accept", "*/*")
                .header("Accept-Language", "en-US,en;q=0.5")
                .header("Content-Type", "application/json")
                .header("Origin", "https://music.youtube.com")
                .header("Referer", "https://music.youtube.com/")
                .header("Cookie", cookie.as_str())
                .header("X-Goog-AuthUser", "0");
            if let Some(a) = authorization.as_deref() {
                req = req.header("Authorization", a).header("X-Origin", "https://music.youtube.com");
            }
            let sent = req.send(payload.as_str());
            let mut resp = match sent {
                Ok(r) => r,
                Err(e) => {
                    self.record_ytm(what, &url, None, 0, Some(e.to_string()));
                    last = Error::Network(format!("could not reach YouTube Music: {e}"));
                    continue;
                }
            };
            let status = resp.status().as_u16();
            let refreshed: Vec<String> = resp.headers().get_all("set-cookie").iter().filter_map(|v| v.to_str().ok()).map(str::to_string).collect();
            self.ytm_take_cookies(&refreshed);
            let text = resp.body_mut().with_config().limit(MAX_JSON).lossy_utf8(true).read_to_string().map_err(|e| Error::Network(e.to_string()));
            let text = match text {
                Ok(t) => t,
                Err(e) => {
                    self.record_ytm(what, &url, Some(status), 0, Some(e.to_string()));
                    last = e;
                    continue;
                }
            };
            self.record_ytm(what, &url, Some(status), text.len(), None);
            self.save_debug(endpoint, &body, status, &text);
            match status {
                200 => {
                    let v: Value = serde_json::from_str(&text).map_err(|_| Error::Network("YouTube Music sent something that is not a list".into()))?;
                    if self.ytm.visitor.read().is_none() {
                        if let Some(vd) = v["responseContext"]["visitorData"].as_str().filter(|s| !s.is_empty() && s.len() < 400) {
                            *self.ytm.visitor.write() = Some(vd.to_string());
                        }
                    }
                    return Ok(v);
                }
                429 | 500 | 502 | 503 | 504 => last = Error::Network(format!("YouTube Music is busy ({status}); try again in a moment")),
                400 => return Err(Error::Network("YouTube Music did not accept that request (400). Redshift may need an update".into())),
                403 => return Err(Error::Network("YouTube Music refused the request (403). It may be limiting this connection".into())),
                s => return Err(Error::Network(format!("YouTube Music answered {s}"))),
            }
        }
        Err(last)
    }

    /// Search. `filter` is one of [`FILTERS`]' names, or `None` for everything.
    pub fn ytm_search(&self, query: &str, filter: Option<&str>) -> Result<YtPage> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(YtPage::default());
        }
        let mut body = json!({"query": q});
        if let Some(p) = filter.and_then(|f| FILTERS.iter().find(|(n, _)| *n == f)).map(|(_, p)| *p) {
            body["params"] = json!(p.replace("%3D", "="));
        }
        let reply = self.ytm_post("search", body, "", &format!("YouTube Music: search \"{q}\""))?;
        Ok(tag_page(ytm_parse::parse_page(&reply), 's'))
    }

    /// A page by its browse id: Home (`FEmusic_home`), Explore, an album (`MPREb_...`), an artist
    /// (`UC...`) or a playlist (`VL...`, added if missing for a bare playlist id).
    pub fn ytm_browse(&self, id: &str, params: Option<&str>) -> Result<YtPage> {
        let id = if (id.starts_with("PL") || id.starts_with("RD") || id.starts_with("OLAK") || id.starts_with("LM")) && !id.starts_with("VL") { format!("VL{id}") } else { id.to_string() };
        if id.is_empty() || id.len() > 80 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
            return Err(Error::Network("not a YouTube Music page".into()));
        }
        let mut body = json!({"browseId": id});
        if let Some(p) = params.filter(|p| !p.is_empty()) {
            if p.len() > 300 || !p.bytes().all(|b| b.is_ascii_graphic()) {
                return Err(Error::Network("not a YouTube Music page".into()));
            }
            body["params"] = json!(p);
        }
        let reply = self.ytm_post("browse", body, "", &format!("YouTube Music: page {id}"))?;
        Ok(tag_page(ytm_parse::parse_page(&reply), 'b'))
    }

    /// The next part of a list, from a token a page or section handed out.
    pub fn ytm_continue(&self, token: &str) -> Result<(Vec<YtSection>, Option<String>)> {
        let (endpoint, t) = match token.split_once(':') {
            Some(("s", t)) => ("search", t),
            Some(("b", t)) => ("browse", t),
            _ => return Err(Error::Network("not a continuation".into())),
        };
        if t.is_empty() || t.len() > 4000 || !t.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(Error::Network("not a continuation".into()));
        }
        let enc = super::encode_query(t);
        let reply = self.ytm_post(endpoint, json!({}), &format!("ctoken={enc}&continuation={enc}&type=next&"), "YouTube Music: more")?;
        let (sections, next) = ytm_parse::parse_sections(&reply);
        let prefix = if endpoint == "search" { 's' } else { 'b' };
        Ok((sections, next.map(|n| format!("{prefix}:{n}"))))
    }

    /// The queue that follows a song (its radio), or the songs of an album or playlist queue.
    pub fn ytm_watch(&self, video_id: Option<&str>, playlist_id: Option<&str>, radio: bool) -> Result<WatchQueue> {
        let mut body = json!({"enablePersistentPlaylistPanel": true, "isAudioOnly": true, "tunerSettingValue": "AUTOMIX_SETTING_NORMAL"});
        match (video_id, playlist_id) {
            (Some(v), p) => {
                if !crate::util::valid_video_id(v) {
                    return Err(Error::Network("not a YouTube Music song".into()));
                }
                body["videoId"] = json!(v);
                let pl = match p {
                    Some(p) if !p.is_empty() => p.to_string(),
                    _ if radio => format!("RDAMVM{v}"),
                    _ => String::new(),
                };
                if !pl.is_empty() {
                    body["playlistId"] = json!(pl);
                }
                if radio {
                    body["params"] = json!("wAEB");
                }
            }
            (None, Some(p)) if !p.is_empty() => {
                body["playlistId"] = json!(p);
            }
            _ => return Err(Error::Network("nothing to play".into())),
        }
        let reply = self.ytm_post("next", body, "", "YouTube Music: up next")?;
        Ok(WatchQueue { items: ytm_parse::parse_watch(&reply), lyrics_id: ytm_parse::lyrics_browse_id(&reply) })
    }

    /// The plain lyrics YouTube Music shows for a song, if it has any.
    pub fn ytm_lyrics(&self, video_id: &str) -> Result<Option<String>> {
        let q = self.ytm_watch(Some(video_id), None, false)?;
        let Some(id) = q.lyrics_id else { return Ok(None) };
        let reply = self.ytm_post("browse", json!({"browseId": id}), "", "YouTube Music: lyrics")?;
        Ok(ytm_parse::parse_lyrics(&reply))
    }

    /// A picture from YouTube's picture servers.
    pub fn ytm_image(&self, url: &str, px: u32) -> Result<Vec<u8>> {
        self.require_ytm()?;
        let url = ytm_parse::sized(url, px);
        self.check_ytm_url(&url, Kind::Image)?;
        let resp = self.stream_agent.get(&url).config().timeout_recv_response(Some(Duration::from_secs(12))).build().header("User-Agent", USER_AGENT).header("Accept", "image/*").call();
        let resp = match resp {
            Ok(r) => r,
            Err(e) => {
                self.record_ytm("YouTube Music: picture", &url, None, 0, Some(e.to_string()));
                return Err(Error::Network(e.to_string()));
            }
        };
        let status = resp.status().as_u16();
        let mut out = Vec::new();
        let read = resp.into_body().into_with_config().limit(MAX_IMAGE).reader().take(MAX_IMAGE).read_to_end(&mut out);
        self.record_ytm("YouTube Music: picture", &url, Some(status), out.len(), read.as_ref().err().map(|e| e.to_string()));
        if status != 200 || read.is_err() || out.is_empty() {
            return Err(Error::Network("YouTube has no picture for that".into()));
        }
        Ok(out)
    }

    /// Opens a song's audio (or the bytes `range`).
    ///
    /// Until it is known that the audio server answers Redshift itself, a song is fetched by one yt-dlp
    /// run that saves it while it plays; that same run's answer is what the server is first tried with
    /// (see [`Net::ytm_check_direct`]), so asking costs no extra run. When the server does answer,
    /// later songs are only looked up and streamed, with nothing saved.
    pub fn ytm_stream_open(&self, id: &str, range: Option<(u64, u64)>, log: bool) -> Result<ServerBody> {
        self.require_ytm()?;
        if range.map_or(true, |(a, _)| a == 0) {
            self.ytm_step("player opens it at");
        }
        // Redshift's own one-request lookup first: about a second, with yt-dlp only as the fallback.
        if let Some(body) = self.ytm_open_native(id, range, log)? {
            if range.map_or(true, |(a, _)| a == 0) {
                self.ytm_step("first bytes at");
            }
            return Ok(body);
        }
        if !self.ytm.blocked.load(Ordering::Relaxed) && self.ytm.direct_works.load(Ordering::Relaxed) {
            if let Some(body) = self.ytm_open_direct(id, range, log)? {
                return Ok(body);
            }
        }
        self.ytm_file_body(id, range)
    }

    /// Streams the song from the audio server with an address from yt-dlp. `None` when the server
    /// refuses it: then it is remembered, and the song comes from a yt-dlp download instead.
    fn ytm_open_direct(&self, id: &str, range: Option<(u64, u64)>, log: bool) -> Result<Option<ServerBody>> {
        let mut fresh = false;
        loop {
            let r = self.ytm_resolve(id, fresh)?;
            let by_query = self.ytm.query_range.load(Ordering::Relaxed);
            let mut body = self.ytm_open_audio(&r, range, log, by_query)?;
            if !by_query && matches!(body.status, 401 | 403) {
                // Some addresses only answer when the range is in the address itself: try that once.
                let second = self.ytm_open_audio(&r, range, log, true)?;
                if matches!(second.status, 200 | 206) {
                    self.ytm.query_range.store(true, Ordering::Relaxed);
                    return Ok(Some(second));
                }
            }
            if !matches!(body.status, 401 | 403 | 404 | 410) {
                return Ok(Some(body));
            }
            // Remember what the server said, so a bug report shows why.
            let mut text = Vec::new();
            let _ = Read::read_to_end(&mut Read::take(&mut body.reader, 400), &mut text);
            self.save_debug("audio", &json!({"found": r.summary, "range": range.map(|(a, b)| format!("{a}-{b}"))}), body.status, &String::from_utf8_lossy(&text));
            self.ytm.resolved.lock().remove(id);
            // An address that is days old may simply have expired: ask once more. One that was
            // found a moment ago and refused is the server saying no to Redshift itself.
            let just_found = super::now_secs().saturating_sub(r.at) < 90;
            if !fresh && !just_found {
                fresh = true;
                continue;
            }
            if matches!(body.status, 401 | 403) {
                self.ytm.direct_works.store(false, Ordering::Relaxed);
                self.ytm_remember_blocked();
                return Ok(None);
            }
            return Ok(Some(body));
        }
    }

    /// Tries the address yt-dlp found for a song, once per run of Redshift. If the audio server
    /// answers, later songs are streamed; if it refuses, that is remembered. Runs beside the wait for
    /// the song's own first bytes, so it costs no time.
    fn ytm_check_direct(&self, id: &str, r: &Resolved) {
        let st = &self.ytm;
        if st.blocked.load(Ordering::Relaxed) || st.direct_works.load(Ordering::Relaxed) || st.direct_check.swap(true, Ordering::AcqRel) {
            return;
        }
        let mut query = st.query_range.load(Ordering::Relaxed);
        let mut last = None;
        for _ in 0..2 {
            match self.ytm_open_audio(r, Some((0, 1023)), false, query) {
                Ok(mut b) if matches!(b.status, 200 | 206) => {
                    // Read a little: an empty answer is as good as a refusal.
                    let mut buf = Vec::new();
                    let _ = Read::read_to_end(&mut Read::take(&mut b.reader, 1024), &mut buf);
                    if !buf.is_empty() {
                        st.query_range.store(query, Ordering::Relaxed);
                        st.resolved.lock().insert(id.to_string(), r.clone());
                        st.direct_works.store(true, Ordering::Relaxed);
                        self.record_ytm_public("YouTube Music: the audio server answers Redshift (later songs are streamed)", "https://music.youtube.com/", Some(b.status), None);
                        return;
                    }
                    last = Some(b.status);
                }
                Ok(mut b) => {
                    let mut text = Vec::new();
                    let _ = Read::read_to_end(&mut Read::take(&mut b.reader, 400), &mut text);
                    self.save_debug("audio", &json!({"found": r.summary, "range": "0-1023", "in_address": query}), b.status, &String::from_utf8_lossy(&text));
                    last = Some(b.status);
                }
                Err(_) => {
                    // Not an answer from the server (the network failed): look again with the next song.
                    st.direct_check.store(false, Ordering::Release);
                    return;
                }
            }
            query = !query;
        }
        self.record_ytm_public(&format!("YouTube Music: the audio server refuses Redshift ({}); songs are fetched by yt-dlp", last.map_or("no answer".to_string(), |s| s.to_string())), "https://music.youtube.com/", last, None);
        self.ytm_remember_blocked();
    }

    /// Answers a request for a range of the song from the file yt-dlp is fetching. The part asked for
    /// is waited for, so a song starts as soon as its first bytes are in and plays while the rest arrives.
    fn ytm_file_body(&self, id: &str, range: Option<(u64, u64)>) -> Result<ServerBody> {
        let content_type = "audio/mp4".to_string();
        let fetch = self.ytm_fetch(id)?;
        let unknown = !self.ytm.blocked.load(Ordering::Relaxed) && !self.ytm.direct_works.load(Ordering::Relaxed);
        let found = if unknown { fetch.resolved() } else { None };
        // While the song's first bytes are awaited, see whether the audio server would have answered Redshift.
        std::thread::scope(|sc| {
            if let Some(r) = &found {
                sc.spawn(move || self.ytm_check_direct(id, r));
            }
            self.ytm_serve_file(id, range, &fetch, content_type)
        })
    }

    fn ytm_serve_file(&self, id: &str, range: Option<(u64, u64)>, fetch: &std::sync::Arc<super::ytdlp::Fetch>, content_type: String) -> Result<ServerBody> {
        use std::io::{Seek, SeekFrom};
        let total = fetch.total()?;
        let (a, b) = range.unwrap_or((0, total.saturating_sub(1)));
        if a >= total {
            return Ok(ServerBody { status: 416, content_type, total: Some(total), reader: Box::new(std::io::empty()) });
        }
        let b = b.min(total - 1);
        let waited = fetch.wait_for(b + 1);
        if let Err(e) = &waited {
            self.ytm_note_fetch_failure(id, fetch);
            return Err(Error::Network(e.to_string()));
        }
        fetch.note_finished(|secs| self.record_ytm_public(&format!("YouTube Music: song (fetched by yt-dlp, {secs:.1} s in all)"), &format!("https://music.youtube.com/watch?v={id}"), Some(200), None));
        let path = fetch.path();
        let mut f = std::fs::File::open(&path).map_err(|e| Error::Network(format!("could not open the saved song: {e}")))?;
        let len = f.metadata().map_err(|e| Error::Network(e.to_string()))?.len();
        // The finished file is the truth about the size (the first guess may have been a little off).
        let total = if fetch.is_done() { len } else { total };
        if a >= len {
            return Ok(ServerBody { status: 416, content_type, total: Some(total), reader: Box::new(std::io::empty()) });
        }
        let take = b.min(len - 1) - a + 1;
        f.seek(SeekFrom::Start(a)).map_err(|e| Error::Network(e.to_string()))?;
        let status = if range.is_some() { 206 } else { 200 };
        if take <= 8 << 20 {
            // A small piece is read now, so no file stays open while yt-dlp renames it.
            let mut buf = Vec::with_capacity(take as usize);
            Read::take(&mut f, take).read_to_end(&mut buf).map_err(|e| Error::Network(e.to_string()))?;
            return Ok(ServerBody { status, content_type, total: Some(total), reader: Box::new(std::io::Cursor::new(buf)) });
        }
        Ok(ServerBody { status, content_type, total: Some(total), reader: Box::new(Read::take(f, take)) })
    }

    pub(super) fn ytm_open_audio(&self, r: &Resolved, range: Option<(u64, u64)>, log: bool, query_range: bool) -> Result<ServerBody> {
        let mut current = r.url.clone();
        let by_query = query_range && range.is_some();
        if let (true, Some((a, b))) = (by_query, range) {
            current = format!("{current}&range={a}-{b}");
        }
        let mut redirects = 0;
        let started = std::time::Instant::now();
        let result = (|| -> Result<ServerBody> {
            loop {
                self.check_ytm_url(&current, Kind::Audio)?;
                let mut req = self.stream_agent.get(&current).config().timeout_recv_response(Some(Duration::from_secs(15))).ip_family(ureq::config::IpFamily::Ipv4Only).build();
                let mut has_ua = false;
                for (k, v) in &r.headers {
                    let kl = k.to_ascii_lowercase();
                    // Only what the audio server needs: never a cookie, never a range of yt-dlp's own.
                    if matches!(kl.as_str(), "user-agent" | "accept-language" | "referer" | "origin") {
                        has_ua |= kl == "user-agent";
                        req = req.header(k.as_str(), v.as_str());
                    }
                }
                if !has_ua {
                    req = req.header("User-Agent", USER_AGENT);
                }
                req = req.header("Accept", "*/*");
                if by_query {
                    // As the YouTube Music page asks: the range is in the address, and the page is the origin.
                    req = req.header("Origin", "https://music.youtube.com").header("Referer", "https://music.youtube.com/");
                } else if let Some((a, b)) = range {
                    req = req.header("Range", &format!("bytes={a}-{b}"));
                }
                let resp = req.call().map_err(|e| Error::Network(e.to_string()))?;
                let status = resp.status().as_u16();
                if matches!(status, 301 | 302 | 303 | 307 | 308) && redirects < 4 {
                    let loc = resp.headers().get("location").and_then(|v| v.to_str().ok()).map(str::to_string).ok_or_else(|| Error::Network("redirect without a target".into()))?;
                    current = super::absolute_location(&current, &loc);
                    redirects += 1;
                    continue;
                }
                let header = |name: &str| resp.headers().get(name).and_then(|v| v.to_str().ok()).map(|v| v.trim().to_string());
                let content_type = header("content-type").unwrap_or_default().split(';').next().unwrap_or("").trim().to_ascii_lowercase();
                // A range given in the address is answered with a plain 200 whose Content-Length is just
                // that range, so it says nothing about the song's size (the song would look one block long).
                let total = header("content-range")
                    .and_then(|v| v.rsplit('/').next().and_then(|n| n.trim().parse::<u64>().ok()))
                    .or_else(|| if status == 200 && !by_query { header("content-length").and_then(|n| n.parse().ok()) } else { None })
                    .or(r.filesize.filter(|_| status == 200 || status == 206))
                    .or_else(|| current.split_once('?').and_then(|(_, q)| q.split('&').find_map(|kv| kv.strip_prefix("clen=")?.parse().ok())).filter(|_| status == 200 || status == 206));
                let reader = resp.into_body().into_with_config().limit(u64::MAX).reader();
                // A range given in the address comes back as a plain 200 holding just that range.
                let status = if by_query && status == 200 { 206 } else { status };
                return Ok(ServerBody { status, content_type, total, reader: Box::new(reader) });
            }
        })();
        match &result {
            Ok(b) if log => self.record_ytm(&format!("YouTube Music: song ({:.1} s to the first sound)", started.elapsed().as_secs_f32()), &r.url, Some(b.status), 0, None),
            Err(e) if log => self.record_ytm(&format!("YouTube Music: song ({:.1} s)", started.elapsed().as_secs_f32()), &r.url, None, 0, Some(e.to_string())),
            _ => {}
        }
        result
    }
}

/// An "up next" queue.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct WatchQueue {
    pub items: Vec<YtItem>,
    pub lyrics_id: Option<String>,
}

/// Marks every continuation token with the call it belongs to, so it can be sent back to it.
fn tag_page(mut page: YtPage, prefix: char) -> YtPage {
    let tag = |t: String| format!("{prefix}:{t}");
    page.continuation = page.continuation.take().map(tag);
    for s in &mut page.sections {
        s.continuation = s.continuation.take().map(|t| format!("{prefix}:{t}"));
    }
    page
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_client_version_is_todays_date() {
        let v = client_version();
        assert!(v.starts_with("1.20") && v.ends_with(".01.00") && v.len() == 16, "{v}");
    }

    #[test]
    fn only_the_right_servers_for_each_kind() {
        let d = tempfile::tempdir().unwrap();
        let n = Net::new(d.path(), "t", &[]);
        assert!(n.check_ytm_url("https://music.youtube.com/youtubei/v1/search", Kind::Api).is_ok());
        assert!(n.check_ytm_url("https://www.youtube.com/youtubei/v1/search", Kind::Api).is_err());
        assert!(n.check_ytm_url("https://www.youtube.com/youtubei/v1/player?prettyPrint=false", Kind::Player).is_ok());
        assert!(n.check_ytm_url("https://www.youtube.com/youtubei/v1/search", Kind::Player).is_err(), "only the song lookup may go there");
        assert!(n.check_ytm_url("https://music.youtube.com/youtubei/v1/player", Kind::Player).is_err());
        assert!(n.check_ytm_url("https://lh3.googleusercontent.com/x=w100", Kind::Image).is_ok());
        assert!(n.check_ytm_url("https://i.ytimg.com/vi/x/hq.jpg", Kind::Image).is_ok());
        assert!(n.check_ytm_url("https://evil.example/x.jpg", Kind::Image).is_err());
        assert!(n.check_ytm_url("https://rr1---sn-abc.googlevideo.com/videoplayback?x=1", Kind::Audio).is_ok());
        assert!(n.check_ytm_url("https://googlevideo.com.evil.example/videoplayback", Kind::Audio).is_err());
        assert!(n.check_ytm_url("http://rr1---sn-abc.googlevideo.com/videoplayback", Kind::Audio).is_err(), "https only");
        assert!(n.check_ytm_url("https://music.youtube.com/", Kind::Audio).is_err(), "each kind has its own servers");
        assert!(n.check_ytm_url("https://s.youtube.com/api/stats/playback?docid=x", Kind::Tracking).is_ok());
        assert!(n.check_ytm_url("https://s.youtube.com/other", Kind::Tracking).is_err() && n.check_ytm_url("https://evil.example/api/stats/playback", Kind::Tracking).is_err());
    }

    #[test]
    fn nothing_is_sent_while_off() {
        let d = tempfile::tempdir().unwrap();
        let n = Net::new(d.path(), "t", &[]);
        assert!(matches!(n.ytm_search("x", None), Err(Error::Offline)));
        n.set_enabled(true);
        let e = n.ytm_search("x", None).unwrap_err().to_string();
        assert!(e.contains("switched off"), "{e}");
        assert!(n.log().is_empty());
    }

    const SEARCH_REPLY: &str = r#"{"contents": {"x": [
        {"musicShelfRenderer": {"title": {"runs": [{"text": "Songs"}]}, "contents": [
            {"musicResponsiveListItemRenderer": {"playlistItemData": {"videoId": "dQw4w9WgXcQ"},
             "flexColumns": [
               {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Never Gonna Give You Up"}]}}},
               {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Song"}, {"text": " • "}, {"text": "Rick Astley"}, {"text": " • "}, {"text": "3:33"}]}}}]}}],
         "continuations": [{"nextContinuationData": {"continuation": "NEXT1"}}]}}]}}"#;

    fn net_for(server: &super::super::testserver::Server, dir: &std::path::Path) -> Net {
        let n = Net::new(dir.join("cache"), "t", &[]);
        n.set_enabled(true);
        n.set_ytmusic_on(true);
        n.set_ytmusic_base_for_tests(&server.base);
        n
    }

    #[test]
    fn a_search_sends_the_page_style_request_and_parses_the_answer() {
        use super::super::testserver::*;
        let d = tempfile::tempdir().unwrap();
        let s = start(vec![reply(200, SEARCH_REPLY)]);
        let n = net_for(&s, d.path());
        n.set_ytmusic_debug_dir(Some(d.path().join("debug")));
        let page = n.ytm_search("rick astley", Some("songs")).unwrap();
        assert_eq!(page.sections[0].items[0].id, "dQw4w9WgXcQ");
        assert_eq!(page.sections[0].continuation.as_deref(), Some("s:NEXT1"), "tokens remember which call they belong to");
        let sent = s.requests.lock()[0].clone();
        let lower = sent.to_lowercase();
        assert!(sent.starts_with("POST /youtubei/v1/search?"), "{sent}");
        assert!(lower.contains("origin: https://music.youtube.com") && lower.contains("cookie: socs=cai"), "{sent}");
        assert!(sent.contains("\"clientName\":\"WEB_REMIX\"") && sent.contains("\"query\":\"rick astley\"") && sent.contains("\"params\":\"EgWKAQIIAWoMEA4QChADEAQQCRAF\""), "{sent}");
        assert!(!lower.contains("authorization"), "no account is involved");
        let log = n.log();
        assert_eq!(log[0].purpose, "YouTube Music: search \"rick astley\"");
        assert!(!log[0].url.contains("key="), "the query part is not shown");
        let saved: Vec<_> = std::fs::read_dir(d.path().join("debug")).unwrap().collect();
        assert_eq!(saved.len(), 1, "the raw reply was kept for the diagnostic");
    }

    const MENU_REPLY: &str = r#"{"actions": [{"openPopupAction": {"popup": {"multiPageMenuRenderer": {"header": {"activeAccountHeaderRenderer": {
        "accountName": {"runs": [{"text": "Mira Solano"}]}, "channelHandle": {"runs": [{"text": "@mira"}]}}}}}}}]}"#;

    fn session() -> super::super::ytauth::YtAuth {
        super::super::ytauth::YtAuth::from_text("SID=s1; SAPISID=k/1; __Secure-3PSID=s3; HSID=h").unwrap()
    }

    #[test]
    fn a_signed_in_request_carries_the_account_and_is_signed_and_a_signed_out_one_does_not() {
        use super::super::testserver::*;
        let d = tempfile::tempdir().unwrap();
        let s = start(vec![reply(200, SEARCH_REPLY), reply(200, SEARCH_REPLY)]);
        let n = net_for(&s, d.path());
        n.ytm_load_account(d.path().join("account.bin"));
        n.ytm_search("a", None).unwrap();
        let plain = s.requests.lock()[0].to_lowercase();
        assert!(!plain.contains("authorization") && plain.contains("cookie: socs=cai") && !plain.contains("sapisid"), "{plain}");

        let s = start(vec![reply(200, MENU_REPLY), reply(200, SEARCH_REPLY)]);
        let n = net_for(&s, d.path());
        n.ytm_load_account(d.path().join("account.bin"));
        let account = n.ytm_set_account(session()).unwrap();
        assert_eq!((account.name.as_str(), account.handle.as_str()), ("Mira Solano", "@mira"));
        assert!(n.ytm_signed_in());
        n.ytm_search("a", None).unwrap();
        let first = s.requests.lock()[0].clone();
        assert!(first.starts_with("POST /youtubei/v1/account/account_menu?"), "{first}");
        let second = s.requests.lock()[1].clone();
        let lower = second.to_lowercase();
        assert!(lower.contains("authorization: sapisidhash "), "{second}");
        assert!(lower.contains("cookie: sid=s1; sapisid=k/1; __secure-3psid=s3; hsid=h; socs=cai"), "{second}");
        assert!(lower.contains("x-origin: https://music.youtube.com"), "{second}");
        let log = format!("{:?}", n.log());
        assert!(!log.contains("k/1") && !log.contains("s1"), "no cookie value in the request log");

        // after a restart the account is found again from the file
        let n2 = Net::new(d.path().join("cache2"), "t", &[]);
        n2.ytm_load_account(d.path().join("account.bin"));
        assert!(n2.ytm_signed_in());
        n2.ytm_sign_out();
        assert!(!n2.ytm_signed_in() && !d.path().join("account.bin").exists(), "signing out removes the file too");
    }

    #[test]
    fn a_sign_in_youtube_does_not_recognise_is_not_kept() {
        use super::super::testserver::*;
        let d = tempfile::tempdir().unwrap();
        let s = start(vec![reply(200, r#"{"actions": [{"openPopupAction": {"popup": {"multiPageMenuRenderer": {"sections": []}}}}]}"#)]);
        let n = net_for(&s, d.path());
        n.ytm_load_account(d.path().join("account.bin"));
        let e = n.ytm_set_account(session()).unwrap_err().to_string();
        assert!(e.contains("does not recognise"), "{e}");
        assert!(!n.ytm_signed_in() && !d.path().join("account.bin").exists());
        assert!(n.ytm_set_account(super::super::ytauth::YtAuth::from_text("SOCS=CAI; VISITOR=1").unwrap()).unwrap_err().to_string().contains("do not look like a signed-in"));
    }

    #[test]
    fn cookies_a_reply_refreshes_are_followed_and_saved() {
        use super::super::testserver::*;
        let d = tempfile::tempdir().unwrap();
        let mut refreshed = reply(200, SEARCH_REPLY);
        refreshed.headers.push(("Set-Cookie".into(), "__Secure-3PSIDTS=rotated; Path=/; Secure".into()));
        refreshed.headers.push(("Set-Cookie".into(), "HSID=h2; Path=/; Secure".into()));
        let s = start(vec![reply(200, MENU_REPLY), refreshed, reply(200, SEARCH_REPLY)]);
        let n = net_for(&s, d.path());
        let file = d.path().join("account.bin");
        n.ytm_load_account(file.clone());
        n.ytm_set_account(session()).unwrap();
        n.ytm_search("a", None).unwrap();
        n.ytm_search("b", None).unwrap();
        let third = s.requests.lock()[2].to_lowercase();
        assert!(third.contains("hsid=h2") && third.contains("__secure-3psidts=rotated"), "{third}");
        let saved = super::super::ytauth::YtAuth::load(&file).unwrap();
        assert_eq!((saved.get("HSID"), saved.get("__Secure-3PSIDTS")), (Some("h2"), Some("rotated")), "the file follows the jar");
    }

    #[test]
    fn busy_is_retried_once_and_refusals_are_explained() {
        use super::super::testserver::*;
        let d = tempfile::tempdir().unwrap();
        let s = start(vec![reply(503, "busy"), reply(200, SEARCH_REPLY)]);
        let n = net_for(&s, d.path());
        assert!(n.ytm_search("x", None).is_ok());
        assert_eq!(s.hits.load(Ordering::SeqCst), 2);
        let s = start(vec![reply(403, "no")]);
        let n = net_for(&s, d.path());
        assert!(n.ytm_search("x", None).unwrap_err().to_string().contains("refused"));
        let s = start(vec![reply(400, "no")]);
        let n = net_for(&s, d.path());
        assert!(n.ytm_search("x", None).unwrap_err().to_string().contains("did not accept"));
        let s = start(vec![reply(200, "<html>")]);
        let n = net_for(&s, d.path());
        assert!(n.ytm_search("x", None).unwrap_err().to_string().contains("not a list"));
    }

    #[test]
    fn continuing_a_list_goes_to_the_call_it_came_from() {
        use super::super::testserver::*;
        let d = tempfile::tempdir().unwrap();
        let s = start(vec![reply(200, SEARCH_REPLY)]);
        let n = net_for(&s, d.path());
        let (secs, next) = n.ytm_continue("s:ABC_def-1").unwrap();
        assert_eq!((secs.len(), next.as_deref()), (1, Some("s:NEXT1")));
        let sent = s.requests.lock()[0].clone();
        assert!(sent.starts_with("POST /youtubei/v1/search?ctoken=ABC_def-1&continuation=ABC_def-1&type=next&"), "{sent}");
        n.ytm_continue("b:XYZ").unwrap();
        assert!(s.requests.lock()[1].starts_with("POST /youtubei/v1/browse?ctoken=XYZ"));
    }

    #[test]
    fn a_bare_playlist_id_gets_its_prefix_and_up_next_asks_for_audio() {
        use super::super::testserver::*;
        let d = tempfile::tempdir().unwrap();
        let s = start(vec![reply(200, "{}")]);
        let n = net_for(&s, d.path());
        n.ytm_browse("PLabc123", None).unwrap();
        assert!(s.requests.lock()[0].contains("\"browseId\":\"VLPLabc123\""));
        n.ytm_watch(Some("dQw4w9WgXcQ"), None, true).unwrap();
        let sent = s.requests.lock()[1].clone();
        assert!(sent.contains("\"playlistId\":\"RDAMVMdQw4w9WgXcQ\"") && sent.contains("\"isAudioOnly\":true"), "{sent}");
        n.ytm_watch(None, Some("OLAK5uy_x"), false).unwrap();
        assert!(s.requests.lock()[2].contains("\"playlistId\":\"OLAK5uy_x\""));
    }

    #[test]
    fn pictures_come_only_from_youtubes_servers() {
        use super::super::testserver::*;
        let d = tempfile::tempdir().unwrap();
        let s = start(vec![reply(200, "PNGDATA")]);
        let n = net_for(&s, d.path());
        let got = n.ytm_image(&format!("{}/pic=w60-h60-l90-rj", s.base), 300).unwrap();
        assert_eq!(got, b"PNGDATA");
        assert!(n.ytm_image("https://evil.example/pic.jpg", 300).is_err());
    }

    #[test]
    fn ids_and_tokens_are_checked_before_anything_is_sent() {
        let d = tempfile::tempdir().unwrap();
        let n = Net::new(d.path(), "t", &[]);
        n.set_enabled(true);
        n.set_ytmusic_on(true);
        assert!(n.ytm_browse("../etc", None).is_err());
        assert!(n.ytm_browse("a b", None).is_err());
        assert!(n.ytm_continue("x:abc").is_err());
        assert!(n.ytm_continue("s:").is_err());
        assert!(n.ytm_watch(Some("short"), None, false).is_err());
        assert!(n.ytm_watch(None, None, false).is_err());
        assert!(n.log().is_empty());
    }
}
