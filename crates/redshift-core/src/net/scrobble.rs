//! Scrobbling: telling ListenBrainz and Last.fm what was listened to.
//!
//! Both are the person's own accounts and each is switched on separately. What is sent for a song is
//! its artist, title, album, length and the time it was started; nothing else. The accounts' secrets
//! (ListenBrainz token, Last.fm session key) go only in a request header or in the signed form, and
//! never into the request log (see `redact_form` in `net`).
//!
//! These functions only talk; deciding when a song counts, keeping what could not be sent and
//! retrying belong to `app::scrobble`.

use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{encode_query, Net, Request};
use crate::error::{Error, Result};

pub const LISTENBRAINZ_HOST: &str = "api.listenbrainz.org";
pub const LASTFM_HOST: &str = "ws.audioscrobbler.com";
pub const LISTENBRAINZ_BASE: &str = "https://api.listenbrainz.org";
pub const LASTFM_BASE: &str = "https://ws.audioscrobbler.com/2.0/";

/// The most scrobbles Last.fm takes in one request.
pub const LASTFM_BATCH: usize = 50;
/// The most listens sent to ListenBrainz in one request.
pub const LISTENBRAINZ_BATCH: usize = 100;

/// One song that was listened to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Listen {
    pub artist: String,
    pub title: String,
    #[serde(default)]
    pub album: String,
    #[serde(default)]
    pub duration_secs: Option<u32>,
    /// When the song was started, seconds since 1970.
    pub listened_at: u64,
}

/// How a try at sending went.
#[derive(Debug, Clone, PartialEq)]
pub enum Sent {
    Done,
    /// The service took the request but would not have these (a listen it cannot use): nothing to retry.
    Dropped(String),
    /// Could not be sent now (no network, the service busy): keep them and try again later.
    Later(String),
    /// The account was refused (token or session no longer good): stop and ask the person to connect again.
    Refused(String),
}

fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

// ---- ListenBrainz ----

/// Asks whether a token is good and whose it is.
pub fn listenbrainz_validate(net: &Net, base: &str, token: &str) -> Result<String> {
    let url = format!("{}/1/validate-token", base.trim_end_matches('/'));
    let auth = format!("Token {}", token.trim());
    let r = net.get(&Request::new(&url, "ListenBrainz: check the token").auth(&auth))?;
    let v: Value = serde_json::from_str(&r.body).map_err(|_| Error::Network("ListenBrainz sent an answer Redshift cannot read".into()))?;
    if r.status == 200 && v["valid"].as_bool() == Some(true) {
        return Ok(v["user_name"].as_str().unwrap_or("").to_string());
    }
    Err(Error::Network(if r.status == 200 || r.status == 401 { "ListenBrainz does not know this token".to_string() } else { format!("ListenBrainz answered {}", r.status) }))
}

fn listenbrainz_track(l: &Listen, with_time: bool) -> Value {
    let mut meta = json!({
        "artist_name": l.artist,
        "track_name": l.title,
        "additional_info": {
            "media_player": "Redshift",
            "media_player_version": version(),
            "submission_client": "Redshift",
            "submission_client_version": version(),
        },
    });
    if !l.album.is_empty() {
        meta["release_name"] = json!(l.album);
    }
    if let Some(d) = l.duration_secs {
        meta["additional_info"]["duration_ms"] = json!(u64::from(d) * 1000);
    }
    if with_time {
        json!({"listened_at": l.listened_at, "track_metadata": meta})
    } else {
        json!({"track_metadata": meta})
    }
}

/// Sends listens (or, with `playing_now`, the one song playing now).
pub fn listenbrainz_submit(net: &Net, base: &str, token: &str, listens: &[Listen], playing_now: bool) -> Sent {
    if listens.is_empty() {
        return Sent::Done;
    }
    let kind = if playing_now {
        "playing_now"
    } else if listens.len() == 1 {
        "single"
    } else {
        "import"
    };
    let body = json!({"listen_type": kind, "payload": listens.iter().map(|l| listenbrainz_track(l, !playing_now)).collect::<Vec<_>>()}).to_string();
    let url = format!("{}/1/submit-listens", base.trim_end_matches('/'));
    let auth = format!("Token {}", token.trim());
    let purpose = if playing_now { "ListenBrainz: now playing" } else { "ListenBrainz: scrobble" };
    match net.get(&Request::new(&url, purpose).post_json(&body).auth(&auth)) {
        Ok(r) => match r.status {
            200 => Sent::Done,
            401 => Sent::Refused("ListenBrainz no longer accepts the token; connect again in Settings".into()),
            429 | 500..=599 => Sent::Later(format!("ListenBrainz answered {}", r.status)),
            s => Sent::Dropped(format!("ListenBrainz answered {s}")),
        },
        Err(Error::Offline) => Sent::Later("online features are off".into()),
        Err(e) => Sent::Later(e.to_string()),
    }
}

// ---- Last.fm ----

fn md5_hex(s: &str) -> String {
    let mut h = Md5::new();
    h.update(s.as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Last.fm's request signature: the parameters sorted by name, each name followed by its value, then the
/// shared secret, all run through MD5. `format` is not signed.
pub fn lastfm_signature(params: &[(String, String)], secret: &str) -> String {
    let mut sorted: Vec<&(String, String)> = params.iter().filter(|(k, _)| k != "format" && k != "callback").collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    let mut text = String::new();
    for (k, v) in sorted {
        text.push_str(k);
        text.push_str(v);
    }
    text.push_str(secret);
    md5_hex(&text)
}

/// One signed call to Last.fm; returns the HTTP status and the JSON answer.
fn lastfm_call(net: &Net, base: &str, key: &str, secret: &str, method: &str, mut params: Vec<(String, String)>, session: Option<&str>, purpose: &str) -> Result<(u16, Value)> {
    params.push(("method".into(), method.into()));
    params.push(("api_key".into(), key.into()));
    if let Some(sk) = session {
        params.push(("sk".into(), sk.into()));
    }
    let sig = lastfm_signature(&params, secret);
    params.push(("api_sig".into(), sig));
    params.push(("format".into(), "json".into()));
    let body = params.iter().map(|(k, v)| format!("{}={}", encode_query(k), encode_query(v))).collect::<Vec<_>>().join("&");
    let r = net.get(&Request::new(base, purpose).post_form(&body))?;
    let v: Value = serde_json::from_str(&r.body).unwrap_or(Value::Null);
    Ok((r.status, v))
}

/// Last.fm's own error numbers that mean "the account's session is no longer good" or "this key is not allowed".
fn lastfm_refused(code: i64) -> bool {
    matches!(code, 4 | 9 | 10 | 14 | 26)
}

/// Last.fm's numbers for "busy, try again".
fn lastfm_busy(code: i64) -> bool {
    matches!(code, 8 | 11 | 16 | 29)
}

/// Signs in with a user name and password (sent once, over HTTPS, to Last.fm only and not kept) and returns
/// the account's name and its session key.
pub fn lastfm_session(net: &Net, base: &str, key: &str, secret: &str, user: &str, password: &str) -> Result<(String, String)> {
    let params = vec![("username".to_string(), user.trim().to_string()), ("password".to_string(), password.to_string())];
    let (status, v) = lastfm_call(net, base, key, secret, "auth.getMobileSession", params, None, "Last.fm: sign in")?;
    if let (Some(name), Some(sk)) = (v["session"]["name"].as_str(), v["session"]["key"].as_str()) {
        return Ok((name.to_string(), sk.to_string()));
    }
    let message = v["message"].as_str().map(str::to_string).unwrap_or_else(|| format!("Last.fm answered {status}"));
    Err(Error::Network(format!("Last.fm: {message}")))
}

fn lastfm_outcome(status: u16, v: &Value, count: usize) -> Sent {
    if let Some(code) = v["error"].as_i64() {
        let message = v["message"].as_str().unwrap_or("an error").to_string();
        return if lastfm_refused(code) {
            Sent::Refused(format!("Last.fm: {message}; connect again in Settings"))
        } else if lastfm_busy(code) {
            Sent::Later(format!("Last.fm: {message}"))
        } else {
            Sent::Dropped(format!("Last.fm: {message}"))
        };
    }
    match status {
        200 => {
            // "ignored" ones (too old, bad artist) are not worth trying again.
            let ignored = v["scrobbles"]["@attr"]["ignored"].as_u64().unwrap_or(0);
            if ignored as usize >= count && count > 0 {
                Sent::Dropped("Last.fm ignored the scrobble".into())
            } else {
                Sent::Done
            }
        }
        429 | 500..=599 => Sent::Later(format!("Last.fm answered {status}")),
        s => Sent::Dropped(format!("Last.fm answered {s}")),
    }
}

/// Sends up to [`LASTFM_BATCH`] scrobbles.
pub fn lastfm_scrobble(net: &Net, base: &str, key: &str, secret: &str, session: &str, listens: &[Listen]) -> Sent {
    if listens.is_empty() {
        return Sent::Done;
    }
    let mut params = Vec::new();
    for (i, l) in listens.iter().take(LASTFM_BATCH).enumerate() {
        params.push((format!("artist[{i}]"), l.artist.clone()));
        params.push((format!("track[{i}]"), l.title.clone()));
        params.push((format!("timestamp[{i}]"), l.listened_at.to_string()));
        if !l.album.is_empty() {
            params.push((format!("album[{i}]"), l.album.clone()));
        }
        if let Some(d) = l.duration_secs {
            params.push((format!("duration[{i}]"), d.to_string()));
        }
    }
    let count = listens.len().min(LASTFM_BATCH);
    match lastfm_call(net, base, key, secret, "track.scrobble", params, Some(session), "Last.fm: scrobble") {
        Ok((status, v)) => lastfm_outcome(status, &v, count),
        Err(Error::Offline) => Sent::Later("online features are off".into()),
        Err(e) => Sent::Later(e.to_string()),
    }
}

/// Tells Last.fm what is playing now.
pub fn lastfm_now_playing(net: &Net, base: &str, key: &str, secret: &str, session: &str, l: &Listen) -> Sent {
    let mut params = vec![("artist".to_string(), l.artist.clone()), ("track".to_string(), l.title.clone())];
    if !l.album.is_empty() {
        params.push(("album".into(), l.album.clone()));
    }
    if let Some(d) = l.duration_secs {
        params.push(("duration".into(), d.to_string()));
    }
    match lastfm_call(net, base, key, secret, "track.updateNowPlaying", params, Some(session), "Last.fm: now playing") {
        Ok((status, v)) => lastfm_outcome(status, &v, 0),
        Err(Error::Offline) => Sent::Later("online features are off".into()),
        Err(e) => Sent::Later(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::testserver::*;

    fn net(dir: &std::path::Path) -> Net {
        let n = Net::new(dir, "redshift-test/0.0", &["127.0.0.1"]);
        n.set_enabled(true);
        n
    }

    fn song(t: &str, at: u64) -> Listen {
        Listen { artist: "Artist & Co".into(), title: t.into(), album: "Alb um".into(), duration_secs: Some(200), listened_at: at }
    }

    #[test]
    fn the_signature_is_the_sorted_parameters_and_the_secret() {
        // The example from Last.fm's own documentation shape: names and values in name order, then the secret.
        let p = vec![("method".to_string(), "auth.getMobileSession".to_string()), ("api_key".to_string(), "xxx".to_string()), ("username".to_string(), "u".to_string()), ("format".to_string(), "json".to_string())];
        assert_eq!(lastfm_signature(&p, "sec"), md5_hex("api_keyxxxmethodauth.getMobileSessionusernameusec"));
    }

    #[test]
    fn listenbrainz_gets_the_token_in_a_header_and_the_song_in_the_body() {
        let d = tempfile::tempdir().unwrap();
        let s = start(vec![reply(200, r#"{"code":200,"message":"Token valid.","valid":true,"user_name":"ada"}"#), reply(200, r#"{"status":"ok"}"#), reply(401, r#"{"code":401}"#), reply(503, "busy"), reply(503, "busy"), reply(400, "bad")]);
        let n = net(d.path());
        assert_eq!(listenbrainz_validate(&n, &s.base, "tok-1").unwrap(), "ada");
        assert_eq!(listenbrainz_submit(&n, &s.base, "tok-1", &[song("One", 1_700_000_000)], false), Sent::Done);
        let sent = s.requests.lock().clone();
        assert!(sent[0].to_lowercase().contains("authorization: token tok-1"), "{}", sent[0]);
        assert!(sent[1].contains("\"listen_type\":\"single\"") && sent[1].contains("\"listened_at\":1700000000") && sent[1].contains("\"artist_name\":\"Artist & Co\"") && sent[1].contains("\"duration_ms\":200000") && sent[1].contains("\"release_name\":\"Alb um\""), "{}", sent[1]);
        assert!(matches!(listenbrainz_submit(&n, &s.base, "tok-1", &[song("Two", 2)], false), Sent::Refused(_)));
        assert!(matches!(listenbrainz_submit(&n, &s.base, "tok-1", &[song("Two", 2)], false), Sent::Later(_)));
        assert!(matches!(listenbrainz_submit(&n, &s.base, "tok-1", &[song("Two", 2), song("Three", 3)], false), Sent::Dropped(_)));
        // the log never shows the token (it travels in a header) and says what was sent
        let log = n.log();
        assert!(log.iter().all(|l| !l.url.contains("tok-1")));
        assert!(log.iter().any(|l| l.purpose == "ListenBrainz: scrobble" && l.url.contains("Artist & Co")));
    }

    #[test]
    fn a_batch_is_an_import_and_now_playing_carries_no_time() {
        let d = tempfile::tempdir().unwrap();
        let s = start(vec![reply(200, "{}")]);
        let n = net(d.path());
        listenbrainz_submit(&n, &s.base, "t", &[song("A", 5), song("B", 6)], false);
        listenbrainz_submit(&n, &s.base, "t", &[song("A", 5)], true);
        let sent = s.requests.lock().clone();
        assert!(sent[0].contains("\"listen_type\":\"import\"") && sent[0].contains("\"listened_at\":6"));
        assert!(sent[1].contains("\"listen_type\":\"playing_now\"") && !sent[1].contains("listened_at"));
    }

    #[test]
    fn lastfm_signs_in_and_scrobbles_with_a_signed_form_and_keeps_secrets_out_of_the_log() {
        let d = tempfile::tempdir().unwrap();
        let s = start(vec![
            reply(200, r#"{"session":{"name":"ada","key":"SK123","subscriber":0}}"#),
            reply(200, r#"{"scrobbles":{"@attr":{"accepted":2,"ignored":0}}}"#),
            reply(200, r#"{"error":9,"message":"Invalid session key - Please re-authenticate"}"#),
            reply(200, r#"{"error":29,"message":"Rate limit exceeded"}"#),
            reply(200, r#"{"scrobbles":{"@attr":{"accepted":0,"ignored":2}}}"#),
        ]);
        let n = net(d.path());
        let (name, sk) = lastfm_session(&n, &s.base, "KEY", "SECRET", "ada", "p@ss word").unwrap();
        assert_eq!((name.as_str(), sk.as_str()), ("ada", "SK123"));
        assert_eq!(lastfm_scrobble(&n, &s.base, "KEY", "SECRET", "SK123", &[song("One", 10), song("Two", 20)]), Sent::Done);
        let sent = s.requests.lock().clone();
        assert!(sent[0].contains("password=p%40ss%20word") && sent[0].contains("method=auth.getMobileSession") && sent[0].contains("format=json"), "{}", sent[0]);
        let body = sent[1].split("\r\n\r\n").nth(1).unwrap();
        assert!(body.contains("artist%5B0%5D=Artist%20%26%20Co") && body.contains("track%5B1%5D=Two") && body.contains("timestamp%5B1%5D=20") && body.contains("sk=SK123") && body.contains("method=track.scrobble"), "{body}");
        // the signature in the body is the one the rule gives for the other fields
        let fields: Vec<(String, String)> = body.split('&').filter_map(|kv| kv.split_once('=')).map(|(k, v)| (k.replace("%5B", "[").replace("%5D", "]"), v.replace("%20", " ").replace("%26", "&").replace("%40", "@"))).collect();
        let sig = fields.iter().find(|(k, _)| k == "api_sig").unwrap().1.clone();
        let rest: Vec<(String, String)> = fields.iter().filter(|(k, _)| k != "api_sig").cloned().collect();
        assert_eq!(sig, lastfm_signature(&rest, "SECRET"));
        assert!(matches!(lastfm_scrobble(&n, &s.base, "KEY", "SECRET", "SK123", &[song("One", 10)]), Sent::Refused(_)));
        assert!(matches!(lastfm_scrobble(&n, &s.base, "KEY", "SECRET", "SK123", &[song("One", 10)]), Sent::Later(_)));
        assert!(matches!(lastfm_scrobble(&n, &s.base, "KEY", "SECRET", "SK123", &[song("One", 10), song("Two", 20)]), Sent::Dropped(_)));
        let log = n.log();
        for l in &log {
            for secret in ["SK123", "p%40ss", "SECRET"] {
                assert!(!l.url.contains(secret), "{} shows a secret: {}", l.purpose, l.url);
            }
            assert!(!l.url.contains("api_sig=") || l.url.contains("api_sig=…"));
        }
        assert!(log.iter().any(|l| l.url.contains("track%5B1%5D=Two") || l.url.contains("track[1]=Two") || l.url.contains("track%5B1%5D")));
    }

    #[test]
    fn a_wrong_password_is_explained() {
        let d = tempfile::tempdir().unwrap();
        let s = start(vec![reply(200, r#"{"error":4,"message":"Invalid authentication token supplied"}"#)]);
        let n = net(d.path());
        let e = lastfm_session(&n, &s.base, "K", "S", "u", "bad").unwrap_err().to_string();
        assert!(e.contains("Invalid authentication"), "{e}");
    }

    #[test]
    fn nothing_is_sent_while_online_features_are_off() {
        let d = tempfile::tempdir().unwrap();
        let n = Net::new(d.path(), "t", &["127.0.0.1"]);
        assert!(matches!(listenbrainz_submit(&n, "http://127.0.0.1:1", "t", &[song("A", 1)], false), Sent::Later(_)));
        assert!(matches!(lastfm_scrobble(&n, "http://127.0.0.1:1/", "k", "s", "sk", &[song("A", 1)]), Sent::Later(_)));
    }
}
