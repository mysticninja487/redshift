//! YouTube Music as a source: browsing it, playing its songs, and what the rest of the app needs
//! to treat those songs like any other song (tags, covers).
//!
//! A song rides through the queue, playlists, history and stats as the path `ytmusic://<video id>`
//! (see [`crate::util::ytmusic_song_path`]). It is streamed, not saved: nothing is kept on disk
//! except small pictures and the remembered titles.
//!
//! Everything here needs the main online switch *and* the YouTube Music switch.

use std::collections::{HashMap, VecDeque};

use super::*;
use crate::net::ytdlp::ToolStatus;
use crate::net::ytm_parse::{YtItem, YtPage, YtRef, YtSection};
use crate::net::ytmusic::WatchQueue;
use crate::util::{valid_video_id, ytmusic_cover_token, ytmusic_cover_url, ytmusic_song_id, ytmusic_song_path};

const SONGS_FILE: &str = "ytmusic-songs.json";
const TOOLS_DIR: &str = "tools";
const DEBUG_DIR: &str = "ytmusic-debug";
const DIAGNOSTIC_FILE: &str = "ytmusic-diagnostic.json";
/// The signed-in account, sealed by Windows for this user (see `net::ytauth`).
const ACCOUNT_FILE: &str = "ytmusic-account.bin";
/// How many songs' details are remembered, so a queue restored at launch shows titles at once.
const SONG_CACHE_MAX: usize = 2000;
const COVER_FILES_MAX: usize = 800;
const COVER_CACHE_BYTES: usize = 24 * 1024 * 1024;
/// The most songs "play all" gathers from one album or playlist.
const PLAY_ALL_MAX: usize = 600;
/// What the last sync saw of the account's liked songs (to tell a like added or taken back there from one that was never synced).
const LIKES_FILE: &str = "ytmusic-likes.json";
/// The pages people come back to (Home, Explore, Library), kept so they open at once and refresh behind the scenes.
const PAGES_DIR: &str = "ytmusic-pages";
const PAGES_KEEP: usize = 24;
const PAGE_MAX_BYTES: usize = 2_000_000;
/// How often the account is checked for new likes while signed in.
const SYNC_EVERY_SECS: u64 = 300;
const LIKES_MAX: usize = 3000;

/// What is remembered about a song.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct YtSong {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_secs: Option<u32>,
    pub thumb: String,
    pub year: Option<u32>,
}

/// Where the download of yt-dlp and Deno stands.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct InstallState {
    pub running: bool,
    pub step: String,
    pub done: u64,
    pub total: Option<u64>,
    pub error: Option<String>,
    /// Finished at least once during this run of the app.
    pub finished: bool,
    pub status: Option<ToolStatus>,
}

/// Whether an account is signed in.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct AccountStatus {
    pub signed_in: bool,
    pub account: Option<crate::net::ytauth::YtAccount>,
    /// When the account was last synced (seconds since the epoch, 0 = not yet) and whether a sync is running.
    pub last_sync: u64,
    pub syncing: bool,
}

/// What a sync found.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct SyncReport {
    /// How many liked songs the account has (as far as it was read).
    pub liked: usize,
    /// Songs hearted here because they were liked there, and the reverse.
    pub added: usize,
    pub removed: usize,
    /// The first sync (there was nothing to compare with, so nothing is taken away).
    pub first: bool,
    /// The whole list was read.
    pub complete: bool,
    pub at: u64,
}

/// A page kept on disk and how old it is.
#[derive(Debug, Clone, Serialize)]
pub struct CachedPage {
    pub page: YtPage,
    pub age_secs: u64,
}

#[derive(Serialize, serde::Deserialize)]
struct StoredPage {
    at: u64,
    page: YtPage,
}

/// One line of the self-test.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TestStep {
    pub name: String,
    pub ok: bool,
    pub detail: String,
}

#[derive(Default)]
pub(super) struct YtmState {
    songs: HashMap<String, YtSong>,
    order: VecDeque<String>,
    dirty: bool,
    covers: VecDeque<(String, Option<Arc<Cover>>)>,
    /// One lock per picture being fetched, so the same picture asked for several times at once is fetched once.
    cover_locks: std::collections::HashMap<String, Arc<parking_lot::Mutex<()>>>,
    install: InstallState,
    last_sync: u64,
    last_try: u64,
    syncing: bool,
}

impl YtmState {
    pub(super) fn load(data_dir: &Path) -> Self {
        let list: Vec<YtSong> = fs::read(data_dir.join(SONGS_FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let mut st = YtmState::default();
        for s in list {
            st.insert(s);
        }
        st.dirty = false;
        st
    }

    fn insert(&mut self, s: YtSong) {
        if !valid_video_id(&s.id) || s.title.is_empty() {
            return;
        }
        if self.songs.insert(s.id.clone(), s.clone()).is_none() {
            self.order.push_back(s.id);
            while self.order.len() > SONG_CACHE_MAX {
                if let Some(old) = self.order.pop_front() {
                    self.songs.remove(&old);
                }
            }
        }
        self.dirty = true;
    }
}

fn names(refs: &[YtRef]) -> String {
    refs.iter().map(|r| r.name.as_str()).collect::<Vec<_>>().join(", ")
}

fn song_of(item: &YtItem) -> YtSong {
    YtSong {
        id: item.id.clone(),
        title: item.title.clone(),
        artist: names(&item.artists),
        album: item.album.as_ref().map(|a| a.name.clone()).unwrap_or_default(),
        duration_secs: item.duration_secs,
        thumb: item.thumb.clone(),
        year: item.year,
    }
}

fn is_playable(item: &YtItem) -> bool {
    (item.kind == "song" || item.kind == "video") && valid_video_id(&item.id)
}

/// FNV-1a, for picture file names.
fn hash_name(s: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

fn sniff_mime(data: &[u8]) -> &'static str {
    if data.starts_with(b"\x89PNG") {
        "image/png"
    } else if data.starts_with(b"GIF8") {
        "image/gif"
    } else if data.len() > 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        "image/webp"
    } else {
        "image/jpeg"
    }
}

fn prune_cover_files(dir: &Path) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = rd.flatten().filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path()))).collect();
    if files.len() <= COVER_FILES_MAX {
        return;
    }
    files.sort();
    for (_, p) in files.iter().take(files.len() - (COVER_FILES_MAX - 100)) {
        let _ = fs::remove_file(p);
    }
}

impl App {
    fn ytmusic_gate(&self) -> Result<()> {
        let o = self.online();
        if !o.enabled || !o.ytmusic {
            return Err(Error::Offline);
        }
        Ok(())
    }

    fn ytmusic_tools_dir(&self) -> PathBuf {
        self.data_dir.join(TOOLS_DIR)
    }

    /// Tells the network layer where the tools are (if they are installed) and where raw replies
    /// may be kept for the diagnostic. Called when the app starts.
    pub(super) fn ytmusic_start(&self) {
        let dir = self.ytmusic_tools_dir();
        let (y, d) = (dir.join(crate::net::ytdlp::ytdlp_file_name()), dir.join(crate::net::ytdlp::deno_file_name()));
        self.net.set_ytmusic_tools(y.is_file().then_some(y), d.is_file().then_some(d), Some(dir.join("cache")));
        self.net.set_ytmusic_debug_dir(Some(self.data_dir.join(DEBUG_DIR)));
        self.net.ytm_load_account(self.data_dir.join(ACCOUNT_FILE));
        let o = self.online();
        self.net.set_ytmusic_on(o.enabled && o.ytmusic);
    }

    /// Whether a sign-in is kept, and who it is as far as is known without asking.
    pub fn ytmusic_account_status(&self) -> AccountStatus {
        let st = self.ytm.lock();
        AccountStatus { signed_in: self.net.ytm_signed_in(), account: self.net.ytm_account_known(), last_sync: st.last_sync, syncing: st.syncing }
    }

    /// Asks YouTube Music who is signed in (this also shows whether the saved session still works).
    pub fn ytmusic_account(&self) -> Result<crate::net::ytauth::YtAccount> {
        self.ytmusic_gate()?;
        self.net.ytm_account()
    }

    /// Takes the cookies of a session the person just signed in with (or pasted): kept only if
    /// YouTube Music accepts them.
    pub fn ytmusic_sign_in(&self, auth: crate::net::ytauth::YtAuth) -> Result<crate::net::ytauth::YtAccount> {
        self.ytmusic_gate()?;
        self.net.ytm_set_account(auth)
    }

    /// Sign in from pasted text (a `Cookie:` line or a cookies file).
    pub fn ytmusic_sign_in_text(&self, text: &str) -> Result<crate::net::ytauth::YtAccount> {
        self.ytmusic_sign_in(crate::net::ytauth::YtAuth::from_text(text)?)
    }

    /// Forgets the account: the cookies here and on disk.
    pub fn ytmusic_sign_out(&self) {
        self.net.ytm_sign_out();
        // What was kept for that account goes with it.
        let _ = fs::remove_dir_all(self.data_dir.join(PAGES_DIR));
        let _ = fs::remove_file(self.data_dir.join(LIKES_FILE));
        let mut st = self.ytm.lock();
        st.last_sync = 0;
        st.last_try = 0;
    }

    // ---- keeping the account and this player alike ----

    /// Time for the regular check of the account (signed in, switched on, not checked for a while)?
    pub fn ytmusic_sync_due(&self) -> bool {
        self.ytmusic_sync_due_after(SYNC_EVERY_SECS)
    }

    /// The same for a shorter wait: used when the window comes back into focus (the person may have been liking
    /// songs on the website meanwhile).
    pub fn ytmusic_sync_due_after(&self, min_age_secs: u64) -> bool {
        let o = self.online();
        if !(o.enabled && o.ytmusic && o.ytmusic_sync_likes) || !self.net.ytm_signed_in() {
            return false;
        }
        let st = self.ytm.lock();
        !st.syncing && now_secs().saturating_sub(st.last_try) >= min_age_secs
    }

    /// Compares the account's liked songs with the hearts here, both ways: a song liked there since the last
    /// sync is hearted here, a like taken back there is unhearted here. Hearts made here reach the account
    /// at once (see [`App::ytmusic_like`]). Nothing is taken away on a first sync, on a partly read list, or
    /// when most of the list seems to have vanished.
    pub fn ytmusic_sync(&self) -> Result<SyncReport> {
        self.ytmusic_gate()?;
        if !self.net.ytm_signed_in() {
            return Err(Error::Network("Sign in to YouTube Music first".into()));
        }
        {
            let mut st = self.ytm.lock();
            if st.syncing {
                return Err(Error::Network("YouTube Music is already syncing".into()));
            }
            st.syncing = true;
            st.last_try = now_secs();
        }
        let out = self.ytmusic_sync_run();
        let mut st = self.ytm.lock();
        st.syncing = false;
        if let Ok(r) = &out {
            st.last_sync = r.at;
        }
        out
    }

    fn ytmusic_sync_run(&self) -> Result<SyncReport> {
        let mut page = self.net.ytm_browse("LM", None)?;
        self.settle_page(&mut page);
        let mut liked: Vec<String> = Vec::new();
        let take = |items: &[YtItem]| -> Vec<String> { items.iter().filter(|i| is_playable(i) && valid_video_id(&i.id)).map(|i| i.id.clone()).collect() };
        for s in &page.sections {
            liked.extend(take(&s.items));
        }
        let mut token = page.continuation.clone().or_else(|| page.sections.iter().rev().find_map(|s| s.continuation.clone()));
        let (mut pages, mut complete) = (0, true);
        while let Some(t) = token.take() {
            if liked.len() >= LIKES_MAX || pages >= 80 {
                complete = false;
                break;
            }
            pages += 1;
            // A page that fails stops the sync: a half-read list must not look like likes taken back.
            let (sections, next) = self.net.ytm_continue(&t)?;
            for s in &sections {
                self.remember_items(&s.items);
                liked.extend(take(&s.items));
            }
            token = next;
        }
        let mut seen = std::collections::HashSet::new();
        liked.retain(|id| seen.insert(id.clone()));
        let now: std::collections::HashSet<&String> = liked.iter().collect();
        let file = self.data_dir.join(LIKES_FILE);
        let before: Option<std::collections::HashSet<String>> = fs::read(&file).ok().and_then(|b| serde_json::from_slice::<Vec<String>>(&b).ok()).map(|v| v.into_iter().collect());
        let local: std::collections::HashSet<String> = self.favourite_paths().iter().filter_map(|p| ytmusic_song_id(p)).collect();
        let on = self.online().ytmusic_sync_likes;
        let mut add: Vec<String> = liked.iter().filter(|id| !local.contains(*id) && before.as_ref().map_or(true, |b| !b.contains(*id))).cloned().collect();
        let mut remove: Vec<String> = match &before {
            Some(b) if complete && !liked.is_empty() => b.iter().filter(|id| !now.contains(id) && local.contains(*id)).cloned().collect(),
            _ => Vec::new(),
        };
        if let Some(b) = &before {
            // Most of the list gone at once is a reply that went wrong, not a person's choice.
            if remove.len() > 5 && remove.len() * 2 > b.len() {
                remove.clear();
            }
        }
        if !on {
            add.clear();
            remove.clear();
        }
        if !add.is_empty() {
            let paths: Vec<PathBuf> = add.iter().map(|i| ytmusic_song_path(i)).collect();
            self.set_favourite(&paths, true);
        }
        if !remove.is_empty() {
            let paths: Vec<PathBuf> = remove.iter().map(|i| ytmusic_song_path(i)).collect();
            self.set_favourite(&paths, false);
        }
        if on {
            let mut keep: Vec<String> = liked.clone();
            if !complete {
                keep.extend(before.iter().flatten().filter(|id| !now.contains(id)).cloned());
            }
            let _ = write_json_atomic(&file, &keep);
        }
        self.net.ytm_note(&format!(
            "YouTube Music: synced likes ({} on the account{}; {} hearted here, {} unhearted here{})",
            liked.len(),
            if complete { "" } else { ", list not read to the end" },
            add.len(),
            remove.len(),
            if before.is_none() { "; first sync, nothing is taken away" } else { "" }
        ));
        Ok(SyncReport { liked: liked.len(), added: add.len(), removed: remove.len(), first: before.is_none(), complete, at: now_secs() })
    }

    // ---- pages kept on disk ----

    fn page_file(&self, id: &str, params: Option<&str>) -> Option<PathBuf> {
        // Only the screens people come back to; albums and artists are quick enough and change less.
        if !(id.starts_with("FEmusic_") || id == "LM") {
            return None;
        }
        let who = self.net.ytm_account_known().map(|a| format!("{}{}", a.handle, a.name)).unwrap_or_default();
        let key = format!("{id}|{}|{}|{who}", params.unwrap_or(""), self.net.ytm_signed_in());
        Some(self.data_dir.join(PAGES_DIR).join(format!("{}.json", hash_name(&key))))
    }

    /// The last copy of a page (Home, Explore, Library) and its age, to show while the fresh one loads.
    pub fn ytmusic_page_cached(&self, id: &str, params: Option<&str>) -> Option<CachedPage> {
        self.ytmusic_gate().ok()?;
        let stored: StoredPage = serde_json::from_slice(&fs::read(self.page_file(id, params)?).ok()?).ok()?;
        Some(CachedPage { page: stored.page, age_secs: now_secs().saturating_sub(stored.at) })
    }

    fn store_page(&self, id: &str, params: Option<&str>, page: &YtPage) {
        let Some(file) = self.page_file(id, params) else { return };
        if page.sections.is_empty() {
            return;
        }
        let Ok(bytes) = serde_json::to_vec(&StoredPage { at: now_secs(), page: page.clone() }) else { return };
        if bytes.len() > PAGE_MAX_BYTES {
            return;
        }
        let dir = self.data_dir.join(PAGES_DIR);
        if fs::create_dir_all(&dir).is_err() || fs::write(&file, bytes).is_err() {
            return;
        }
        // Only the newest few are kept.
        if let Ok(rd) = fs::read_dir(&dir) {
            let mut files: Vec<(std::time::SystemTime, PathBuf)> = rd.flatten().filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path()))).collect();
            if files.len() > PAGES_KEEP {
                files.sort();
                for (_, f) in files.iter().take(files.len() - PAGES_KEEP) {
                    let _ = fs::remove_file(f);
                }
            }
        }
    }

    // ---- changes to the account: ratings, library, playlists, following, history ----

    /// Likes a song (or takes the like back) on the person's account. Quietly does nothing for a
    /// song that is not from YouTube Music, and when "keep likes in sync" is off.
    pub fn ytmusic_like(&self, path: &Path, like: bool) -> Result<()> {
        let Some(id) = ytmusic_song_id(path) else { return Ok(()) };
        if !self.online().ytmusic_sync_likes || !self.net.ytm_signed_in() {
            return Ok(());
        }
        self.ytmusic_gate()?;
        self.net.ytm_rate_song(&id, if like { crate::net::ytwrite::Rating::Like } else { crate::net::ytwrite::Rating::None })?;
        self.likes_baseline_touch(&id, like);
        Ok(())
    }

    /// Keeps the list of likes the last sync saw in step with a like made here: otherwise a song hearted here and taken
    /// back on the website before the next sync would look like it had never been liked, and its heart would stay.
    fn likes_baseline_touch(&self, id: &str, like: bool) {
        let file = self.data_dir.join(LIKES_FILE);
        let Some(mut ids) = fs::read(&file).ok().and_then(|b| serde_json::from_slice::<Vec<String>>(&b).ok()) else { return };
        ids.retain(|i| i != id);
        if like {
            ids.push(id.to_string());
        }
        let _ = write_json_atomic(&file, &ids);
    }

    /// Saves an album or playlist to the library, or takes it out.
    pub fn ytmusic_save(&self, playlist_id: &str, save: bool) -> Result<()> {
        self.ytmusic_gate()?;
        self.net.ytm_save_playlist(playlist_id, save)
    }

    fn song_ids(paths: &[PathBuf]) -> Vec<String> {
        paths.iter().filter_map(|p| ytmusic_song_id(p)).collect()
    }

    /// Makes a playlist on the account and returns its id. `paths` are songs to start it with
    /// (only YouTube Music songs can go in).
    pub fn ytmusic_create_playlist(&self, title: &str, description: &str, privacy: &str, paths: &[PathBuf]) -> Result<String> {
        self.ytmusic_gate()?;
        self.net.ytm_create_playlist(title, description, privacy, &Self::song_ids(paths))
    }

    pub fn ytmusic_delete_playlist(&self, playlist_id: &str) -> Result<()> {
        self.ytmusic_gate()?;
        self.net.ytm_delete_playlist(playlist_id)
    }

    pub fn ytmusic_rename_playlist(&self, playlist_id: &str, title: &str, description: Option<&str>) -> Result<()> {
        self.ytmusic_gate()?;
        self.net.ytm_rename_playlist(playlist_id, title, description)
    }

    /// Adds songs to a playlist of the account. Songs that are not from YouTube Music are left out,
    /// and the answer says how many were.
    pub fn ytmusic_playlist_add(&self, playlist_id: &str, paths: &[PathBuf]) -> Result<usize> {
        self.ytmusic_gate()?;
        let ids = Self::song_ids(paths);
        if ids.is_empty() {
            return Err(Error::Network("only songs from YouTube Music can go into a YouTube Music playlist".into()));
        }
        self.net.ytm_add_to_playlist(playlist_id, &ids)?;
        Ok(ids.len())
    }

    /// Takes songs out of a playlist of the account: `(video id, the playlist's id for that place)`.
    pub fn ytmusic_playlist_remove(&self, playlist_id: &str, songs: &[(String, String)]) -> Result<()> {
        self.ytmusic_gate()?;
        self.net.ytm_remove_from_playlist(playlist_id, songs)
    }

    /// Follows an artist, or stops.
    pub fn ytmusic_follow(&self, channel_id: &str, follow: bool) -> Result<()> {
        self.ytmusic_gate()?;
        self.net.ytm_subscribe(channel_id, follow)
    }

    /// A song counted as played: when the person asked for it, tells YouTube Music (in the
    /// background), so it shows in their history there.
    pub(super) fn ytmusic_listened(&self, path: &Path) {
        let Some(id) = ytmusic_song_id(path) else { return };
        let o = self.online();
        if !o.enabled || !o.ytmusic || !o.ytmusic_history || !self.net.ytm_signed_in() {
            return;
        }
        let net = self.net.clone();
        std::thread::spawn(move || {
            let _ = net.ytm_report_listen(&id);
        });
    }

    fn remember_ytmusic(&self, songs: impl IntoIterator<Item = YtSong>) {
        let mut st = self.ytm.lock();
        for s in songs {
            st.insert(s);
        }
    }

    /// Fills in what an album page leaves out of its rows (the artist, the album, the picture) and
    /// remembers every song on the page.
    fn settle_page(&self, page: &mut YtPage) {
        let album = (page.kind == "album").then(|| YtRef { name: page.title.clone(), id: None });
        let mut songs = Vec::new();
        for s in &mut page.sections {
            for it in &mut s.items {
                if !is_playable(it) {
                    continue;
                }
                if let Some(a) = &album {
                    if it.artists.is_empty() {
                        it.artists = page.artists.clone();
                    }
                    if it.album.is_none() {
                        it.album = Some(a.clone());
                    }
                    if it.thumb.is_empty() {
                        it.thumb = page.thumb.clone();
                    }
                    it.year = it.year.or(page.year);
                }
                songs.push(song_of(it));
            }
        }
        self.remember_ytmusic(songs);
    }

    fn remember_items(&self, items: &[YtItem]) {
        self.remember_ytmusic(items.iter().filter(|i| is_playable(i)).map(song_of));
    }

    /// Search. `filter` is "songs", "videos", "albums", "artists" or "playlists"; `None` is everything.
    pub fn ytmusic_search(&self, query: &str, filter: Option<&str>) -> Result<YtPage> {
        self.ytmusic_gate()?;
        let mut page = self.net.ytm_search(query, filter)?;
        self.settle_page(&mut page);
        Ok(page)
    }

    /// An album, artist, playlist or one of the Explore pages. `FEmusic_home` is Home.
    pub fn ytmusic_page(&self, id: &str, params: Option<&str>) -> Result<YtPage> {
        self.ytmusic_gate()?;
        let mut page = self.net.ytm_browse(id, params)?;
        self.settle_page(&mut page);
        self.store_page(id, params, &page);
        Ok(page)
    }

    /// The next part of a list.
    pub fn ytmusic_more(&self, token: &str) -> Result<(Vec<YtSection>, Option<String>)> {
        self.ytmusic_gate()?;
        let (sections, next) = self.net.ytm_continue(token)?;
        for s in &sections {
            self.remember_items(&s.items);
        }
        Ok((sections, next))
    }

    /// A song's radio (the songs that follow it), or the queue of a playlist.
    pub fn ytmusic_watch(&self, video_id: Option<&str>, playlist_id: Option<&str>, radio: bool) -> Result<WatchQueue> {
        self.ytmusic_gate()?;
        let q = self.net.ytm_watch(video_id, playlist_id, radio)?;
        self.remember_items(&q.items);
        Ok(q)
    }

    /// Every song of an album or playlist page (following its continuations), for Play and Shuffle.
    pub fn ytmusic_page_songs(&self, id: &str, params: Option<&str>) -> Result<Vec<YtItem>> {
        self.ytmusic_gate()?;
        let mut page = self.net.ytm_browse(id, params)?;
        self.settle_page(&mut page);
        let mut songs: Vec<YtItem> = page.sections.iter().flat_map(|s| s.items.iter().filter(|i| is_playable(i)).cloned()).collect();
        let mut token = page.continuation.clone().or_else(|| page.sections.iter().rev().find_map(|s| s.continuation.clone()));
        let mut pages = 0;
        while let Some(t) = token.take() {
            if songs.len() >= PLAY_ALL_MAX || pages >= 12 {
                break;
            }
            pages += 1;
            let Ok((sections, next)) = self.net.ytm_continue(&t) else { break };
            for s in &sections {
                self.remember_items(&s.items);
                songs.extend(s.items.iter().filter(|i| is_playable(i)).cloned());
            }
            token = next;
        }
        songs.truncate(PLAY_ALL_MAX);
        Ok(songs)
    }

    /// Plays these songs (replacing the queue), starting at `start`. `ids` are video ids.
    pub fn ytmusic_play(&self, ids: &[String], start: usize) -> Result<()> {
        self.ytmusic_gate()?;
        let paths: Vec<PathBuf> = ids.iter().filter(|i| valid_video_id(i)).map(|i| ytmusic_song_path(i)).collect();
        if paths.is_empty() {
            return Ok(());
        }
        self.net.ytm_mark_click();
        // Look the first song up while the queue is set, so it starts sooner.
        self.net.ytm_prefetch(ids.iter().filter(|i| valid_video_id(i)).skip(start).take(2).cloned().collect());
        self.play_queue(paths.clone(), start.min(paths.len() - 1), true);
        Ok(())
    }

    /// A song is about to be played (the pointer is over it): look it up now, so it starts at once.
    pub fn ytmusic_hint(&self, id: &str) {
        if self.ytmusic_gate().is_ok() && valid_video_id(id) {
            self.net.ytm_prefetch(vec![id.to_string()]);
        }
    }

    /// The player could not play a song: kept in the request log too, so a diagnostic file shows it.
    pub fn note_player_error(&self, message: &str) {
        self.net.note("Player: could not play", Some(message.chars().take(300).collect()));
    }

    /// A track started: says in the request log how long a YouTube Music song took after the click.
    pub fn ytmusic_started(&self) {
        self.net.ytm_report_start();
    }

    /// Looks up the songs that come after the current one in the queue, so each starts without a wait.
    pub fn ytmusic_prefetch_ahead(&self) {
        if self.ytmusic_gate().is_err() {
            return;
        }
        let ids: Vec<String> = self.player.upcoming_paths(2).iter().filter_map(|p| ytmusic_song_id(p)).collect();
        if !ids.is_empty() {
            self.net.ytm_prefetch(ids);
        }
    }

    /// The remembered details of a song, or a look-up of them if it was never seen (a queue made
    /// elsewhere); `None` if neither works.
    fn ytmusic_song(&self, id: &str) -> Option<YtSong> {
        if let Some(s) = self.ytm.lock().songs.get(id) {
            return Some(s.clone());
        }
        self.ytmusic_gate().ok()?;
        let q = self.net.ytm_watch(Some(id), None, false).ok()?;
        self.remember_items(&q.items);
        self.ytm.lock().songs.get(id).cloned()
    }

    /// Tags for a YouTube Music song. Never fails: a song that cannot be looked up is shown by a
    /// plain name.
    pub(super) fn ytmusic_meta(&self, path: &Path) -> TrackMeta {
        let id = ytmusic_song_id(path).unwrap_or_default();
        let Some(s) = self.ytmusic_song(&id) else {
            return TrackMeta { path: path.to_path_buf(), title: "YouTube Music song".into(), ..TrackMeta::default() };
        };
        let artist = if s.artist.is_empty() { crate::meta::UNKNOWN_ARTIST.to_string() } else { s.artist.clone() };
        TrackMeta {
            path: path.to_path_buf(),
            title: s.title.clone(),
            album: if s.album.is_empty() { crate::meta::UNKNOWN_ALBUM.to_string() } else { s.album.clone() },
            album_artist: artist.clone(),
            artist,
            year: s.year.and_then(|y| u16::try_from(y).ok()),
            duration_secs: s.duration_secs.map_or(0.0, f64::from),
            format: "m4a".into(),
            ..TrackMeta::default()
        }
    }

    /// The picture of a YouTube Music song, or of a `ytmusic-cover://` path (an album's, a
    /// playlist's), at about `max_px`.
    pub(super) fn ytmusic_cover_of(&self, path: &Path, max_px: u32) -> Option<Arc<Cover>> {
        let token = ytmusic_cover_token(path).or_else(|| ytmusic_song_id(path))?;
        let url = if token.starts_with("u.") {
            ytmusic_cover_url(&token)?
        } else {
            let thumb = self.ytm.lock().songs.get(&token).map(|s| s.thumb.clone()).filter(|t| !t.is_empty());
            thumb.unwrap_or_else(|| format!("https://i.ytimg.com/vi/{token}/hqdefault.jpg"))
        };
        let bucket = match max_px {
            0..=200 => 200,
            201..=400 => 400,
            _ => 800,
        };
        let key = format!("{url}@{bucket}");
        let cached = |app: &Self| app.ytm.lock().covers.iter().find(|(k, _)| *k == key).map(|(_, hit)| hit.clone());
        if let Some(hit) = cached(self) {
            return hit;
        }
        // Several parts of the screen ask for the same picture at once (the player, the dock, a list): one fetches, the rest wait.
        let gate = self.ytm.lock().cover_locks.entry(key.clone()).or_default().clone();
        let _turn = gate.lock();
        let out = (|| {
            if let Some(hit) = cached(self) {
                return hit;
            }
            self.ytmusic_cover_fetch(&key, &url, bucket)
        })();
        drop(_turn);
        let mut st = self.ytm.lock();
        if Arc::strong_count(&gate) <= 2 {
            st.cover_locks.remove(&key);
        }
        out
    }

    fn ytmusic_cover_fetch(&self, key: &str, url: &str, bucket: u32) -> Option<Arc<Cover>> {
        let file = self.net.cache_dir().join("ytmusic-covers").join(format!("{}.img", hash_name(key)));
        let data = match fs::read(&file).ok().filter(|b| !b.is_empty()) {
            Some(d) => d,
            None => {
                self.ytmusic_gate().ok()?;
                let b = self.net.ytm_image(url, bucket).ok().filter(|b| !b.is_empty())?;
                if let Some(dir) = file.parent() {
                    let _ = fs::create_dir_all(dir);
                    if fs::write(&file, &b).is_ok() {
                        prune_cover_files(dir);
                    }
                }
                b
            }
        };
        let found = Arc::new(Cover { mime: sniff_mime(&data).to_string(), data });
        let mut st = self.ytm.lock();
        st.covers.push_back((key.to_string(), Some(found.clone())));
        let mut bytes: usize = st.covers.iter().map(|(_, c)| c.as_ref().map_or(0, |c| c.data.len())).sum();
        while bytes > COVER_CACHE_BYTES && st.covers.len() > 1 {
            if let Some((_, old)) = st.covers.pop_front() {
                bytes -= old.map_or(0, |c| c.data.len());
            }
        }
        Some(found)
    }

    pub(super) fn save_ytmusic_songs(&self) -> Result<()> {
        let snapshot = {
            let mut st = self.ytm.lock();
            if !st.dirty {
                return Ok(());
            }
            st.dirty = false;
            st.order.iter().filter_map(|p| st.songs.get(p).cloned()).collect::<Vec<_>>()
        };
        if let Err(e) = write_json_atomic(&self.data_dir.join(SONGS_FILE), &snapshot) {
            self.ytm.lock().dirty = true;
            return Err(e);
        }
        Ok(())
    }

    // ------------------------------------------------------------------------------------------
    // The tools

    /// Which versions of yt-dlp and Deno are installed (runs them briefly, so call off the UI thread).
    pub fn ytmusic_tools(&self) -> ToolStatus {
        self.net.ytm_tool_status(&self.ytmusic_tools_dir())
    }

    pub fn ytmusic_install_state(&self) -> InstallState {
        self.ytm.lock().install.clone()
    }

    /// Downloads (or updates) yt-dlp and Deno on a background thread; poll
    /// [`ytmusic_install_state`](Self::ytmusic_install_state). Needs the online switch, because it
    /// talks to GitHub.
    pub fn ytmusic_install(self: &Arc<Self>) -> Result<()> {
        self.ytmusic_gate()?;
        {
            let mut st = self.ytm.lock();
            if st.install.running {
                return Ok(());
            }
            st.install = InstallState { running: true, step: "Starting".into(), ..InstallState::default() };
        }
        let me = self.clone();
        std::thread::Builder::new()
            .name("ytmusic-install".into())
            .spawn(move || {
                let dir = me.ytmusic_tools_dir();
                let (m1, m2) = (me.clone(), me.clone());
                let result = me.net.ytm_install_tools(
                    &dir,
                    &mut |step| {
                        let mut st = m1.ytm.lock();
                        st.install.step = step.to_string();
                        st.install.done = 0;
                        st.install.total = None;
                    },
                    &mut |done, total| {
                        let mut st = m2.ytm.lock();
                        st.install.done = done;
                        st.install.total = total;
                    },
                );
                let mut st = me.ytm.lock();
                st.install.running = false;
                st.install.finished = true;
                match result {
                    Ok(status) => {
                        // A newer yt-dlp may be let through: ask the audio server directly again.
                        me.net.ytm_forget_blocked();
                        st.install.status = Some(status);
                        st.install.error = None;
                        st.install.step = "Done".into();
                    }
                    Err(e) => st.install.error = Some(e.to_string()),
                }
            })
            .map_err(|e| Error::Network(e.to_string()))?;
        Ok(())
    }

    /// Tries each step a song needs and says which one fails: the tools, a search, finding a song's
    /// audio address, and reading its first bytes. Takes several seconds.
    pub fn ytmusic_test(&self) -> Vec<TestStep> {
        let step = |name: &str, r: std::result::Result<String, String>| match r {
            Ok(d) => TestStep { name: name.into(), ok: true, detail: d },
            Err(d) => TestStep { name: name.into(), ok: false, detail: d },
        };
        let mut out = Vec::new();
        if let Err(e) = self.ytmusic_gate() {
            out.push(step("Switches", Err(format!("{e}: turn on Go online and YouTube Music"))));
            return out;
        }
        let tools = self.ytmusic_tools();
        out.push(step("yt-dlp", tools.ytdlp_version.clone().map(|v| format!("version {v}")).ok_or_else(|| "not set up yet".to_string())));
        out.push(step("Deno", tools.deno_version.clone().map(|v| format!("version {v}")).ok_or_else(|| "not set up yet (yt-dlp may still work without it)".to_string())));
        let search = self.net.ytm_search("Rick Astley Never Gonna Give You Up", Some("songs"));
        let id = match &search {
            Ok(p) => p.sections.iter().flat_map(|s| s.items.iter()).find(|i| is_playable(i)).map(|i| i.id.clone()),
            Err(_) => None,
        };
        out.push(step(
            "Search",
            match &search {
                Ok(p) => {
                    let n: usize = p.sections.iter().map(|s| s.items.len()).sum();
                    if n > 0 { Ok(format!("{n} results")) } else { Err("the answer had no songs in it (the page layout may have changed; use Save diagnostic)".into()) }
                }
                Err(e) => Err(e.to_string()),
            },
        ));
        let id = id.unwrap_or_else(|| "dQw4w9WgXcQ".to_string());
        let resolved = self.net.ytm_resolve(&id, true);
        out.push(step(
            "Song address",
            resolved.as_ref().map(|r| format!("{} {} kbit/s", r.ext, r.abr.map_or("?".to_string(), |a| format!("{a:.0}")))).map_err(|e| e.to_string()),
        ));
        if resolved.is_ok() {
            let audio = self.net.ytm_stream_open(&id, Some((0, 4095)), true).and_then(|mut b| {
                use std::io::Read;
                let mut buf = Vec::new();
                b.reader.by_ref().take(4096).read_to_end(&mut buf).map_err(|e| Error::Network(e.to_string()))?;
                Ok((b.status, b.content_type, b.total, buf.len()))
            });
            out.push(step(
                "Audio",
                match audio {
                    Ok((206 | 200, ct, total, n)) if n > 0 => Ok(format!("{ct}, {} bytes in all, ranges work", total.map_or("?".to_string(), |t| t.to_string()))),
                    Ok((s, ..)) => Err(format!("the audio server answered {s}")),
                    Err(e) => Err(e.to_string()),
                },
            ));
        }
        out
    }

    /// Asks YouTube's audio server for the same song in several ways, and looks it up with several of
    /// YouTube's clients, so the diagnostic file shows what works. Takes about half a minute.
    pub fn ytmusic_probe(&self) -> Result<Vec<TestStep>> {
        self.ytmusic_gate()?;
        let id = "dQw4w9WgXcQ";
        let report = self.net.ytm_probe(id)?;
        self.net.ytm_save_probe(&report);
        let mut out = Vec::new();
        let word = |v: &Value| -> String {
            match (v.get("status").and_then(Value::as_u64), v.get("error").and_then(Value::as_str)) {
                (Some(s), _) => format!("{s}"),
                (None, Some(e)) => format!("failed ({})", e.chars().take(60).collect::<String>()),
                _ => "?".into(),
            }
        };
        for c in report["native"].as_array().into_iter().flatten() {
            let name = format!("own request: {}", c["client"].as_str().unwrap_or("?"));
            let ms = c["lookup_ms"].as_u64().unwrap_or(0);
            if let Some(e) = c["error"].as_str() {
                out.push(TestStep { name, ok: false, detail: format!("lookup {ms} ms: {}", e.chars().take(140).collect::<String>()) });
                continue;
            }
            let mut ways = Vec::new();
            let mut worked = false;
            for (k, v) in c["ways"].as_object().into_iter().flatten() {
                worked |= matches!(v.get("status").and_then(Value::as_u64), Some(200 | 206));
                ways.push(format!("{} {}", k.replace('_', " "), word(v)));
            }
            out.push(TestStep { name, ok: worked, detail: format!("lookup {ms} ms; audio server: {}", ways.join(", ")) });
        }
        for c in report["clients"].as_array().into_iter().flatten() {
            let name = c["client"].as_str().unwrap_or("?").to_string();
            let secs = c["lookup_secs"].as_f64().unwrap_or(0.0);
            if let Some(e) = c["error"].as_str() {
                out.push(TestStep { name, ok: false, detail: format!("lookup {secs:.1} s: {e}") });
                continue;
            }
            let f = &c["found"];
            let mut ways = Vec::new();
            let mut worked = false;
            if let Some(m) = c["direct"].as_object() {
                for (k, v) in m {
                    let st = v.get("status").and_then(Value::as_u64);
                    worked |= matches!(st, Some(200 | 206));
                    ways.push(format!("{} {}", k.replace('_', " "), word(v)));
                }
            }
            out.push(TestStep { name, ok: worked, detail: format!("lookup {secs:.1} s, {} {}; direct: {}", f["ext"].as_str().unwrap_or("?"), f["acodec"].as_str().unwrap_or("?"), ways.join(", ")) });
        }
        out.push(TestStep { name: "Next".into(), ok: true, detail: "Now use Save a diagnostic file and send it".into() });
        Ok(out)
    }

    /// Writes what the last requests returned (and the self-test) into one file the person can send.
    /// Nothing personal is in it: the requests carry no account.
    pub fn ytmusic_save_diagnostic(&self) -> Result<PathBuf> {
        let mut files = Vec::new();
        if let Ok(rd) = fs::read_dir(self.data_dir.join(DEBUG_DIR)) {
            let mut names: Vec<_> = rd.flatten().map(|e| e.path()).collect();
            names.sort();
            for p in names {
                if let Some(v) = fs::read(&p).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
                    files.push(v);
                }
            }
        }
        let tools = self.ytmusic_tools();
        let doc = serde_json::json!({
            "redshift": env!("CARGO_PKG_VERSION"),
            "time": now_secs(),
            "tools": tools,
            "log": self.net.log(),
            "replies": files,
        });
        let path = self.data_dir.join(DIAGNOSTIC_FILE);
        write_json_atomic(&path, &doc)?;
        Ok(path)
    }

    /// Forgets the saved raw replies and pictures.
    pub fn ytmusic_clear_cache(&self) {
        let _ = fs::remove_dir_all(self.data_dir.join(DEBUG_DIR));
        let _ = fs::remove_dir_all(self.data_dir.join(PAGES_DIR));
        let _ = fs::remove_dir_all(self.net.cache_dir().join("ytmusic-covers"));
        self.ytm.lock().covers.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::OfflineConfig;

    fn open(dir: &Path) -> App {
        let cfg = PlayerConfig { device: None, offline: Some(OfflineConfig { sample_rate: 48_000, sink: Arc::new(Mutex::new(Vec::new())), speed: 4.0 }), ..Default::default() };
        App::new(dir, cfg).unwrap().0
    }

    fn on(app: &App, yt: bool) {
        app.set_online(OnlineSettings { enabled: true, ytmusic: yt, ..OnlineSettings::default() });
    }

    #[test]
    fn account_changes_need_the_switches_a_sign_in_and_real_youtube_music_songs() {
        let dir = tempfile::tempdir().unwrap();
        let app = open(dir.path());
        let song = ytmusic_song_path("dQw4w9WgXcQ");
        // off, or not signed in: a heart press is only local, never an error
        assert!(app.ytmusic_like(&song, true).is_ok());
        on(&app, true);
        assert!(app.ytmusic_like(&song, true).is_ok(), "not signed in: nothing sent");
        assert!(app.ytmusic_like(Path::new("/music/a.flac"), true).is_ok(), "not a YouTube Music song");
        // the playlist calls say what is missing
        assert!(app.ytmusic_create_playlist("x", "", "PRIVATE", &[]).unwrap_err().to_string().contains("Sign in"));
        assert!(app.ytmusic_playlist_add("PLabc", &[PathBuf::from("/music/a.flac")]).unwrap_err().to_string().contains("only songs from YouTube Music"));
        assert!(app.ytmusic_follow("UCabcdefghijklmnop", true).unwrap_err().to_string().contains("Sign in"));
        app.set_online(OnlineSettings { enabled: false, ytmusic: true, ..OnlineSettings::default() });
        assert!(matches!(app.ytmusic_delete_playlist("PLabc"), Err(Error::Offline)));
        // history reporting is off by default and needs a sign-in as well
        assert!(!OnlineSettings::default().ytmusic_history && OnlineSettings::default().ytmusic_sync_likes);
    }

    fn liked_reply(ids: &[&str]) -> String {
        let rows: Vec<serde_json::Value> = ids
            .iter()
            .map(|id| serde_json::json!({"musicResponsiveListItemRenderer": {"playlistItemData": {"videoId": id},
                "flexColumns": [{"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": format!("Song {id}")}]}}}]}}))
            .collect();
        serde_json::json!({"contents": {"musicPlaylistShelfRenderer": {"contents": rows}}}).to_string()
    }

    #[test]
    fn syncing_brings_likes_both_ways_and_never_takes_away_on_a_doubtful_answer() {
        use crate::net::testserver::*;
        let dir = tempfile::tempdir().unwrap();
        let app = open(dir.path());
        on(&app, true);
        let (a, b, c) = ("dQw4w9WgXcQ", "9bZkp7q19f0", "kJQP7kiw5Fk");
        let s = start(vec![reply(200, &liked_reply(&[a, b])), reply(200, &liked_reply(&[a, c])), reply(200, &liked_reply(&[])), reply(200, &liked_reply(&[a, c]))]);
        // not signed in: nothing is asked
        assert!(app.ytmusic_sync().unwrap_err().to_string().contains("Sign in"));
        assert!(!app.ytmusic_sync_due());
        app.net.set_ytmusic_base_for_tests(&s.base);
        app.net.ytm_load_account(dir.path().join("acct.bin"));
        app.net.ytm_assume_signed_in_for_tests("SID=s1; SAPISID=k/1; __Secure-3PSID=s3");
        assert!(app.ytmusic_sync_due(), "signed in and never checked");
        // first sync: what is liked there is hearted here, nothing taken away
        let r = app.ytmusic_sync().unwrap();
        assert!(r.first && r.complete && r.liked == 2 && r.added == 2 && r.removed == 0, "{r:?}");
        let ids = |app: &App| {
            let mut v: Vec<String> = app.favourite_paths().iter().filter_map(|p| ytmusic_song_id(p)).collect();
            v.sort();
            v
        };
        let mut want = vec![a.to_string(), b.to_string()];
        want.sort();
        assert_eq!(ids(&app), want);
        assert!(!app.ytmusic_sync_due(), "just checked");
        assert!(app.ytmusic_account_status().last_sync > 0);
        // a like added there and one taken back there since
        let r = app.ytmusic_sync().unwrap();
        assert!(!r.first && r.added == 1 && r.removed == 1, "{r:?}");
        let mut want = vec![a.to_string(), c.to_string()];
        want.sort();
        assert_eq!(ids(&app), want);
        // an empty answer is not believed: the hearts stay
        let r = app.ytmusic_sync().unwrap();
        assert!(r.removed == 0 && r.added == 0 && ids(&app) == want, "{r:?}");
        // switched off: it still looks, but changes nothing here
        app.set_online(OnlineSettings { enabled: true, ytmusic: true, ytmusic_sync_likes: false, ..OnlineSettings::default() });
        assert!(!app.ytmusic_sync_due());
        // signing out forgets what the sync knew
        app.ytmusic_sign_out();
        assert_eq!(app.ytmusic_account_status().last_sync, 0);
        assert!(!dir.path().join("ytmusic-likes.json").exists());
    }

    #[test]
    fn a_heart_made_here_and_taken_back_on_the_website_before_the_next_sync_loses_its_heart() {
        use crate::net::testserver::*;
        let dir = tempfile::tempdir().unwrap();
        let app = open(dir.path());
        on(&app, true);
        let (a, b) = ("dQw4w9WgXcQ", "9bZkp7q19f0");
        let s = start(vec![reply(200, &liked_reply(&[a])), reply(200, "{}"), reply(200, &liked_reply(&[a]))]);
        app.net.set_ytmusic_base_for_tests(&s.base);
        app.net.ytm_load_account(dir.path().join("acct.bin"));
        app.net.ytm_assume_signed_in_for_tests("SID=s1; SAPISID=k/1; __Secure-3PSID=s3");
        app.ytmusic_sync().unwrap();
        // liked here (the heart and the like on the account), then the like is taken back on the website
        let pb = ytmusic_song_path(b);
        app.set_favourite(&[pb.clone()], true);
        app.ytmusic_like(&pb, true).unwrap();
        let r = app.ytmusic_sync().unwrap();
        assert_eq!((r.added, r.removed), (0, 1), "{r:?}");
        assert!(!app.favourite_paths().contains(&pb));
    }

    #[test]
    fn home_and_library_pages_are_kept_for_the_next_start_and_albums_are_not() {
        use crate::net::testserver::*;
        let dir = tempfile::tempdir().unwrap();
        let app = open(dir.path());
        on(&app, true);
        let s = start(vec![reply(200, &liked_reply(&["dQw4w9WgXcQ"]))]);
        app.net.set_ytmusic_base_for_tests(&s.base);
        assert!(app.ytmusic_page_cached("FEmusic_liked_playlists", None).is_none(), "nothing yet");
        app.ytmusic_page("FEmusic_liked_playlists", None).unwrap();
        app.ytmusic_page("MPREb_album", None).unwrap();
        let c = app.ytmusic_page_cached("FEmusic_liked_playlists", None).expect("kept");
        assert_eq!(c.page.sections[0].items[0].id, "dQw4w9WgXcQ");
        assert!(c.age_secs < 5);
        assert!(app.ytmusic_page_cached("MPREb_album", None).is_none(), "only the screens people come back to");
        // another list of the same page is its own entry
        assert!(app.ytmusic_page_cached("FEmusic_liked_playlists", Some("x")).is_none());
        app.ytmusic_clear_cache();
        assert!(app.ytmusic_page_cached("FEmusic_liked_playlists", None).is_none());
    }

    #[test]
    fn signing_in_needs_youtube_music_switched_on_and_signing_out_is_always_possible() {
        let dir = tempfile::tempdir().unwrap();
        let app = open(dir.path());
        assert_eq!(app.ytmusic_account_status(), AccountStatus::default());
        // Switched off: nothing is sent anywhere, even for a well-formed paste.
        assert!(matches!(app.ytmusic_sign_in_text("Cookie: SID=a; SAPISID=b"), Err(Error::Offline)));
        assert!(matches!(app.ytmusic_account(), Err(Error::Offline)));
        // Text that is not cookies is refused before anything is sent.
        on(&app, true);
        assert!(app.ytmusic_sign_in_text("hello there").is_err());
        assert!(app.ytmusic_sign_in_text("Cookie: a=1").is_err());
        assert!(!app.ytmusic_account_status().signed_in);
        app.ytmusic_sign_out();
        assert!(!app.ytmusic_account_status().signed_in);
    }

    #[test]
    fn youtube_music_is_off_by_default_and_needs_both_switches() {
        let d = tempfile::tempdir().unwrap();
        let app = open(d.path());
        assert!(!OnlineSettings::default().ytmusic);
        assert!(matches!(app.ytmusic_search("x", None), Err(Error::Offline)));
        on(&app, false);
        assert!(matches!(app.ytmusic_search("x", None), Err(Error::Offline)), "its own switch is off");
        assert!(matches!(app.ytmusic_page("FEmusic_home", None), Err(Error::Offline)));
        assert!(matches!(app.ytmusic_play(&["dQw4w9WgXcQ".into()], 0), Err(Error::Offline)));
        assert!(app.net.log().is_empty(), "nothing was sent");
        let p = ytmusic_song_path("dQw4w9WgXcQ");
        assert_eq!(app.track_meta(&p).unwrap().title, "YouTube Music song");
        assert!(app.cover(&p).is_none());
        let steps = app.ytmusic_test();
        assert!(!steps[0].ok);
    }

    #[test]
    fn songs_seen_in_lists_show_as_normal_tracks_and_come_back_after_a_restart() {
        let d = tempfile::tempdir().unwrap();
        let p = ytmusic_song_path("dQw4w9WgXcQ");
        {
            let app = open(d.path());
            let mut page = YtPage {
                kind: "album".into(),
                title: "Whenever You Need Somebody".into(),
                artists: vec![YtRef { name: "Rick Astley".into(), id: None }],
                year: Some(1987),
                thumb: "https://lh3.googleusercontent.com/alb".into(),
                sections: vec![YtSection { items: vec![YtItem { kind: "song".into(), id: "dQw4w9WgXcQ".into(), title: "Never Gonna Give You Up".into(), duration_secs: Some(213), ..Default::default() }, YtItem { kind: "album".into(), id: "MPREb_x".into(), title: "skip me".into(), ..Default::default() }], ..Default::default() }],
                ..Default::default()
            };
            app.settle_page(&mut page);
            let it = &page.sections[0].items[0];
            assert_eq!((names(&it.artists).as_str(), it.album.as_ref().map(|a| a.name.as_str()), it.year), ("Rick Astley", Some("Whenever You Need Somebody"), Some(1987)), "an album's rows take the album's details");
            let m = app.track_meta(&p).unwrap();
            assert_eq!((m.title.as_str(), m.artist.as_str(), m.album.as_str(), m.format.as_str(), m.duration_secs, m.year), ("Never Gonna Give You Up", "Rick Astley", "Whenever You Need Somebody", "m4a", 213.0, Some(1987)));
            assert!(m.bit_depth.is_none(), "it is lossy");
            assert_eq!(app.paths_exist(&[p.clone(), PathBuf::from("/no/such.flac")]), vec![true, false]);
            app.flush().unwrap();
        }
        let app = open(d.path());
        assert_eq!(app.track_meta(&p).unwrap().artist, "Rick Astley");
    }

    #[test]
    fn only_real_ids_are_played() {
        let d = tempfile::tempdir().unwrap();
        let app = open(d.path());
        on(&app, true);
        app.ytmusic_play(&["../../etc/passwd".into(), "short".into()], 0).unwrap();
        assert!(app.player.queue_paths().0.is_empty());
    }

    #[test]
    fn picture_tokens_round_trip_and_reject_junk() {
        use crate::util::{ytmusic_cover_path, ytmusic_cover_path_for_url};
        let url = "https://lh3.googleusercontent.com/abc=w60-h60-l90-rj";
        let p = ytmusic_cover_path_for_url(url);
        let token = ytmusic_cover_token(&p).unwrap();
        assert_eq!(ytmusic_cover_url(&token).as_deref(), Some(url));
        assert!(ytmusic_cover_token(&ytmusic_cover_path("dQw4w9WgXcQ")).is_some());
        assert!(ytmusic_cover_token(&ytmusic_cover_path("../x")).is_none());
        assert!(ytmusic_cover_token(&ytmusic_cover_path("u.zz")).is_none());
    }
}
