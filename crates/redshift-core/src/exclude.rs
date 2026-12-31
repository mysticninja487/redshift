//! What the person has asked not to be counted in their listening history: single songs, or a whole
//! album, artist, genre, folder or playlist.
//!
//! A rule is checked while a song plays (nothing is logged, counted or sent for it) and again when the
//! history is read, so what was recorded before the rule was added is hidden too. Nothing is deleted:
//! taking the rule away brings it back.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::library::write_json_atomic;
use crate::meta::TrackMeta;
use crate::playlists::PlaylistId;
use crate::Result;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Rule {
    Song { path: PathBuf },
    /// A folder and everything inside it.
    Folder { path: PathBuf },
    Artist { name: String },
    /// `artist` is the album artist, which tells two albums with one title apart.
    Album { album: String, artist: String },
    Genre { name: String },
    /// Whatever is in the playlist at the time.
    Playlist { id: PlaylistId },
}

fn low(s: &str) -> String {
    s.trim().to_lowercase()
}

/// A path with `/` between its parts and none at the end, so a folder matches what is inside it on any system.
fn slashed(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_lowercase()
}

impl Rule {
    /// True if both say the same thing (names and Windows paths aren't case sensitive).
    pub fn same(&self, other: &Rule) -> bool {
        match (self, other) {
            (Rule::Song { path: a }, Rule::Song { path: b }) => a == b,
            (Rule::Folder { path: a }, Rule::Folder { path: b }) => slashed(a) == slashed(b),
            (Rule::Artist { name: a }, Rule::Artist { name: b }) | (Rule::Genre { name: a }, Rule::Genre { name: b }) => low(a) == low(b),
            (Rule::Album { album: a, artist: x }, Rule::Album { album: b, artist: y }) => low(a) == low(b) && low(x) == low(y),
            (Rule::Playlist { id: a }, Rule::Playlist { id: b }) => a == b,
            _ => false,
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Db {
    rules: Vec<Rule>,
}

/// The rules, kept in their own file.
pub struct Exclusions {
    path: PathBuf,
    rules: Vec<Rule>,
}

impl Exclusions {
    /// Opens the file, or starts empty if there isn't one. A damaged file is set aside as `.bad`.
    pub fn open(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let mut rules = Vec::new();
        if let Ok(bytes) = std::fs::read(&path) {
            match serde_json::from_slice::<Db>(&bytes) {
                Ok(db) => rules = db.rules,
                Err(_) => {
                    let mut bad = path.as_os_str().to_owned();
                    bad.push(".bad");
                    let _ = std::fs::rename(&path, PathBuf::from(bad));
                }
            }
        }
        Exclusions { path, rules }
    }

    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    /// Adds or removes rules and saves. Adding one twice, or removing one that isn't there, is fine.
    pub fn set(&mut self, rules: Vec<Rule>, on: bool) -> Result<()> {
        for rule in rules {
            self.rules.retain(|r| !r.same(&rule));
            if on {
                self.rules.push(rule);
            }
        }
        write_json_atomic(&self.path, &Db { rules: self.rules.clone() })
    }
}

/// The rules made ready to ask about many songs. `playlist` gives the songs of a playlist.
#[derive(Default)]
pub struct Matcher {
    songs: HashSet<PathBuf>,
    folders: Vec<String>,
    artists: HashSet<String>,
    albums: HashSet<(String, String)>,
    genres: HashSet<String>,
}

impl Matcher {
    pub fn new(rules: &[Rule], playlist: impl Fn(PlaylistId) -> Vec<PathBuf>) -> Self {
        let mut m = Matcher::default();
        for r in rules {
            match r {
                Rule::Song { path } => {
                    m.songs.insert(path.clone());
                }
                // An empty folder would match every song.
                Rule::Folder { path } => m.folders.extend(Some(slashed(path)).filter(|f| !f.is_empty()).map(|f| format!("{f}/"))),
                Rule::Artist { name } => {
                    m.artists.insert(low(name));
                }
                Rule::Album { album, artist } => {
                    m.albums.insert((low(album), low(artist)));
                }
                Rule::Genre { name } => {
                    m.genres.insert(low(name));
                }
                Rule::Playlist { id } => m.songs.extend(playlist(*id)),
            }
        }
        m
    }

    pub fn is_empty(&self) -> bool {
        self.songs.is_empty() && self.folders.is_empty() && self.artists.is_empty() && self.albums.is_empty() && self.genres.is_empty()
    }

    /// Is this song left out? `meta` is what is known of its tags; `genre` stands in for them when the
    /// library no longer has the song.
    pub fn matches(&self, path: &Path, meta: Option<&TrackMeta>, genre: Option<&str>) -> bool {
        if self.songs.contains(path) {
            return true;
        }
        if !self.folders.is_empty() {
            let p = slashed(path);
            if self.folders.iter().any(|f| p.starts_with(f.as_str())) {
                return true;
            }
        }
        if let Some(t) = meta {
            if !self.artists.is_empty() && (self.artists.contains(&low(&t.artist)) || self.artists.contains(&low(&t.album_artist))) {
                return true;
            }
            if !self.albums.is_empty() && self.albums.contains(&(low(&t.album), low(&t.album_artist))) {
                return true;
            }
        }
        if !self.genres.is_empty() {
            if let Some(raw) = meta.map(|t| t.genre.as_str()).or(genre) {
                return crate::genres::split(raw).iter().any(|g| self.genres.contains(&low(g)));
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(path: &str, artist: &str, album_artist: &str, album: &str, genre: &str) -> TrackMeta {
        TrackMeta { path: path.into(), artist: artist.into(), album_artist: album_artist.into(), album: album.into(), genre: genre.into(), ..Default::default() }
    }

    fn matcher(rules: &[Rule]) -> Matcher {
        Matcher::new(rules, |id| if id == 7 { vec![PathBuf::from("/m/in-list.flac")] } else { Vec::new() })
    }

    #[test]
    fn each_kind_of_rule_leaves_out_what_it_says() {
        let t = meta("/m/Noise/a.flac", "Guest", "The Band", "Night", "Rock//Ambient");
        let hit = |r: Rule| matcher(&[r]).matches(&t.path, Some(&t), None);
        assert!(hit(Rule::Song { path: "/m/Noise/a.flac".into() }));
        assert!(!hit(Rule::Song { path: "/m/Noise/b.flac".into() }));
        assert!(hit(Rule::Folder { path: "/m/noise/".into() }));
        assert!(!hit(Rule::Folder { path: "/m/No".into() }), "a folder is not a prefix of another's name");
        assert!(!hit(Rule::Folder { path: "".into() }));
        assert!(hit(Rule::Artist { name: "the band".into() }));
        assert!(hit(Rule::Artist { name: "GUEST".into() }));
        assert!(hit(Rule::Album { album: "night".into(), artist: "the band".into() }));
        assert!(!hit(Rule::Album { album: "night".into(), artist: "someone else".into() }));
        assert!(hit(Rule::Genre { name: "ambient".into() }));
        assert!(!hit(Rule::Genre { name: "jazz".into() }));
        assert!(!hit(Rule::Playlist { id: 7 }));
        assert!(matcher(&[Rule::Playlist { id: 7 }]).matches(Path::new("/m/in-list.flac"), None, None));
        // A song the library has lost keeps the genre the history remembered.
        assert!(matcher(&[Rule::Genre { name: "ambient".into() }]).matches(Path::new("/gone.flac"), None, Some("Ambient")));
    }

    #[test]
    fn rules_are_saved_once_and_can_be_taken_back() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("excluded.json");
        let mut e = Exclusions::open(&file);
        e.set(vec![Rule::Artist { name: "A".into() }, Rule::Artist { name: "a".into() }, Rule::Playlist { id: 3 }], true).unwrap();
        assert_eq!(Exclusions::open(&file).rules().len(), 2);
        e.set(vec![Rule::Artist { name: "A".into() }], false).unwrap();
        assert_eq!(Exclusions::open(&file).rules(), &[Rule::Playlist { id: 3 }]);
    }
}
