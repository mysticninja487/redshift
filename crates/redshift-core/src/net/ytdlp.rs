//! yt-dlp: the program that finds the address of a YouTube Music song's audio.
//!
//! Redshift does not bundle yt-dlp or Deno (the program yt-dlp needs to solve YouTube's puzzles).
//! After the person has switched YouTube Music on, the **Set up** button downloads both from their
//! official GitHub releases into the app's data folder, checks each against the SHA-256 sum the
//! project publishes next to it, and from then on the **Update** button does the same again.
//! yt-dlp is run without a shell, never as administrator, with no window, one song at a time.
//! It looks a song up and, when YouTube's audio server will not answer Redshift itself, also saves
//! the song into a small folder (the newest few are kept) which Redshift plays while it arrives.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::{Condvar, Mutex};
use serde::Serialize;
use serde_json::Value;

use super::ytmusic::Resolved;
use super::{Net, Request};
use crate::error::{Error, Result};

pub const YTDLP_URL: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe";
pub const YTDLP_SUMS_URL: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest/download/SHA2-256SUMS";
pub const DENO_URL: &str = "https://github.com/denoland/deno/releases/latest/download/deno-x86_64-pc-windows-msvc.zip";
pub const DENO_SUM_URL: &str = "https://github.com/denoland/deno/releases/latest/download/deno-x86_64-pc-windows-msvc.zip.sha256sum";
const YTDLP_MAX: u64 = 80 * 1024 * 1024;
const DENO_MAX: u64 = 160 * 1024 * 1024;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(240);
/// How many songs the audio folder keeps (it holds only what yt-dlp had to fetch itself).
const AUDIO_KEEP: usize = 6;
pub(super) const RESOLVE_TIMEOUT: Duration = Duration::from_secs(75);
const VERSION_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_OUT: u64 = 8 * 1024 * 1024;

pub fn ytdlp_file_name() -> &'static str {
    if cfg!(windows) {
        "yt-dlp.exe"
    } else {
        "yt-dlp"
    }
}

pub fn deno_file_name() -> &'static str {
    if cfg!(windows) {
        "deno.exe"
    } else {
        "deno"
    }
}

/// What is installed.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct ToolStatus {
    pub ytdlp_version: Option<String>,
    pub deno_version: Option<String>,
    /// Where they live.
    pub folder: String,
}

/// The first 64-hex-digit word in `text` (the format `sha256sum` and PowerShell's Get-FileHash
/// both print has one), or the one on the line that names `file`.
pub fn sum_for(text: &str, file: Option<&str>) -> Option<String> {
    let hex = |w: &str| (w.len() == 64 && w.bytes().all(|b| b.is_ascii_hexdigit())).then(|| w.to_ascii_lowercase());
    for line in text.lines() {
        if let Some(f) = file {
            let named = line.split_whitespace().last().is_some_and(|w| w.trim_start_matches('*') == f);
            if !named {
                continue;
            }
        }
        if let Some(h) = line.split_whitespace().find_map(hex) {
            return Some(h);
        }
    }
    None
}

/// Runs a program with no shell and no window, waiting at most `timeout`. Returns what it wrote to
/// standard output and the tail of what it wrote to standard error.
pub(super) fn run(exe: &Path, args: &[String], timeout: Duration) -> Result<(Vec<u8>, String, bool)> {
    let mut cmd = Command::new(exe);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|e| Error::Network(format!("could not start {}: {e}", exe.file_name().and_then(|n| n.to_str()).unwrap_or("the program"))))?;
    let mut out = child.stdout.take().ok_or_else(|| Error::Network("no output".into()))?;
    let mut err = child.stderr.take().ok_or_else(|| Error::Network("no output".into()))?;
    let t_out = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = (&mut out).take(MAX_OUT).read_to_end(&mut b);
        // Keep draining so the program never blocks on a full pipe.
        let _ = std::io::copy(&mut out, &mut std::io::sink());
        b
    });
    let t_err = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = (&mut err).take(256 * 1024).read_to_end(&mut b);
        let _ = std::io::copy(&mut err, &mut std::io::sink());
        String::from_utf8_lossy(&b).into_owned()
    });
    let start = Instant::now();
    let ok = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st.success(),
            Ok(None) if start.elapsed() > timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Error::Network("yt-dlp took too long. YouTube may be slow or blocking this connection".into()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(40)),
            Err(e) => return Err(Error::Network(e.to_string())),
        }
    };
    let out = t_out.join().unwrap_or_default();
    let err = t_err.join().unwrap_or_default();
    Ok((out, err, ok))
}

/// A plain-words reason from yt-dlp's complaint.
pub fn friendly_error(stderr: &str) -> String {
    let line = stderr.lines().rev().find(|l| l.contains("ERROR:")).unwrap_or_else(|| stderr.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("")).trim();
    let msg = line.split("ERROR:").last().unwrap_or(line).trim();
    // Drop the "[youtube] id: " prefix.
    let msg = if msg.starts_with('[') { msg.split_once("] ").map(|x| x.1).unwrap_or(msg) } else { msg };
    let msg = msg.split_once(": ").filter(|(a, _)| a.len() == 11).map(|x| x.1).unwrap_or(msg);
    let lower = msg.to_ascii_lowercase();
    if lower.contains("sign in to confirm") || lower.contains("not a bot") {
        "YouTube asked to confirm this is not a bot and would not give out the song. Try again later, or update yt-dlp".into()
    } else if lower.contains("video unavailable") || lower.contains("not available") && lower.contains("video") {
        "YouTube says this song is not available".into()
    } else if lower.contains("requested format is not available") {
        "this song has no audio Redshift can play (it needs an AAC/M4A track)".into()
    } else if lower.contains("javascript runtime") || lower.contains("js runtime") || lower.contains("deno") {
        format!("yt-dlp could not run its helper (Deno). Use Set up in Settings > Online > YouTube Music again ({msg})")
    } else if lower.contains("403") {
        "YouTube refused the request (403). Try Update in Settings > Online > YouTube Music".into()
    } else if msg.is_empty() {
        "yt-dlp failed without saying why".into()
    } else {
        format!("yt-dlp: {}", msg.chars().take(240).collect::<String>())
    }
}

/// Keeps the newest few songs and drops the rest, and any half-finished file left from an earlier run.
fn prune_audio(dir: &Path, keep_this: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = rd.filter_map(|e| e.ok()).filter(|e| e.path() != keep_this).filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path()))).collect();
    files.sort_by(|a, b| b.0.cmp(&a.0));
    for (n, (when, p)) in files.into_iter().enumerate() {
        let partial = p.extension().is_some_and(|x| x == "part" || x == "ytdl");
        let stale = when.elapsed().map(|a| a > Duration::from_secs(3600)).unwrap_or(false);
        if n + 1 >= AUDIO_KEEP || (partial && stale) {
            let _ = std::fs::remove_file(p);
        }
    }
}

pub(super) fn expiry_of(url: &str) -> u64 {
    let now = super::now_secs();
    url.split(['?', '&', '/']).find_map(|kv| kv.strip_prefix("expire=").and_then(|v| v.parse::<u64>().ok())).filter(|e| *e > now).unwrap_or(now + 3600)
}

pub(super) fn parse_resolved(line: &[u8], warnings: &str) -> Result<Resolved> {
    let v: Value = serde_json::from_slice(line).map_err(|_| Error::Network("yt-dlp did not return the song's details".into()))?;
    let url = v.get("url").and_then(Value::as_str).ok_or_else(|| Error::Network("yt-dlp found no audio address for that song".into()))?.to_string();
    let headers = v
        .get("http_headers")
        .and_then(Value::as_object)
        .map(|o| o.iter().filter_map(|(k, x)| Some((k.clone(), x.as_str()?.to_string()))).collect())
        .unwrap_or_default();
    let num = |k: &str| v.get(k).and_then(Value::as_f64);
    let expires = expiry_of(&url);
    let query: Vec<&str> = url.split_once('?').map_or("", |(_, q)| q).split('&').collect();
    let param = |k: &str| query.iter().find_map(|kv| kv.strip_prefix(&format!("{k}=")));
    let summary = serde_json::json!({
        "format_id": v.get("format_id"), "ext": v.get("ext"), "acodec": v.get("acodec"), "protocol": v.get("protocol"), "format_note": v.get("format_note"),
        "host": url.split('/').nth(2), "path": url.split('/').nth(3).map(|p| p.split('?').next().unwrap_or("")),
        "client": param("c"), "ratebypass": param("ratebypass"), "mime": param("mime"), "has_pot": param("pot").is_some(),
        "query_names": query.iter().map(|kv| kv.split('=').next().unwrap_or("")).collect::<Vec<_>>(),
        "ip_is_v6": param("ip").map(|ip| ip.contains(':') || ip.contains("%3A") || ip.contains("%3a")),
        "header_names": v.get("http_headers").and_then(Value::as_object).map(|o| o.keys().collect::<Vec<_>>()),
        "user_agent": v.get("http_headers").and_then(|h| h.get("User-Agent")),
        "yt_dlp_said": warnings.chars().take(900).collect::<String>(),
    });
    Ok(Resolved {
        url,
        headers,
        ext: v.get("ext").and_then(Value::as_str).unwrap_or("").to_string(),
        acodec: v.get("acodec").and_then(Value::as_str).unwrap_or("").to_string(),
        abr: num("abr"),
        asr: num("asr").map(|x| x as u32),
        filesize: num("filesize").or_else(|| num("filesize_approx")).map(|x| x as u64),
        duration: num("duration"),
        expires,
        summary,
        at: super::now_secs(),
        tracking: None,
    })
}

/// A song yt-dlp is saving into the audio folder. The file grows while it is played from.
pub(super) struct Fetch {
    dir: PathBuf,
    id: String,
    st: Mutex<FetchState>,
    cv: Condvar,
    logged: AtomicBool,
    started: Instant,
}

#[derive(Default)]
struct FetchState {
    /// How large the finished file will be, when yt-dlp said so.
    total: Option<u64>,
    /// yt-dlp has told what it found.
    info: bool,
    /// The first line yt-dlp printed (what it found out about the song).
    info_line: Option<Vec<u8>>,
    done: bool,
    /// A plain-words reason, and the end of what yt-dlp complained about.
    error: Option<(String, String)>,
    secs: f32,
}

/// A song that stops growing for this long is given up on.
const STALL: Duration = Duration::from_secs(45);

impl Fetch {
    fn new(dir: PathBuf, id: &str) -> Self {
        Self { dir, id: id.to_string(), st: Mutex::new(FetchState::default()), cv: Condvar::new(), logged: AtomicBool::new(false), started: Instant::now() }
    }

    fn final_path(&self) -> PathBuf {
        self.dir.join(format!("{}.m4a", self.id))
    }

    pub(super) fn part_path(&self) -> PathBuf {
        self.dir.join(format!("{}.m4a.part", self.id))
    }

    /// The file as it is now: the finished one, else the one still being written.
    pub(super) fn path(&self) -> PathBuf {
        let f = self.final_path();
        if f.is_file() { f } else { self.part_path() }
    }

    fn size_now(&self) -> u64 {
        std::fs::metadata(self.final_path()).or_else(|_| std::fs::metadata(self.part_path())).map(|m| m.len()).unwrap_or(0)
    }

    fn finish_from_disk(&self) {
        let mut s = self.st.lock();
        s.info = true;
        s.done = true;
        s.total = Some(self.size_now());
        self.logged.store(true, Ordering::Relaxed);
    }

    /// What yt-dlp found out about the song, when it said.
    pub(super) fn resolved(&self) -> Option<Resolved> {
        let line = self.st.lock().info_line.clone()?;
        parse_resolved(&line, "").ok()
    }

    pub(super) fn failed(&self) -> bool {
        self.st.lock().error.is_some()
    }

    pub(super) fn is_done(&self) -> bool {
        self.st.lock().done
    }

    pub(super) fn failure_detail(&self) -> Option<String> {
        self.st.lock().error.as_ref().map(|(_, tail)| tail.clone()).filter(|t| !t.is_empty())
    }

    /// Calls `log` once with how long it all took, when the file is complete.
    pub(super) fn note_finished(&self, log: impl FnOnce(f32)) {
        let s = self.st.lock();
        if s.done && s.error.is_none() && !self.logged.swap(true, Ordering::Relaxed) {
            let secs = s.secs;
            drop(s);
            log(secs);
        }
    }

    /// Waits until yt-dlp has said what the song is (or has stopped).
    fn wait_for_info(&self, limit: Duration) -> Result<()> {
        let mut s = self.st.lock();
        let until = Instant::now() + limit;
        while !s.info && !s.done && s.error.is_none() {
            if self.cv.wait_until(&mut s, until).timed_out() {
                return Err(Error::Network("yt-dlp took too long. YouTube may be slow or blocking this connection".into()));
            }
        }
        match &s.error {
            Some((msg, _)) => Err(Error::Network(msg.clone())),
            None => Ok(()),
        }
    }

    /// The size the finished file will have, waiting for the end of the download when yt-dlp did not say.
    pub(super) fn total(&self) -> Result<u64> {
        if let Some(t) = self.st.lock().total.filter(|t| *t > 0) {
            return Ok(t);
        }
        self.wait_for(u64::MAX)?;
        let len = self.size_now();
        if len == 0 { Err(Error::Network("yt-dlp saved no audio".into())) } else { Ok(len) }
    }

    /// Waits until the first `upto` bytes of the file are there, or the download has ended.
    pub(super) fn wait_for(&self, upto: u64) -> Result<()> {
        let (mut seen, mut grew) = (0u64, Instant::now());
        loop {
            let (done, err) = {
                let s = self.st.lock();
                (s.done, s.error.clone())
            };
            let len = self.size_now();
            if len >= upto {
                return Ok(());
            }
            if let Some((msg, _)) = err {
                return Err(Error::Network(msg));
            }
            if done {
                return Ok(());
            }
            if len > seen {
                seen = len;
                grew = Instant::now();
            } else if grew.elapsed() > STALL {
                return Err(Error::Network("the song stopped arriving from YouTube".into()));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Starts yt-dlp. Its output is read on other threads; this one is free again at once.
    fn spawn(self: &Arc<Self>, exe: &Path, args: &[String]) -> Result<()> {
        let mut cmd = Command::new(exe);
        cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = cmd.spawn().map_err(|e| Error::Network(format!("could not start yt-dlp: {e}")))?;
        let out = child.stdout.take().ok_or_else(|| Error::Network("no output".into()))?;
        let mut err = child.stderr.take().ok_or_else(|| Error::Network("no output".into()))?;
        let me = self.clone();
        let t_out = std::thread::spawn(move || {
            use std::io::BufRead;
            let mut r = std::io::BufReader::new(out);
            // The first line is the song's details, printed before the download starts.
            let mut line = Vec::new();
            if r.by_ref().take(MAX_OUT).read_until(b'\n', &mut line).is_ok() {
                let v: Option<Value> = serde_json::from_slice(&line).ok();
                let size = v.as_ref().and_then(|v| v.get("filesize").and_then(Value::as_u64).or_else(|| v.get("filesize_approx").and_then(Value::as_f64).map(|x| x as u64)));
                let mut s = me.st.lock();
                s.total = size.filter(|n| *n > 0);
                s.info_line = v.is_some().then_some(line);
                s.info = true;
                me.cv.notify_all();
            }
            let _ = std::io::copy(&mut r, &mut std::io::sink());
        });
        let t_err = std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = (&mut err).take(256 * 1024).read_to_end(&mut b);
            let _ = std::io::copy(&mut err, &mut std::io::sink());
            String::from_utf8_lossy(&b).into_owned()
        });
        let me = self.clone();
        std::thread::spawn(move || {
            let (mut seen, mut grew) = (0u64, Instant::now());
            let outcome: std::result::Result<bool, String> = loop {
                match child.try_wait() {
                    Ok(Some(st)) => break Ok(st.success()),
                    Ok(None) => {}
                    Err(e) => break Err(e.to_string()),
                }
                let len = me.size_now();
                if len > seen {
                    seen = len;
                    grew = Instant::now();
                }
                let info = me.st.lock().info;
                // Finding the song may take a while; once it is being saved it must keep arriving.
                if me.started.elapsed() > DOWNLOAD_TIMEOUT || (info && grew.elapsed() > STALL) {
                    let _ = child.kill();
                    let _ = child.wait();
                    break Err("yt-dlp took too long. YouTube may be slow or blocking this connection".into());
                }
                std::thread::sleep(Duration::from_millis(40));
            };
            let _ = t_out.join();
            let stderr = t_err.join().unwrap_or_default();
            let tail: String = stderr.chars().rev().take(1500).collect::<Vec<_>>().into_iter().rev().collect();
            let result: std::result::Result<(), (String, String)> = match outcome {
                Ok(true) => {
                    if !me.final_path().is_file() {
                        // yt-dlp named it by what it found; take the finished file for this song.
                        let found = std::fs::read_dir(&me.dir).ok().and_then(|rd| {
                            rd.filter_map(|e| e.ok()).map(|e| e.path()).find(|p| {
                                let n = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                                n.starts_with(&format!("{}.", me.id)) && !n.ends_with(".part") && !n.ends_with(".ytdl")
                            })
                        });
                        if let Some(p) = found {
                            let _ = std::fs::rename(&p, me.final_path());
                        }
                    }
                    if me.final_path().is_file() { Ok(()) } else { Err(("yt-dlp finished but saved no audio".to_string(), tail)) }
                }
                Ok(false) => Err((friendly_error(&stderr), tail)),
                Err(msg) => Err((msg, tail)),
            };
            let mut s = me.st.lock();
            s.secs = me.started.elapsed().as_secs_f32();
            match result {
                Ok(()) => s.done = true,
                Err(e) => {
                    let _ = std::fs::remove_file(me.part_path());
                    let _ = std::fs::remove_file(me.final_path());
                    s.error = Some(e);
                }
            }
            me.cv.notify_all();
        });
        Ok(())
    }
}

impl Net {
    pub(super) fn ytdlp_exe(&self) -> Result<PathBuf> {
        let p = self.ytm.ytdlp.read().clone().ok_or_else(|| Error::Network("yt-dlp is not set up. Use Set up in Settings > Online > YouTube Music".into()))?;
        if !p.is_file() {
            return Err(Error::Network("yt-dlp is not set up. Use Set up in Settings > Online > YouTube Music".into()));
        }
        Ok(p)
    }

    /// The address of a song's audio and what is known about it, from yt-dlp. A good answer from a
    /// short while ago is reused; `fresh` forces a new one.
    pub fn ytm_resolve(&self, id: &str, fresh: bool) -> Result<Resolved> {
        if !crate::util::valid_video_id(id) {
            return Err(Error::Network("not a YouTube Music song".into()));
        }
        if !self.enabled() {
            return Err(Error::Offline);
        }
        if !self.ytmusic_on() {
            return Err(Error::Network("YouTube Music is switched off (Settings > Online > YouTube Music)".into()));
        }
        let usable = |r: &Resolved| r.expires > super::now_secs() + 120;
        if !fresh {
            if let Some(r) = self.ytm.resolved.lock().get(id).filter(|r| usable(r)) {
                return Ok(r.clone());
            }
        }
        let exe = self.ytdlp_exe()?;
        // One look-up per song at a time: whoever comes second takes the first one's answer.
        let lock = {
            let mut map = self.ytm.downloads.lock();
            if map.len() > 64 {
                map.clear();
            }
            map.entry(id.to_string()).or_default().clone()
        };
        let _one_at_a_time = lock.lock();
        let _slot = self.ytm.slot();
        // Someone else may have found it while this waited.
        if !fresh {
            if let Some(r) = self.ytm.resolved.lock().get(id).filter(|r| usable(r)) {
                return Ok(r.clone());
            }
        }
        let mut args: Vec<String> = ["--ignore-config", "--force-ipv4", "--no-playlist", "--no-colors", "--dump-json", "-f", "bestaudio[ext=m4a]/bestaudio[acodec^=mp4a]/140"].iter().map(|s| s.to_string()).collect();
        if let Some(c) = self.ytm.cache_dir.read().clone() {
            args.push("--cache-dir".into());
            args.push(c.to_string_lossy().into_owned());
        }
        if let Some(d) = self.ytm.deno.read().clone().filter(|d| d.is_file()) {
            args.push("--js-runtimes".into());
            args.push(format!("deno:{}", d.to_string_lossy()));
        }
        let url = format!("https://music.youtube.com/watch?v={id}");
        args.push(url.clone());
        let started = Instant::now();
        let result = run(&exe, &args, RESOLVE_TIMEOUT);
        let purpose = &format!("YouTube Music: find song (via yt-dlp, {:.1} s)", started.elapsed().as_secs_f32());
        match result {
            Err(e) => {
                self.record_ytm_public(purpose, &url, None, Some(e.to_string()));
                Err(e)
            }
            Ok((out, err, ok)) => {
                if !ok || out.iter().all(u8::is_ascii_whitespace) {
                    let msg = friendly_error(&err);
                    self.record_ytm_public(purpose, &url, None, Some(msg.clone()));
                    return Err(Error::Network(msg));
                }
                // One line per video; take the first.
                let line = out.split(|b| *b == b'\n').find(|l| !l.iter().all(u8::is_ascii_whitespace)).unwrap_or(&out);
                let r = parse_resolved(line, &err).inspect_err(|e| self.record_ytm_public(purpose, &url, None, Some(e.to_string())))?;
                self.record_ytm_public(purpose, &url, Some(200), None);
                self.ytm.resolved.lock().insert(id.to_string(), r.clone());
                Ok(r)
            }
        }
    }

    /// The song as a file in the audio folder, fetched by yt-dlp itself, one program run that finds the
    /// song and saves it. Returns as soon as yt-dlp has said what the song is; the file keeps growing
    /// while it plays. This is the way for songs when the audio server will not answer Redshift's own
    /// requests: only the songs being played are kept, a handful at a time, and the oldest go first.
    pub(super) fn ytm_fetch(&self, id: &str) -> Result<Arc<Fetch>> {
        if !crate::util::valid_video_id(id) {
            return Err(Error::Network("not a YouTube Music song".into()));
        }
        self.require_ytm()?;
        let dir = self.ytm.cache_dir.read().clone().ok_or_else(|| Error::Network("there is no folder to keep the song in".into()))?.join("audio");
        let lock = {
            let mut map = self.ytm.downloads.lock();
            if map.len() > 64 {
                map.clear();
            }
            map.entry(id.to_string()).or_default().clone()
        };
        let _one_at_a_time = lock.lock();
        if let Some(f) = self.ytm.fetches.lock().get(id).filter(|f| !f.failed()) {
            return Ok(f.clone());
        }
        let fetch = Arc::new(Fetch::new(dir.clone(), id));
        let target = fetch.final_path();
        if target.metadata().map(|m| m.len() > 0).unwrap_or(false) {
            // Kept from earlier: finished.
            fetch.finish_from_disk();
            self.ytm.fetches.lock().insert(id.to_string(), fetch.clone());
            return Ok(fetch);
        }
        std::fs::create_dir_all(&dir).map_err(|e| Error::Network(format!("could not make the audio folder: {e}")))?;
        // Whatever an earlier run left half done is dropped, not carried on.
        let _ = std::fs::remove_file(fetch.part_path());
        let _ = std::fs::remove_file(dir.join(format!("{id}.m4a.ytdl")));
        prune_audio(&dir, &target);
        let exe = self.ytdlp_exe()?;
        let slot = self.ytm.slot();
        let mut args: Vec<String> = ["--ignore-config", "--force-ipv4", "--no-playlist", "--no-colors", "--no-progress", "--dump-json", "--no-simulate", "-f", "bestaudio[ext=m4a]/bestaudio[acodec^=mp4a]/140", "-o"].iter().map(|s| s.to_string()).collect();
        args.push(dir.join(format!("{id}.%(ext)s")).to_string_lossy().into_owned());
        if let Some(c) = self.ytm.cache_dir.read().clone() {
            args.push("--cache-dir".into());
            args.push(c.to_string_lossy().into_owned());
        }
        if let Some(d) = self.ytm.deno.read().clone().filter(|d| d.is_file()) {
            args.push("--js-runtimes".into());
            args.push(format!("deno:{}", d.to_string_lossy()));
        }
        let url = format!("https://music.youtube.com/watch?v={id}");
        args.push(url.clone());
        let started = Instant::now();
        fetch.spawn(&exe, &args)?;
        self.ytm.fetches.lock().insert(id.to_string(), fetch.clone());
        let ready = fetch.wait_for_info(RESOLVE_TIMEOUT);
        drop(slot);
        let purpose = format!("YouTube Music: find song (via yt-dlp, {:.1} s)", started.elapsed().as_secs_f32());
        match ready {
            Ok(()) => {
                self.record_ytm_public(&purpose, &url, Some(200), None);
                Ok(fetch)
            }
            Err(e) => {
                self.ytm_note_fetch_failure(id, &fetch);
                self.record_ytm_public(&purpose, &url, None, Some(e.to_string()));
                Err(e)
            }
        }
    }

    /// Keeps what yt-dlp said when a fetch failed (for the diagnostic file) and forgets the fetch.
    pub(super) fn ytm_note_fetch_failure(&self, id: &str, fetch: &Arc<Fetch>) {
        if let Some(tail) = fetch.failure_detail() {
            self.save_debug("audio-download", &serde_json::json!({"id": id}), 0, &tail);
        }
        let mut map = self.ytm.fetches.lock();
        if map.get(id).is_some_and(|f| Arc::ptr_eq(f, fetch)) {
            map.remove(id);
        }
    }

    /// Deletes the songs yt-dlp saved (Settings > Forget remembered songs).
    pub fn ytm_forget_audio(&self) {
        self.ytm.fetches.lock().clear();
        if let Some(c) = self.ytm.cache_dir.read().clone() {
            let _ = std::fs::remove_dir_all(c.join("audio"));
        }
    }

    pub(super) fn record_ytm_public(&self, purpose: &str, url: &str, status: Option<u16>, error: Option<String>) {
        let mut log = self.log.lock();
        if log.len() >= super::LOG_LEN {
            log.pop_front();
        }
        log.push_back(super::RequestRecord { time: super::now_secs(), purpose: purpose.to_string(), host: "youtube.com (via yt-dlp)".into(), url: url.to_string(), status, bytes: 0, cached: false, error });
    }

    /// Writes a line into the request log (and so the diagnostic file) that is not a request: what the player ran into.
    pub fn note(&self, purpose: &str, error: Option<String>) {
        let mut log = self.log.lock();
        if log.len() >= super::LOG_LEN {
            log.pop_front();
        }
        log.push_back(super::RequestRecord { time: super::now_secs(), purpose: purpose.to_string(), host: "Redshift".into(), url: String::new(), status: None, bytes: 0, cached: false, error });
    }

    /// Looks the song up ahead of time, so it starts without the wait. Failures are ignored.
    pub fn ytm_prefetch(self: &std::sync::Arc<Self>, ids: Vec<String>) {
        if !self.enabled() || !self.ytmusic_on() || self.ytm.ytdlp.read().is_none() {
            return;
        }
        let me = self.clone();
        std::thread::spawn(move || {
            use std::sync::atomic::Ordering::Relaxed;
            me.ytm_native_retry_due();
            match me.ytm.native.load(std::sync::atomic::Ordering::Acquire) {
                // Redshift's own lookup works (or is about to be tried): it is quick and needs no
                // yt-dlp, so the next songs are asked for ahead. The first song's check reuses it.
                1 => {
                    for id in ids.into_iter().take(2) {
                        let _ = me.ytm_native_resolved(&id, false);
                        me.ytm_warm_first_block(&id);
                    }
                    return;
                }
                0 => {
                    if let Some(id) = ids.into_iter().next() {
                        let _ = me.ytm_native_resolved(&id, false);
                    }
                    return;
                }
                _ => {}
            }
            if me.ytm.direct_works.load(Relaxed) && !me.ytm.blocked.load(Relaxed) {
                for id in ids.into_iter().take(2) {
                    let _ = me.ytm_resolve(&id, false);
                }
            } else if let Some(id) = ids.into_iter().next() {
                // Not known to stream: the first song is fetched by one yt-dlp run, the same one that
                // playing it would start (a second request for it joins that run).
                let _ = me.ytm_fetch(&id);
            }
        });
    }

    /// Which versions of yt-dlp and Deno are installed in `dir` (the program files themselves, for
    /// tests, may be anywhere: the paths set by [`Net::set_ytmusic_tools`] are used).
    pub fn ytm_tool_status(&self, dir: &Path) -> ToolStatus {
        let version = |p: Option<PathBuf>, args: &[&str]| -> Option<String> {
            let p = p.filter(|p| p.is_file())?;
            let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
            let (out, _, ok) = run(&p, &args, VERSION_TIMEOUT).ok()?;
            let text = String::from_utf8_lossy(&out);
            let first = text.lines().next()?.trim().to_string();
            (ok && !first.is_empty()).then_some(first)
        };
        let ytdlp = version(self.ytm.ytdlp.read().clone(), &["--version"]);
        // `deno --version` prints several lines; the first is "deno 2.x.y (...)".
        let deno = version(self.ytm.deno.read().clone(), &["--version"]).map(|l| l.trim_start_matches("deno ").split_whitespace().next().unwrap_or("").to_string());
        ToolStatus { ytdlp_version: ytdlp, deno_version: deno, folder: dir.to_string_lossy().into_owned() }
    }

    /// Downloads yt-dlp and Deno into `dir` (checking each against its published SHA-256), or
    /// replaces them with the latest. `say` is told what is happening, `progress` how far it is.
    pub fn ytm_install_tools(&self, dir: &Path, say: &mut dyn FnMut(&str), progress: &mut dyn FnMut(u64, Option<u64>)) -> Result<ToolStatus> {
        if !self.enabled() {
            return Err(Error::Offline);
        }
        if !cfg!(windows) {
            return Err(Error::Network("automatic setup is only available on Windows".into()));
        }
        std::fs::create_dir_all(dir)?;
        // yt-dlp
        say("Checking yt-dlp");
        let sums = self.get(&Request::new(YTDLP_SUMS_URL, "YouTube Music: yt-dlp checksum").accept("text/plain"))?;
        if sums.status != 200 {
            return Err(Error::Network(format!("GitHub answered {} for yt-dlp's checksums", sums.status)));
        }
        let want = sum_for(&sums.body, Some("yt-dlp.exe")).ok_or_else(|| Error::Network("yt-dlp's checksum list has no entry for yt-dlp.exe".into()))?;
        say("Downloading yt-dlp");
        let tmp = dir.join("yt-dlp.exe.new");
        let got = self.download(YTDLP_URL, "YouTube Music: download yt-dlp", &tmp, YTDLP_MAX, progress)?;
        if got != want {
            let _ = std::fs::remove_file(&tmp);
            return Err(Error::Network("the downloaded yt-dlp does not match its published checksum, so it was not used".into()));
        }
        let final_path = dir.join(ytdlp_file_name());
        let _ = std::fs::remove_file(&final_path);
        std::fs::rename(&tmp, &final_path)?;
        *self.ytm.ytdlp.write() = Some(final_path);
        // Deno
        say("Checking Deno");
        let sum = self.get(&Request::new(DENO_SUM_URL, "YouTube Music: Deno checksum").accept("text/plain"))?;
        if sum.status != 200 {
            return Err(Error::Network(format!("GitHub answered {} for Deno's checksum", sum.status)));
        }
        let want = sum_for(&sum.body, None).ok_or_else(|| Error::Network("Deno's checksum file is not readable".into()))?;
        say("Downloading Deno");
        let zip_tmp = dir.join("deno.zip.new");
        let got = self.download(DENO_URL, "YouTube Music: download Deno", &zip_tmp, DENO_MAX, progress)?;
        if got != want {
            let _ = std::fs::remove_file(&zip_tmp);
            return Err(Error::Network("the downloaded Deno does not match its published checksum, so it was not used".into()));
        }
        say("Unpacking Deno");
        let exe_tmp = dir.join("deno.exe.new");
        unpack_one(&zip_tmp, deno_file_name(), &exe_tmp)?;
        let _ = std::fs::remove_file(&zip_tmp);
        let final_deno = dir.join(deno_file_name());
        let _ = std::fs::remove_file(&final_deno);
        std::fs::rename(&exe_tmp, &final_deno)?;
        *self.ytm.deno.write() = Some(final_deno);
        self.ytm.resolved.lock().clear();
        say("Testing");
        Ok(self.ytm_tool_status(dir))
    }
}

/// Takes the file called `name` out of a zip, to `dest`.
fn unpack_one(zip_path: &Path, name: &str, dest: &Path) -> Result<()> {
    let f = std::fs::File::open(zip_path)?;
    let mut z = zip::ZipArchive::new(f).map_err(|e| Error::Network(format!("the Deno download is not a readable zip: {e}")))?;
    let mut entry = z.by_name(name).map_err(|_| Error::Network(format!("{name} is not inside the Deno download")))?;
    let mut out = std::fs::File::create(dest)?;
    std::io::copy(&mut entry.by_ref().take(DENO_MAX), &mut out)?;
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;

    const ID: &str = "dQw4w9WgXcQ";

    /// A stand-in for yt-dlp: writes its arguments to a file and prints a song's details.
    fn fake_ytdlp(dir: &Path, stream: &str, behaviour: &str) -> PathBuf {
        let log = dir.join("args.txt");
        let script = format!(
            "#!/bin/sh\necho \"$@\" >> '{log}'\ncase \"$*\" in\n*--version*) echo 2099.01.01; exit 0;;\nesac\n{behaviour}\necho '{{\"url\": \"{stream}\", \"ext\": \"m4a\", \"acodec\": \"mp4a.40.2\", \"abr\": 129.5, \"asr\": 44100, \"filesize\": 1000, \"duration\": 12.0, \"http_headers\": {{\"User-Agent\": \"Fake/1\", \"Cookie\": \"never=sent\"}}}}'\n",
            log = log.display(),
        );
        let p = dir.join("yt-dlp");
        std::fs::write(&p, script).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    fn net(dir: &Path) -> Arc<Net> {
        let n = Arc::new(Net::new(dir.join("cache"), "t", &[]));
        n.set_enabled(true);
        n.set_ytmusic_on(true);
        n
    }

    #[test]
    fn sums_are_read_from_both_formats() {
        let h = "a".repeat(64);
        let other = "b".repeat(64);
        assert_eq!(sum_for(&format!("{other}  yt-dlp_x86.exe\n{h}  yt-dlp.exe\n"), Some("yt-dlp.exe")), Some(h.clone()));
        assert_eq!(sum_for(&format!("{h} *yt-dlp.exe"), Some("yt-dlp.exe")), Some(h.clone()));
        assert_eq!(sum_for(&format!("Algorithm : SHA256\nHash      : {}\nPath      : x.zip", h.to_uppercase()), None), Some(h.clone()));
        assert_eq!(sum_for("nothing here", None), None);
        assert_eq!(sum_for(&format!("{h}  other.exe"), Some("yt-dlp.exe")), None);
    }

    #[test]
    fn complaints_become_plain_words() {
        assert!(friendly_error("ERROR: [youtube] dQw4w9WgXcQ: Sign in to confirm you're not a bot").contains("not a bot"));
        assert!(friendly_error("ERROR: [youtube] dQw4w9WgXcQ: Video unavailable").contains("not available"));
        assert!(friendly_error("ERROR: Requested format is not available. Use --list-formats").contains("AAC"));
        assert_eq!(friendly_error(""), "yt-dlp failed without saying why");
    }

    #[test]
    fn a_song_is_resolved_once_and_the_arguments_are_safe() {
        let d = tempfile::tempdir().unwrap();
        let exe = fake_ytdlp(d.path(), "https://rr1---sn-x.googlevideo.com/videoplayback?expire=4102444800&id=1", "");
        let n = net(d.path());
        n.set_ytmusic_tools(Some(exe), Some(d.path().join("missing-deno")), Some(d.path().join("ytcache")));
        let a = n.ytm_resolve(ID, false).unwrap();
        assert_eq!((a.ext.as_str(), a.asr, a.filesize, a.expires), ("m4a", Some(44100), Some(1000), 4102444800));
        let b = n.ytm_resolve(ID, false).unwrap();
        assert_eq!(a, b);
        let args = std::fs::read_to_string(d.path().join("args.txt")).unwrap();
        assert_eq!(args.lines().count(), 1, "the second call came from memory: {args}");
        assert!(args.contains("--ignore-config") && args.contains("--no-playlist") && args.contains("--dump-json"), "{args}");
        assert!(args.contains(&format!("https://music.youtube.com/watch?v={ID}")));
        assert!(!args.contains("--js-runtimes"), "no Deno, no flag");
        assert!(args.contains("--cache-dir"));
        n.ytm_resolve(ID, true).unwrap();
        assert_eq!(std::fs::read_to_string(d.path().join("args.txt")).unwrap().lines().count(), 2, "fresh asks again");
        let log = n.log();
        assert!(log.iter().all(|r| r.host == "youtube.com (via yt-dlp)"));
    }

    #[test]
    fn deno_is_passed_when_present() {
        let d = tempfile::tempdir().unwrap();
        let exe = fake_ytdlp(d.path(), "https://rr1---sn-x.googlevideo.com/videoplayback?expire=4102444800", "");
        let deno = d.path().join("deno");
        std::fs::write(&deno, "x").unwrap();
        let n = net(d.path());
        n.set_ytmusic_tools(Some(exe), Some(deno.clone()), None);
        n.ytm_resolve(ID, false).unwrap();
        let args = std::fs::read_to_string(d.path().join("args.txt")).unwrap();
        assert!(args.contains(&format!("--js-runtimes deno:{}", deno.display())), "{args}");
    }

    #[test]
    fn a_failing_yt_dlp_gives_a_readable_message_and_off_means_off() {
        let d = tempfile::tempdir().unwrap();
        let exe = fake_ytdlp(d.path(), "x", "echo 'ERROR: [youtube] dQw4w9WgXcQ: Video unavailable' >&2; exit 1");
        let n = net(d.path());
        n.set_ytmusic_tools(Some(exe), None, None);
        let e = n.ytm_resolve(ID, false).unwrap_err().to_string();
        assert!(e.contains("not available"), "{e}");
        assert!(n.ytm_resolve("bad id", false).is_err());
        n.set_ytmusic_on(false);
        assert!(n.ytm_resolve(ID, false).unwrap_err().to_string().contains("switched off"));
        n.set_ytmusic_on(true);
        n.set_enabled(false);
        assert!(matches!(n.ytm_resolve(ID, false), Err(Error::Offline)));
    }

    #[test]
    fn missing_tools_say_so() {
        let d = tempfile::tempdir().unwrap();
        let n = net(d.path());
        assert!(n.ytm_resolve(ID, false).unwrap_err().to_string().contains("Set up"));
        n.set_ytmusic_tools(Some(d.path().join("nope")), None, None);
        assert!(n.ytm_resolve(ID, false).unwrap_err().to_string().contains("Set up"));
    }

    #[test]
    fn versions_are_reported() {
        let d = tempfile::tempdir().unwrap();
        let exe = fake_ytdlp(d.path(), "x", "");
        let n = net(d.path());
        n.set_ytmusic_tools(Some(exe), None, None);
        let s = n.ytm_tool_status(d.path());
        assert_eq!((s.ytdlp_version.as_deref(), s.deno_version), (Some("2099.01.01"), None));
    }

    #[test]
    fn a_slow_yt_dlp_is_stopped() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("slow");
        std::fs::write(&p, "#!/bin/sh\nsleep 30\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        let t = Instant::now();
        let e = run(&p, &[], Duration::from_millis(300)).unwrap_err().to_string();
        assert!(e.contains("too long") && t.elapsed() < Duration::from_secs(5), "{e}");
    }

    #[test]
    fn a_song_can_be_read_while_yt_dlp_is_still_saving_it() {
        let d = tempfile::tempdir().unwrap();
        let exe = d.path().join("yt-dlp");
        std::fs::write(
            &exe,
            "#!/bin/sh\nout=''; prev=''\nfor a in \"$@\"; do if [ \"$prev\" = '-o' ]; then out=\"$a\"; fi; prev=\"$a\"; done\nbase=\"${out%.%(ext)s}\"\necho '{\"url\": \"https://x\", \"ext\": \"m4a\", \"filesize\": 300000, \"http_headers\": {}}'\nhead -c 150000 /dev/zero > \"$base.m4a.part\"\nsleep 1\nhead -c 300000 /dev/zero > \"$base.m4a.part\"\nmv \"$base.m4a.part\" \"$base.m4a\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let n = net(d.path());
        n.set_ytmusic_tools(Some(exe), None, Some(d.path().join("ytcache")));
        n.ytm.blocked.store(true, std::sync::atomic::Ordering::Relaxed);
        let t = Instant::now();
        let mut first = n.ytm_stream_open(ID, Some((0, 99_999)), false).unwrap();
        assert!(t.elapsed() < Duration::from_millis(900), "the start did not wait for the whole song: {:?}", t.elapsed());
        assert_eq!((first.status, first.total), (206, Some(300_000)));
        let mut buf = Vec::new();
        first.reader.read_to_end(&mut buf).unwrap();
        assert_eq!(buf.len(), 100_000);
        // The end of the song is not there yet: the request waits for it.
        let mut last = n.ytm_stream_open(ID, Some((299_000, 299_999)), false).unwrap();
        assert!(t.elapsed() >= Duration::from_millis(900), "it waited for the rest");
        buf.clear();
        last.reader.read_to_end(&mut buf).unwrap();
        assert_eq!(buf.len(), 1000);
        // The last bytes can be read a moment before yt-dlp has renamed the finished file.
        let done = d.path().join("ytcache/audio").join(format!("{ID}.m4a"));
        let by = Instant::now() + Duration::from_secs(5);
        while !done.is_file() && Instant::now() < by {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(done.is_file());
        assert!(!d.path().join("ytcache/audio").join(format!("{ID}.m4a.part")).exists());
    }

    #[test]
    fn a_failed_save_is_reported_and_leaves_nothing_behind() {
        let d = tempfile::tempdir().unwrap();
        let exe = d.path().join("yt-dlp");
        std::fs::write(&exe, "#!/bin/sh\necho 'ERROR: [youtube] x: Video unavailable' >&2\nexit 1\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let n = net(d.path());
        n.set_ytmusic_tools(Some(exe), None, Some(d.path().join("ytcache")));
        n.ytm.blocked.store(true, std::sync::atomic::Ordering::Relaxed);
        let e = n.ytm_stream_open(ID, Some((0, 1023)), false).err().unwrap().to_string();
        assert!(e.contains("not available"), "{e}");
        assert!(!d.path().join("ytcache/audio").join(format!("{ID}.m4a")).exists());
    }
}
