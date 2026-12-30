//! Songs kept for offline listening.
//!
//! "Keep offline" saves a song that normally streams (from the person's own server, the Internet
//! Archive or YouTube Music) as a file in `offline/` in the data folder. From then on the song plays
//! from that file: no network, instant start, any seek, even with Go online off. Its place in the
//! queue, favourites, playlists and history does not change (it is still the same address).
//!
//! The copy is the file as the source sends it, nothing converted. A size limit (default 2 GiB)
//! stops new downloads when it is full; nothing is deleted on its own. One song is fetched at a time
//! by `offline_work`, which a thread of the app calls every few seconds.

use super::*;
use crate::net::ranged::RangedReader;

const INDEX_FILE: &str = "offline.json";
const DIR_NAME: &str = "offline";
const DEFAULT_CAP_MB: u64 = 2048;
const ERRORS_KEPT: usize = 6;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Item {
    /// The song's queue address (`subsonic://…`, `archive://…`, `ytmusic://…`).
    path: String,
    /// The file in the offline folder.
    file: String,
    size: u64,
    added: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Index {
    #[serde(default = "default_cap")]
    cap_mb: u64,
    #[serde(default)]
    items: Vec<Item>,
}

fn default_cap() -> u64 {
    DEFAULT_CAP_MB
}

impl Default for Index {
    fn default() -> Self {
        Index { cap_mb: DEFAULT_CAP_MB, items: Vec::new() }
    }
}

#[derive(Debug, Default)]
pub(crate) struct OfflineState {
    index: Index,
    queue: VecDeque<String>,
    active: Option<String>,
    errors: VecDeque<OfflineError>,
}

#[derive(Debug, Clone, Serialize)]
pub struct OfflineError {
    pub path: String,
    pub message: String,
}

/// What the screens show.
#[derive(Debug, Clone, Serialize)]
pub struct OfflineStatus {
    /// Every song that has a copy.
    pub kept: Vec<String>,
    pub bytes: u64,
    /// The size limit in MB; 0 means none.
    pub cap_mb: u64,
    /// Waiting to be fetched, in order.
    pub queued: Vec<String>,
    /// Being fetched now.
    pub active: Option<String>,
    /// The latest failures.
    pub errors: Vec<OfflineError>,
}

impl OfflineState {
    pub(super) fn load(data_dir: &Path) -> Self {
        let index: Index = fs::read(data_dir.join(INDEX_FILE)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let dir = data_dir.join(DIR_NAME);
        // Files nothing refers to (a copy cut short by a crash, a removal that failed) are cleared.
        if let Ok(rd) = fs::read_dir(&dir) {
            for e in rd.filter_map(|e| e.ok()) {
                let name = e.file_name().to_string_lossy().to_string();
                if !index.items.iter().any(|i| i.file == name) {
                    let _ = fs::remove_file(e.path());
                }
            }
        }
        let mut index = index;
        index.items.retain(|i| dir.join(&i.file).is_file());
        OfflineState { index, ..Default::default() }
    }

    fn bytes(&self) -> u64 {
        self.index.items.iter().map(|i| i.size).sum()
    }

    fn has(&self, path: &str) -> bool {
        self.index.items.iter().any(|i| i.path == path)
    }

    fn note_error(&mut self, path: &str, message: String) {
        self.errors.push_front(OfflineError { path: path.to_string(), message });
        self.errors.truncate(ERRORS_KEPT);
    }
}

/// A file extension for a song's first bytes, so the copy has a name that says what it is.
fn sniff_extension(head: &[u8], fallback: &str) -> String {
    let ext = if head.starts_with(b"fLaC") {
        "flac"
    } else if head.starts_with(b"OggS") {
        if head.windows(8).any(|w| w == b"OpusHead") { "opus" } else { "ogg" }
    } else if head.starts_with(b"RIFF") {
        "wav"
    } else if head.len() > 12 && &head[4..8] == b"ftyp" {
        "m4a"
    } else if head.starts_with(b"ID3") || (head.len() > 2 && head[0] == 0xFF && head[1] & 0xE0 == 0xE0) {
        "mp3"
    } else if !fallback.is_empty() && fallback.chars().all(|c| c.is_ascii_alphanumeric()) && fallback.len() <= 5 {
        fallback
    } else {
        "audio"
    };
    ext.to_string()
}

impl App {
    fn offline_dir(&self) -> PathBuf {
        self.data_dir.join(DIR_NAME)
    }

    fn offline_save_index(&self, st: &OfflineState) {
        let _ = write_json_atomic(&self.data_dir.join(INDEX_FILE), &st.index);
    }

    fn offline_status_of(st: &OfflineState) -> OfflineStatus {
        OfflineStatus {
            kept: st.index.items.iter().map(|i| i.path.clone()).collect(),
            bytes: st.bytes(),
            cap_mb: st.index.cap_mb,
            queued: st.queue.iter().cloned().collect(),
            active: st.active.clone(),
            errors: st.errors.iter().cloned().collect(),
        }
    }

    pub fn offline_status(&self) -> OfflineStatus {
        Self::offline_status_of(&self.offline.lock())
    }

    /// Queues songs to be kept offline. Only songs that come from a server, the Archive or YouTube
    /// Music qualify; others and ones already kept or waiting are skipped. Returns how many were queued.
    pub fn offline_keep(&self, paths: Vec<String>) -> Result<usize> {
        if !self.net.enabled() {
            return Err(Error::Offline);
        }
        let mut st = self.offline.lock();
        let mut added = 0;
        for p in paths {
            if crate::decode::remote::origin_of(Path::new(&p)).is_none() || st.has(&p) || st.queue.contains(&p) || st.active.as_deref() == Some(p.as_str()) {
                continue;
            }
            st.queue.push_back(p);
            added += 1;
        }
        Ok(added)
    }

    /// Takes the copies away (the songs stay in lists and play by streaming again). Returns how many were removed.
    pub fn offline_remove(&self, paths: Vec<String>) -> usize {
        let mut st = self.offline.lock();
        st.queue.retain(|q| !paths.contains(q));
        let dir = self.offline_dir();
        let mut removed = 0;
        let mut keep = Vec::new();
        for item in std::mem::take(&mut st.index.items) {
            if paths.contains(&item.path) {
                // A file that is playing right now cannot be deleted on Windows; it stays listed.
                if fs::remove_file(dir.join(&item.file)).is_ok() || !dir.join(&item.file).exists() {
                    removed += 1;
                    continue;
                }
                st.note_error(&item.path, "the song is playing from this copy; try again after it".to_string());
            }
            keep.push(item);
        }
        st.index.items = keep;
        self.offline_save_index(&st);
        removed
    }

    pub fn offline_clear(&self) -> usize {
        let all: Vec<String> = self.offline.lock().index.items.iter().map(|i| i.path.clone()).collect();
        self.offline.lock().queue.clear();
        self.offline_remove(all)
    }

    /// The size limit in MB (0 = none).
    pub fn offline_set_cap(&self, cap_mb: u64) {
        let mut st = self.offline.lock();
        st.index.cap_mb = cap_mb;
        self.offline_save_index(&st);
    }

    /// Fetches the next waiting song. Called every few seconds by a thread of its own (it waits on the network).
    pub fn offline_work(&self) {
        let path = {
            let mut st = self.offline.lock();
            if st.active.is_some() || !self.net.enabled() {
                return;
            }
            let Some(p) = st.queue.pop_front() else { return };
            st.active = Some(p.clone());
            p
        };
        let outcome = self.offline_fetch(&path);
        let mut st = self.offline.lock();
        st.active = None;
        match outcome {
            Ok(item) => {
                st.index.items.retain(|i| i.path != item.path);
                st.index.items.push(item);
                self.offline_save_index(&st);
            }
            Err(e) => st.note_error(&path, e.to_string()),
        }
    }

    fn offline_fetch(&self, path: &str) -> Result<Item> {
        let origin = crate::decode::remote::origin_of(Path::new(path)).ok_or(Error::Offline)?;
        let mut reader = RangedReader::open_origin(self.net.clone(), origin.clone())?;
        let (cap_mb, used) = {
            let st = self.offline.lock();
            (st.index.cap_mb, st.bytes())
        };
        if cap_mb > 0 && used + reader.len() > cap_mb * 1024 * 1024 {
            return Err(Error::Other(format!("the offline limit of {cap_mb} MB would be passed; remove some copies or raise the limit in Settings > Online")));
        }
        let ext = sniff_extension(&reader.head(64), &origin.extension());
        let dir = self.offline_dir();
        fs::create_dir_all(&dir)?;
        let file = format!("{}.{ext}", origin.cache_name());
        reader.save_to(&dir.join(&file))?;
        let size = fs::metadata(dir.join(&file)).map(|m| m.len()).unwrap_or(0);
        Ok(Item { path: path.to_string(), file, size, added: now_secs() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::OfflineConfig;
    use crate::net::fakesub;
    use crate::net::ranged::Origin;
    use std::sync::atomic::Ordering;

    fn open(dir: &Path) -> App {
        let cfg = PlayerConfig { device: None, offline: Some(OfflineConfig { sample_rate: 48_000, sink: Arc::new(Mutex::new(Vec::new())), speed: 4.0 }), ..Default::default() };
        App::new(dir, cfg).unwrap().0
    }

    fn with_server(dir: &Path, f: &fakesub::Fake) -> App {
        let app = open(dir);
        app.set_online(OnlineSettings { enabled: true, server: true, ..OnlineSettings::default() });
        app.set_server_settings(&f.base, "me", Some("secret")).unwrap();
        app
    }

    fn frames(d: &mut dyn crate::decode::Decoder) -> usize {
        let mut out = Vec::new();
        while d.read(&mut out).unwrap() {}
        out.len() / d.info().channels
    }

    const S1: &str = "subsonic://s1";

    #[test]
    fn a_kept_song_plays_from_its_file_with_no_network_at_all() {
        let f = fakesub::start(fakesub::wav(2, 44100), true);
        let d = tempfile::tempdir().unwrap();
        let app = with_server(d.path(), &f);
        assert_eq!(app.offline_keep(vec![S1.into(), "/music/local.flac".into(), S1.into()]).unwrap(), 1, "the local file and the repeat are skipped");
        assert_eq!(app.offline_status().queued, vec![S1.to_string()]);
        app.offline_work();
        let st = app.offline_status();
        assert_eq!((st.kept.as_slice(), st.queued.len(), st.active.is_none(), st.errors.len()), ([S1.to_string()].as_slice(), 0, true, 0), "{st:?}");
        assert!(st.bytes > 100_000, "the whole 2 s file was saved: {}", st.bytes);
        let files: Vec<_> = fs::read_dir(d.path().join(DIR_NAME)).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().to_string()).collect();
        assert_eq!(files, vec!["s_s1.wav".to_string()], "named for what it is");

        // Switched off and the server gone quiet: the song still opens, and is the whole song.
        app.set_online(OnlineSettings { enabled: false, ..OnlineSettings::default() });
        let before = f.hits.load(Ordering::Relaxed);
        let mut dec = crate::decode::remote::open_origin(app.net.clone(), Origin::Server("s1".into())).unwrap();
        assert_eq!(frames(dec.as_mut()), 2 * 44100);
        assert_eq!(f.hits.load(Ordering::Relaxed), before, "nothing was asked of the server");
        assert!(matches!(app.offline_keep(vec!["subsonic://s2".into()]), Err(Error::Offline)), "new copies need Go online");
    }

    #[test]
    fn copies_survive_a_restart_and_unlisted_files_are_cleared() {
        let f = fakesub::start(fakesub::wav(2, 44100), true);
        let d = tempfile::tempdir().unwrap();
        {
            let app = with_server(d.path(), &f);
            app.offline_keep(vec![S1.into()]).unwrap();
            app.offline_work();
            app.offline_set_cap(10);
        }
        fs::write(d.path().join(DIR_NAME).join("stray.part"), b"half").unwrap();
        let app = open(d.path());
        let st = app.offline_status();
        assert_eq!((st.kept, st.cap_mb), (vec![S1.to_string()], 10));
        assert!(!d.path().join(DIR_NAME).join("stray.part").exists());
    }

    #[test]
    fn removing_takes_the_file_away_and_the_song_streams_again() {
        let f = fakesub::start(fakesub::wav(2, 44100), true);
        let d = tempfile::tempdir().unwrap();
        let app = with_server(d.path(), &f);
        app.offline_keep(vec![S1.into()]).unwrap();
        app.offline_work();
        assert_eq!(app.offline_remove(vec![S1.into(), "subsonic://nope".into()]), 1);
        assert!(app.offline_status().kept.is_empty());
        assert_eq!(fs::read_dir(d.path().join(DIR_NAME)).unwrap().count(), 0);
        assert!(app.net.offline_file(&Origin::Server("s1".into())).is_none());
        // Clearing with nothing kept is harmless, and waiting songs are dropped too.
        app.offline_keep(vec![S1.into()]).unwrap();
        assert_eq!(app.offline_clear(), 0);
        assert!(app.offline_status().queued.is_empty());
    }

    #[test]
    fn the_size_limit_stops_a_copy_and_says_why() {
        let f = fakesub::start(fakesub::wav(14, 44100), true); // about 2.4 MB
        let d = tempfile::tempdir().unwrap();
        let app = with_server(d.path(), &f);
        app.offline_set_cap(1);
        app.offline_keep(vec![S1.into()]).unwrap();
        app.offline_work();
        let st = app.offline_status();
        assert!(st.kept.is_empty() && st.queued.is_empty());
        assert!(st.errors[0].message.contains("offline limit"), "{:?}", st.errors);
        assert_eq!(fs::read_dir(d.path().join(DIR_NAME)).map(|r| r.count()).unwrap_or(0), 0, "nothing half-written is left");
        app.offline_set_cap(0);
        app.offline_keep(vec![S1.into()]).unwrap();
        app.offline_work();
        assert_eq!(app.offline_status().kept.len(), 1, "no limit lets it through");
    }

    #[test]
    fn a_damaged_copy_is_ignored_and_the_song_streams() {
        let f = fakesub::start(fakesub::wav(2, 44100), true);
        let d = tempfile::tempdir().unwrap();
        let app = with_server(d.path(), &f);
        app.offline_keep(vec![S1.into()]).unwrap();
        app.offline_work();
        fs::write(d.path().join(DIR_NAME).join("s_s1.wav"), b"not audio").unwrap();
        let mut dec = crate::decode::remote::open_origin(app.net.clone(), Origin::Server("s1".into())).unwrap();
        assert_eq!(frames(dec.as_mut()), 2 * 44100);
    }

    #[test]
    fn extensions_come_from_the_first_bytes() {
        assert_eq!(sniff_extension(b"fLaC\0\0", ""), "flac");
        assert_eq!(sniff_extension(b"OggS\0\0\0\0OpusHead", ""), "opus");
        assert_eq!(sniff_extension(b"OggS\0\0\0\0vorbis", ""), "ogg");
        assert_eq!(sniff_extension(b"\0\0\0\x20ftypM4A \0\0", "m4a"), "m4a");
        assert_eq!(sniff_extension(b"ID3\x04", ""), "mp3");
        assert_eq!(sniff_extension(b"??????", "wav"), "wav");
        assert_eq!(sniff_extension(b"??????", "../x"), "audio");
    }
}
