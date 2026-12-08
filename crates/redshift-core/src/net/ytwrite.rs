//! What a signed-in person can change in their YouTube Music account: like a song, save an album or
//! playlist, make, rename and delete playlists, add and remove songs, follow an artist, and tell the
//! service what was listened to. Every call is signed like the browsing calls (see `ytauth`) and
//! refuses to run without a sign-in. The shapes follow what the web page itself sends; none has been
//! tried against the real service from the sandbox, so every failure is explained in plain words.

use super::ytmusic::HOST;
use super::{Error, Net, Result};
use crate::util::valid_video_id;
use serde_json::{json, Value};

/// How a song (or playlist) is rated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rating {
    Like,
    Dislike,
    /// Neither: takes a like or dislike back.
    None,
}

fn valid_playlist_id(id: &str) -> bool {
    (2..=80).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// A playlist id without the `VL` the browse calls put in front of it.
fn plain_playlist(id: &str) -> Result<String> {
    let id = id.strip_prefix("VL").unwrap_or(id);
    if valid_playlist_id(id) { Ok(id.to_string()) } else { Err(Error::Network("not a YouTube Music playlist".into())) }
}

fn clean(text: &str, max: usize, what: &str) -> Result<String> {
    let t = text.trim();
    if t.chars().count() > max || t.chars().any(char::is_control) {
        return Err(Error::Network(format!("the {what} is too long or has characters YouTube Music does not take")));
    }
    Ok(t.to_string())
}

fn channel_ok(id: &str) -> bool {
    (10..=40).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

impl Net {
    fn require_account(&self) -> Result<()> {
        self.require_ytm()?;
        if !self.ytm_signed_in() {
            return Err(Error::Network("Sign in to YouTube Music first (Settings > Online > YouTube Music > Account)".into()));
        }
        Ok(())
    }

    /// A call that changes the account. YouTube Music answers an error object when it did not work.
    fn ytm_write(&self, endpoint: &str, body: Value, what: &str) -> Result<Value> {
        self.require_account()?;
        let reply = self.ytm_post(endpoint, body, "", what)?;
        if let Some(e) = reply.get("error") {
            let msg = e["message"].as_str().unwrap_or("it did not say why");
            return Err(Error::Network(format!("YouTube Music did not do that: {msg}")));
        }
        Ok(reply)
    }

    /// Like, dislike or take back a rating for a song.
    pub fn ytm_rate_song(&self, video_id: &str, rating: Rating) -> Result<()> {
        if !valid_video_id(video_id) {
            return Err(Error::Network("not a YouTube Music song".into()));
        }
        let endpoint = match rating {
            Rating::Like => "like/like",
            Rating::Dislike => "like/dislike",
            Rating::None => "like/removelike",
        };
        self.ytm_write(endpoint, json!({"target": {"videoId": video_id}}), "YouTube Music: rate a song")?;
        Ok(())
    }

    /// Save an album or playlist to the library (like) or take it out again.
    pub fn ytm_save_playlist(&self, playlist_id: &str, save: bool) -> Result<()> {
        let id = plain_playlist(playlist_id)?;
        let endpoint = if save { "like/like" } else { "like/removelike" };
        self.ytm_write(endpoint, json!({"target": {"playlistId": id}}), "YouTube Music: save to the library")?;
        Ok(())
    }

    /// Makes a playlist (private unless `privacy` is "PUBLIC" or "UNLISTED") and returns its id.
    pub fn ytm_create_playlist(&self, title: &str, description: &str, privacy: &str, video_ids: &[String]) -> Result<String> {
        let title = clean(title, 150, "title")?;
        if title.is_empty() {
            return Err(Error::Network("a playlist needs a name".into()));
        }
        let description = clean(description, 5000, "description")?;
        let privacy = match privacy {
            "PUBLIC" | "UNLISTED" => privacy,
            _ => "PRIVATE",
        };
        if video_ids.len() > 200 || !video_ids.iter().all(|v| valid_video_id(v)) {
            return Err(Error::Network("those are not YouTube Music songs".into()));
        }
        let mut body = json!({"title": title, "description": description, "privacyStatus": privacy});
        if !video_ids.is_empty() {
            body["videoIds"] = json!(video_ids);
        }
        let reply = self.ytm_write("playlist/create", body, "YouTube Music: new playlist")?;
        reply["playlistId"].as_str().filter(|id| valid_playlist_id(id)).map(str::to_string).ok_or_else(|| Error::Network("YouTube Music did not say that it made the playlist".into()))
    }

    pub fn ytm_delete_playlist(&self, playlist_id: &str) -> Result<()> {
        let id = plain_playlist(playlist_id)?;
        self.ytm_write("playlist/delete", json!({"playlistId": id}), "YouTube Music: delete a playlist")?;
        Ok(())
    }

    /// Changes to one of the person's playlists, applied together.
    fn ytm_edit_playlist(&self, playlist_id: &str, actions: Vec<Value>, what: &str) -> Result<()> {
        let id = plain_playlist(playlist_id)?;
        let reply = self.ytm_write("browse/edit_playlist", json!({"playlistId": id, "actions": actions}), what)?;
        match reply["status"].as_str() {
            Some(s) if s.contains("SUCCEEDED") => Ok(()),
            Some(s) => Err(Error::Network(format!("YouTube Music did not change the playlist ({s})"))),
            None => Err(Error::Network("YouTube Music did not say that it changed the playlist".into())),
        }
    }

    pub fn ytm_rename_playlist(&self, playlist_id: &str, title: &str, description: Option<&str>) -> Result<()> {
        let title = clean(title, 150, "title")?;
        if title.is_empty() {
            return Err(Error::Network("a playlist needs a name".into()));
        }
        let mut actions = vec![json!({"action": "ACTION_SET_PLAYLIST_NAME", "playlistName": title})];
        if let Some(d) = description {
            actions.push(json!({"action": "ACTION_SET_PLAYLIST_DESCRIPTION", "playlistDescription": clean(d, 5000, "description")?}));
        }
        self.ytm_edit_playlist(playlist_id, actions, "YouTube Music: rename a playlist")
    }

    /// Adds songs; one that is already in the playlist is skipped by YouTube Music.
    pub fn ytm_add_to_playlist(&self, playlist_id: &str, video_ids: &[String]) -> Result<()> {
        if video_ids.is_empty() || video_ids.len() > 200 || !video_ids.iter().all(|v| valid_video_id(v)) {
            return Err(Error::Network("those are not YouTube Music songs".into()));
        }
        let actions = video_ids.iter().map(|v| json!({"action": "ACTION_ADD_VIDEO", "addedVideoId": v, "dedupeOption": "DEDUPE_OPTION_SKIP"})).collect();
        self.ytm_edit_playlist(playlist_id, actions, "YouTube Music: add to a playlist")
    }

    /// Takes songs out; each needs the id the playlist gave that place (`set_id`, from the playlist page).
    pub fn ytm_remove_from_playlist(&self, playlist_id: &str, songs: &[(String, String)]) -> Result<()> {
        let ok = |s: &str| !s.is_empty() && s.len() <= 120 && s.bytes().all(|b| b.is_ascii_graphic());
        if songs.is_empty() || songs.len() > 200 || !songs.iter().all(|(v, s)| valid_video_id(v) && ok(s)) {
            return Err(Error::Network("Redshift cannot tell which entries to remove; reload the playlist".into()));
        }
        let actions = songs.iter().map(|(v, s)| json!({"action": "ACTION_REMOVE_VIDEO", "removedVideoId": v, "setVideoId": s})).collect();
        self.ytm_edit_playlist(playlist_id, actions, "YouTube Music: remove from a playlist")
    }

    /// Follow or stop following an artist (or channel).
    pub fn ytm_subscribe(&self, channel_id: &str, follow: bool) -> Result<()> {
        if !channel_ok(channel_id) {
            return Err(Error::Network("not a YouTube Music artist".into()));
        }
        let endpoint = if follow { "subscription/subscribe" } else { "subscription/unsubscribe" };
        self.ytm_write(endpoint, json!({"channelIds": [channel_id]}), "YouTube Music: follow an artist")?;
        Ok(())
    }

    /// Tells the service a song was listened to, so it shows in the person's history and shapes
    /// their recommendations. Uses the address the song's own lookup handed out; a song found some
    /// other way has none and is left out.
    pub fn ytm_report_listen(&self, video_id: &str) -> Result<bool> {
        self.require_account()?;
        let Some(base) = self.ytm.resolved.lock().get(video_id).and_then(|r| r.tracking.clone()) else {
            self.note("YouTube Music: history", Some("this song's lookup gave no tracking address".into()));
            return Ok(false);
        };
        const CPN: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ-_";
        let seed = (super::now_secs() as u128).wrapping_mul(6364136223846793005).wrapping_add(video_id.bytes().fold(0u128, |a, b| a.wrapping_mul(31).wrapping_add(u128::from(b))));
        let cpn: String = (0..16).map(|i| CPN[((seed >> (i * 6)) & 63) as usize % 64] as char).collect();
        let url = format!("{base}{}ver=2&c=WEB_REMIX&cpn={cpn}", if base.contains('?') { "&" } else { "?" });
        self.check_ytm_url(&url, super::ytmusic::Kind::Tracking)?;
        let (cookie, authorization) = self.ytm_credentials();
        let mut req = self
            .agent
            .get(&url)
            .header("User-Agent", super::ytmusic::USER_AGENT)
            .header("Accept", "*/*")
            .header("Origin", format!("https://{HOST}"))
            .header("Referer", format!("https://{HOST}/"))
            .header("Cookie", cookie.as_str())
            .header("X-Goog-AuthUser", "0");
        if let Some(a) = authorization.as_deref() {
            req = req.header("Authorization", a).header("X-Origin", format!("https://{HOST}"));
        }
        let status = match req.call() {
            Ok(r) => r.status().as_u16(),
            Err(e) => {
                self.note("YouTube Music: history", Some(e.to_string()));
                return Err(Error::Network(format!("could not reach YouTube Music: {e}")));
            }
        };
        self.record_ytm_public("YouTube Music: history", &url, Some(status), None);
        Ok((200..300).contains(&status))
    }
}

#[cfg(test)]
mod tests {
    use super::super::testserver::*;
    use super::*;

    fn signed_in(server: &Server, dir: &std::path::Path) -> Net {
        let n = Net::new(dir.join("cache"), "t", &[]);
        n.set_enabled(true);
        n.set_ytmusic_on(true);
        n.set_ytmusic_base_for_tests(&server.base);
        n.ytm_load_account(dir.join("account.bin"));
        n.ytm_assume_signed_in_for_tests("SID=s1; SAPISID=k/1; __Secure-3PSID=s3");
        n
    }

    const OK: &str = r#"{"status": "STATUS_SUCCEEDED"}"#;

    #[test]
    fn nothing_changes_without_a_sign_in() {
        let d = tempfile::tempdir().unwrap();
        let s = start(vec![reply(200, "{}")]);
        let n = Net::new(d.path().join("cache"), "t", &[]);
        n.set_enabled(true);
        n.set_ytmusic_on(true);
        n.set_ytmusic_base_for_tests(&s.base);
        let e = n.ytm_rate_song("dQw4w9WgXcQ", Rating::Like).unwrap_err().to_string();
        assert!(e.contains("Sign in"), "{e}");
        assert!(n.ytm_create_playlist("x", "", "PRIVATE", &[]).is_err() && n.ytm_delete_playlist("PLabc").is_err() && n.ytm_subscribe("UCabcdefghijkl", true).is_err());
        assert_eq!(s.hits.load(std::sync::atomic::Ordering::SeqCst), 0, "nothing was sent");
    }

    #[test]
    fn rating_and_saving_send_the_right_calls_and_refuse_bad_ids() {
        let d = tempfile::tempdir().unwrap();
        let s = start(vec![reply(200, "{}")]);
        let n = signed_in(&s, d.path());
        n.ytm_rate_song("dQw4w9WgXcQ", Rating::Like).unwrap();
        n.ytm_rate_song("dQw4w9WgXcQ", Rating::None).unwrap();
        n.ytm_rate_song("dQw4w9WgXcQ", Rating::Dislike).unwrap();
        n.ytm_save_playlist("VLPLabc_123", true).unwrap();
        let r = s.requests.lock().clone();
        assert!(r[0].starts_with("POST /youtubei/v1/like/like?") && r[0].contains("\"videoId\":\"dQw4w9WgXcQ\""), "{}", r[0]);
        assert!(r[1].starts_with("POST /youtubei/v1/like/removelike?"), "{}", r[1]);
        assert!(r[2].starts_with("POST /youtubei/v1/like/dislike?"), "{}", r[2]);
        assert!(r[3].contains("\"playlistId\":\"PLabc_123\"") && !r[3].contains("VLPL"), "the VL prefix is dropped: {}", r[3]);
        assert!(r[0].to_lowercase().contains("authorization: sapisidhash "), "signed");
        assert!(n.ytm_rate_song("short", Rating::Like).is_err() && n.ytm_save_playlist("a b", true).is_err());
        assert_eq!(s.hits.load(std::sync::atomic::Ordering::SeqCst), 4, "bad ids never leave the computer");
    }

    #[test]
    fn playlists_are_made_renamed_filled_emptied_and_deleted() {
        let d = tempfile::tempdir().unwrap();
        let s = start(vec![reply(200, r#"{"playlistId": "PLnew123"}"#), reply(200, OK), reply(200, OK), reply(200, OK), reply(200, "{}")]);
        let n = signed_in(&s, d.path());
        let ids = vec!["dQw4w9WgXcQ".to_string()];
        assert_eq!(n.ytm_create_playlist("  Road trip ", "", "bogus", &ids).unwrap(), "PLnew123");
        n.ytm_rename_playlist("VLPLnew123", "Road trip 2", Some("for the car")).unwrap();
        n.ytm_add_to_playlist("PLnew123", &ids).unwrap();
        n.ytm_remove_from_playlist("PLnew123", &[("dQw4w9WgXcQ".into(), "SET123".into())]).unwrap();
        n.ytm_delete_playlist("PLnew123").unwrap();
        let r = s.requests.lock().clone();
        assert!(r[0].starts_with("POST /youtubei/v1/playlist/create?") && r[0].contains("\"title\":\"Road trip\"") && r[0].contains("\"privacyStatus\":\"PRIVATE\"") && r[0].contains("\"videoIds\":[\"dQw4w9WgXcQ\"]"), "{}", r[0]);
        assert!(r[1].starts_with("POST /youtubei/v1/browse/edit_playlist?") && r[1].contains("ACTION_SET_PLAYLIST_NAME") && r[1].contains("Road trip 2") && r[1].contains("ACTION_SET_PLAYLIST_DESCRIPTION"), "{}", r[1]);
        assert!(r[2].contains("ACTION_ADD_VIDEO") && r[2].contains("DEDUPE_OPTION_SKIP"), "{}", r[2]);
        assert!(r[3].contains("ACTION_REMOVE_VIDEO") && r[3].contains("\"setVideoId\":\"SET123\""), "{}", r[3]);
        assert!(r[4].starts_with("POST /youtubei/v1/playlist/delete?") && r[4].contains("\"playlistId\":\"PLnew123\""), "{}", r[4]);
        assert!(n.ytm_create_playlist("", "", "PRIVATE", &[]).is_err());
        assert!(n.ytm_remove_from_playlist("PLnew123", &[("dQw4w9WgXcQ".into(), String::new())]).is_err(), "an entry without its id is refused");
    }

    #[test]
    fn a_refused_change_says_so() {
        let d = tempfile::tempdir().unwrap();
        let s = start(vec![reply(200, r#"{"error": {"message": "Not yours"}}"#), reply(200, r#"{"status": "STATUS_FAILED"}"#), reply(200, "{}")]);
        let n = signed_in(&s, d.path());
        assert!(n.ytm_rate_song("dQw4w9WgXcQ", Rating::Like).unwrap_err().to_string().contains("Not yours"));
        assert!(n.ytm_add_to_playlist("PLabc", &["dQw4w9WgXcQ".to_string()]).unwrap_err().to_string().contains("STATUS_FAILED"));
        assert!(n.ytm_rename_playlist("PLabc", "x", None).unwrap_err().to_string().contains("did not say"));
    }

    #[test]
    fn following_an_artist_and_reporting_a_listen() {
        let d = tempfile::tempdir().unwrap();
        let s = start(vec![reply(200, "{}")]);
        let n = signed_in(&s, d.path());
        n.ytm_subscribe("UCabcdefghijklmnop", true).unwrap();
        n.ytm_subscribe("UCabcdefghijklmnop", false).unwrap();
        let r = s.requests.lock().clone();
        assert!(r[0].starts_with("POST /youtubei/v1/subscription/subscribe?") && r[1].starts_with("POST /youtubei/v1/subscription/unsubscribe?"));
        assert!(n.ytm_subscribe("bad", true).is_err());
        // no tracking address known: nothing is sent
        assert!(!n.ytm_report_listen("dQw4w9WgXcQ").unwrap());
        assert_eq!(s.hits.load(std::sync::atomic::Ordering::SeqCst), 2);
        // with one (pointing at the test server) the ping is signed and carries the page's parameters
        n.ytm_set_tracking_for_tests("dQw4w9WgXcQ", &format!("{}/api/stats/playback?docid=abc&ei=1", s.base));
        assert!(n.ytm_report_listen("dQw4w9WgXcQ").unwrap());
        let last = s.requests.lock().last().unwrap().clone();
        assert!(last.starts_with("GET /api/stats/playback?docid=abc&ei=1&ver=2&c=WEB_REMIX&cpn="), "{last}");
        assert!(last.to_lowercase().contains("authorization: sapisidhash "), "{last}");
    }
}
