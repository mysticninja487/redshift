//! What YouTube Music's web client gets back, turned into plain lists.
//!
//! The service answers with deeply nested JSON made for its own page. This module does not follow
//! fixed paths from the top; it walks the whole reply and picks out the pieces it knows by name
//! (shelves, rows, cards, headers), so a change in how they are nested does not break it. A piece
//! it does not recognise is skipped rather than failing the page.
//!
//! The shapes were written from how the web client's replies are laid out, and have only been
//! tested against hand-made samples of them, not against live replies.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::util::valid_video_id;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct YtRef {
    pub name: String,
    pub id: Option<String>,
}

/// One thing in a list: a song, video, album, artist, playlist or a category button.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct YtItem {
    /// "song", "video", "album", "artist", "playlist" or "category".
    pub kind: String,
    /// The video id for a song or video, the page id for the rest (a playlist id has no `VL`).
    pub id: String,
    pub title: String,
    /// The line under the title, as YouTube Music writes it.
    pub subtitle: String,
    pub artists: Vec<YtRef>,
    pub album: Option<YtRef>,
    pub duration_secs: Option<u32>,
    pub year: Option<u32>,
    /// The biggest picture offered; see [`sized`] to ask for another size.
    pub thumb: String,
    /// "1.2M plays" and the like.
    pub plays: Option<String>,
    /// A playlist that plays this thing as a queue (an album's, a mix's), when the item has one.
    pub playlist_id: Option<String>,
    /// Extra page parameters (categories need them).
    pub params: Option<String>,
    pub explicit: bool,
    /// The id a playlist gives this place in it; needed to take the song out of that playlist.
    pub set_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct YtSection {
    pub title: String,
    pub items: Vec<YtItem>,
    /// "Show all": a page that lists more of the same.
    pub more: Option<YtMore>,
    /// Ask for this to get the next part of the list.
    pub continuation: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct YtMore {
    pub browse_id: String,
    pub params: Option<String>,
}

/// One of the chips along the top of Home ("Relax", "Workout", ...): choosing it loads Home again with `params`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct YtChip {
    pub title: String,
    pub params: String,
    /// YouTube's own word for whether this chip is the one chosen in the reply.
    pub selected: bool,
}

/// An album, artist or playlist page: its heading and its lists.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct YtPage {
    pub title: String,
    /// "Album • 2019", "Playlist • 25 songs" and so on.
    pub subtitle: String,
    pub description: String,
    pub thumb: String,
    pub artists: Vec<YtRef>,
    pub year: Option<u32>,
    /// "album", "artist", "playlist" or "" for a plain browse page (Home, Explore, charts).
    pub kind: String,
    /// "12 songs • 45 minutes" and similar, when shown.
    pub stats: String,
    /// A playlist that plays the whole page (for albums, the album's own).
    pub play_playlist_id: Option<String>,
    /// A video to start from for an artist's top songs or a radio.
    pub play_video_id: Option<String>,
    pub sections: Vec<YtSection>,
    /// For the rest of a long list (a playlist).
    pub continuation: Option<String>,
    /// The mood chips of Home (empty on every other page).
    pub chips: Vec<YtChip>,
    /// The playlist is the signed-in person's own and can be changed.
    pub editable: bool,
    /// An artist page: the id to follow, and whether the person already does.
    pub channel_id: Option<String>,
    pub subscribed: Option<bool>,
    /// An album or playlist page: the playlist to save to the library, and whether it is saved.
    pub save_id: Option<String>,
    pub saved: Option<bool>,
}

// ----------------------------------------------------------------------------------------------
// Small helpers over serde_json::Value

/// Follows `a.b.0.c`: names go into objects, numbers into arrays.
fn at<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    let mut cur = v;
    for seg in path.split('.') {
        cur = match cur {
            Value::Array(a) => a.get(seg.parse::<usize>().ok()?)?,
            Value::Object(o) => o.get(seg)?,
            _ => return None,
        };
    }
    Some(cur)
}

fn str_at<'a>(v: &'a Value, path: &str) -> Option<&'a str> {
    at(v, path).and_then(Value::as_str)
}

/// The text of a `{runs: [...]}` or `{simpleText}` object (or a bare string).
fn text_of(v: &Value) -> String {
    if let Some(s) = v.as_str() {
        return s.to_string();
    }
    if let Some(s) = v.get("simpleText").and_then(Value::as_str) {
        return s.to_string();
    }
    v.get("runs").and_then(Value::as_array).map(|r| r.iter().filter_map(|x| x.get("text").and_then(Value::as_str)).collect::<String>()).unwrap_or_default()
}

fn text_at(v: &Value, path: &str) -> String {
    at(v, path).map(text_of).unwrap_or_default()
}

fn runs_at<'a>(v: &'a Value, path: &str) -> Vec<&'a Value> {
    at(v, path).and_then(|x| x.get("runs")).and_then(Value::as_array).map(|a| a.iter().collect()).unwrap_or_default()
}

/// The first value stored under `key` anywhere below `v` (not looking into menus).
/// Every value under `key` below `v` (the menus are skipped, as in `find_key`).
fn collect_key<'a>(v: &'a Value, key: &str, depth: u8, out: &mut Vec<&'a Value>) {
    if depth == 0 {
        return;
    }
    match v {
        Value::Object(o) => {
            if let Some(x) = o.get(key) {
                out.push(x);
            }
            for (k, x) in o {
                if k != "menu" && k != key {
                    collect_key(x, key, depth - 1, out);
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|x| collect_key(x, key, depth - 1, out)),
        _ => {}
    }
}

fn find_key<'a>(v: &'a Value, key: &str, depth: u8) -> Option<&'a Value> {
    if depth == 0 {
        return None;
    }
    match v {
        Value::Object(o) => {
            if let Some(x) = o.get(key) {
                return Some(x);
            }
            o.iter().filter(|(k, _)| k.as_str() != "menu").find_map(|(_, x)| find_key(x, key, depth - 1))
        }
        Value::Array(a) => a.iter().find_map(|x| find_key(x, key, depth - 1)),
        _ => None,
    }
}

/// The biggest picture listed under any `thumbnails` below `v`.
fn best_thumb(v: &Value) -> String {
    fn go(v: &Value, depth: u8) -> Option<String> {
        if depth == 0 {
            return None;
        }
        match v {
            Value::Object(o) => {
                if let Some(Value::Array(a)) = o.get("thumbnails") {
                    let best = a.iter().filter_map(|t| Some((t.get("width").and_then(Value::as_u64).unwrap_or(0), t.get("url")?.as_str()?))).max_by_key(|x| x.0);
                    if let Some((_, u)) = best {
                        return Some(u.to_string());
                    }
                }
                o.iter().filter(|(k, _)| k.as_str() != "menu").find_map(|(_, x)| go(x, depth - 1))
            }
            Value::Array(a) => a.iter().find_map(|x| go(x, depth - 1)),
            _ => None,
        }
    }
    let u = go(v, 10).unwrap_or_default();
    if let Some(rest) = u.strip_prefix("//") {
        format!("https://{rest}")
    } else {
        u
    }
}

/// The same picture at a square size: YouTube's image servers take the size as the end of the
/// address (`=w544-h544-l90-rj`). Other addresses are returned as they are.
pub fn sized(url: &str, px: u32) -> String {
    let px = px.clamp(32, 1200);
    let resizable = url.contains("googleusercontent.com") || url.contains("ggpht.com");
    if !resizable {
        return url.to_string();
    }
    match url.rfind('=') {
        Some(i) if url[i + 1..].starts_with('w') || url[i + 1..].starts_with('s') => format!("{}=w{px}-h{px}-l90-rj", &url[..i]),
        _ => format!("{url}=w{px}-h{px}-l90-rj"),
    }
}

/// "3:45" or "1:02:03" in seconds.
pub fn parse_duration(s: &str) -> Option<u32> {
    let parts: Vec<&str> = s.trim().split(':').collect();
    if parts.len() < 2 || parts.len() > 3 || parts.iter().any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    parts.iter().try_fold(0u32, |acc, p| p.parse::<u32>().ok().map(|n| acc * 60 + n))
}

fn is_year(s: &str) -> Option<u32> {
    let s = s.trim();
    (s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok()).flatten().filter(|y| (1900..=2100).contains(y))
}

fn browse_id_of(v: &Value) -> Option<&str> {
    str_at(v, "navigationEndpoint.browseEndpoint.browseId").or_else(|| str_at(v, "browseEndpoint.browseId"))
}

fn page_type_of(v: &Value) -> &str {
    str_at(v, "navigationEndpoint.browseEndpoint.browseEndpointContextSupportedConfigs.browseEndpointContextMusicConfig.pageType").unwrap_or("")
}

/// The kind of page a browse id (and its declared page type) leads to.
fn kind_of_browse(id: &str, page_type: &str) -> &'static str {
    if id.starts_with("MPREb") || page_type.ends_with("_ALBUM") {
        "album"
    } else if id.starts_with("UC") || id.starts_with("MPLA") || page_type.ends_with("_ARTIST") || page_type.ends_with("_USER_CHANNEL") {
        "artist"
    } else if id.starts_with("VL") || page_type.ends_with("_PLAYLIST") {
        "playlist"
    } else {
        "page"
    }
}

fn playlist_id_of(item: &Value) -> Option<String> {
    for p in [
        "overlay.musicItemThumbnailOverlayRenderer.content.musicPlayButtonRenderer.playNavigationEndpoint.watchPlaylistEndpoint.playlistId",
        "overlay.musicItemThumbnailOverlayRenderer.content.musicPlayButtonRenderer.playNavigationEndpoint.watchEndpoint.playlistId",
        "thumbnailOverlay.musicItemThumbnailOverlayRenderer.content.musicPlayButtonRenderer.playNavigationEndpoint.watchPlaylistEndpoint.playlistId",
        "thumbnailOverlay.musicItemThumbnailOverlayRenderer.content.musicPlayButtonRenderer.playNavigationEndpoint.watchEndpoint.playlistId",
        "navigationEndpoint.watchPlaylistEndpoint.playlistId",
        "navigationEndpoint.watchEndpoint.playlistId",
    ] {
        if let Some(s) = str_at(item, p).filter(|s| !s.is_empty()) {
            return Some(s.to_string());
        }
    }
    None
}

fn video_id_of(item: &Value) -> Option<String> {
    for p in [
        "playlistItemData.videoId",
        "overlay.musicItemThumbnailOverlayRenderer.content.musicPlayButtonRenderer.playNavigationEndpoint.watchEndpoint.videoId",
        "thumbnailOverlay.musicItemThumbnailOverlayRenderer.content.musicPlayButtonRenderer.playNavigationEndpoint.watchEndpoint.videoId",
        "navigationEndpoint.watchEndpoint.videoId",
        "flexColumns.0.musicResponsiveListItemFlexColumnRenderer.text.runs.0.navigationEndpoint.watchEndpoint.videoId",
        "videoId",
    ] {
        if let Some(s) = str_at(item, p).filter(|s| valid_video_id(s)) {
            return Some(s.to_string());
        }
    }
    None
}

/// Whether the item's own data says it is a music video or an upload rather than the album track.
fn is_video_type(item: &Value) -> bool {
    let t = find_key(item, "musicVideoType", 12).and_then(Value::as_str).unwrap_or("");
    t == "MUSIC_VIDEO_TYPE_OMV" || t == "MUSIC_VIDEO_TYPE_UGC" || t == "MUSIC_VIDEO_TYPE_PODCAST_EPISODE"
}

fn is_explicit(item: &Value) -> bool {
    fn go(v: &Value, d: u8) -> bool {
        if d == 0 {
            return false;
        }
        match v {
            Value::Object(o) => o.contains_key("musicInlineBadgeRenderer") && str_at(v, "musicInlineBadgeRenderer.icon.iconType") == Some("MUSIC_EXPLICIT_BADGE") || o.iter().any(|(_, x)| go(x, d - 1)),
            Value::Array(a) => a.iter().any(|x| go(x, d - 1)),
            _ => false,
        }
    }
    go(item, 8)
}

/// What the line under a title says: the kind label, artists, album, length, year, plays.
#[derive(Debug, Default, PartialEq)]
struct Sub {
    label: Option<String>,
    artists: Vec<YtRef>,
    album: Option<YtRef>,
    duration: Option<u32>,
    year: Option<u32>,
    plays: Option<String>,
}

/// "12M", "1.2K", "3,402": a play count shown without its unit.
fn looks_like_count(t: &str) -> bool {
    let t = t.trim_end_matches(['K', 'M', 'B', 'k', 'm', 'b']);
    !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit() || b == b'.' || b == b',')
}

const LABELS: [&str; 12] = ["Song", "Video", "Album", "EP", "Single", "Artist", "Playlist", "Podcast", "Episode", "Profile", "Station", "Mix"];

fn parse_sub(runs: &[&Value]) -> Sub {
    let mut sub = Sub::default();
    let mut seen_plain = false;
    for r in runs {
        let text = r.get("text").and_then(Value::as_str).unwrap_or("").trim();
        if text.is_empty() || text == "•" || text == "&" || text == "," || text == "·" {
            continue;
        }
        if let Some(id) = browse_id_of(r) {
            let rf = YtRef { name: text.to_string(), id: Some(id.to_string()) };
            match kind_of_browse(id, page_type_of(r)) {
                "album" => sub.album = Some(rf),
                "artist" => sub.artists.push(rf),
                _ => {}
            }
            continue;
        }
        if let Some(d) = parse_duration(text) {
            sub.duration = Some(d);
        } else if let Some(y) = is_year(text) {
            sub.year = Some(y);
        } else if text.ends_with("plays") || text.ends_with("views") || text.ends_with("subscribers") || text.ends_with("listeners") || looks_like_count(text) {
            sub.plays = Some(text.to_string());
        } else if !seen_plain && sub.label.is_none() && LABELS.contains(&text) {
            sub.label = Some(text.to_string());
        } else if text.contains("song") && text.bytes().next().is_some_and(|b| b.is_ascii_digit()) {
            // "12 songs": a count, not an artist
        } else if sub.artists.is_empty() || (!seen_plain && sub.album.is_none()) {
            sub.artists.push(YtRef { name: text.to_string(), id: None });
        }
        seen_plain = true;
    }
    sub
}

/// The title, line under it and a few extras shared by every kind of row and card.
fn finish(mut item: YtItem, sub: Sub, subtitle: String) -> YtItem {
    item.subtitle = subtitle;
    if item.artists.is_empty() {
        item.artists = sub.artists;
    }
    if item.album.is_none() {
        item.album = sub.album;
    }
    item.duration_secs = item.duration_secs.or(sub.duration);
    item.year = item.year.or(sub.year);
    item.plays = item.plays.or(sub.plays);
    item
}

/// The item for a `musicResponsiveListItemRenderer` (a row), or `None` for one that cannot be played
/// or opened (an unavailable track, an empty row).
fn row_item(row: &Value) -> Option<YtItem> {
    let col = |i: usize| format!("flexColumns.{i}.musicResponsiveListItemFlexColumnRenderer.text");
    let title = text_at(row, &col(0));
    if title.is_empty() {
        return None;
    }
    let sub_runs = runs_at(row, &col(1));
    let sub = parse_sub(&sub_runs);
    let subtitle = sub_runs.iter().filter_map(|r| r.get("text").and_then(Value::as_str)).collect::<String>();
    let mut item = YtItem { title, thumb: best_thumb(row.get("thumbnail").unwrap_or(row)), explicit: is_explicit(row), ..Default::default() };
    item.playlist_id = playlist_id_of(row);
    item.set_id = str_at(row, "playlistItemData.playlistSetVideoId").filter(|s| s.len() <= 120).map(str::to_string);
    // Album and playlist rows keep the length in a fixed column and the plays or album in a third.
    if let Some(d) = at(row, "fixedColumns.0.musicResponsiveListItemFixedColumnRenderer.text").map(text_of).and_then(|t| parse_duration(&t)) {
        item.duration_secs = Some(d);
    }
    let third = runs_at(row, &col(2));
    if !third.is_empty() {
        let s3 = parse_sub(&third);
        if item.album.is_none() {
            item.album = s3.album;
        }
        if item.plays.is_none() {
            item.plays = s3.plays.or_else(|| {
                let t = third.iter().filter_map(|r| r.get("text").and_then(Value::as_str)).collect::<String>();
                (!t.trim().is_empty() && s3.artists.iter().all(|a| a.id.is_none())).then_some(t)
            });
        }
    }
    if let Some(vid) = video_id_of(row) {
        item.kind = if is_video_type(row) || sub.label.as_deref() == Some("Video") { "video" } else { "song" }.to_string();
        item.id = vid;
        return Some(finish(item, sub, subtitle));
    }
    let id = browse_id_of(row)?;
    item.kind = kind_of_browse(id, page_type_of(row)).to_string();
    if item.kind == "page" {
        return None;
    }
    item.id = if item.kind == "playlist" { id.trim_start_matches("VL").to_string() } else { id.to_string() };
    if item.kind == "artist" && sub.label.as_deref() == Some("Artist") {
        // The "artist" line of an artist row holds the subscribers, never other artists.
        let mut sub = sub;
        sub.artists.clear();
        return Some(finish(item, sub, subtitle));
    }
    Some(finish(item, sub, subtitle))
}

/// The item for a `musicTwoRowItemRenderer` (a card in a carousel or grid).
fn card_item(card: &Value) -> Option<YtItem> {
    let title = text_at(card, "title");
    if title.is_empty() {
        return None;
    }
    let sub_runs = runs_at(card, "subtitle");
    let sub = parse_sub(&sub_runs);
    let subtitle = sub_runs.iter().filter_map(|r| r.get("text").and_then(Value::as_str)).collect::<String>();
    let mut item = YtItem { title, thumb: best_thumb(card.get("thumbnailRenderer").unwrap_or(card)), explicit: is_explicit(card), ..Default::default() };
    item.playlist_id = playlist_id_of(card);
    if let Some(vid) = str_at(card, "navigationEndpoint.watchEndpoint.videoId").filter(|v| valid_video_id(v)) {
        item.kind = if is_video_type(card) || sub.label.as_deref() == Some("Video") { "video" } else { "song" }.to_string();
        item.id = vid.to_string();
        return Some(finish(item, sub, subtitle));
    }
    let id = browse_id_of(card)?;
    item.kind = kind_of_browse(id, page_type_of(card)).to_string();
    if item.kind == "page" {
        return None;
    }
    item.id = if item.kind == "playlist" { id.trim_start_matches("VL").to_string() } else { id.to_string() };
    Some(finish(item, sub, subtitle))
}

/// A category button of the Explore pages (Chill, Workout, ...).
fn button_item(b: &Value) -> Option<YtItem> {
    let title = text_at(b, "buttonText");
    let id = str_at(b, "clickCommand.browseEndpoint.browseId")?;
    if title.is_empty() {
        return None;
    }
    Some(YtItem {
        kind: "category".into(),
        id: id.to_string(),
        title,
        params: str_at(b, "clickCommand.browseEndpoint.params").map(str::to_string),
        ..Default::default()
    })
}

/// A row of the "Up next" list.
fn panel_item(p: &Value) -> Option<YtItem> {
    let vid = str_at(p, "videoId").filter(|v| valid_video_id(v))?;
    let title = text_at(p, "title");
    if title.is_empty() {
        return None;
    }
    let runs = runs_at(p, "longBylineText");
    let sub = parse_sub(&runs);
    let subtitle = runs.iter().filter_map(|r| r.get("text").and_then(Value::as_str)).collect::<String>();
    let item = YtItem {
        kind: if is_video_type(p) { "video" } else { "song" }.into(),
        id: vid.to_string(),
        title,
        thumb: best_thumb(p.get("thumbnail").unwrap_or(p)),
        duration_secs: parse_duration(&text_at(p, "lengthText")),
        playlist_id: str_at(p, "navigationEndpoint.watchEndpoint.playlistId").map(str::to_string),
        explicit: is_explicit(p),
        ..Default::default()
    };
    Some(finish(item, sub, subtitle))
}

// ----------------------------------------------------------------------------------------------
// Walking a whole reply

fn continuation_of(v: &Value) -> Option<String> {
    if let Some(Value::Array(a)) = v.get("continuations") {
        if let Some(c) = a.iter().find_map(|x| str_at(x, "nextContinuationData.continuation").or_else(|| str_at(x, "reloadContinuationData.continuation"))) {
            return Some(c.to_string());
        }
    }
    None
}

fn token_of_item(v: &Value) -> Option<String> {
    str_at(v, "continuationItemRenderer.continuationEndpoint.continuationCommand.token").map(str::to_string)
}

fn more_of(shelf: &Value) -> Option<YtMore> {
    for p in [
        "header.musicCarouselShelfBasicHeaderRenderer.moreContentButton.buttonRenderer.navigationEndpoint.browseEndpoint",
        "bottomEndpoint.browseEndpoint",
        "title.runs.0.navigationEndpoint.browseEndpoint",
        "header.musicShelfBasicHeaderRenderer.title.runs.0.navigationEndpoint.browseEndpoint",
    ] {
        if let Some(b) = at(shelf, p) {
            if let Some(id) = b.get("browseId").and_then(Value::as_str) {
                return Some(YtMore { browse_id: id.to_string(), params: b.get("params").and_then(Value::as_str).map(str::to_string) });
            }
        }
    }
    None
}

/// Collects the items directly inside a shelf's `contents` array (rows, cards, buttons).
fn items_in(contents: &Value) -> (Vec<YtItem>, Option<String>) {
    let mut items = Vec::new();
    let mut token = None;
    if let Value::Array(list) = contents {
        for c in list {
            if let Some(r) = c.get("musicResponsiveListItemRenderer") {
                items.extend(row_item(r));
            } else if let Some(r) = c.get("musicTwoRowItemRenderer") {
                items.extend(card_item(r));
            } else if let Some(r) = c.get("musicNavigationButtonRenderer") {
                items.extend(button_item(r));
            } else if let Some(r) = c.get("playlistPanelVideoRenderer") {
                items.extend(panel_item(r));
            } else if let Some(r) = c.get("playlistPanelVideoWrapperRenderer") {
                if let Some(p) = at(r, "primaryRenderer.playlistPanelVideoRenderer") {
                    items.extend(panel_item(p));
                }
            } else if let Some(t) = token_of_item(c) {
                token = Some(t);
            }
        }
    }
    (items, token)
}

fn section_of_shelf(kind: &str, shelf: &Value) -> Option<YtSection> {
    let title = match kind {
        "musicCarouselShelfRenderer" => text_at(shelf, "header.musicCarouselShelfBasicHeaderRenderer.title"),
        "gridRenderer" => text_at(shelf, "header.gridHeaderRenderer.title"),
        _ => text_at(shelf, "title"),
    };
    let (mut items, token) = items_in(shelf.get("contents").or_else(|| shelf.get("items")).unwrap_or(&Value::Null));
    let mut title = title;
    if kind == "musicCardShelfRenderer" {
        // The "Top result": the card itself is the first item.
        let name = text_at(shelf, "title");
        if let Some(top) = card_like(shelf, &name) {
            items.insert(0, top);
        }
        title = "Top result".to_string();
    }
    if items.is_empty() {
        return None;
    }
    Some(YtSection { title, items, more: more_of(shelf), continuation: continuation_of(shelf).or(token) })
}

/// The top-result card of a search: its title and line, with the page it leads to.
fn card_like(card: &Value, title: &str) -> Option<YtItem> {
    let sub_runs = runs_at(card, "subtitle");
    let sub = parse_sub(&sub_runs);
    let subtitle = sub_runs.iter().filter_map(|r| r.get("text").and_then(Value::as_str)).collect::<String>();
    let mut item = YtItem { title: title.to_string(), thumb: best_thumb(card.get("thumbnail").unwrap_or(card)), ..Default::default() };
    item.playlist_id = playlist_id_of(card);
    let nav = card.get("title").and_then(|t| t.get("runs")).and_then(|r| r.get(0)).unwrap_or(card);
    if let Some(vid) = str_at(nav, "navigationEndpoint.watchEndpoint.videoId").filter(|v| valid_video_id(v)).map(str::to_string).or_else(|| video_id_of(card)) {
        item.kind = if sub.label.as_deref() == Some("Video") { "video" } else { "song" }.into();
        item.id = vid;
        return Some(finish(item, sub, subtitle));
    }
    let id = browse_id_of(nav).or_else(|| browse_id_of(card))?;
    item.kind = kind_of_browse(id, page_type_of(nav)).to_string();
    if item.kind == "page" || title.is_empty() {
        return None;
    }
    item.id = if item.kind == "playlist" { id.trim_start_matches("VL").to_string() } else { id.to_string() };
    Some(finish(item, sub, subtitle))
}

const SHELVES: [&str; 6] = ["musicShelfRenderer", "musicPlaylistShelfRenderer", "musicCarouselShelfRenderer", "musicCardShelfRenderer", "gridRenderer", "musicShelfContinuation"];

fn walk(v: &Value, sections: &mut Vec<YtSection>, loose: &mut Vec<YtItem>, loose_token: &mut Option<String>) {
    match v {
        Value::Object(o) => {
            for (k, x) in o {
                if SHELVES.contains(&k.as_str()) {
                    if let Some(s) = section_of_shelf(k, x) {
                        sections.push(s);
                    }
                    continue;
                }
                match k.as_str() {
                    "musicResponsiveListItemRenderer" => loose.extend(row_item(x)),
                    "musicTwoRowItemRenderer" => loose.extend(card_item(x)),
                    "playlistPanelVideoRenderer" => loose.extend(panel_item(x)),
                    "continuationItemRenderer" => {
                        if let Some(t) = str_at(x, "continuationEndpoint.continuationCommand.token") {
                            *loose_token = Some(t.to_string());
                        }
                    }
                    "menu" | "thumbnail" | "thumbnailRenderer" | "overlay" => {}
                    _ => walk(x, sections, loose, loose_token),
                }
            }
        }
        Value::Array(a) => {
            for x in a {
                walk(x, sections, loose, loose_token);
            }
        }
        _ => {}
    }
}

/// Every list in a reply, in order. Items that sit outside any shelf (a continuation of a long
/// list) come last as one untitled list.
pub fn parse_sections(reply: &Value) -> (Vec<YtSection>, Option<String>) {
    let mut sections = Vec::new();
    let mut loose = Vec::new();
    let mut token = None;
    walk(reply, &mut sections, &mut loose, &mut token);
    if !loose.is_empty() {
        sections.push(YtSection { title: String::new(), items: loose, more: None, continuation: None });
    }
    // The reply's own "more" token: on a continuation, or at the foot of a section list.
    let top = find_key(reply, "nextContinuationData", 12).and_then(|c| c.get("continuation")).and_then(Value::as_str).map(str::to_string);
    (sections, top.or(token))
}

const HEADERS: [&str; 5] = ["musicResponsiveHeaderRenderer", "musicDetailHeaderRenderer", "musicImmersiveHeaderRenderer", "musicVisualHeaderRenderer", "musicEditablePlaylistDetailHeaderRenderer"];

fn header_of(reply: &Value) -> Option<&Value> {
    for k in HEADERS {
        if let Some(h) = find_key(reply, k, 14) {
            // The editable header wraps the real one.
            if let Some(inner) = h.get("header").and_then(|i| HEADERS.iter().find_map(|k| i.get(*k))) {
                return Some(inner);
            }
            return Some(h);
        }
    }
    None
}

/// The chips of a Home reply (`chipCloudRenderer`), each with the `params` that selects it. A chip without
/// a label or params is left out; so are repeats.
pub fn parse_chips(reply: &Value) -> Vec<YtChip> {
    let Some(cloud) = find_key(reply, "chipCloudRenderer", 14) else { return Vec::new() };
    let mut out: Vec<YtChip> = Vec::new();
    for chip in cloud.get("chips").and_then(Value::as_array).into_iter().flatten() {
        let Some(c) = chip.get("chipCloudChipRenderer") else { continue };
        let title = ["text", "title"].iter().map(|k| c.get(*k).map(text_of).unwrap_or_default()).find(|t| !t.trim().is_empty()).unwrap_or_default();
        // The chip's own endpoint, not the "deselect" one that a chosen chip also carries.
        let params = c.get("navigationEndpoint").and_then(|e| find_key(e, "params", 6)).and_then(Value::as_str).unwrap_or_default().to_string();
        let ok = !title.trim().is_empty() && !params.is_empty() && params.len() <= 300 && params.bytes().all(|b| b.is_ascii_graphic());
        if ok && !out.iter().any(|x| x.params == params) {
            out.push(YtChip { title: title.trim().to_string(), params, selected: c.get("isSelected").and_then(Value::as_bool).unwrap_or(false) });
        }
    }
    out
}

/// A whole page: its heading (if it has one) and every list on it.
pub fn parse_page(reply: &Value) -> YtPage {
    let (sections, continuation) = parse_sections(reply);
    let mut page = YtPage { sections, continuation, chips: parse_chips(reply), ..Default::default() };
    if let Some(h) = header_of(reply) {
        page.title = text_at(h, "title");
        page.thumb = best_thumb(h);
        let sub_runs = runs_at(h, "subtitle");
        page.subtitle = sub_runs.iter().filter_map(|r| r.get("text").and_then(Value::as_str)).collect::<String>();
        let sub = parse_sub(&sub_runs);
        page.year = sub.year;
        page.artists = sub.artists;
        for p in ["straplineTextOne", "strapline"] {
            let rs = runs_at(h, p);
            if !rs.is_empty() {
                let s = parse_sub(&rs);
                if !s.artists.is_empty() {
                    page.artists = s.artists;
                }
            }
        }
        page.stats = {
            let s2 = text_at(h, "secondSubtitle");
            if s2.is_empty() { text_at(h, "secondSubtitle.runs") } else { s2 }
        };
        page.description = ["description.musicDescriptionShelfRenderer.description", "description"].iter().map(|p| text_at(h, p)).find(|t| !t.is_empty()).unwrap_or_default();
        page.kind = match sub.label.as_deref() {
            Some("Album") | Some("EP") | Some("Single") => "album",
            Some("Playlist") | Some("Mix") => "playlist",
            _ => "",
        }
        .to_string();
        page.play_playlist_id = find_key(h, "watchPlaylistEndpoint", 10).and_then(|e| e.get("playlistId")).and_then(Value::as_str).map(str::to_string).or_else(|| find_key(h, "watchEndpoint", 10).and_then(|e| e.get("playlistId")).and_then(Value::as_str).map(str::to_string));
        page.play_video_id = find_key(h, "watchEndpoint", 10).and_then(|e| e.get("videoId")).and_then(Value::as_str).filter(|v| valid_video_id(v)).map(str::to_string);
        if page.kind.is_empty() && find_key(h, "musicImmersiveHeaderRenderer", 1).is_some() {
            page.kind = "artist".into();
        }
        if let Some(b) = find_key(h, "subscribeButtonRenderer", 12) {
            page.channel_id = b.get("channelId").and_then(Value::as_str).filter(|c| c.len() <= 40).map(str::to_string);
            page.subscribed = b.get("subscribed").and_then(Value::as_bool);
        }
        // "Save to library" is a toggle whose icon says LIBRARY_ADD (not saved) or LIBRARY_SAVED.
        let mut toggles = Vec::new();
        collect_key(h, "toggleButtonRenderer", 12, &mut toggles);
        if let Some(t) = toggles.into_iter().find(|t| matches!(str_at(t, "defaultIcon.iconType"), Some("LIBRARY_ADD" | "LIBRARY_SAVED")) || matches!(str_at(t, "toggledIcon.iconType"), Some("LIBRARY_SAVED"))) {
            page.saved = t.get("isToggled").and_then(Value::as_bool);
            page.save_id = ["defaultServiceEndpoint", "toggledServiceEndpoint"].iter().find_map(|k| str_at(t, &format!("{k}.likeEndpoint.target.playlistId"))).filter(|p| p.len() <= 80).map(str::to_string);
        }
    }
    page.editable = find_key(reply, "musicEditablePlaylistDetailHeaderRenderer", 14).is_some();
    page
}

/// The "Up next" queue of a `next` reply.
pub fn parse_watch(reply: &Value) -> Vec<YtItem> {
    let mut sections = Vec::new();
    let mut loose = Vec::new();
    let mut t = None;
    walk(reply, &mut sections, &mut loose, &mut t);
    let mut items: Vec<YtItem> = sections.into_iter().flat_map(|s| s.items).collect();
    items.extend(loose);
    items.retain(|i| i.kind == "song" || i.kind == "video");
    let mut seen = std::collections::HashSet::new();
    items.retain(|i| seen.insert(i.id.clone()));
    items
}

/// The lyrics browse id offered with a `next` reply (the second tab), if there is one.
pub fn lyrics_browse_id(reply: &Value) -> Option<String> {
    let tabs = find_key(reply, "watchNextTabbedResultsRenderer", 8)?.get("tabs")?.as_array()?;
    tabs.iter().filter_map(|t| str_at(t, "tabRenderer.endpoint.browseEndpoint.browseId")).find(|id| id.starts_with("MPLY")).map(str::to_string)
}

/// The plain text of a lyrics page (`musicDescriptionShelfRenderer`).
pub fn parse_lyrics(reply: &Value) -> Option<String> {
    let shelf = find_key(reply, "musicDescriptionShelfRenderer", 14)?;
    let text = text_at(shelf, "description");
    (!text.trim().is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(text: &str) -> Value {
        json!({"text": text})
    }
    fn linked(text: &str, id: &str, page: &str) -> Value {
        json!({"text": text, "navigationEndpoint": {"browseEndpoint": {"browseId": id, "browseEndpointContextSupportedConfigs": {"browseEndpointContextMusicConfig": {"pageType": page}}}}})
    }
    fn thumbs(url: &str) -> Value {
        json!({"musicThumbnailRenderer": {"thumbnail": {"thumbnails": [{"url": format!("{url}=w60-h60-l90-rj"), "width": 60}, {"url": format!("{url}=w226-h226-l90-rj"), "width": 226}]}}})
    }

    fn song_row() -> Value {
        json!({"musicResponsiveListItemRenderer": {
            "thumbnail": thumbs("https://lh3.googleusercontent.com/abc"),
            "playlistItemData": {"videoId": "dQw4w9WgXcQ"},
            "flexColumns": [
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [run("Never Gonna Give You Up")]}}},
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [run("Song"), run(" • "), linked("Rick Astley", "UCuAXFkgsw1L7xaCfnd5JJOw", "MUSIC_PAGE_TYPE_ARTIST"), run(" • "), linked("Whenever You Need Somebody", "MPREb_abc123", "MUSIC_PAGE_TYPE_ALBUM"), run(" • "), run("3:33")]}}}
            ],
            "menu": {"menuRenderer": {"items": [{"menuNavigationItemRenderer": {"navigationEndpoint": {"browseEndpoint": {"browseId": "MPREb_WRONG"}}}}]}}
        }})
    }

    #[test]
    fn durations_and_sizes() {
        assert_eq!(parse_duration("3:45"), Some(225));
        assert_eq!(parse_duration("1:02:03"), Some(3723));
        assert_eq!(parse_duration("45"), None);
        assert_eq!(parse_duration("a:b"), None);
        assert_eq!(sized("https://lh3.googleusercontent.com/abc=w60-h60-l90-rj", 544), "https://lh3.googleusercontent.com/abc=w544-h544-l90-rj");
        assert_eq!(sized("https://lh3.googleusercontent.com/abc", 300), "https://lh3.googleusercontent.com/abc=w300-h300-l90-rj");
        assert_eq!(sized("https://i.ytimg.com/vi/x/hqdefault.jpg?sqp=1", 300), "https://i.ytimg.com/vi/x/hqdefault.jpg?sqp=1");
    }

    #[test]
    fn a_song_row_gives_its_parts() {
        let r = json!({"x": [song_row()]});
        let (sections, _) = parse_sections(&r);
        let it = &sections[0].items[0];
        assert_eq!((it.kind.as_str(), it.id.as_str(), it.title.as_str()), ("song", "dQw4w9WgXcQ", "Never Gonna Give You Up"));
        assert_eq!(it.artists, vec![YtRef { name: "Rick Astley".into(), id: Some("UCuAXFkgsw1L7xaCfnd5JJOw".into()) }]);
        assert_eq!(it.album.as_ref().unwrap().id.as_deref(), Some("MPREb_abc123"), "the menu's album must not be used");
        assert_eq!(it.duration_secs, Some(213));
        assert!(it.thumb.contains("w226"), "the biggest picture is kept");
    }

    #[test]
    fn shelves_keep_their_titles_and_kinds() {
        let album_card = json!({"musicTwoRowItemRenderer": {
            "title": {"runs": [linked("Whenever You Need Somebody", "MPREb_abc123", "MUSIC_PAGE_TYPE_ALBUM")]},
            "subtitle": {"runs": [run("Album"), run(" • "), linked("Rick Astley", "UCuAXFkgsw1L7xaCfnd5JJOw", "MUSIC_PAGE_TYPE_ARTIST"), run(" • "), run("1987")]},
            "navigationEndpoint": {"browseEndpoint": {"browseId": "MPREb_abc123", "browseEndpointContextSupportedConfigs": {"browseEndpointContextMusicConfig": {"pageType": "MUSIC_PAGE_TYPE_ALBUM"}}}},
            "thumbnailRenderer": thumbs("https://lh3.googleusercontent.com/alb")
        }});
        let mix = json!({"musicTwoRowItemRenderer": {
            "title": {"runs": [run("My Mix 1")]},
            "subtitle": {"runs": [run("Rick Astley, Queen and more")]},
            "navigationEndpoint": {"browseEndpoint": {"browseId": "VLRDTMAK5uy_abc"}},
            "thumbnailRenderer": thumbs("https://lh3.googleusercontent.com/mix")
        }});
        let reply = json!({"contents": {"sectionListRenderer": {"contents": [
            {"musicCarouselShelfRenderer": {"header": {"musicCarouselShelfBasicHeaderRenderer": {"title": {"runs": [run("Albums for you")]}}}, "contents": [album_card, mix]}},
            {"musicShelfRenderer": {"title": {"runs": [run("Songs")]}, "contents": [song_row()]}}
        ]}}});
        let (s, _) = parse_sections(&reply);
        assert_eq!(s.iter().map(|x| x.title.as_str()).collect::<Vec<_>>(), ["Albums for you", "Songs"]);
        let a = &s[0].items[0];
        assert_eq!((a.kind.as_str(), a.year, a.artists[0].name.as_str()), ("album", Some(1987), "Rick Astley"));
        assert_eq!((s[0].items[1].kind.as_str(), s[0].items[1].id.as_str()), ("playlist", "RDTMAK5uy_abc"));
        assert_eq!(s[1].items[0].kind, "song");
    }

    #[test]
    fn top_result_card_and_category_buttons() {
        let card = json!({"musicCardShelfRenderer": {
            "title": {"runs": [linked("Rick Astley", "UCuAXFkgsw1L7xaCfnd5JJOw", "MUSIC_PAGE_TYPE_ARTIST")]},
            "subtitle": {"runs": [run("Artist"), run(" • "), run("3.2M subscribers")]},
            "thumbnail": thumbs("https://lh3.googleusercontent.com/rick"),
            "contents": [song_row()]
        }});
        let buttons = json!({"gridRenderer": {"items": [{"musicNavigationButtonRenderer": {"buttonText": {"runs": [run("Chill")]}, "clickCommand": {"browseEndpoint": {"browseId": "FEmusic_moods_and_genres_category", "params": "ggMPOg1uX1h"}}}}]}});
        let (s, _) = parse_sections(&json!([card, buttons]));
        assert_eq!(s[0].title, "Top result");
        assert_eq!((s[0].items[0].kind.as_str(), s[0].items[0].title.as_str()), ("artist", "Rick Astley"));
        assert_eq!(s[0].items.len(), 2);
        assert_eq!((s[1].items[0].kind.as_str(), s[1].items[0].params.as_deref()), ("category", Some("ggMPOg1uX1h")));
    }

    #[test]
    fn an_album_page_has_a_header_and_tracks_without_artists() {
        let track = |n: &str, vid: &str, secs: &str| {
            json!({"musicResponsiveListItemRenderer": {
                "playlistItemData": {"videoId": vid},
                "flexColumns": [{"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [run(n)]}}}, {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [run("12M")]}}}],
                "fixedColumns": [{"musicResponsiveListItemFixedColumnRenderer": {"text": {"runs": [run(secs)]}}}]
            }})
        };
        let reply = json!({"contents": {"twoColumnBrowseResultsRenderer": {
            "tabs": [{"tabRenderer": {"content": {"sectionListRenderer": {"contents": [{"musicResponsiveHeaderRenderer": {
                "title": {"runs": [run("Whenever You Need Somebody")]},
                "subtitle": {"runs": [run("Album"), run(" • "), run("1987")]},
                "straplineTextOne": {"runs": [linked("Rick Astley", "UCuAXFkgsw1L7xaCfnd5JJOw", "MUSIC_PAGE_TYPE_ARTIST")]},
                "secondSubtitle": {"runs": [run("10 songs"), run(" • "), run("37 minutes")]},
                "thumbnail": thumbs("https://lh3.googleusercontent.com/alb"),
                "buttons": [{"musicPlayButtonRenderer": {"playNavigationEndpoint": {"watchEndpoint": {"videoId": "dQw4w9WgXcQ", "playlistId": "OLAK5uy_album"}}}}]
            }}]}}}}],
            "secondaryContents": {"sectionListRenderer": {"contents": [{"musicShelfRenderer": {"contents": [track("Never Gonna Give You Up", "dQw4w9WgXcQ", "3:33"), track("Together Forever", "aaaaaaaaaaa", "3:24")]}}]}}
        }}});
        let p = parse_page(&reply);
        assert_eq!((p.title.as_str(), p.kind.as_str(), p.year), ("Whenever You Need Somebody", "album", Some(1987)));
        assert_eq!(p.artists[0].name, "Rick Astley");
        assert_eq!(p.play_playlist_id.as_deref(), Some("OLAK5uy_album"));
        assert_eq!(p.sections.len(), 1);
        let t = &p.sections[0].items;
        assert_eq!((t.len(), t[0].duration_secs, t[1].id.as_str()), (2, Some(213), "aaaaaaaaaaa"));
        assert!(t[0].artists.is_empty(), "the album's artist is filled in by the caller");
    }

    #[test]
    fn unplayable_rows_and_unknown_pieces_are_skipped() {
        let dead = json!({"musicResponsiveListItemRenderer": {"flexColumns": [{"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [run("Gone")]}}}]}});
        let (s, _) = parse_sections(&json!({"a": {"musicShelfRenderer": {"title": {"runs": [run("Songs")]}, "contents": [dead, {"somethingNew": {}}]}}}));
        assert!(s.is_empty());
    }

    #[test]
    fn continuations_are_found_in_both_layouts() {
        let old = json!({"continuationContents": {"musicPlaylistShelfContinuation": {"contents": [song_row()], "continuations": [{"nextContinuationData": {"continuation": "TOKEN1"}}]}}});
        let (s, t) = parse_sections(&old);
        assert_eq!((s[0].items.len(), t.as_deref()), (1, Some("TOKEN1")));
        let new = json!({"onResponseReceivedActions": [{"appendContinuationItemsAction": {"continuationItems": [song_row(), {"continuationItemRenderer": {"continuationEndpoint": {"continuationCommand": {"token": "TOKEN2"}}}}]}}]});
        let (s, t) = parse_sections(&new);
        assert_eq!((s[0].items.len(), t.as_deref()), (1, Some("TOKEN2")));
    }

    #[test]
    fn up_next_and_lyrics() {
        let panel = |vid: &str, t: &str| json!({"playlistPanelVideoRenderer": {"videoId": vid, "title": {"runs": [run(t)]}, "longBylineText": {"runs": [linked("Rick Astley", "UCuAXFkgsw1L7xaCfnd5JJOw", "MUSIC_PAGE_TYPE_ARTIST"), run(" • "), linked("Album", "MPREb_x", "MUSIC_PAGE_TYPE_ALBUM"), run(" • "), run("1987")]}, "lengthText": {"runs": [run("3:33")]}, "thumbnail": {"thumbnails": [{"url": "https://i.ytimg.com/vi/x/sddefault.jpg", "width": 640}]}}});
        let reply = json!({"contents": {"x": {"playlistPanelRenderer": {"contents": [panel("dQw4w9WgXcQ", "A"), {"playlistPanelVideoWrapperRenderer": {"primaryRenderer": panel("bbbbbbbbbbb", "B")}}, panel("dQw4w9WgXcQ", "A again")]}}},
            "tabs": {"watchNextTabbedResultsRenderer": {"tabs": [{"tabRenderer": {"title": "UP NEXT"}}, {"tabRenderer": {"title": "LYRICS", "endpoint": {"browseEndpoint": {"browseId": "MPLYt_abc"}}}}]}}});
        let items = parse_watch(&reply);
        assert_eq!(items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), ["dQw4w9WgXcQ", "bbbbbbbbbbb"]);
        assert_eq!((items[0].duration_secs, items[0].year), (Some(213), Some(1987)));
        assert_eq!(lyrics_browse_id(&reply).as_deref(), Some("MPLYt_abc"));
        let lyr = json!({"contents": {"sectionListRenderer": {"contents": [{"musicDescriptionShelfRenderer": {"description": {"runs": [run("Line one\nLine two")]}}}]}}});
        assert_eq!(parse_lyrics(&lyr).as_deref(), Some("Line one\nLine two"));
    }

    #[test]
    fn a_page_tells_what_the_signed_in_person_can_do_with_it() {
        let reply = json!({"header": {"musicEditablePlaylistDetailHeaderRenderer": {"header": {"musicResponsiveHeaderRenderer": {
            "title": {"runs": [{"text": "Road trip"}]},
            "buttons": [{"toggleButtonRenderer": {"isToggled": true, "defaultIcon": {"iconType": "LIBRARY_ADD"}, "toggledIcon": {"iconType": "LIBRARY_SAVED"},
                "defaultServiceEndpoint": {"likeEndpoint": {"status": "LIKE", "target": {"playlistId": "OLAK5uy_abc"}}}}}]}}}},
          "contents": {"musicPlaylistShelfRenderer": {"contents": [{"musicResponsiveListItemRenderer": {
            "playlistItemData": {"videoId": "dQw4w9WgXcQ", "playlistSetVideoId": "SET42"},
            "flexColumns": [{"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "A song"}]}}}]}}]}}});
        let p = parse_page(&reply);
        assert!(p.editable);
        assert_eq!((p.saved, p.save_id.as_deref()), (Some(true), Some("OLAK5uy_abc")));
        assert_eq!(p.sections[0].items[0].set_id.as_deref(), Some("SET42"));
        let artist = json!({"header": {"musicImmersiveHeaderRenderer": {"title": {"runs": [{"text": "Band"}]},
            "subscriptionButton": {"subscribeButtonRenderer": {"channelId": "UCabcdefghijklmnop", "subscribed": false}}}}});
        let p = parse_page(&artist);
        assert_eq!((p.channel_id.as_deref(), p.subscribed, p.editable), (Some("UCabcdefghijklmnop"), Some(false), false));
    }

    #[test]
    fn the_chips_of_home_are_read_with_their_params() {
        let chip = |t: &str, p: &str, sel: bool| json!({"chipCloudChipRenderer": {"style": {"styleType": "STYLE_DEFAULT"}, "text": {"runs": [{"text": t}]}, "isSelected": sel,
            "navigationEndpoint": {"browseEndpoint": {"browseId": "FEmusic_home", "params": p}},
            "onDeselectedCommand": {"browseEndpoint": {"browseId": "FEmusic_home"}}}});
        let reply = json!({"contents": {"singleColumnBrowseResultsRenderer": {"tabs": [{"tabRenderer": {"content": {"sectionListRenderer": {
            "header": {"chipCloudRenderer": {"chips": [chip("Relax", "ggMPOg1uX1JlbGF4", false), chip("Workout", "ggMPOg1uX1dvcmtvdXQ%3D", true), chip("Relax", "ggMPOg1uX1JlbGF4", false), chip("", "x", false), json!({"other": 1})]}},
            "contents": []}}}}]}}});
        let chips = parse_chips(&reply);
        assert_eq!(chips.len(), 2, "{chips:?}");
        assert_eq!((chips[0].title.as_str(), chips[0].params.as_str(), chips[0].selected), ("Relax", "ggMPOg1uX1JlbGF4", false));
        assert_eq!((chips[1].title.as_str(), chips[1].selected), ("Workout", true));
        assert_eq!(parse_page(&reply).chips.len(), 2);
        assert!(parse_chips(&json!({"contents": {}})).is_empty());
    }
}
