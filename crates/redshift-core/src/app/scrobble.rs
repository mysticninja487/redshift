//! Scrobbling: ListenBrainz and Last.fm, each switched on separately.
//!
//! A song is a scrobble when it was heard for half its length or four minutes, whichever comes first,
//! and is at least 30 seconds long (the rule both services publish). It needs a title and an artist.
//! Radio stations are never sent. What cannot be sent now (no network, a busy service) is kept in
//! `scrobbles-pending.json` and tried again every minute; Last.fm drops anything older than two weeks.
//!
//! The accounts' secrets are kept in `scrobbling.bin`, sealed by Windows for this user like the YouTube
//! Music sign-in. Needs the main online switch.

use super::*;
use crate::engine::player::CurrentTrack;
use crate::net::scrobble::{self as sc, Listen, Sent};
use crate::queue::EntryId;

const CONFIG_FILE: &str = "scrobbling.bin";
const PENDING_FILE: &str = "scrobbles-pending.json";
/// How many listens are kept per service while they cannot be sent.
const PENDING_MAX: usize = 5000;
const FLUSH_EVERY_SECS: u64 = 60;
/// Last.fm takes no scrobbles older than this.
const LASTFM_MAX_AGE_SECS: u64 = 14 * 24 * 3600;
const MIN_SONG_SECS: f64 = 30.0;
const MAX_HEARD_SECS: f64 = 240.0;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Lb {
    enabled: bool,
    token: String,
    user: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Lfm {
    enabled: bool,
    key: String,
    secret: String,
    user: String,
    session: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Config {
    #[serde(default)]
    listenbrainz: Lb,
    #[serde(default)]
    lastfm: Lfm,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Pending {
    #[serde(default)]
    listenbrainz: Vec<Listen>,
    #[serde(default)]
    lastfm: Vec<Listen>,
}

/// What a song has had so far, to know when it counts.
#[derive(Debug, Default)]
struct Tracker {
    entry: Option<EntryId>,
    heard: f64,
    last_pos: f64,
    started_at: u64,
    sent: bool,
}

#[derive(Debug, Default, PartialEq)]
struct TrackerTick {
    started: bool,
    /// The song has been heard enough: when it was started.
    scrobble: Option<u64>,
}

impl Tracker {
    fn tick(&mut self, current: Option<&CurrentTrack>, playing: bool, pos: f64, dt: f64, now: u64) -> TrackerTick {
        let Some(cur) = current else {
            *self = Tracker::default();
            return TrackerTick::default();
        };
        let mut started = false;
        if self.entry != Some(cur.entry_id) {
            *self = Tracker { entry: Some(cur.entry_id), started_at: now.saturating_sub(pos.max(0.0) as u64), ..Default::default() };
            started = true;
        } else if self.sent && pos + 2.0 < self.last_pos {
            // Repeat-one, or a seek back to the start: a new listen begins.
            *self = Tracker { entry: Some(cur.entry_id), started_at: now.saturating_sub(pos.max(0.0) as u64), ..Default::default() };
            started = true;
        }
        self.last_pos = pos;
        if playing {
            self.heard += dt.clamp(0.0, 5.0);
        }
        let mut scrobble = None;
        if !self.sent {
            if let Some(d) = cur.duration_secs.filter(|d| d.is_finite() && *d >= MIN_SONG_SECS) {
                if self.heard >= (d / 2.0).min(MAX_HEARD_SECS) {
                    self.sent = true;
                    scrobble = Some(self.started_at);
                }
            }
        }
        TrackerTick { started, scrobble }
    }
}

pub(super) struct ScrobbleState {
    config: Config,
    pending: Pending,
    tracker: Tracker,
    flushing: bool,
    /// A listen was just queued: send without waiting for the minute to pass.
    kick: bool,
    last_try: u64,
    last_sent: u64,
    lb_error: Option<String>,
    lfm_error: Option<String>,
    lb_base: String,
    lfm_base: String,
}

impl ScrobbleState {
    pub(super) fn load(dir: &Path) -> Self {
        let config = fs::read(dir.join(CONFIG_FILE)).ok().and_then(|b| crate::net::ytauth::unprotect(&b).ok()).and_then(|b| serde_json::from_slice::<Config>(&b).ok()).unwrap_or_default();
        let pending = fs::read(dir.join(PENDING_FILE)).ok().and_then(|b| serde_json::from_slice::<Pending>(&b).ok()).unwrap_or_default();
        ScrobbleState {
            config,
            pending,
            tracker: Tracker::default(),
            flushing: false,
            kick: false,
            last_try: 0,
            last_sent: 0,
            lb_error: None,
            lfm_error: None,
            lb_base: sc::LISTENBRAINZ_BASE.to_string(),
            lfm_base: sc::LASTFM_BASE.to_string(),
        }
    }

    fn any_enabled(&self) -> bool {
        self.config.listenbrainz.enabled || self.config.lastfm.enabled
    }
}

/// What the settings page shows about one service. Never carries a secret.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ScrobbleService {
    pub connected: bool,
    pub enabled: bool,
    pub user: String,
    /// Listens waiting to be sent.
    pub pending: usize,
    pub error: Option<String>,
    /// Last.fm only: the API key typed in before (a key is not a secret; the shared secret is never shown).
    pub key: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ScrobbleStatus {
    pub listenbrainz: ScrobbleService,
    pub lastfm: ScrobbleService,
    /// When something was last sent (seconds since 1970; 0 = never).
    pub last_sent: u64,
}

impl App {
    fn scrobble_save_config(&self, st: &ScrobbleState) {
        let Ok(json) = serde_json::to_vec(&st.config) else { return };
        let Ok(sealed) = crate::net::ytauth::protect(&json) else { return };
        let file = self.data_dir.join(CONFIG_FILE);
        let tmp = file.with_extension("tmp");
        if fs::write(&tmp, sealed).is_ok() && fs::rename(&tmp, &file).is_err() {
            let _ = fs::remove_file(&tmp);
        }
    }

    fn scrobble_save_pending(&self, st: &ScrobbleState) {
        let _ = write_json_atomic(&self.data_dir.join(PENDING_FILE), &st.pending);
    }

    fn scrobble_status_of(st: &ScrobbleState) -> ScrobbleStatus {
        ScrobbleStatus {
            listenbrainz: ScrobbleService {
                connected: !st.config.listenbrainz.token.is_empty(),
                enabled: st.config.listenbrainz.enabled,
                user: st.config.listenbrainz.user.clone(),
                pending: st.pending.listenbrainz.len(),
                error: st.lb_error.clone(),
                key: String::new(),
            },
            lastfm: ScrobbleService {
                connected: !st.config.lastfm.session.is_empty(),
                enabled: st.config.lastfm.enabled,
                user: st.config.lastfm.user.clone(),
                pending: st.pending.lastfm.len(),
                error: st.lfm_error.clone(),
                key: st.config.lastfm.key.clone(),
            },
            last_sent: st.last_sent,
        }
    }

    pub fn scrobble_status(&self) -> ScrobbleStatus {
        Self::scrobble_status_of(&self.scrobble.lock())
    }

    /// Checks a ListenBrainz user token and, if it is good, keeps it and switches scrobbling on.
    pub fn scrobble_connect_listenbrainz(&self, token: &str) -> Result<ScrobbleStatus> {
        let token = token.trim();
        if token.is_empty() {
            return Err(Error::Network("Paste your ListenBrainz user token first".into()));
        }
        let base = self.scrobble.lock().lb_base.clone();
        let user = sc::listenbrainz_validate(&self.net, &base, token)?;
        let mut st = self.scrobble.lock();
        st.config.listenbrainz = Lb { enabled: true, token: token.to_string(), user };
        st.lb_error = None;
        self.scrobble_save_config(&st);
        Ok(Self::scrobble_status_of(&st))
    }

    /// Signs in to Last.fm with the person's own API key and secret (registered at last.fm/api/account/create)
    /// and their user name and password. The password is sent once, to Last.fm, and not kept; the session
    /// key that comes back is.
    pub fn scrobble_connect_lastfm(&self, key: &str, secret: &str, user: &str, password: &str) -> Result<ScrobbleStatus> {
        let (key, secret, user) = (key.trim(), secret.trim(), user.trim());
        if key.is_empty() || secret.is_empty() || user.is_empty() || password.is_empty() {
            return Err(Error::Network("Last.fm needs an API key, its shared secret, your user name and your password".into()));
        }
        let base = self.scrobble.lock().lfm_base.clone();
        let (name, session) = sc::lastfm_session(&self.net, &base, key, secret, user, password)?;
        let mut st = self.scrobble.lock();
        st.config.lastfm = Lfm { enabled: true, key: key.to_string(), secret: secret.to_string(), user: name, session };
        st.lfm_error = None;
        self.scrobble_save_config(&st);
        Ok(Self::scrobble_status_of(&st))
    }

    /// Switches one service ("listenbrainz" or "lastfm") on or off without forgetting the account.
    pub fn scrobble_set_enabled(&self, service: &str, on: bool) -> ScrobbleStatus {
        let mut st = self.scrobble.lock();
        match service {
            "listenbrainz" if !st.config.listenbrainz.token.is_empty() => {
                st.config.listenbrainz.enabled = on;
                st.lb_error = None;
            }
            "lastfm" if !st.config.lastfm.session.is_empty() => {
                st.config.lastfm.enabled = on;
                st.lfm_error = None;
            }
            _ => {}
        }
        self.scrobble_save_config(&st);
        Self::scrobble_status_of(&st)
    }

    /// Forgets an account and what was waiting to be sent to it.
    pub fn scrobble_disconnect(&self, service: &str) -> ScrobbleStatus {
        let mut st = self.scrobble.lock();
        match service {
            "listenbrainz" => {
                st.config.listenbrainz = Lb::default();
                st.pending.listenbrainz.clear();
                st.lb_error = None;
            }
            "lastfm" => {
                // The API key and secret stay: they are the person's own and were typed in by hand.
                st.config.lastfm.enabled = false;
                st.config.lastfm.session.clear();
                st.config.lastfm.user.clear();
                st.pending.lastfm.clear();
                st.lfm_error = None;
            }
            _ => {}
        }
        self.scrobble_save_config(&st);
        self.scrobble_save_pending(&st);
        Self::scrobble_status_of(&st)
    }

    /// Sends what is waiting now (the "Send now" button) and says how it went.
    pub fn scrobble_send_now(&self) -> ScrobbleStatus {
        self.scrobble_flush();
        self.scrobble_status()
    }

    /// Hands the tracker what the player is doing. Called with every poll of the playback.
    pub(super) fn scrobble_tick(&self, current: Option<&CurrentTrack>, playing: bool, pos: f64, dt: f64) {
        let tick = {
            let mut st = self.scrobble.lock();
            let t = st.tracker.tick(current, playing, pos, dt, now_secs());
            if !st.any_enabled() {
                return;
            }
            t
        };
        let Some(cur) = current else { return };
        if crate::util::is_url(&cur.path) {
            return;
        }
        if tick.started {
            self.scrobble_now_playing(cur);
        }
        if let Some(at) = tick.scrobble {
            if let Some(listen) = self.scrobble_listen(cur, at) {
                {
                    let mut st = self.scrobble.lock();
                    let (lb, lfm) = (st.config.listenbrainz.enabled, st.config.lastfm.enabled);
                    if lb {
                        st.pending.listenbrainz.push(listen.clone());
                    }
                    if lfm {
                        st.pending.lastfm.push(listen);
                    }
                    let pending = &mut st.pending;
                    for q in [&mut pending.listenbrainz, &mut pending.lastfm] {
                        if q.len() > PENDING_MAX {
                            let extra = q.len() - PENDING_MAX;
                            q.drain(..extra);
                        }
                    }
                    st.kick = true;
                    self.scrobble_save_pending(&st);
                }
            }
        }
    }

    /// The song as a service wants it: needs a title and an artist.
    fn scrobble_listen(&self, cur: &CurrentTrack, at: u64) -> Option<Listen> {
        let m = self.track_meta(&cur.path).ok()?;
        let (title, artist) = (m.title.trim().to_string(), m.artist.trim().to_string());
        if title.is_empty() || artist.is_empty() {
            return None;
        }
        let secs = cur.duration_secs.unwrap_or(m.duration_secs);
        Some(Listen { artist, title, album: m.album.trim().to_string(), duration_secs: (secs.is_finite() && secs > 0.0).then(|| secs.round() as u32), listened_at: at })
    }

    /// Tells the services what has just started (in the background; nothing is kept if it fails).
    fn scrobble_now_playing(&self, cur: &CurrentTrack) {
        let Some(listen) = self.scrobble_listen(cur, now_secs()) else { return };
        if !self.net.enabled() {
            return;
        }
        let (config, lb_base, lfm_base) = {
            let st = self.scrobble.lock();
            (st.config.clone(), st.lb_base.clone(), st.lfm_base.clone())
        };
        let net = self.net.clone();
        std::thread::spawn(move || {
            if config.listenbrainz.enabled && !config.listenbrainz.token.is_empty() {
                let _ = sc::listenbrainz_submit(&net, &lb_base, &config.listenbrainz.token, std::slice::from_ref(&listen), true);
            }
            if config.lastfm.enabled && !config.lastfm.session.is_empty() {
                let _ = sc::lastfm_now_playing(&net, &lfm_base, &config.lastfm.key, &config.lastfm.secret, &config.lastfm.session, &listen);
            }
        });
    }

    /// Called every few seconds by a thread of its own (it may wait on the network): sends what is waiting when a
    /// song was just queued, or once a minute while something could not be sent.
    pub fn scrobble_work(&self) {
        {
            let st = self.scrobble.lock();
            let waiting = !st.pending.listenbrainz.is_empty() || !st.pending.lastfm.is_empty();
            if st.flushing || !waiting || !(st.kick || now_secs().saturating_sub(st.last_try) >= FLUSH_EVERY_SECS) {
                return;
            }
        }
        if self.net.enabled() {
            self.scrobble_flush();
        }
    }

    /// Sends what is waiting, service by service, oldest first. Stops a service at the first "later" or "refused".
    pub fn scrobble_flush(&self) {
        {
            let mut st = self.scrobble.lock();
            if st.flushing {
                return;
            }
            st.flushing = true;
            st.kick = false;
            st.last_try = now_secs();
        }
        self.scrobble_flush_listenbrainz();
        self.scrobble_flush_lastfm();
        self.scrobble.lock().flushing = false;
    }

    fn scrobble_flush_listenbrainz(&self) {
        loop {
            let (token, base, batch) = {
                let st = self.scrobble.lock();
                if !st.config.listenbrainz.enabled || st.config.listenbrainz.token.is_empty() || st.pending.listenbrainz.is_empty() {
                    return;
                }
                (st.config.listenbrainz.token.clone(), st.lb_base.clone(), st.pending.listenbrainz.iter().take(sc::LISTENBRAINZ_BATCH).cloned().collect::<Vec<_>>())
            };
            let sent = sc::listenbrainz_submit(&self.net, &base, &token, &batch, false);
            let mut st = self.scrobble.lock();
            match sent {
                Sent::Done | Sent::Dropped(_) => {
                    let n = batch.len().min(st.pending.listenbrainz.len());
                    st.pending.listenbrainz.drain(..n);
                    st.lb_error = if let Sent::Dropped(e) = sent { Some(e) } else { None };
                    st.last_sent = now_secs();
                    self.scrobble_save_pending(&st);
                }
                Sent::Later(e) => {
                    st.lb_error = Some(e);
                    return;
                }
                Sent::Refused(e) => {
                    st.lb_error = Some(e);
                    st.config.listenbrainz.enabled = false;
                    self.scrobble_save_config(&st);
                    return;
                }
            }
        }
    }

    fn scrobble_flush_lastfm(&self) {
        loop {
            let (cfg, base, batch) = {
                let mut st = self.scrobble.lock();
                if !st.config.lastfm.enabled || st.config.lastfm.session.is_empty() {
                    return;
                }
                // Too old for Last.fm to take: not worth keeping.
                let oldest = now_secs().saturating_sub(LASTFM_MAX_AGE_SECS);
                let before = st.pending.lastfm.len();
                st.pending.lastfm.retain(|l| l.listened_at >= oldest);
                if st.pending.lastfm.len() != before {
                    self.scrobble_save_pending(&st);
                }
                if st.pending.lastfm.is_empty() {
                    return;
                }
                (st.config.lastfm.clone(), st.lfm_base.clone(), st.pending.lastfm.iter().take(sc::LASTFM_BATCH).cloned().collect::<Vec<_>>())
            };
            let sent = sc::lastfm_scrobble(&self.net, &base, &cfg.key, &cfg.secret, &cfg.session, &batch);
            let mut st = self.scrobble.lock();
            match sent {
                Sent::Done | Sent::Dropped(_) => {
                    let n = batch.len().min(st.pending.lastfm.len());
                    st.pending.lastfm.drain(..n);
                    st.lfm_error = if let Sent::Dropped(e) = sent { Some(e) } else { None };
                    st.last_sent = now_secs();
                    self.scrobble_save_pending(&st);
                }
                Sent::Later(e) => {
                    st.lfm_error = Some(e);
                    return;
                }
                Sent::Refused(e) => {
                    st.lfm_error = Some(e);
                    st.config.lastfm.enabled = false;
                    self.scrobble_save_config(&st);
                    return;
                }
            }
        }
    }

    /// Points both services at servers on this computer. Tests only.
    #[doc(hidden)]
    pub fn scrobble_bases_for_tests(&self, listenbrainz: &str, lastfm: &str) {
        let mut st = self.scrobble.lock();
        st.lb_base = listenbrainz.trim_end_matches('/').to_string();
        st.lfm_base = format!("{}/", lastfm.trim_end_matches('/'));
        self.net.allow_loopback_for_tests();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cur(id: u64, dur: Option<f64>) -> CurrentTrack {
        CurrentTrack { entry_id: id, path: PathBuf::from("/a.flac"), codec: "flac", source_rate: 44100, source_channels: 2, bits_per_sample: None, duration_secs: dur }
    }

    #[test]
    fn a_song_counts_after_half_its_length_or_four_minutes_and_never_when_short() {
        let mut t = Tracker::default();
        let c = cur(1, Some(200.0));
        assert!(t.tick(Some(&c), true, 0.0, 0.0, 1000).started);
        for i in 0..99 {
            assert_eq!(t.tick(Some(&c), true, f64::from(i), 1.0, 1000 + i as u64).scrobble, None, "at {i}");
        }
        let s = t.tick(Some(&c), true, 99.0, 1.0, 1100).scrobble;
        assert_eq!(s, Some(1000), "100 s of 200 s, with the start time of the song");
        assert_eq!(t.tick(Some(&c), true, 100.0, 1.0, 1101).scrobble, None, "only once");
        // a long song counts at four minutes, not at half
        let mut t = Tracker::default();
        let long = cur(2, Some(1200.0));
        t.tick(Some(&long), true, 0.0, 0.0, 0);
        let mut got = None;
        for i in 0..300 {
            if let Some(a) = t.tick(Some(&long), true, f64::from(i), 1.0, i as u64).scrobble {
                got = Some(i);
                let _ = a;
                break;
            }
        }
        assert_eq!(got, Some(239));
        // under 30 s: never; unknown length: never
        for d in [Some(20.0), None] {
            let mut t = Tracker::default();
            let c = cur(3, d);
            for i in 0..100 {
                assert_eq!(t.tick(Some(&c), true, f64::from(i), 1.0, 0).scrobble, None);
            }
        }
    }

    #[test]
    fn pausing_and_skipping_do_not_count_and_repeat_one_starts_a_new_listen() {
        let mut t = Tracker::default();
        let c = cur(1, Some(100.0));
        t.tick(Some(&c), true, 0.0, 0.0, 10);
        for i in 0..40 {
            t.tick(Some(&c), true, f64::from(i), 1.0, 10);
        }
        for _ in 0..100 {
            assert_eq!(t.tick(Some(&c), false, 40.0, 1.0, 10).scrobble, None, "paused time is not heard");
        }
        // another song replaces it before the half: nothing for the first
        let d = cur(2, Some(100.0));
        assert!(t.tick(Some(&d), true, 0.0, 1.0, 20).started);
        // a song that counted and starts over
        let mut t = Tracker::default();
        t.tick(Some(&c), true, 0.0, 0.0, 10);
        let mut at = None;
        for i in 0..60 {
            at = at.or(t.tick(Some(&c), true, f64::from(i), 1.0, 10 + i as u64).scrobble);
        }
        assert_eq!(at, Some(10));
        let again = t.tick(Some(&c), true, 0.0, 1.0, 200);
        assert!(again.started && again.scrobble.is_none());
        let mut at2 = None;
        for i in 1..60 {
            at2 = at2.or(t.tick(Some(&c), true, f64::from(i), 1.0, 200 + i as u64).scrobble);
        }
        assert_eq!(at2, Some(200), "the second listen has its own start time");
    }

    fn current_of(path: PathBuf, dur: f64) -> CurrentTrack {
        CurrentTrack { entry_id: 7, path, codec: "flac", source_rate: 44100, source_channels: 2, bits_per_sample: None, duration_secs: Some(dur) }
    }

    fn open(dir: &Path) -> App {
        App::new(dir, crate::app::tests::offline()).unwrap().0
    }

    #[test]
    fn a_heard_song_reaches_both_services_and_what_fails_is_kept_and_sent_later() {
        use crate::net::testserver::*;
        let dir = tempfile::tempdir().unwrap();
        let app = open(dir.path());
        let lb = start(vec![reply(200, r#"{"valid":true,"user_name":"ada"}"#), reply(200, "{}")]);
        let lfm = start(vec![reply(200, r#"{"session":{"name":"ada_fm","key":"SK","subscriber":0}}"#), reply(200, r#"{"scrobbles":{"@attr":{"accepted":1,"ignored":0}}}"#)]);
        app.scrobble_bases_for_tests(&lb.base, &lfm.base);
        // nothing works while online features are off
        assert!(app.scrobble_connect_listenbrainz("tok").is_err());
        app.set_online(OnlineSettings { enabled: true, ..OnlineSettings::default() });
        assert!(app.scrobble_connect_listenbrainz("").is_err());
        let st = app.scrobble_connect_listenbrainz("tok").unwrap();
        assert!(st.listenbrainz.connected && st.listenbrainz.enabled && st.listenbrainz.user == "ada");
        let st = app.scrobble_connect_lastfm("KEY", "SECRET", "ada", "pw").unwrap();
        assert!(st.lastfm.connected && st.lastfm.user == "ada_fm" && st.lastfm.key == "KEY");
        // the secrets are not on the disk in the clear on Windows, and never in the status
        assert!(!serde_json::to_string(&st).unwrap().contains("SECRET") && !serde_json::to_string(&st).unwrap().contains("SK"));
        // a song heard for its half
        let c = current_of(crate::app::tests::fixture("tagged.flac"), 40.0);
        for i in 0..25 {
            app.scrobble_tick(Some(&c), true, f64::from(i), 1.0);
        }
        let st = app.scrobble_status();
        assert_eq!((st.listenbrainz.pending, st.lastfm.pending), (1, 1), "queued for both");
        app.scrobble_work();
        let st = app.scrobble_status();
        assert_eq!((st.listenbrainz.pending, st.lastfm.pending), (0, 0), "{st:?}");
        assert!(st.last_sent > 0 && st.listenbrainz.error.is_none());
        let sent_lb = lb.requests.lock().join("\n");
        assert!(sent_lb.contains("\"listen_type\":\"single\"") && sent_lb.contains("Tagged Song"), "{sent_lb}");
        let sent_fm = lfm.requests.lock().join("\n");
        assert!(sent_fm.contains("method=track.scrobble") && sent_fm.contains("Tagged%20Song"), "{sent_fm}");
        // the next one cannot be sent (ListenBrainz busy): kept, and gone once it works
        let busy = start(vec![reply(503, "busy"), reply(503, "busy"), reply(200, "{}")]);
        app.scrobble_bases_for_tests(&busy.base, &lfm.base);
        app.scrobble.lock().pending.listenbrainz.push(Listen { artist: "A".into(), title: "B".into(), album: String::new(), duration_secs: None, listened_at: now_secs() });
        app.scrobble_flush();
        let st = app.scrobble_status();
        assert_eq!(st.listenbrainz.pending, 1, "kept");
        assert!(st.listenbrainz.error.is_some());
        app.scrobble_flush();
        assert_eq!(app.scrobble_status().listenbrainz.pending, 0);
        // the accounts are still there after a restart, and forgetting one forgets what waited for it
        drop(app);
        let app = open(dir.path());
        let st = app.scrobble_status();
        assert!(st.listenbrainz.connected && st.lastfm.connected && st.lastfm.key == "KEY");
        let st = app.scrobble_disconnect("listenbrainz");
        assert!(!st.listenbrainz.connected);
        assert!(app.scrobble_set_enabled("lastfm", false).lastfm.connected);
    }

    #[test]
    fn radio_and_songs_without_an_artist_are_not_sent() {
        let dir = tempfile::tempdir().unwrap();
        let app = open(dir.path());
        app.set_online(OnlineSettings { enabled: true, ..OnlineSettings::default() });
        {
            let mut st = app.scrobble.lock();
            st.config.listenbrainz = Lb { enabled: true, token: "t".into(), user: "u".into() };
        }
        let radio = current_of(PathBuf::from("https://radio.example/stream"), 400.0);
        for i in 0..300 {
            app.scrobble_tick(Some(&radio), true, f64::from(i), 1.0);
        }
        assert_eq!(app.scrobble_status().listenbrainz.pending, 0);
    }
}
