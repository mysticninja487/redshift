//! A one-click check of how YouTube's audio server answers, written into the diagnostic file.
//!
//! The audio server refuses some requests that yt-dlp's own downloads get through. This asks it the
//! same question several ways (different headers, the range in the address, the operating system's
//! own `curl`) and looks the song up with several of YouTube's clients, so the difference shows up
//! in plain facts: which way works, which does not, and how long each takes. Nothing personal is
//! recorded: addresses are described by their shape, and only the first two parts of an IP address.

use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::ytdlp::{parse_resolved, run, RESOLVE_TIMEOUT};
use super::ytmusic::{Kind, Resolved};
use super::Net;
use crate::error::{Error, Result};

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36";

/// The first two parts of the IPv4 address in a song's address (the audio server ties it to one).
fn masked_ip(url: &str) -> String {
    let ip = url.split(['?', '&']).find_map(|kv| kv.strip_prefix("ip=")).unwrap_or("");
    if ip.contains(':') || ip.contains("%3A") || ip.contains("%3a") {
        return "IPv6".into();
    }
    let mut parts = ip.split('.');
    match (parts.next(), parts.next()) {
        (Some(a), Some(b)) if !a.is_empty() => format!("{a}.{b}.*.*"),
        _ => "none".into(),
    }
}

/// Whether a proxy is set up on this computer (only yes or no, never the address).
fn proxy_facts() -> Value {
    let env = |k: &str| std::env::var_os(k).is_some() || std::env::var_os(k.to_ascii_lowercase()).is_some();
    let mut out = json!({
        "env_https_proxy": env("HTTPS_PROXY"), "env_http_proxy": env("HTTP_PROXY"), "env_all_proxy": env("ALL_PROXY"),
    });
    if cfg!(windows) {
        let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings";
        let ask = |name: &str| -> String {
            run(Path::new("reg"), &["query".into(), key.into(), "/v".into(), name.into()], Duration::from_secs(8)).map(|(o, _, _)| String::from_utf8_lossy(&o).into_owned()).unwrap_or_default()
        };
        out["windows_proxy_on"] = json!(ask("ProxyEnable").contains("0x1"));
        out["windows_proxy_server_set"] = json!(ask("ProxyServer").contains("REG_SZ"));
        out["windows_proxy_script_set"] = json!(ask("AutoConfigURL").contains("REG_SZ"));
    }
    out
}

impl Net {
    /// One request for the first kilobyte, with exactly these headers. Says what came back and how fast.
    fn probe_get(&self, url: &str, headers: &[(&str, &str)]) -> Value {
        let started = Instant::now();
        let result = (|| -> Result<(u16, usize, Vec<String>)> {
            self.check_ytm_url(url, Kind::Audio)?;
            let mut req = self.stream_agent.get(url).config().timeout_recv_response(Some(Duration::from_secs(12))).ip_family(ureq::config::IpFamily::Ipv4Only).build();
            for (k, v) in headers {
                req = req.header(*k, *v);
            }
            let resp = req.call().map_err(|e| Error::Network(e.to_string()))?;
            let status = resp.status().as_u16();
            let names: Vec<String> = resp.headers().keys().map(|k| k.as_str().to_string()).collect();
            let mut buf = Vec::new();
            let _ = resp.into_body().into_with_config().limit(4096).reader().take(1024).read_to_end(&mut buf);
            Ok((status, buf.len(), names))
        })();
        let ms = started.elapsed().as_millis() as u64;
        match result {
            Ok((status, bytes, names)) => json!({"status": status, "bytes": bytes, "ms": ms, "reply_headers": names}),
            Err(e) => json!({"error": e.to_string(), "ms": ms}),
        }
    }

    /// The same request made by the operating system's own `curl` (Windows 10 and 11 include it).
    fn probe_curl(&self, url: &str) -> Value {
        let started = Instant::now();
        if self.check_ytm_url(url, Kind::Audio).is_err() {
            return json!({"error": "address not allowed"});
        }
        let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
        let args: Vec<String> = ["-sS", "--ipv4", "--max-time", "20", "-o", null, "-w", "%{http_code} %{size_download} %{http_version}", "-r", "0-1023", "-A", UA, "-H", "Accept-Language: en-US,en;q=0.5", url].iter().map(|s| s.to_string()).collect();
        let exe = Path::new(if cfg!(windows) { "curl.exe" } else { "curl" });
        match run(exe, &args, Duration::from_secs(30)) {
            Ok((out, err, ok)) => {
                let text = String::from_utf8_lossy(&out).trim().to_string();
                let mut parts = text.split_whitespace();
                let status = parts.next().and_then(|s| s.parse::<u16>().ok());
                let bytes = parts.next().and_then(|s| s.parse::<u64>().ok());
                let http = parts.next().unwrap_or("").to_string();
                json!({"status": status, "bytes": bytes, "http": http, "ok": ok, "ms": started.elapsed().as_millis() as u64, "said": err.chars().take(200).collect::<String>()})
            }
            Err(e) => json!({"error": e.to_string()}),
        }
    }

    /// Asks the audio server the same thing in each way, for one found address.
    fn probe_ways(&self, r: &Resolved, all: bool) -> Value {
        let ua = r.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("user-agent")).map(|(_, v)| v.as_str()).unwrap_or(UA);
        let lang = r.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("accept-language")).map(|(_, v)| v.as_str()).unwrap_or("en-US,en;q=0.5");
        let mut out = serde_json::Map::new();
        out.insert("range_header_like_yt_dlp".into(), self.probe_get(&r.url, &[("User-Agent", ua), ("Accept", "*/*"), ("Accept-Language", lang), ("Range", "bytes=0-1023")]));
        out.insert("range_in_address".into(), self.probe_get(&format!("{}&range=0-1023", r.url), &[("User-Agent", ua), ("Accept", "*/*"), ("Origin", "https://music.youtube.com"), ("Referer", "https://music.youtube.com/")]));
        out.insert("followed_range_in_address".into(), self.probe_followed(r, true));
        out.insert("followed_range_header".into(), self.probe_followed(r, false));
        if all {
            out.insert("user_agent_only".into(), self.probe_get(&r.url, &[("User-Agent", ua), ("Range", "bytes=0-1023")]));
            out.insert("browser_like".into(), self.probe_get(&r.url, &[("User-Agent", UA), ("Accept", "*/*"), ("Accept-Language", lang), ("Origin", "https://music.youtube.com"), ("Referer", "https://music.youtube.com/"), ("Sec-Fetch-Dest", "empty"), ("Sec-Fetch-Mode", "cors"), ("Sec-Fetch-Site", "cross-site"), ("Range", "bytes=0-1023")]));
            out.insert("no_range".into(), self.probe_get(&r.url, &[("User-Agent", ua)]));
            out.insert("windows_curl".into(), self.probe_curl(&r.url));
        }
        Value::Object(out)
    }

    /// Looks the song up with one of YouTube's clients (or yt-dlp's own choice) and tries its address.
    fn probe_client(&self, id: &str, client: Option<&str>, all: bool) -> Value {
        let name = client.unwrap_or("yt-dlp's choice");
        let started = Instant::now();
        let run_it = (|| -> Result<Resolved> {
            let exe = self.ytdlp_exe()?;
            let _slot = self.ytm.slot();
            let mut args: Vec<String> = ["--ignore-config", "--force-ipv4", "--no-playlist", "--no-colors", "--dump-json", "-f", "bestaudio[ext=m4a]/bestaudio[acodec^=mp4a]/140"].iter().map(|s| s.to_string()).collect();
            if let Some(c) = client {
                args.push("--extractor-args".into());
                args.push(format!("youtube:player_client={c}"));
            }
            if let Some(c) = self.ytm.cache_dir.read().clone() {
                args.push("--cache-dir".into());
                args.push(c.to_string_lossy().into_owned());
            }
            if let Some(d) = self.ytm.deno.read().clone().filter(|d| d.is_file()) {
                args.push("--js-runtimes".into());
                args.push(format!("deno:{}", d.to_string_lossy()));
            }
            args.push(format!("https://music.youtube.com/watch?v={id}"));
            let (out, err, ok) = run(&exe, &args, RESOLVE_TIMEOUT)?;
            if !ok || out.iter().all(u8::is_ascii_whitespace) {
                return Err(Error::Network(super::ytdlp::friendly_error(&err)));
            }
            let line = out.split(|b| *b == b'\n').find(|l| !l.iter().all(u8::is_ascii_whitespace)).unwrap_or(&out);
            parse_resolved(line, &err)
        })();
        let secs = (started.elapsed().as_secs_f32() * 10.0).round() / 10.0;
        match run_it {
            Err(e) => json!({"client": name, "lookup_secs": secs, "error": e.to_string()}),
            Ok(r) => json!({"client": name, "lookup_secs": secs, "found": r.summary, "ip": masked_ip(&r.url), "direct": self.probe_ways(&r, all)}),
        }
    }

    /// The whole check for one song. Takes about half a minute.
    pub fn ytm_probe(&self, id: &str) -> Result<Value> {
        self.require_ytm()?;
        // Redshift's own lookup first (about a second each): which clients get an address the audio server answers.
        let native: Vec<Value> = ["visionos", "ios_producer", "android_vr", "android", "ios"].into_iter().map(|n| self.probe_native(id, n)).collect();
        let mut clients = Vec::new();
        for (n, c) in [None, Some("visionos")].into_iter().enumerate() {
            clients.push(self.probe_client(id, c, n == 0));
        }
        // The person asked for a fresh look: the own song lookup is decided anew with the next song.
        self.ytm.native.store(0, std::sync::atomic::Ordering::Release);
        self.ytm.native_off_at.store(0, std::sync::atomic::Ordering::Relaxed);
        Ok(json!({"id": id, "proxy": proxy_facts(), "ytdlp_debug": self.ytdlp_debug_header(), "native": native, "clients": clients, "direct_refused_before": self.ytm.blocked.load(std::sync::atomic::Ordering::Relaxed)}))
    }

    /// One request for the first kilobyte the way the player does it (redirects followed), saying what the audio server answered in the end.
    fn probe_followed(&self, r: &Resolved, query: bool) -> Value {
        let started = Instant::now();
        match self.ytm_open_audio(r, Some((0, 1023)), false, query) {
            Ok(mut b) => {
                let mut buf = Vec::new();
                let _ = Read::read_to_end(&mut Read::take(&mut b.reader, 1024), &mut buf);
                json!({"status": b.status, "bytes": buf.len(), "ms": started.elapsed().as_millis() as u64, "content_type": b.content_type})
            }
            Err(e) => json!({"error": e.to_string(), "ms": started.elapsed().as_millis() as u64}),
        }
    }

    /// Looks the song up with Redshift's own request as one client and tries what the audio server says to the address.
    fn probe_native(&self, id: &str, name: &str) -> Value {
        let Some(c) = super::ytnative::native_client(name) else { return json!({"client": name, "error": "unknown client"}) };
        let started = Instant::now();
        let found = self.ytm_native_resolve(id, &c, false);
        let ms = started.elapsed().as_millis() as u64;
        match found {
            Err(e) => json!({"client": name, "lookup_ms": ms, "error": e.to_string()}),
            Ok(r) => {
                let mut ways = serde_json::Map::new();
                for (ua_name, ua) in [("browser_ua", super::ytnative::BROWSER_UA), ("client_ua", c.ua)] {
                    let mut t = r.clone();
                    t.headers = vec![("User-Agent".into(), ua.into()), ("Accept-Language".into(), "en-US,en;q=0.5".into())];
                    ways.insert(format!("{ua_name}_range_in_address"), self.probe_followed(&t, true));
                    ways.insert(format!("{ua_name}_range_header"), self.probe_followed(&t, false));
                }
                json!({"client": name, "lookup_ms": ms, "found": r.summary, "ip": masked_ip(&r.url), "ways": ways})
            }
        }
    }

    /// What yt-dlp says about itself in verbose mode: its version, and which ways of making web
    /// requests it has (a browser-like one would explain why only yt-dlp is answered).
    fn ytdlp_debug_header(&self) -> Value {
        let Ok(exe) = self.ytdlp_exe() else { return Value::Null };
        let args: Vec<String> = ["--ignore-config", "-v"].iter().map(|s| s.to_string()).collect();
        let Ok((out, err, _)) = super::ytdlp::run(&exe, &args, std::time::Duration::from_secs(20)) else { return Value::Null };
        let text = format!("{}\n{}", String::from_utf8_lossy(&out), err);
        let keep = ["version", "Request Handlers", "curl_cffi", "Python", "Exe versions", "Optional libraries", "Proxy map", "Plugin"];
        let lines: Vec<&str> = text.lines().filter(|l| l.starts_with("[debug]") && keep.iter().any(|k| l.contains(k))).take(12).collect();
        json!(lines)
    }
}
