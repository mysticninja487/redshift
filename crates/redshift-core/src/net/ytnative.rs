//! Finding a song's audio address without yt-dlp.
//!
//! yt-dlp takes five to nine seconds per song on a normal computer: it starts, asks YouTube for
//! several pages, runs a JavaScript step and only then prints an address. Phone and headset apps get
//! the same address with one request to YouTube's player call. This does that: one request, as the
//! visionOS app would send it (a client that needs neither a token nor a JavaScript step), then
//! tries the audio server with Redshift's own request. When the server answers, songs start in about
//! a second and yt-dlp is not used at all; when it does not, nothing is lost: yt-dlp is the fallback.
//!
//! What is sent: one request per song to `www.youtube.com/youtubei/v1/player`, over IPv4 (the audio
//! address is tied to the IP that asked), with no account and no cookie.

use std::io::Read;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::ytdlp::expiry_of;
use super::ytmusic::{Kind, Resolved};
use super::Net;
use crate::error::{Error, Result};

pub(super) const PLAYER_HOST: &str = "www.youtube.com";
/// What a browser says. The audio server accepts this from yt-dlp's own downloads.
pub(super) const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/157.0.0.0 Safari/537.36";

/// The player call's client, as an app of YouTube's would introduce itself.
pub(super) struct NativeClient {
    pub name: &'static str,
    pub id: u32,
    pub version: &'static str,
    pub ua: &'static str,
    pub client: Value,
}

/// The clients that need no JavaScript step (yt-dlp's list, version 2026.11.23). `visionos` also needs no token.
pub(super) fn native_client(name: &str) -> Option<NativeClient> {
    let (id, version, ua, client) = match name {
        "visionos" => (
            101,
            "1.02",
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15",
            json!({"clientName": "VISIONOS", "clientVersion": "1.02", "deviceMake": "Apple", "deviceModel": "RealityDevice17,1", "osName": "visionOS", "osVersion": "26.5.23O471"}),
        ),
        "ios" => (
            5,
            "21.26.4",
            "com.google.ios.youtube/21.26.4 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)",
            json!({"clientName": "IOS", "clientVersion": "21.26.4", "deviceMake": "Apple", "deviceModel": "iPhone16,2", "osName": "iPhone", "osVersion": "18.3.2.22D82"}),
        ),
        "ios_producer" => (
            92,
            "0.147.945",
            "com.google.ios.youtubeproducer/0.147.945 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)",
            json!({"clientName": "IOS_PRODUCER", "clientVersion": "0.147.945", "deviceMake": "Apple", "deviceModel": "iPhone16,2", "osName": "iPhone", "osVersion": "18.3.2.22D82"}),
        ),
        "android_vr" => (
            28,
            "1.65.10",
            "com.google.android.apps.youtube.vr.oculus/1.65.10 (Linux; U; Android 12L; eureka-user Build/SQ3A.220605.009.A1) gzip",
            json!({"clientName": "ANDROID_VR", "clientVersion": "1.65.10", "deviceMake": "Oculus", "deviceModel": "Quest 3", "androidSdkVersion": 32, "osName": "Android", "osVersion": "12L"}),
        ),
        "android" => (
            3,
            "21.26.364",
            "com.google.android.youtube/21.26.364 (Linux; U; Android 11) gzip",
            json!({"clientName": "ANDROID", "clientVersion": "21.26.364", "androidSdkVersion": 30, "osName": "Android", "osVersion": "11"}),
        ),
        _ => return None,
    };
    let name = ["visionos", "ios", "ios_producer", "android_vr", "android"].into_iter().find(|n| *n == name)?;
    let mut client = client;
    client["userAgent"] = json!(ua);
    Some(NativeClient { name, id, version, ua, client })
}

/// The player call could not even reach YouTube (no network): that says nothing about a song.
fn no_network(e: &Error) -> bool {
    matches!(e, Error::Network(m) if m.starts_with("could not reach"))
}

/// How many of the first bytes are read to see that the audio server really answers.
const CHECK_BYTES: u64 = 1024;

/// The clients tried for one song, in this order: each gives an AAC address with no token and no JavaScript step, and each
/// refuses different songs (one asks to sign in where another plays it).
const CHAIN: [&str; 3] = ["visionos", "android_vr", "ios_producer"];

impl Net {
    fn ytm_player_url(&self) -> String {
        match self.ytm.test_base.read().clone() {
            Some(b) => format!("{b}/youtubei/v1/player?prettyPrint=false"),
            None => format!("https://{PLAYER_HOST}/youtubei/v1/player?prettyPrint=false"),
        }
    }

    /// The player call for one song, answered as JSON.
    fn ytm_native_player(&self, id: &str, c: &NativeClient, with_visitor: bool) -> Result<Value> {
        self.require_ytm()?;
        let mut client = c.client.clone();
        client["hl"] = json!("en");
        client["timeZone"] = json!("UTC");
        client["utcOffsetMinutes"] = json!(0);
        let visitor = if with_visitor { self.ytm.visitor.read().clone() } else { None };
        if let Some(v) = &visitor {
            client["visitorData"] = json!(v);
        }
        let body = json!({
            "videoId": id,
            "context": {"client": client},
            "playbackContext": {"contentPlaybackContext": {"html5Preference": "HTML5_PREF_WANTS"}},
            "contentCheckOk": true,
            "racyCheckOk": true,
        });
        let payload = serde_json::to_string(&body).map_err(|e| Error::Network(e.to_string()))?;
        let url = self.ytm_player_url();
        self.check_ytm_url(&url, Kind::Player)?;
        let started = Instant::now();
        let purpose = |secs: f32| format!("YouTube Music: find song (own request, {} , {secs:.1} s)", c.name);
        // The audio address is tied to the IP that asked for it, and the audio is fetched over IPv4: ask over IPv4 too.
        let mut req = self
            .agent
            .post(&url)
            .config()
            .ip_family(ureq::config::IpFamily::Ipv4Only)
            .timeout_recv_response(Some(Duration::from_secs(15)))
            .build()
            .header("User-Agent", c.ua)
            .header("Accept", "*/*")
            .header("Accept-Language", "en-US,en;q=0.5")
            .header("Content-Type", "application/json")
            .header("Origin", "https://www.youtube.com")
            .header("X-YouTube-Client-Name", &c.id.to_string())
            .header("X-YouTube-Client-Version", c.version);
        if let Some(v) = &visitor {
            req = req.header("X-Goog-Visitor-Id", v.as_str());
        }
        let mut resp = match req.send(payload.as_str()) {
            Ok(r) => r,
            Err(e) => {
                self.record_ytm_public(&purpose(started.elapsed().as_secs_f32()), &url, None, Some(e.to_string()));
                return Err(Error::Network(format!("could not reach YouTube: {e}")));
            }
        };
        let status = resp.status().as_u16();
        let text = resp.body_mut().with_config().limit(8 * 1024 * 1024).lossy_utf8(true).read_to_string().map_err(|e| Error::Network(e.to_string()))?;
        self.record_ytm_public(&purpose(started.elapsed().as_secs_f32()), &url, Some(status), if status == 200 { None } else { Some(format!("answered {status}")) });
        if status != 200 {
            return Err(Error::Network(format!("YouTube answered {status} to the song lookup")));
        }
        serde_json::from_str(&text).map_err(|_| Error::Network("YouTube sent something that is not a song's details".into()))
    }

    /// Looks a song up with one client. `use_visitor` adds the visitor id the browse calls were given.
    pub(super) fn ytm_native_resolve_with(&self, id: &str, c: &NativeClient, with_visitor: bool) -> Result<Resolved> {
        if !crate::util::valid_video_id(id) {
            return Err(Error::Network("not a YouTube Music song".into()));
        }
        let v = self.ytm_native_player(id, c, with_visitor)?;
        parse_player(&v, c, self.ytm.native_client_ua.load(Ordering::Relaxed))
    }

    /// The lookup, retried without the visitor id when it was refused with one.
    /// `fresh`: the address from the last look-up was refused, so this one asks without the visitor id. A
    /// signed-in run never sends one either (it belongs to the signed-in browsing, not to this unsigned call).
    pub(super) fn ytm_native_resolve(&self, id: &str, c: &NativeClient, fresh: bool) -> Result<Resolved> {
        let have_visitor = self.ytm.visitor.read().is_some() && !fresh && !self.ytm_signed_in();
        match self.ytm_native_resolve_with(id, c, have_visitor) {
            Err(e) if have_visitor && !no_network(&e) => self.ytm_native_resolve_with(id, c, false).or(Err(e)),
            other => other,
        }
    }

    /// A good address for the song from the player call: remembered ones are reused.
    pub(super) fn ytm_native_resolved(&self, id: &str, fresh: bool) -> Result<Resolved> {
        let usable = |r: &Resolved| r.expires > super::now_secs() + 120;
        if !fresh {
            if let Some(r) = self.ytm.resolved.lock().get(id).filter(|r| usable(r)) {
                return Ok(r.clone());
            }
        }
        // One look-up per song at a time: whoever comes second takes the first one's answer.
        let lock = {
            let mut map = self.ytm.downloads.lock();
            if map.len() > 64 {
                map.clear();
            }
            map.entry(id.to_string()).or_default().clone()
        };
        let _one_at_a_time = lock.lock();
        if !fresh {
            if let Some(r) = self.ytm.resolved.lock().get(id).filter(|r| usable(r)) {
                return Ok(r.clone());
            }
        }
        let r = self.ytm_native_resolve_chain(id, fresh)?;
        self.ytm.resolved.lock().insert(id.to_string(), r.clone());
        Ok(r)
    }

    /// Asks with each client of the chain until one plays the song. A song one client refuses ("sign in to confirm you're
    /// not a bot") is often fine for another; the error returned is the first one's, which is the most telling.
    fn ytm_native_resolve_chain(&self, id: &str, fresh: bool) -> Result<Resolved> {
        let mut first: Option<Error> = None;
        for name in CHAIN {
            let Some(c) = native_client(name) else { continue };
            match self.ytm_native_resolve(id, &c, fresh) {
                Ok(r) => return Ok(r),
                Err(e) => {
                    // No network is no answer about the song: stop here.
                    if no_network(&e) {
                        return Err(e);
                    }
                    self.record_ytm_public(&format!("YouTube Music: {name} cannot play this song ({e})"), "https://www.youtube.com/", None, Some(e.to_string()));
                    first.get_or_insert(e);
                }
            }
        }
        Err(first.unwrap_or_else(|| Error::Network("no client".into())))
    }

    /// Streams the song from the audio server with an address from the player call. `None` when that
    /// does not work (yt-dlp is then used).
    pub(super) fn ytm_open_native(&self, id: &str, range: Option<(u64, u64)>, log: bool) -> Result<Option<super::ServerBody>> {
        let st = &self.ytm;
        if st.native.load(Ordering::Acquire) == 2 {
            // Switched off earlier: after a few minutes it gets another chance.
            if !self.ytm_native_retry_due() {
                return Ok(None);
            }
            st.native_strikes.store(0, Ordering::Relaxed);
        }
        match st.native.load(Ordering::Acquire) {
            2 => return Ok(None),
            0 => {
                // The first song of a run decides, once; a second request for a song waits for that.
                let _gate = st.native_gate.lock();
                if st.native.load(Ordering::Acquire) == 0 {
                    // A lookup that could not even reach YouTube decides nothing: yt-dlp does this song.
                    if self.ytm_native_check(id).is_err() {
                        return Ok(None);
                    }
                }
                if st.native.load(Ordering::Acquire) != 1 {
                    return Ok(None);
                }
            }
            _ => {}
        }
        // The first block was fetched ahead (the pointer rested on the song, or it is next in the queue).
        if let Some((0, b)) = range {
            if b + 1 == super::ranged::BLOCK {
                if let Some((bytes, total, content_type)) = st.first_blocks.lock().get(id).cloned() {
                    if log {
                        self.record_ytm_public("YouTube Music: song (first block was ready)", "https://www.googlevideo.com/", Some(206), None);
                    }
                    return Ok(Some(super::ServerBody { status: 206, content_type, total, reader: Box::new(std::io::Cursor::new(bytes)) }));
                }
            }
        }
        let mut fresh = false;
        loop {
            // Any trouble with this one song (unavailable, age limit) is left to yt-dlp to report.
            let r = match self.ytm_native_resolved(id, fresh) {
                Ok(r) => r,
                Err(e) => {
                    // Said in the log, so a slow song can be told apart from one that simply took yt-dlp.
                    self.record_ytm_public("YouTube Music: own lookup could not find this song, yt-dlp is used (slower)", "https://www.youtube.com/", None, Some(e.to_string()));
                    return Ok(None);
                }
            };
            let body = self.ytm_open_audio(&r, range, log, st.query_range.load(Ordering::Relaxed))?;
            if !matches!(body.status, 401 | 403 | 404 | 410) {
                st.native_strikes.store(0, Ordering::Relaxed);
                return Ok(Some(body));
            }
            st.resolved.lock().remove(id);
            if !fresh {
                fresh = true;
                continue;
            }
            // Refused twice with a new address: yt-dlp does this song. Only after three songs in a row
            // is the own lookup given up for this run (one odd song must not slow all the others).
            let strikes = st.native_strikes.fetch_add(1, Ordering::Relaxed) + 1;
            let giving_up = strikes >= 3;
            self.record_ytm_public(
                &if giving_up { "YouTube Music: the audio server refused three songs in a row; yt-dlp is used for the rest of this run".to_string() } else { "YouTube Music: the audio server refused this song's addresses; yt-dlp does this song (slower)".to_string() },
                "https://www.youtube.com/",
                Some(body.status),
                None,
            );
            if giving_up {
                self.ytm_native_off();
            }
            return Ok(None);
        }
    }

    /// Fetches the first block of a song ahead of time (the part the player asks for first), so starting it
    /// needs no round trip to the audio server. Only once the own lookup is known to work.
    pub(super) fn ytm_warm_first_block(&self, id: &str) {
        let st = &self.ytm;
        if st.native.load(Ordering::Acquire) != 1 || st.first_blocks.lock().contains_key(id) {
            return;
        }
        let Ok(r) = self.ytm_native_resolved(id, false) else { return };
        let Ok(body) = self.ytm_open_audio(&r, Some((0, super::ranged::BLOCK - 1)), false, st.query_range.load(Ordering::Relaxed)) else { return };
        if body.status != 206 {
            return;
        }
        let (total, content_type) = (body.total, body.content_type.clone());
        let mut bytes = Vec::with_capacity(super::ranged::BLOCK as usize);
        if body.reader.take(super::ranged::BLOCK).read_to_end(&mut bytes).is_err() {
            return;
        }
        let whole = bytes.len() as u64 == super::ranged::BLOCK || total == Some(bytes.len() as u64);
        if !whole {
            return;
        }
        let mut map = st.first_blocks.lock();
        if map.len() >= 6 {
            map.clear();
        }
        map.insert(id.to_string(), (bytes, total, content_type));
    }

    /// Tries the player call and the audio server once, with each way of asking, and remembers what works.
    fn ytm_native_check(&self, id: &str) -> Result<()> {
        let st = &self.ytm;
        let mut statuses = Vec::new();
        let mut last_found = Value::Null;
        // Two rounds: with the visitor id, then (if the audio server refused every way) without it.
        for round in 0..2 {
            let r = match self.ytm_native_resolved(id, round == 1) {
                Ok(r) => r,
                Err(e) => {
                    // "YouTube says ..." and "no audio Redshift can play" are about this one song (unavailable, sign-in needed): that
                    // says nothing about the audio server, so only yt-dlp does this one and the lookup stays on. Three in a row, though,
                    // switch it off for a while: then it is not the song. An answer that is no song's details at all (a refusal of
                    // the call itself) switches it off at once; no network decides nothing.
                    let text = e.to_string();
                    let this_song = matches!(&e, Error::Network(m) if m.starts_with("YouTube says") || m.starts_with("this song has no audio"));
                    let nothing = no_network(&e);
                    if (!this_song && !nothing) || (this_song && st.native_strikes.fetch_add(1, Ordering::Relaxed) + 1 >= 3) {
                        self.ytm_native_off();
                        self.record_ytm_public("YouTube Music: the own song lookup does not work right now; yt-dlp is used for a while", "https://www.youtube.com/", None, Some(text));
                    }
                    self.record_ytm_public(&format!("YouTube Music: own song lookup could not find this song ({e}); yt-dlp does this one"), "https://www.youtube.com/", None, Some(e.to_string()));
                    return Err(e);
                }
            };
            last_found = r.summary.clone();
            // An ordinary Range header first: its answer (206) says how large the song is. The range in the
            // address is the second choice (its answer is a plain 200 with no size).
            // The client that found the address is the one whose user agent goes with it.
            let ua = r.summary["native"].as_str().and_then(native_client).map_or("", |c| c.ua);
            for (query, client_ua) in [(false, false), (false, true), (true, false), (true, true)] {
                let mut tryout = r.clone();
                tryout.headers = vec![("User-Agent".into(), if client_ua { ua } else { BROWSER_UA }.into()), ("Accept-Language".into(), "en-US,en;q=0.5".into())];
                match self.ytm_open_audio(&tryout, Some((0, CHECK_BYTES - 1)), false, query) {
                    Ok(mut b) if matches!(b.status, 200 | 206) => {
                        let mut buf = Vec::new();
                        let _ = Read::read_to_end(&mut Read::take(&mut b.reader, CHECK_BYTES), &mut buf);
                        if !buf.is_empty() {
                            st.query_range.store(query, Ordering::Relaxed);
                            st.native_client_ua.store(client_ua, Ordering::Relaxed);
                            // The address that just worked is kept: the song's real start does not look it up again.
                            st.resolved.lock().insert(id.to_string(), tryout);
                            st.native.store(1, Ordering::Release);
                            st.native_strikes.store(0, Ordering::Relaxed);
                            self.record_ytm_public(if round == 1 { "YouTube Music: own song lookup works without the visitor id (songs start without yt-dlp)" } else { "YouTube Music: own song lookup works (songs start without yt-dlp)" }, "https://www.youtube.com/", Some(b.status), None);
                            return Ok(());
                        }
                        statuses.push(0);
                    }
                    Ok(b) => statuses.push(b.status),
                    Err(_) => statuses.push(1),
                }
            }
            st.resolved.lock().remove(id);
        }
        // An address the audio server refused is not kept for yt-dlp's side to pick up.
        st.resolved.lock().remove(id);
        // Switched off for a few minutes only: it is tried again later.
        self.ytm_native_off();
        let said = statuses.iter().map(u16::to_string).collect::<Vec<_>>().join(", ");
        self.record_ytm_public(&format!("YouTube Music: the audio server refuses addresses from the own lookup ({said}); yt-dlp is used for now, the own lookup is tried again in a few minutes"), "https://www.youtube.com/", statuses.first().copied(), None);
        self.save_debug("native-audio", &json!({"found": last_found, "answers": statuses}), statuses.first().copied().unwrap_or(0), "");
        Ok(())
    }
}

/// Reads the player call's answer: the best AAC audio format that has an address of its own.
pub(super) fn parse_player(v: &Value, c: &NativeClient, client_ua: bool) -> Result<Resolved> {
    let play = &v["playabilityStatus"];
    let status = play["status"].as_str().unwrap_or("");
    if status != "OK" {
        let reason = play["reason"].as_str().or_else(|| play["errorScreen"]["playerErrorMessageRenderer"]["reason"]["simpleText"].as_str()).unwrap_or("");
        return Err(Error::Network(format!("YouTube says {} ({})", if status.is_empty() { "no answer" } else { status }, reason.chars().take(120).collect::<String>())));
    }
    let formats: Vec<&Value> = v["streamingData"]["adaptiveFormats"].as_array().into_iter().flatten().collect();
    let mime = |f: &Value| f["mimeType"].as_str().unwrap_or("").to_string();
    let best = formats
        .iter()
        .filter(|f| mime(f).starts_with("audio/mp4") && f["url"].as_str().is_some())
        .max_by_key(|f| if f["itag"].as_u64() == Some(140) { u64::MAX } else { f["bitrate"].as_u64().unwrap_or(0) })
        .copied()
        .ok_or_else(|| {
            let shape: Vec<String> = formats.iter().take(8).map(|f| format!("{} {} {}", f["itag"], mime(f), if f["url"].is_string() { "address" } else if f["signatureCipher"].is_string() { "cipher" } else { "none" })).collect();
            Error::Network(format!("this song has no audio Redshift can play (it needs an AAC/M4A track); formats: {}", shape.join("; ")))
        })?;
    let url = best["url"].as_str().unwrap_or("").to_string();
    let num = |k: &str| best.get(k).and_then(|x| x.as_str().and_then(|s| s.parse::<f64>().ok()).or_else(|| x.as_f64()));
    let query: Vec<&str> = url.split_once('?').map_or("", |(_, q)| q).split('&').collect();
    let param = |k: &str| query.iter().find_map(|kv| kv.strip_prefix(&format!("{k}=")));
    let m = mime(best);
    let acodec = m.split("codecs=\"").nth(1).and_then(|s| s.split('"').next()).unwrap_or("mp4a.40.2").to_string();
    let summary = json!({
        "native": c.name, "itag": best["itag"], "mime": m, "bitrate": best["bitrate"], "quality": best["audioQuality"],
        "host": url.split('/').nth(2), "path": url.split('/').nth(3).map(|p| p.split('?').next().unwrap_or("")),
        "client": param("c"), "has_pot": param("pot").is_some(), "has_n": param("n").is_some(), "ratebypass": param("ratebypass"),
        "query_names": query.iter().map(|kv| kv.split('=').next().unwrap_or("")).collect::<Vec<_>>(),
        "ip_is_v6": param("ip").map(|ip| ip.contains(':') || ip.contains("%3A") || ip.contains("%3a")),
        "formats": formats.iter().take(12).map(|f| json!({"itag": f["itag"], "mime": mime(f), "address": f["url"].is_string(), "cipher": f["signatureCipher"].is_string()})).collect::<Vec<_>>(),
        "expires_in": v["streamingData"]["expiresInSeconds"],
    });
    Ok(Resolved {
        expires: expiry_of(&url),
        headers: vec![("User-Agent".into(), if client_ua { c.ua } else { BROWSER_UA }.into()), ("Accept-Language".into(), "en-US,en;q=0.5".into())],
        ext: "m4a".into(),
        acodec,
        abr: num("averageBitrate").or_else(|| num("bitrate")).map(|b| b / 1000.0),
        asr: num("audioSampleRate").map(|x| x as u32),
        filesize: num("contentLength").map(|x| x as u64).or_else(|| param("clen").and_then(|s| s.parse().ok())),
        duration: num("approxDurationMs").map(|ms| ms / 1000.0).or_else(|| param("dur").and_then(|s| s.parse().ok())),
        summary,
        at: super::now_secs(),
        tracking: v["playbackTracking"]["videostatsPlaybackUrl"]["baseUrl"].as_str().filter(|u| u.starts_with("https://s.youtube.com/api/stats/") && u.len() < 2000).map(str::to_string),
        url,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn visionos() -> NativeClient {
        native_client("visionos").unwrap()
    }

    #[test]
    fn the_best_aac_format_with_an_address_is_chosen() {
        let v = json!({"playabilityStatus": {"status": "OK"}, "streamingData": {"adaptiveFormats": [
            {"itag": 251, "mimeType": "audio/webm; codecs=\"opus\"", "bitrate": 160000, "url": "https://a.googlevideo.com/videoplayback?itag=251"},
            {"itag": 139, "mimeType": "audio/mp4; codecs=\"mp4a.40.5\"", "bitrate": 48000, "url": "https://a.googlevideo.com/videoplayback?itag=139"},
            {"itag": 140, "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"", "bitrate": 130000, "contentLength": "3000000", "audioSampleRate": "44100", "approxDurationMs": "215000",
             "url": "https://a.googlevideo.com/videoplayback?expire=4102444800&itag=140&ip=1.2.3.4&n=abc&sig=SECRET"}]}});
        let r = parse_player(&v, &visionos(), false).unwrap();
        assert!(r.url.contains("itag=140"));
        assert_eq!((r.ext.as_str(), r.acodec.as_str(), r.asr, r.filesize), ("m4a", "mp4a.40.2", Some(44100), Some(3_000_000)));
        assert_eq!(r.duration, Some(215.0));
        assert_eq!(r.expires, 4_102_444_800);
        assert!(r.headers.iter().any(|(k, v)| k == "User-Agent" && v == BROWSER_UA));
        assert!(!r.summary.to_string().contains("SECRET"), "no address values are kept");
        let r = parse_player(&v, &visionos(), true).unwrap();
        assert!(r.headers.iter().any(|(k, v)| k == "User-Agent" && v.contains("Safari")), "the client's own user agent when asked");
    }

    #[test]
    fn a_song_that_cannot_be_played_is_explained() {
        let v = json!({"playabilityStatus": {"status": "LOGIN_REQUIRED", "reason": "Sign in to confirm your age"}});
        let e = parse_player(&v, &visionos(), false).unwrap_err().to_string();
        assert!(e.contains("LOGIN_REQUIRED") && e.contains("Sign in"), "{e}");
        let v = json!({"playabilityStatus": {"status": "OK"}, "streamingData": {"adaptiveFormats": [{"itag": 140, "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"", "signatureCipher": "s=x&url=y"}]}});
        let e = parse_player(&v, &visionos(), false).unwrap_err().to_string();
        assert!(e.contains("no audio") && e.contains("cipher"), "{e}");
    }

    #[test]
    fn only_the_known_clients_exist() {
        for n in ["visionos", "ios", "ios_producer", "android_vr", "android"] {
            assert!(native_client(n).is_some(), "{n}");
        }
        assert!(native_client("nothing").is_none());
    }
}
