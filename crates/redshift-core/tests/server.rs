//! Songs from the person's own server: a fake Subsonic server on the loopback address (with Range
//! support) feeds the real player. The library fixtures are served as the "original files".

mod common;

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use crossbeam_channel::Receiver;
use parking_lot::Mutex;
use redshift_core::engine::{OfflineConfig, Player, PlayerConfig, PlayerEvent, Status};
use redshift_core::net::{Net, ServerConfig};
use redshift_core::util::{archive_song_path, server_song_path};

struct Server {
    base: String,
    ranges: Arc<Mutex<Vec<String>>>,
    hits: Arc<AtomicUsize>,
}

/// Serves `audio` at `/rest/stream` with Range support. (The login is not checked here; the
/// library's own tests cover that.)
fn server(audio: Vec<u8>, content_type: &'static str) -> Server {
    server_failing_first(audio, content_type, 0)
}

/// The same, but the first `fail_first` requests are answered with 403 (an expired address).
fn server_failing_first(audio: Vec<u8>, content_type: &'static str, fail_first: usize) -> Server {
    server_slow(audio, content_type, fail_first, 0)
}

/// The same, and every answer waits `delay_ms` first (a slow connection or a slow song lookup).
fn server_slow(audio: Vec<u8>, content_type: &'static str, fail_first: usize, delay_ms: u64) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let ranges = Arc::new(Mutex::new(Vec::new()));
    let hits = Arc::new(AtomicUsize::new(0));
    let (r, h) = (ranges.clone(), hits.clone());
    let audio = Arc::new(audio);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let (audio, r, h) = (audio.clone(), r.clone(), h.clone());
            std::thread::spawn(move || {
                let mut data = Vec::new();
                let mut buf = [0u8; 2048];
                while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => data.extend_from_slice(&buf[..n]),
                    }
                }
                std::thread::sleep(Duration::from_millis(delay_ms));
                let n = h.fetch_add(1, Ordering::SeqCst);
                if n < fail_first {
                    let _ = stream.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    return;
                }
                let text = String::from_utf8_lossy(&data).to_string();
                let range = text.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("range: bytes=").map(str::to_string));
                let total = audio.len();
                let (status, extra, body): (&str, String, &[u8]) = match range.as_deref().and_then(|r| r.split_once('-')) {
                    Some((a, b)) => {
                        r.lock().push(format!("{a}-{b}"));
                        let a: usize = a.parse().unwrap_or(0);
                        let b: usize = b.parse().unwrap_or(total - 1).min(total - 1);
                        ("206 Partial Content", format!("Content-Range: bytes {a}-{b}/{total}\r\n"), &audio[a..=b])
                    }
                    None => ("200 OK", String::new(), &audio[..]),
                };
                let head = format!("HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body);
            });
        }
    });
    Server { base, ranges, hits }
}

struct Rig {
    player: Player,
    events: Receiver<PlayerEvent>,
    seen: Vec<PlayerEvent>,
    net: Arc<Net>,
}

fn rig(base: &str, online: bool) -> Rig {
    rig_for(base, online, false)
}

/// `archive`: the loopback server stands in for archive.org instead of for a Subsonic server.
fn rig_for(base: &str, online: bool, archive: bool) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let net = Arc::new(Net::new(dir.path().join("cache"), "Redshift-test/0.0", &[]));
    net.set_enabled(online);
    if archive {
        net.set_archive_base_for_tests(base);
    } else {
        net.set_server(Some(&ServerConfig { url: base.to_string(), user: "me".into(), password: "secret".into() }));
    }
    let sink = Arc::new(Mutex::new(Vec::new()));
    let (player, events) = Player::new(PlayerConfig {
        net: Some(net.clone()),
        device: None,
        exclusive: false,
        offline: Some(OfflineConfig { sample_rate: 48_000, sink, speed: 4.0 }),
    })
    .unwrap();
    std::mem::forget(dir);
    Rig { player, events, seen: Vec::new(), net }
}

impl Rig {
    fn wait(&mut self, what: &str, mut ok: impl FnMut(&Player) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            while let Ok(e) = self.events.try_recv() {
                self.seen.push(e);
            }
            if ok(&self.player) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}; events {:#?}", self.seen);
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

#[test]
fn a_flac_on_the_server_plays_as_a_normal_song_with_a_length() {
    let s = server(std::fs::read(fixture("chirp_44k_stereo.flac")).unwrap(), "audio/flac");
    let mut r = rig(&s.base, true);
    r.player.set_queue(vec![server_song_path("s1")], 0, true);
    r.wait("the song to play", |p| p.status() == Status::Playing && p.current_track().is_some());
    let cur = r.player.current_track().unwrap();
    assert_eq!((cur.codec, cur.source_rate, cur.bits_per_sample.is_some()), ("flac", 44_100, true));
    assert!(cur.duration_secs.is_some_and(|d| d > 0.5), "a song from the server has a length, unlike a stream: {cur:?}");
    assert!(r.player.state().live.is_none(), "it is not a live stream");
    r.wait("the song to end", |p| p.status() != Status::Playing);
    assert!(!s.ranges.lock().is_empty(), "it was fetched in ranges");
}

#[test]
fn seeking_in_a_song_from_the_server_works() {
    let s = server(std::fs::read(fixture("chirp_44k_stereo.flac")).unwrap(), "audio/flac");
    let mut r = rig(&s.base, true);
    r.player.set_queue(vec![server_song_path("s1")], 0, true);
    r.wait("the song to play", |p| p.status() == Status::Playing);
    r.player.pause();
    r.wait("pause", |p| p.status() == Status::Paused);
    r.player.seek(0.5);
    r.wait("the seek", |p| (p.position_secs() - 0.5).abs() < 0.1);
}

#[test]
fn nothing_is_fetched_while_online_features_are_off() {
    let s = server(std::fs::read(fixture("chirp_44k_stereo.flac")).unwrap(), "audio/flac");
    let mut r = rig(&s.base, false);
    r.player.set_queue(vec![server_song_path("s1")], 0, true);
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && !r.seen.iter().any(|e| matches!(e, PlayerEvent::Error { .. })) {
        while let Ok(e) = r.events.try_recv() {
            r.seen.push(e);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(r.seen.iter().any(|e| matches!(e, PlayerEvent::Error { .. })), "an error is reported");
    assert_eq!(s.hits.load(Ordering::SeqCst), 0, "no connection was made");
}

#[test]
fn a_flac_from_the_archive_plays_with_a_length_and_seeks() {
    let s = server(std::fs::read(fixture("chirp_44k_stereo.flac")).unwrap(), "audio/flac");
    let mut r = rig_for(&s.base, true, true);
    r.player.set_queue(vec![archive_song_path("demo-live", "disc 1/01 Opening.flac")], 0, true);
    r.wait("the song to play", |p| p.status() == Status::Playing && p.current_track().is_some());
    let cur = r.player.current_track().unwrap();
    assert_eq!((cur.codec, cur.source_rate), ("flac", 44_100));
    assert!(cur.duration_secs.is_some_and(|d| d > 0.5), "an Archive song has a length: {cur:?}");
    assert!(r.player.state().live.is_none(), "it is not a live stream");
    r.player.pause();
    r.wait("pause", |p| p.status() == Status::Paused);
    r.player.seek(0.5);
    r.wait("the seek", |p| (p.position_secs() - 0.5).abs() < 0.1);
    assert!(!s.ranges.lock().is_empty(), "it was fetched in ranges");
}

#[test]
fn nothing_is_fetched_from_the_archive_while_online_features_are_off() {
    let s = server(std::fs::read(fixture("chirp_44k_stereo.flac")).unwrap(), "audio/flac");
    let mut r = rig_for(&s.base, false, true);
    r.player.set_queue(vec![archive_song_path("demo-live", "01 Opening.flac")], 0, true);
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && !r.seen.iter().any(|e| matches!(e, PlayerEvent::Error { .. })) {
        while let Ok(e) = r.events.try_recv() {
            r.seen.push(e);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(r.seen.iter().any(|e| matches!(e, PlayerEvent::Error { .. })), "an error is reported");
    assert_eq!(s.hits.load(Ordering::SeqCst), 0, "no connection was made");
}

/// A stand-in for yt-dlp that prints the details of a song whose audio is at `stream`, and notes
/// each time it is run.
/// Answers 403 to a range in a header and serves one given in the address (`&range=a-b`), as YouTube's does for some addresses.
#[cfg(unix)]
fn server_query_range(audio: Vec<u8>) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    let audio = Arc::new(audio);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let (audio, h) = (audio.clone(), h.clone());
            std::thread::spawn(move || {
                let mut data = Vec::new();
                let mut buf = [0u8; 2048];
                while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => data.extend_from_slice(&buf[..n]),
                    }
                }
                h.fetch_add(1, Ordering::SeqCst);
                let text = String::from_utf8_lossy(&data).to_string();
                let first = text.lines().next().unwrap_or("").to_string();
                let q = first.split("range=").nth(1).and_then(|r| r.split_whitespace().next()).and_then(|r| r.split_once('-')).map(|(a, b)| (a.parse::<usize>().unwrap_or(0), b.parse::<usize>().unwrap_or(0)));
                let Some((a, b)) = q else {
                    let _ = stream.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    return;
                };
                let b = b.min(audio.len() - 1);
                let body = &audio[a.min(b)..=b];
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: audio/mp4\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body);
            });
        }
    });
    Server { base, ranges: Arc::new(Mutex::new(Vec::new())), hits }
}

/// A stand-in for YouTube: answers the player call with an audio address on itself and serves that
/// address. `refuse` makes the audio address answer 403 to everything; otherwise only a range in a
/// header is refused, as the real one does.
struct Youtube {
    base: String,
    player_calls: Arc<AtomicUsize>,
    audio_hits: Arc<AtomicUsize>,
}

#[cfg(unix)]
fn youtube_server(audio: Vec<u8>, refuse: bool) -> Youtube {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let (player_calls, audio_hits) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (pc, ah, b2) = (player_calls.clone(), audio_hits.clone(), base.clone());
    let audio = Arc::new(audio);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let (audio, pc, ah, base) = (audio.clone(), pc.clone(), ah.clone(), b2.clone());
            std::thread::spawn(move || {
                let mut data = Vec::new();
                let mut buf = [0u8; 4096];
                let head_end = loop {
                    if let Some(i) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i + 4;
                    }
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => data.extend_from_slice(&buf[..n]),
                    }
                };
                let text = String::from_utf8_lossy(&data[..head_end]).to_string();
                let first = text.lines().next().unwrap_or("").to_string();
                if first.starts_with("POST /youtubei/v1/player") {
                    // Read the body so the client is not cut off.
                    let len = text.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok())).unwrap_or(0);
                    while data.len() < head_end + len {
                        match stream.read(&mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => data.extend_from_slice(&buf[..n]),
                        }
                    }
                    pc.fetch_add(1, Ordering::SeqCst);
                    let body = String::from_utf8_lossy(&data[head_end..]).to_string();
                    // `badvision01` is refused for the visionOS client only; `badeverywh1` for every client.
                    if (body.contains("badvision01") && body.contains("VISIONOS")) || body.contains("badeverywh1") {
                        let json = "{\"playabilityStatus\":{\"status\":\"LOGIN_REQUIRED\",\"reason\":\"Sign in to confirm you're not a bot\"}}";
                        let head = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", json.len());
                        let _ = stream.write_all(head.as_bytes());
                        let _ = stream.write_all(json.as_bytes());
                        return;
                    }
                    let json = format!(
                        "{{\"playabilityStatus\":{{\"status\":\"OK\"}},\"streamingData\":{{\"expiresInSeconds\":\"21540\",\"adaptiveFormats\":[{{\"itag\":251,\"mimeType\":\"audio/webm; codecs=\\\"opus\\\"\",\"bitrate\":130000,\"url\":\"{base}/videoplayback?itag=251\"}},{{\"itag\":140,\"mimeType\":\"audio/mp4; codecs=\\\"mp4a.40.2\\\"\",\"bitrate\":130000,\"url\":\"{base}/videoplayback?expire=4102444800&itag=140\",\"contentLength\":\"{}\",\"audioSampleRate\":\"44100\",\"approxDurationMs\":\"1000\"}}]}}}}",
                        audio.len()
                    );
                    let head = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", json.len());
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(json.as_bytes());
                    return;
                }
                ah.fetch_add(1, Ordering::SeqCst);
                let q = first.split("range=").nth(1).and_then(|r| r.split_whitespace().next()).and_then(|r| r.split_once('-')).map(|(a, b)| (a.parse::<usize>().unwrap_or(0), b.parse::<usize>().unwrap_or(0)));
                let Some((a, b)) = q.filter(|_| !refuse) else {
                    let _ = stream.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    return;
                };
                let b = b.min(audio.len() - 1);
                let body = &audio[a.min(b)..=b];
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: audio/mp4\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body);
            });
        }
    });
    Youtube { base, player_calls, audio_hits }
}

#[cfg(unix)]
fn fake_ytdlp(dir: &std::path::Path, stream: &str, audio: &std::path::Path) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    // With `-o <template>` it "downloads" the fixture next to it; otherwise it prints a song's details.
    let script = format!(
        "#!/bin/sh\necho \"$@\" >> '{runs}'\nout=''; prev=''\nfor a in \"$@\"; do if [ \"$prev\" = '-o' ]; then out=\"$a\"; fi; prev=\"$a\"; done\nif [ -n \"$out\" ]; then base=\"${{out%.%(ext)s}}\"; size=$(wc -c < '{audio}'); echo \"{{\\\"url\\\": \\\"{stream}/videoplayback?expire=4102444800\\\", \\\"ext\\\": \\\"m4a\\\", \\\"filesize\\\": $size, \\\"http_headers\\\": {{}}}}\"; cp '{audio}' \"$base.m4a.part\"; sleep 0.2; mv \"$base.m4a.part\" \"$base.m4a\"; exit 0; fi\nsize=$(wc -c < '{audio}')\necho \"{{\\\"url\\\": \\\"{stream}/videoplayback?expire=4102444800\\\", \\\"ext\\\": \\\"m4a\\\", \\\"acodec\\\": \\\"mp4a.40.2\\\", \\\"filesize\\\": $size, \\\"http_headers\\\": {{\\\"User-Agent\\\": \\\"Fake/1\\\"}}}}\"\n",
        runs = dir.join("runs.txt").display(),
        audio = audio.display()
    );
    let p = dir.join("yt-dlp");
    std::fs::write(&p, script).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

#[cfg(unix)]
fn youtube_rig(base: &str, dir: &std::path::Path, on: bool) -> Rig {
    let net = Arc::new(Net::new(dir.join("cache"), "Redshift-test/0.0", &[]));
    net.set_enabled(true);
    net.set_ytmusic_on(on);
    net.set_ytmusic_base_for_tests(base);
    net.set_ytmusic_tools(Some(fake_ytdlp(dir, base, &fixture("chirp_44k_stereo.m4a"))), None, Some(dir.join("ytcache")));
    let sink = Arc::new(Mutex::new(Vec::new()));
    let (player, events) = Player::new(PlayerConfig { net: Some(net.clone()), device: None, exclusive: false, offline: Some(OfflineConfig { sample_rate: 48_000, sink, speed: 4.0 }) }).unwrap();
    Rig { player, events, seen: Vec::new(), net }
}

#[cfg(unix)]
#[test]
fn a_youtube_music_song_plays_with_a_length_and_seeks() {
    let dir = tempfile::tempdir().unwrap();
    let s = server(std::fs::read(fixture("chirp_44k_stereo.m4a")).unwrap(), "audio/mp4");
    let mut r = youtube_rig(&s.base, dir.path(), true);
    r.player.set_queue(vec![redshift_core::util::ytmusic_song_path("dQw4w9WgXcQ")], 0, true);
    r.wait("the song to play", |p| p.status() == Status::Playing && p.current_track().is_some());
    let cur = r.player.current_track().unwrap();
    assert_eq!(cur.source_rate, 44_100);
    assert!(cur.duration_secs.is_some_and(|d| d > 0.5), "{cur:?}");
    assert!(r.player.state().live.is_none());
    r.player.pause();
    r.wait("pause", |p| p.status() == Status::Paused);
    r.player.seek(0.5);
    r.wait("the seek", |p| (p.position_secs() - 0.5).abs() < 0.1);
    assert_eq!(std::fs::read_to_string(dir.path().join("runs.txt")).unwrap().lines().count(), 1, "one yt-dlp run for the first song");
}

#[cfg(unix)]
#[test]
fn when_the_audio_server_refuses_a_fresh_address_yt_dlp_fetches_the_song() {
    let dir = tempfile::tempdir().unwrap();
    // The server refuses everything (403), as YouTube's does for Redshift's own requests.
    let s = server_failing_first(std::fs::read(fixture("chirp_44k_stereo.m4a")).unwrap(), "audio/mp4", 1000);
    let mut r = youtube_rig(&s.base, dir.path(), true);
    r.player.set_queue(vec![redshift_core::util::ytmusic_song_path("dQw4w9WgXcQ")], 0, true);
    r.wait("the song to play", |p| p.status() == Status::Playing && p.current_track().is_some());
    let runs = std::fs::read_to_string(dir.path().join("runs.txt")).unwrap();
    assert_eq!(runs.lines().count(), 1, "one run finds and saves the song: {runs}");
    assert!(runs.contains("--force-ipv4") && runs.contains("-o "), "it saved the song");
    assert!(runs.contains("--no-simulate"), "and found it in the same run");
    // The song can start playing a moment before yt-dlp has renamed the finished file.
    let saved = dir.path().join("ytcache/audio/dQw4w9WgXcQ.m4a");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !saved.is_file() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(saved.is_file());
    // The refusal is noticed beside the first song's start; wait until it has been written down.
    let mark = dir.path().join("ytcache/direct-refused");
    while !mark.is_file() && Instant::now() < deadline + Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(mark.is_file(), "the refusal was remembered");
    let seen = s.hits.load(Ordering::SeqCst);
    // The next song goes straight to yt-dlp: the audio server is not asked again.
    r.player.set_queue(vec![redshift_core::util::ytmusic_song_path("aaaaaaaaaaa")], 0, true);
    r.wait("the next song to play", |p| p.status() == Status::Playing && p.current_track().is_some_and(|t| t.path.to_string_lossy().contains("aaaaaaaaaaa")));
    assert_eq!(s.hits.load(Ordering::SeqCst), seen, "no more refused requests");
    drop(r);
    // And after a restart of the same version, the first song does not ask the audio server either.
    let mut again = youtube_rig(&s.base, dir.path(), true);
    again.player.set_queue(vec![redshift_core::util::ytmusic_song_path("bbbbbbbbbbb")], 0, true);
    again.wait("the song to play after a restart", |p| p.status() == Status::Playing && p.current_track().is_some_and(|t| t.path.to_string_lossy().contains("bbbbbbbbbbb")));
    // (The own song lookup asks YouTube once per run, with each of its three clients when it is refused: its failure is not
    // remembered, only the audio server's refusal.)
    assert!(s.hits.load(Ordering::SeqCst) <= seen + 3, "the refusal was remembered");
}

#[cfg(unix)]
#[test]
fn once_the_audio_server_answers_later_songs_are_streamed_not_saved() {
    let dir = tempfile::tempdir().unwrap();
    let s = server_query_range(std::fs::read(fixture("chirp_44k_stereo.m4a")).unwrap());
    let mut r = youtube_rig(&s.base, dir.path(), true);
    r.player.set_queue(vec![redshift_core::util::ytmusic_song_path("dQw4w9WgXcQ")], 0, true);
    r.wait("the first song to play", |p| p.status() == Status::Playing && p.current_track().is_some());
    let runs = std::fs::read_to_string(dir.path().join("runs.txt")).unwrap();
    assert_eq!(runs.lines().count(), 1, "the first song costs one run, which also gave the address to try: {runs}");
    // The address is tried beside the first song's start.
    let deadline = Instant::now() + Duration::from_secs(10);
    while s.hits.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(300));
    r.player.set_queue(vec![redshift_core::util::ytmusic_song_path("aaaaaaaaaaa")], 0, true);
    r.wait("the next song to play", |p| p.status() == Status::Playing && p.current_track().is_some_and(|t| t.path.to_string_lossy().contains("aaaaaaaaaaa")));
    let runs = std::fs::read_to_string(dir.path().join("runs.txt")).unwrap();
    assert_eq!(runs.lines().count(), 2, "one run per song: {runs}");
    assert!(!runs.lines().nth(1).unwrap().contains("-o "), "the next song was streamed, nothing saved: {runs}");
    assert!(!dir.path().join("ytcache/audio/aaaaaaaaaaa.m4a").exists());
}

#[cfg(unix)]
#[test]
fn songs_start_from_redshifts_own_lookup_without_running_yt_dlp() {
    let dir = tempfile::tempdir().unwrap();
    let y = youtube_server(std::fs::read(fixture("chirp_44k_stereo.m4a")).unwrap(), false);
    let mut r = youtube_rig(&y.base, dir.path(), true);
    r.player.set_queue(vec![redshift_core::util::ytmusic_song_path("dQw4w9WgXcQ")], 0, true);
    r.wait("the song to play", |p| p.status() == Status::Playing && p.current_track().is_some());
    let cur = r.player.current_track().unwrap();
    assert_eq!(cur.source_rate, 44_100);
    assert!(cur.duration_secs.is_some_and(|d| d > 0.5), "{cur:?}");
    r.player.pause();
    r.wait("pause", |p| p.status() == Status::Paused);
    r.player.seek(0.5);
    r.wait("the seek", |p| (p.position_secs() - 0.5).abs() < 0.1);
    r.player.set_queue(vec![redshift_core::util::ytmusic_song_path("aaaaaaaaaaa")], 0, true);
    r.wait("the next song to play", |p| p.status() == Status::Playing && p.current_track().is_some_and(|t| t.path.to_string_lossy().contains("aaaaaaaaaaa")));
    assert!(!dir.path().join("runs.txt").exists(), "yt-dlp was never started");
    assert!(y.player_calls.load(Ordering::SeqCst) >= 2, "each song was looked up with one request");
    assert!(y.audio_hits.load(Ordering::SeqCst) > 0);
    assert!(!dir.path().join("ytcache/native-refused").exists());
}

#[cfg(unix)]
#[test]
fn a_song_looked_up_ahead_starts_from_its_ready_first_block() {
    let dir = tempfile::tempdir().unwrap();
    let y = youtube_server(std::fs::read(fixture("chirp_44k_stereo.m4a")).unwrap(), false);
    let mut r = youtube_rig(&y.base, dir.path(), true);
    r.player.set_queue(vec![redshift_core::util::ytmusic_song_path("dQw4w9WgXcQ")], 0, true);
    r.wait("the first song to play", |p| p.status() == Status::Playing && p.current_track().is_some());
    // The pointer rests on another song: it is looked up and its first block fetched.
    r.net.ytm_prefetch(vec!["bbbbbbbbbbb".to_string()]);
    let deadline = Instant::now() + Duration::from_secs(10);
    while y.player_calls.load(Ordering::SeqCst) < 2 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(400));
    let (calls, hits) = (y.player_calls.load(Ordering::SeqCst), y.audio_hits.load(Ordering::SeqCst));
    r.player.set_queue(vec![redshift_core::util::ytmusic_song_path("bbbbbbbbbbb")], 0, true);
    r.wait("that song to play", |p| p.status() == Status::Playing && p.current_track().is_some_and(|t| t.path.to_string_lossy().contains("bbbbbbbbbbb")));
    assert_eq!(y.player_calls.load(Ordering::SeqCst), calls, "no second lookup");
    assert!(r.net.log().iter().any(|e| e.purpose.contains("first block was ready")), "the ready block was used: {:?}", r.net.log().iter().map(|e| e.purpose.clone()).collect::<Vec<_>>());
    assert!(hits >= 1);
}

#[cfg(unix)]
#[test]
fn when_the_audio_server_refuses_the_own_lookups_address_yt_dlp_takes_over_for_a_while_only() {
    let dir = tempfile::tempdir().unwrap();
    let y = youtube_server(std::fs::read(fixture("chirp_44k_stereo.m4a")).unwrap(), true);
    let mut r = youtube_rig(&y.base, dir.path(), true);
    r.player.set_queue(vec![redshift_core::util::ytmusic_song_path("dQw4w9WgXcQ")], 0, true);
    r.wait("the song to play", |p| p.status() == Status::Playing && p.current_track().is_some());
    let runs = std::fs::read_to_string(dir.path().join("runs.txt")).unwrap();
    assert!(runs.lines().next().unwrap().contains("-o "), "yt-dlp saved the song: {runs}");
    assert!(!dir.path().join("ytcache/native-refused").exists(), "a refusal is not kept for good");
    // Asked twice: with the visitor id, and once more without it (the refusal may be about that).
    assert_eq!(y.player_calls.load(Ordering::SeqCst), 2, "the own lookup was tried with and without the visitor id");
    // Right after, it is not asked again (yt-dlp does the songs for now) ...
    let _ = r.net.ytm_stream_open("ccccccccccc", Some((0, 10)), false);
    assert_eq!(y.player_calls.load(Ordering::SeqCst), 2, "not asked again at once");
    // ... a new run of the app tries it again.
    let before = y.player_calls.load(Ordering::SeqCst);
    let net = Arc::new(Net::new(dir.path().join("cache2"), "Redshift-test/0.0", &[]));
    net.set_enabled(true);
    net.set_ytmusic_on(true);
    net.set_ytmusic_base_for_tests(&y.base);
    net.set_ytmusic_tools(None, None, Some(dir.path().join("ytcache")));
    let _ = net.ytm_stream_open("bbbbbbbbbbb", Some((0, 10)), false);
    assert!(y.player_calls.load(Ordering::SeqCst) > before, "the own lookup is tried again on a new run");
}

#[cfg(unix)]
#[test]
fn a_range_in_the_address_still_gives_the_size_of_the_whole_song() {
    // The real audio server answers a range in the address with a plain 200 whose Content-Length is only
    // that range: the song must not look one block long (it was cut off after the first block).
    let dir = tempfile::tempdir().unwrap();
    let y = youtube_server(vec![7u8; 700_000], false);
    let r = youtube_rig(&y.base, dir.path(), true);
    let first = r.net.ytm_stream_open("aaaaaaaaaaa", Some((0, 262_143)), false).unwrap();
    assert_eq!(first.total, Some(700_000), "the size of the song, not of the block");
    let second = r.net.ytm_stream_open("aaaaaaaaaaa", Some((262_144, 524_287)), false).unwrap();
    assert_eq!((second.status, second.total), (206, Some(700_000)));
}

#[cfg(unix)]
#[test]
fn the_delivery_check_asks_each_way_and_says_what_came_back() {
    let dir = tempfile::tempdir().unwrap();
    let s = server_query_range(std::fs::read(fixture("chirp_44k_stereo.m4a")).unwrap());
    let r = youtube_rig(&s.base, dir.path(), true);
    let report = r.net.ytm_probe("dQw4w9WgXcQ").unwrap();
    let clients = report["clients"].as_array().unwrap();
    assert_eq!(clients.len(), 2, "yt-dlp's own choice and visionos");
    assert_eq!(report["native"].as_array().unwrap().len(), 5, "five clients of the own lookup");
    let first = &clients[0];
    assert_eq!(first["client"], "yt-dlp's choice");
    let ways = first["direct"].as_object().unwrap();
    for way in ["range_header_like_yt_dlp", "range_in_address", "user_agent_only", "browser_like", "no_range", "windows_curl"] {
        assert!(ways.contains_key(way), "{way} was tried");
    }
    // This server only answers a range given in the address.
    assert_eq!(ways["range_in_address"]["status"], 200, "{ways:?}");
    assert_eq!(ways["range_header_like_yt_dlp"]["status"], 403, "{ways:?}");
    let text = report.to_string();
    assert!(!text.contains("expire=") && !text.contains("sig="), "no address values are kept: {text}");
}

#[cfg(unix)]
#[test]
fn an_old_address_that_expired_is_looked_up_again_once() {
    let dir = tempfile::tempdir().unwrap();
    let s = server_failing_first(std::fs::read(fixture("chirp_44k_stereo.m4a")).unwrap(), "audio/mp4", 2);
    let mut r = youtube_rig(&s.base, dir.path(), true);
    // The address was found long ago, so a refusal can be an expiry.
    r.net.ytm_assume_direct_for_tests();
    r.net.ytm_resolve("dQw4w9WgXcQ", false).unwrap();
    r.net.ytm_age_resolved_for_tests("dQw4w9WgXcQ", 3600);
    r.player.set_queue(vec![redshift_core::util::ytmusic_song_path("dQw4w9WgXcQ")], 0, true);
    r.wait("the song to play", |p| p.status() == Status::Playing && p.current_track().is_some());
    let runs = std::fs::read_to_string(dir.path().join("runs.txt")).unwrap();
    assert_eq!(runs.lines().count(), 2, "looked up, then again after the refusal: {runs}");
    assert!(runs.lines().all(|l| !l.contains("-o ")), "nothing was fetched by yt-dlp");
}

#[cfg(unix)]
#[test]
fn nothing_is_asked_for_while_youtube_music_is_off() {
    let dir = tempfile::tempdir().unwrap();
    let s = server(std::fs::read(fixture("chirp_44k_stereo.m4a")).unwrap(), "audio/mp4");
    let mut r = youtube_rig(&s.base, dir.path(), false);
    r.player.set_queue(vec![redshift_core::util::ytmusic_song_path("dQw4w9WgXcQ")], 0, true);
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && !r.seen.iter().any(|e| matches!(e, PlayerEvent::Error { .. })) {
        while let Ok(e) = r.events.try_recv() {
            r.seen.push(e);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(r.seen.iter().any(|e| matches!(e, PlayerEvent::Error { .. })));
    assert_eq!(s.hits.load(Ordering::SeqCst), 0, "no connection was made");
    assert!(!dir.path().join("runs.txt").exists(), "yt-dlp was not run");
}

#[test]
fn the_controls_stay_live_while_a_song_from_the_server_is_still_opening() {
    // Every answer takes a second and a half, so opening the song takes several seconds.
    let s = server_slow(std::fs::read(fixture("chirp_44k_stereo.flac")).unwrap(), "audio/flac", 0, 1500);
    let mut r = rig(&s.base, true);
    let local = fixture("chirp_44k_stereo.flac");
    r.player.set_queue(vec![server_song_path("s1"), local.clone(), fixture("tagged.flac")], 0, true);
    // Any request that changes the queue publishes it: if the control thread were stuck opening the song, this would take seconds.
    let asked = Instant::now();
    r.player.set_shuffle(false);
    r.wait("the queue to be published while the song opens", |p| p.queue().entries.len() == 3);
    assert!(asked.elapsed() < Duration::from_millis(1200), "the control thread was stuck in the open: {:?}", asked.elapsed());
    assert!(r.player.current_track().is_none(), "the song is not open yet");
    // Pressing pause while it opens means: do not start playing when it arrives.
    r.player.pause();
    r.wait("the song to be open", |p| p.current_track().is_some());
    r.wait("paused", |p| p.status() == Status::Paused);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(r.player.status(), Status::Paused, "it stayed paused");
    r.player.resume();
    r.wait("playing after resume", |p| p.status() == Status::Playing);
}

#[test]
fn choosing_another_song_while_one_opens_drops_the_first() {
    let s = server_slow(std::fs::read(fixture("chirp_44k_stereo.flac")).unwrap(), "audio/flac", 0, 800);
    let mut r = rig(&s.base, true);
    r.player.set_queue(vec![server_song_path("a"), server_song_path("b")], 0, true);
    r.player.next();
    r.wait("the second song", |p| p.current_track().is_some_and(|t| t.path == server_song_path("b")));
    assert!(r.player.current_track().is_some_and(|t| t.path == server_song_path("b")));
    r.wait("playing", |p| p.status() == Status::Playing);
}

#[cfg(unix)]
#[test]
fn a_song_one_client_refuses_is_looked_up_with_the_next_client_not_with_yt_dlp() {
    let dir = tempfile::tempdir().unwrap();
    let y = youtube_server(std::fs::read(fixture("chirp_44k_stereo.m4a")).unwrap(), false);
    let mut r = youtube_rig(&y.base, dir.path(), true);
    // The very first song of the run is the one the first client refuses: that must not decide against the own lookup.
    r.player.set_queue(vec![redshift_core::util::ytmusic_song_path("badvision01")], 0, true);
    r.wait("the song to play", |p| p.status() == Status::Playing && p.current_track().is_some());
    assert!(!dir.path().join("runs.txt").exists(), "yt-dlp was not needed");
    assert!(y.player_calls.load(Ordering::SeqCst) >= 2, "the second client was asked");
}

#[cfg(unix)]
#[test]
fn one_song_nobody_will_play_does_not_switch_the_own_lookup_off() {
    let dir = tempfile::tempdir().unwrap();
    let y = youtube_server(std::fs::read(fixture("chirp_44k_stereo.m4a")).unwrap(), false);
    let mut r = youtube_rig(&y.base, dir.path(), true);
    r.player.set_queue(vec![redshift_core::util::ytmusic_song_path("badeverywh1")], 0, true);
    r.wait("yt-dlp to play the refused song", |p| p.status() == Status::Playing && p.current_track().is_some());
    let runs_after_bad = std::fs::read_to_string(dir.path().join("runs.txt")).map(|t| t.lines().count()).unwrap_or(0);
    assert!(runs_after_bad >= 1, "yt-dlp took the one refused song");
    r.player.set_queue(vec![redshift_core::util::ytmusic_song_path("aaaaaaaaaaa")], 0, true);
    r.wait("the good song", |p| p.status() == Status::Playing && p.current_track().is_some_and(|t| t.path.to_string_lossy().contains("aaaaaaaaaaa")));
    let runs_after_good = std::fs::read_to_string(dir.path().join("runs.txt")).map(|t| t.lines().count()).unwrap_or(0);
    assert_eq!(runs_after_good, runs_after_bad, "the good song started from the own lookup, not yt-dlp: {}\n{}", std::fs::read_to_string(dir.path().join("runs.txt")).unwrap_or_default(), r.net.log().iter().map(|l| format!("{} {:?} {:?}", l.purpose, l.status, l.error)).collect::<Vec<_>>().join("\n"));
}

#[test]
fn a_kept_copy_plays_and_seeks_with_online_features_off_and_no_connection() {
    let audio = std::fs::read(fixture("chirp_44k_stereo.flac")).unwrap();
    let s = server(audio.clone(), "audio/flac");
    let mut r = rig(&s.base, false);
    let kept = tempfile::tempdir().unwrap();
    std::fs::write(kept.path().join("s_s1.flac"), &audio).unwrap();
    r.net.set_offline_dir(Some(kept.path().to_path_buf()));
    r.player.set_queue(vec![server_song_path("s1")], 0, true);
    r.wait("the kept song to play", |p| p.status() == Status::Playing && p.current_track().is_some());
    let cur = r.player.current_track().unwrap();
    assert_eq!((cur.codec, cur.source_rate), ("flac", 44_100));
    assert!(cur.duration_secs.is_some_and(|d| d > 0.5));
    r.player.pause();
    r.wait("pause", |p| p.status() == Status::Paused);
    r.player.seek(0.5);
    r.wait("the seek", |p| (p.position_secs() - 0.5).abs() < 0.1);
    assert_eq!(s.hits.load(Ordering::SeqCst), 0, "the server was never asked");
}
