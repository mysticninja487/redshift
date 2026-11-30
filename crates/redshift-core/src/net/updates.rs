//! Update check: asks GitHub for the newest published release and compares it with this version.
//!
//! What is sent: an ordinary HTTPS request to `api.github.com` carrying the app's name and
//! version. No account, no identifiers, nothing about the library. Redshift only *tells* you
//! about a new version; it only downloads and installs one when the user presses the button for it
//! (see `Net::download` and `App::download_update`).

use std::cmp::Ordering;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::{Net, Request};
use crate::error::{Error, Result};

pub const HOST: &str = "api.github.com";
/// Where a release file is served from: GitHub, which redirects to its file storage.
pub const DOWNLOAD_HOSTS: [&str; 3] = ["github.com", "objects.githubusercontent.com", "release-assets.githubusercontent.com"];
pub const REPO: &str = "mysticninja487/redshift";
const BASE: &str = "https://api.github.com";
const TTL: Duration = Duration::from_secs(6 * 3600);

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UpdateInfo {
    /// The version that is running.
    pub current: String,
    /// The newest published release, without a leading "v"; `None` when the project has none yet.
    pub latest: Option<String>,
    /// True when `latest` is newer than `current`.
    pub newer: bool,
    /// The release page to open.
    pub url: String,
    /// The release notes, shortened.
    pub notes: String,
    /// What "Update now" would download for how this copy is installed; `None` when the release has
    /// no suitable file (then only the release page is offered). Set by the app, not by `check`.
    pub asset: Option<UpdateAsset>,
    /// The installer and the bare program attached to the release, if there.
    pub installer: Option<UpdateAsset>,
    pub portable: Option<UpdateAsset>,
}

/// A file attached to a release.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpdateAsset {
    pub name: String,
    pub url: String,
    pub size: u64,
    /// SHA-256 as lowercase hex, when GitHub states it.
    pub sha256: Option<String>,
    /// "installer" or "portable".
    pub kind: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Release {
    tag_name: String,
    html_url: String,
    body: Option<String>,
    draft: bool,
    prerelease: bool,
    assets: Vec<ReleaseAsset>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ReleaseAsset {
    name: String,
    browser_download_url: String,
    size: u64,
    digest: Option<String>,
}

fn download_prefix() -> String {
    format!("https://github.com/{REPO}/releases/download/")
}

/// Whether an address is a file attached to this project's own releases (nothing else is downloaded).
pub fn is_release_download(url: &str) -> bool {
    url.starts_with(&download_prefix()) && !url.contains("..") && !url.contains(char::is_whitespace)
}

fn asset_of(a: &ReleaseAsset, kind: &str) -> Option<UpdateAsset> {
    // A real file of a sensible size, from this project's own release.
    if !is_release_download(&a.browser_download_url) || a.size == 0 || a.size > MAX_UPDATE_BYTES {
        return None;
    }
    let sha256 = a.digest.as_deref().and_then(|d| d.strip_prefix("sha256:")).filter(|h| h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit())).map(str::to_ascii_lowercase);
    Some(UpdateAsset { name: a.name.clone(), url: a.browser_download_url.clone(), size: a.size, sha256, kind: kind.into() })
}

/// The largest update file that is accepted.
pub const MAX_UPDATE_BYTES: u64 = 300 * 1024 * 1024;

/// Splits "v0.5.10-beta.1" into ([0, 5, 10], has_suffix).
fn parse_version(v: &str) -> (Vec<u64>, bool) {
    let v = v.trim().trim_start_matches(['v', 'V']);
    let (core, pre) = match v.split_once(['-', '+']) {
        Some((c, _)) => (c, true),
        None => (v, false),
    };
    (core.split('.').map(|p| p.trim().parse().unwrap_or(0)).collect(), pre)
}

/// Orders two version strings numerically per part (so 0.5.10 is newer than 0.5.9). A version with
/// a suffix such as `-beta` comes before the same version without one.
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    let ((va, pa), (vb, pb)) = (parse_version(a), parse_version(b));
    let n = va.len().max(vb.len());
    for i in 0..n {
        let (x, y) = (va.get(i).copied().unwrap_or(0), vb.get(i).copied().unwrap_or(0));
        if x != y {
            return x.cmp(&y);
        }
    }
    pb.cmp(&pa)
}

pub fn releases_page() -> String {
    format!("https://github.com/{REPO}/releases")
}

pub fn check(net: &Net, current: &str, force: bool) -> Result<UpdateInfo> {
    check_with(net, BASE, WEB, current, force)
}

const WEB: &str = "https://github.com";

#[cfg(test)]
pub(crate) fn check_at(net: &Net, base: &str, current: &str, force: bool) -> Result<UpdateInfo> {
    check_with(net, base, base, current, force)
}

/// Asks the API first; when GitHub limits it (anonymous requests are limited per address, and
/// shared addresses use the allowance up), reads the project's public release feed instead.
pub(crate) fn check_with(net: &Net, base: &str, web: &str, current: &str, force: bool) -> Result<UpdateInfo> {
    match check_api(net, base, current, force) {
        Err(Error::Network(m)) if m.contains("limiting requests") => check_feed(net, web, current, force).map_err(|_| Error::Network(m)),
        other => other,
    }
}

fn check_api(net: &Net, base: &str, current: &str, force: bool) -> Result<UpdateInfo> {
    let url = format!("{base}/repos/{REPO}/releases/latest");
    let req = Request::new(&url, "Update check").cached_for(if force { Duration::ZERO } else { TTL });
    let r = net.get(&req)?;
    let none = |url: String| UpdateInfo { current: current.to_string(), latest: None, newer: false, url, notes: String::new(), asset: None, installer: None, portable: None };
    match r.status {
        404 => Ok(none(releases_page())),
        200 => {
            let rel: Release = serde_json::from_str(&r.body).map_err(|e| Error::Network(format!("unreadable release reply: {e}")))?;
            if rel.tag_name.is_empty() || rel.draft || rel.prerelease {
                return Ok(none(releases_page()));
            }
            let latest = rel.tag_name.trim().trim_start_matches(['v', 'V']).to_string();
            let url = if rel.html_url.starts_with("https://github.com/") { rel.html_url } else { releases_page() };
            let notes: String = rel.body.unwrap_or_default().chars().take(1500).collect();
            let lower = |a: &ReleaseAsset| a.name.to_ascii_lowercase();
            let installer = rel.assets.iter().find(|a| lower(a).ends_with("setup.exe")).and_then(|a| asset_of(a, "installer"));
            let portable = rel.assets.iter().find(|a| lower(a).contains("portable") && lower(a).ends_with(".exe")).and_then(|a| asset_of(a, "portable"));
            Ok(UpdateInfo { current: current.to_string(), newer: compare_versions(&latest, current) == Ordering::Greater, latest: Some(latest), url, notes, asset: None, installer, portable })
        }
        403 | 429 => Err(Error::Network("GitHub is limiting requests right now; try again later".into())),
        s => Err(Error::Network(format!("GitHub answered {s}"))),
    }
}

// ---- the public release feed (used when the API is limiting requests) ----

fn between<'a>(s: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let a = s.find(open)? + open.len();
    let b = s[a..].find(close)? + a;
    Some(&s[a..b])
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&#x27;", "'").replace("&amp;", "&")
}

/// The text of a little HTML: tags dropped, list items and paragraph ends become line breaks.
fn html_text(html: &str) -> String {
    let (mut out, mut tag) = (String::new(), String::new());
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => { in_tag = true; tag.clear(); }
            '>' if in_tag => {
                in_tag = false;
                let t = tag.trim_start_matches('/').split_whitespace().next().unwrap_or("").to_ascii_lowercase();
                if matches!(t.as_str(), "br" | "p" | "li" | "h1" | "h2" | "h3" | "ul" | "div") && !out.ends_with('\n') {
                    out.push('\n');
                }
            }
            _ if in_tag => tag.push(c),
            _ => out.push(c),
        }
    }
    unescape(&out).lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("\n")
}

fn safe_tag(tag: &str) -> bool {
    !tag.is_empty() && tag.len() < 40 && tag.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

/// The newest release from `releases.atom`, with files only when the page that lists them also
/// states a SHA-256 for them (a file that cannot be checked is not offered, only the release page).
fn check_feed(net: &Net, web: &str, current: &str, force: bool) -> Result<UpdateInfo> {
    let ttl = if force { Duration::ZERO } else { TTL };
    let r = net.get(&Request::new(&format!("{web}/{REPO}/releases.atom"), "Update check (release feed)").cached_for(ttl))?;
    if r.status != 200 {
        return Err(Error::Network(format!("GitHub answered {}", r.status)));
    }
    let none = || UpdateInfo { current: current.to_string(), latest: None, newer: false, url: releases_page(), notes: String::new(), asset: None, installer: None, portable: None };
    let Some(entry) = between(&r.body, "<entry>", "</entry>") else { return Ok(none()) };
    let page = format!("https://github.com/{REPO}/releases/tag/");
    let href = entry.split("<link").skip(1).filter_map(|l| between(l, "href=\"", "\"")).map(unescape).find(|h| h.starts_with(&page));
    let Some(href) = href else { return Ok(none()) };
    let tag = href[page.len()..].to_string();
    if !safe_tag(&tag) {
        return Ok(none());
    }
    let latest = tag.trim_start_matches(['v', 'V']).to_string();
    let notes: String = between(entry, "<content", "</content>").and_then(|c| c.split_once('>').map(|(_, t)| t)).map(|t| html_text(&unescape(t))).unwrap_or_default().chars().take(1500).collect();
    let newer = compare_versions(&latest, current) == Ordering::Greater;
    let (mut installer, mut portable) = (None, None);
    if newer {
        if let Ok(a) = net.get(&Request::new(&format!("{web}/{REPO}/releases/expanded_assets/{tag}"), "Update check (release files)").cached_for(ttl)) {
            if a.status == 200 {
                (installer, portable) = feed_assets(&a.body);
            }
        }
    }
    Ok(UpdateInfo { current: current.to_string(), newer, latest: Some(latest), url: href, notes, asset: None, installer, portable })
}

/// Files listed on a release's "expanded assets" page, with the digest the page shows for each.
fn feed_assets(html: &str) -> (Option<UpdateAsset>, Option<UpdateAsset>) {
    let marker = format!("/{REPO}/releases/download/");
    let mut found: Vec<UpdateAsset> = Vec::new();
    let starts: Vec<usize> = html.match_indices(marker.as_str()).map(|(i, _)| i).collect();
    for (n, &i) in starts.iter().enumerate() {
        let end = starts.get(n + 1).copied().unwrap_or(html.len());
        let path_end = html[i..].find(['"', '\'', ' ', '<']).map_or(html.len(), |e| i + e);
        let url = format!("https://github.com{}", unescape(&html[i..path_end]));
        let name = url.rsplit('/').next().unwrap_or("").to_string();
        let sha = html[path_end..end].find("sha256:").and_then(|k| html[path_end + k + 7..].get(..64)).filter(|h| h.chars().all(|c| c.is_ascii_hexdigit())).map(str::to_ascii_lowercase);
        let lower = name.to_ascii_lowercase();
        let kind = if lower.ends_with("setup.exe") { "installer" } else if lower.contains("portable") && lower.ends_with(".exe") { "portable" } else { continue };
        if is_release_download(&url) && sha.is_some() && !found.iter().any(|f| f.kind == kind) {
            found.push(UpdateAsset { name, url, size: 0, sha256: sha, kind: kind.into() });
        }
    }
    let take = |k: &str| found.iter().find(|f| f.kind == k).cloned();
    (take("installer"), take("portable"))
}

#[cfg(test)]
mod tests {
    use super::super::testserver::*;
    use super::*;

    fn net(dir: &std::path::Path) -> Net {
        let n = Net::new(dir.join("c"), "Redshift-test", &["127.0.0.1"]);
        n.set_enabled(true);
        n
    }

    #[test]
    fn versions_compare_by_number_not_text() {
        use Ordering::*;
        assert_eq!(compare_versions("0.5.10", "0.5.9"), Greater);
        assert_eq!(compare_versions("v0.6.0", "0.5.10"), Greater);
        assert_eq!(compare_versions("0.6", "0.6.0"), Equal);
        assert_eq!(compare_versions("1.0.0", "0.99.99"), Greater);
        assert_eq!(compare_versions("0.6.0-beta.1", "0.6.0"), Less);
        assert_eq!(compare_versions("0.6.0", "0.6.0-beta.1"), Greater);
        assert_eq!(compare_versions("0.5.9", "0.5.9"), Equal);
    }

    #[test]
    fn newer_release_is_reported_with_its_page() {
        let d = tempfile::tempdir().unwrap();
        let s = start(vec![reply(200, r#"{"tag_name":"v0.6.1","html_url":"https://github.com/mysticninja487/redshift/releases/tag/v0.6.1","body":"Fixes","draft":false,"prerelease":false}"#)]);
        let n = net(d.path());
        let u = check_at(&n, &s.base, "0.6.0", false).unwrap();
        assert_eq!((u.latest.as_deref(), u.newer, u.notes.as_str()), (Some("0.6.1"), true, "Fixes"));
        assert!(u.url.ends_with("/v0.6.1"));
        assert!(s.requests.lock()[0].starts_with("GET /repos/mysticninja487/redshift/releases/latest "));
    }

    #[test]
    fn release_files_are_picked_and_foreign_ones_ignored() {
        let d = tempfile::tempdir().unwrap();
        let hash = "a".repeat(64);
        let body = format!(r#"{{"tag_name":"v0.6.5","html_url":"https://github.com/mysticninja487/redshift/releases/tag/v0.6.5","assets":[
            {{"name":"Redshift_0.6.5_x64-setup.exe","browser_download_url":"https://github.com/mysticninja487/redshift/releases/download/v0.6.5/Redshift_0.6.5_x64-setup.exe","size":9000000,"digest":"sha256:{hash}"}},
            {{"name":"Redshift-portable.exe","browser_download_url":"https://github.com/mysticninja487/redshift/releases/download/v0.6.5/Redshift-portable.exe","size":20000000}},
            {{"name":"evil-setup.exe","browser_download_url":"https://evil.example.com/evil-setup.exe","size":5}}]}}"#);
        let s = start(vec![reply(200, &body)]);
        let u = check_at(&net(d.path()), &s.base, "0.6.4", false).unwrap();
        let i = u.installer.unwrap();
        assert_eq!((i.name.as_str(), i.size, i.sha256.as_deref(), i.kind.as_str()), ("Redshift_0.6.5_x64-setup.exe", 9_000_000, Some(hash.as_str()), "installer"));
        let p = u.portable.unwrap();
        assert_eq!((p.name.as_str(), p.sha256), ("Redshift-portable.exe", None));
        assert!(is_release_download(&i.url));
        assert!(!is_release_download("https://github.com/someone/else/releases/download/v1/x.exe"));
        assert!(!is_release_download("https://github.com/mysticninja487/redshift/releases/download/../../x.exe"));
    }

    #[test]
    fn same_or_older_release_is_not_an_update() {
        let d = tempfile::tempdir().unwrap();
        let s = start(vec![reply(200, r#"{"tag_name":"v0.5.10","html_url":"https://github.com/x/y/releases/tag/v0.5.10"}"#)]);
        let n = net(d.path());
        assert!(!check_at(&n, &s.base, "0.6.0", false).unwrap().newer);
        assert!(!check_at(&n, &s.base, "0.5.10", true).unwrap().newer);
    }

    #[test]
    fn no_releases_yet_is_not_an_error() {
        let d = tempfile::tempdir().unwrap();
        let s = start(vec![reply(404, r#"{"message":"Not Found"}"#)]);
        let n = net(d.path());
        let u = check_at(&n, &s.base, "0.6.0", false).unwrap();
        assert_eq!((u.latest, u.newer), (None, false));
        assert_eq!(u.url, releases_page());
    }

    #[test]
    fn drafts_prereleases_and_foreign_links_are_ignored() {
        let d = tempfile::tempdir().unwrap();
        let n = net(d.path());
        let s = start(vec![reply(200, r#"{"tag_name":"v9.9.9","html_url":"https://github.com/a/b","prerelease":true}"#)]);
        assert!(!check_at(&n, &s.base, "0.6.0", true).unwrap().newer);
        let s = start(vec![reply(200, r#"{"tag_name":"v9.9.9","html_url":"https://evil.example/download.exe"}"#)]);
        let u = check_at(&n, &s.base, "0.6.0", true).unwrap();
        assert!(u.newer);
        assert_eq!(u.url, releases_page(), "only GitHub links are passed on");
    }

    #[test]
    fn rate_limit_and_garbage_are_errors() {
        let d = tempfile::tempdir().unwrap();
        let n = net(d.path());
        let s = start(vec![reply(403, "rate limited")]);
        assert!(check_at(&n, &s.base, "0.6.0", true).is_err());
        let s = start(vec![reply(200, "<html>")]);
        assert!(check_at(&n, &s.base, "0.6.0", true).is_err());
    }

    #[test]
    fn a_limited_api_falls_back_to_the_release_feed() {
        let d = tempfile::tempdir().unwrap();
        let hash = "b".repeat(64);
        let atom = r#"<?xml version="1.0"?><feed><entry><link rel="alternate" type="text/html" href="https://github.com/mysticninja487/redshift/releases/tag/v0.7.6"/><title>Redshift 0.7.6</title><content type="html">&lt;p&gt;Feature: YouTube Music.&lt;/p&gt;&lt;ul&gt;&lt;li&gt;Fix: update check&lt;/li&gt;&lt;/ul&gt;</content></entry><entry><link rel="alternate" href="https://github.com/mysticninja487/redshift/releases/tag/v0.7.5"/></entry></feed>"#;
        let assets = format!(r#"<li><a href="/mysticninja487/redshift/releases/download/v0.7.6/Redshift_0.7.6_x64-setup.exe">Redshift_0.7.6_x64-setup.exe</a><span>sha256:{hash}</span></li>
            <li><a href="/mysticninja487/redshift/releases/download/v0.7.6/Redshift-portable.exe">Redshift-portable.exe</a></li>"#);
        let s = start(vec![reply(403, "rate limited"), reply(200, atom), reply(200, &assets)]);
        let u = check_at(&net(d.path()), &s.base, "0.7.5", true).unwrap();
        assert_eq!((u.latest.as_deref(), u.newer), (Some("0.7.6"), true));
        assert!(u.url.ends_with("/releases/tag/v0.7.6"));
        assert_eq!(u.notes, "Feature: YouTube Music.\nFix: update check");
        let i = u.installer.unwrap();
        assert_eq!((i.name.as_str(), i.sha256.as_deref()), ("Redshift_0.7.6_x64-setup.exe", Some(hash.as_str())));
        assert!(u.portable.is_none(), "a file with no stated checksum is not offered");
        let reqs = s.requests.lock();
        assert!(reqs[1].starts_with("GET /mysticninja487/redshift/releases.atom "));
        assert!(reqs[2].starts_with("GET /mysticninja487/redshift/releases/expanded_assets/v0.7.6 "));
    }

    #[test]
    fn when_the_feed_fails_too_the_limit_is_what_is_reported() {
        let d = tempfile::tempdir().unwrap();
        let s = start(vec![reply(403, "slow down"), reply(404, "gone")]);
        let e = check_at(&net(d.path()), &s.base, "0.7.5", true).unwrap_err().to_string();
        assert!(e.contains("limiting requests"), "{e}");
    }

    #[test]
    fn feed_entries_with_foreign_links_or_odd_tags_are_ignored() {
        let d = tempfile::tempdir().unwrap();
        let atom = r#"<feed><entry><link rel="alternate" href="https://evil.example/releases/tag/v9.9.9"/></entry></feed>"#;
        let s = start(vec![reply(403, "x"), reply(200, atom)]);
        assert!(!check_at(&net(d.path()), &s.base, "0.7.5", true).unwrap().newer);
    }
}
