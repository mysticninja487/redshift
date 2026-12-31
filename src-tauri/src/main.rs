//! Redshift's window: a thin layer that exposes `redshift_core::app::App` to the web UI.
//!
//! Every command here is a one-line call into the core, which is where the behaviour (and the
//! tests) live. Nothing in this file decides anything about playback, the library or settings.
//!
//! How the UI hears about things:
//! - event `player-event`: a [`PlayerEvent`] (track changed, queue changed, ended, error, device)
//! - event `scan-progress`: a [`ScanProgress`] while a library scan runs
//! - commands `player_state` and `viz_frame` are polled by the UI (position, meters, visualisers)
//! - cover art is an image URL: `cover://localhost/<encodeURIComponent(audio file path)>`
//!   (on Windows: `http://cover.localhost/<...>`); load it with `crossOrigin="anonymous"` to read pixels

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod media;

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use redshift_core::app::{App, CustomPreset, EqSettings, OnlineLyrics, OnlineSettings, PlayStat, Settings, SongInfo, TraySettings};
use redshift_core::net::{updates::UpdateInfo, RequestRecord};
use redshift_core::dsp::eq::{BAND_COUNT, BAND_FREQS, PRESETS};
use redshift_core::dsp::spectrum::{SpectrumConfig, VizFrame};
use redshift_core::engine::output::{list_output_devices, DeviceInfo};
use redshift_core::engine::{PlayerConfig, PlayerState, QueueView, Rate, ReplayGainMode};
use redshift_core::library::{Album, Artist, ScanReport};
use redshift_core::lyrics::Lyrics;
use redshift_core::meta::TrackMeta;
use redshift_core::fonts::FontEntry;
use redshift_core::history::Heard;
use redshift_core::insights::{Mix, Report, Streak};
use redshift_core::playlists::{ImportReport, Playlist, PlaylistId, PlaylistSummary, RelinkReport};
use redshift_core::queue::{EntryId, RepeatMode};
use redshift_core::util::percent_decode;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, DragDropEvent, Emitter, Manager, RunEvent, State, WebviewUrl, WebviewWindowBuilder, WindowEvent};

struct AppState(Arc<App>);

type CmdResult<T> = Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

// ---- transport and queue ----

#[tauri::command(async)]
fn set_queue(state: State<AppState>, paths: Vec<PathBuf>, start: usize, autoplay: bool) {
    state.0.play_queue(paths, start, autoplay);
}
// The transport commands are plain (not async) commands on purpose: each one only drops a message on the player's queue, and
// they have to arrive in the order the buttons were pressed. Async commands run on a thread pool, where two quick presses
// (Previous, Previous) can swap places.
#[tauri::command]
fn play_entry(state: State<AppState>, id: EntryId) {
    state.0.player.play_entry(id);
}
#[tauri::command]
fn pause(state: State<AppState>) {
    state.0.player.pause();
}
#[tauri::command]
fn resume(state: State<AppState>) {
    state.0.player.resume();
}
#[tauri::command]
fn toggle_pause(state: State<AppState>) {
    state.0.player.toggle_pause();
}
#[tauri::command]
fn stop(state: State<AppState>) {
    state.0.player.stop();
}
#[tauri::command]
fn next(state: State<AppState>) {
    state.0.player.next();
}
#[tauri::command]
fn previous(state: State<AppState>) {
    state.0.player.previous();
}
#[tauri::command]
fn seek(state: State<AppState>, secs: f64) {
    state.0.player.seek(secs);
}
#[tauri::command(async)]
fn queue_append(state: State<AppState>, paths: Vec<PathBuf>) {
    state.0.player.append(paths);
    state.0.ytmusic_prefetch_ahead();
}
#[tauri::command(async)]
fn queue_play_next(state: State<AppState>, paths: Vec<PathBuf>) {
    state.0.player.play_next(paths);
}
#[tauri::command(async)]
fn queue_remove(state: State<AppState>, id: EntryId) {
    state.0.player.remove(id);
}
#[tauri::command(async)]
fn queue_move(state: State<AppState>, from: usize, to: usize) {
    state.0.player.move_entry(from, to);
}
#[tauri::command(async)]
fn queue_clear(state: State<AppState>) {
    state.0.player.clear_queue();
}
#[tauri::command(async)]
fn player_state(state: State<AppState>) -> PlayerState {
    state.0.player.state()
}
#[tauri::command(async)]
fn queue_view(state: State<AppState>) -> QueueView {
    state.0.player.queue()
}

// ---- sound settings (saved) ----

#[tauri::command(async)]
fn get_settings(state: State<AppState>) -> Settings {
    state.0.settings()
}
#[tauri::command(async)]
fn set_volume(state: State<AppState>, volume: f32) {
    state.0.set_volume(volume);
}
#[tauri::command(async)]
fn set_muted(state: State<AppState>, muted: bool) {
    state.0.set_muted(muted);
}
#[tauri::command(async)]
fn set_shuffle(state: State<AppState>, on: bool) {
    state.0.set_shuffle(on);
}
#[tauri::command(async)]
fn set_repeat(state: State<AppState>, mode: RepeatMode) {
    state.0.set_repeat(mode);
}
#[tauri::command(async)]
fn set_crossfade_secs(state: State<AppState>, secs: f32) {
    state.0.set_crossfade_secs(secs);
}
/// Play speed (0.5 to 2), extra pitch in semitones (-12 to 12), and whether speed leaves the pitch alone.
#[tauri::command(async)]
fn set_rate(state: State<AppState>, speed: f32, pitch_semitones: f32, keep_pitch: bool) {
    state.0.set_rate(Rate { speed, pitch_semitones, keep_pitch });
}
#[tauri::command(async)]
fn set_exclusive(state: State<AppState>, on: bool) {
    state.0.set_exclusive(on);
}
#[tauri::command(async)]
fn set_bit_perfect(state: State<AppState>, on: bool) {
    state.0.set_bit_perfect(on);
}
#[tauri::command(async)]
fn set_replaygain(state: State<AppState>, mode: ReplayGainMode, preamp_db: f32) {
    state.0.set_replaygain(mode, preamp_db);
}
#[tauri::command(async)]
fn output_devices() -> Vec<DeviceInfo> {
    list_output_devices()
}
#[tauri::command(async)]
fn set_output_device(state: State<AppState>, id: Option<String>) {
    state.0.set_device(id);
}

// ---- equaliser ----

#[derive(serde::Serialize)]
struct EqInfo {
    settings: EqSettings,
    band_freqs_hz: [f32; BAND_COUNT],
    presets: Vec<(&'static str, [f32; BAND_COUNT])>,
    /// Presets the person saved, in the order they were saved.
    custom_presets: Vec<CustomPreset>,
}

#[tauri::command(async)]
fn eq_info(state: State<AppState>) -> EqInfo {
    let settings = state.0.settings();
    EqInfo { settings: settings.eq, band_freqs_hz: BAND_FREQS, presets: PRESETS.to_vec(), custom_presets: settings.custom_eq_presets }
}
#[tauri::command(async)]
fn set_eq_enabled(state: State<AppState>, on: bool) {
    state.0.set_eq_enabled(on);
}
#[tauri::command(async)]
fn set_eq_preamp_db(state: State<AppState>, db: f32) {
    state.0.set_eq_preamp_db(db);
}
#[tauri::command(async)]
fn set_eq_band_db(state: State<AppState>, band: usize, db: f32) {
    state.0.set_eq_band_db(band, db);
}
#[tauri::command(async)]
fn set_eq_gains_db(state: State<AppState>, gains: [f32; BAND_COUNT]) {
    state.0.set_eq_gains_db(gains);
}
#[tauri::command(async)]
fn apply_eq_preset(state: State<AppState>, name: String) -> bool {
    state.0.apply_eq_preset(&name)
}
#[tauri::command(async)]
fn save_eq_preset(state: State<AppState>, name: String) -> CmdResult<String> {
    state.0.save_eq_preset(&name).map_err(err)
}
#[tauri::command(async)]
fn delete_eq_preset(state: State<AppState>, name: String) -> bool {
    state.0.delete_eq_preset(&name)
}
#[tauri::command(async)]
fn eq_curve(state: State<AppState>, points: usize) -> Vec<[f32; 2]> {
    state.0.eq_curve(points)
}

// ---- visualisation ----

#[tauri::command(async)]
fn viz_frame(state: State<AppState>) -> VizFrame {
    state.0.player.viz()
}
#[tauri::command(async)]
fn configure_viz(state: State<AppState>, config: SpectrumConfig) {
    state.0.configure_viz(config);
}

// ---- the UI's own saved state (theme, layout, customisation) ----

#[tauri::command(async)]
fn ui_state(state: State<AppState>) -> serde_json::Value {
    state.0.ui_state()
}
#[tauri::command(async)]
fn set_ui_state(app: AppHandle, state: State<AppState>, value: serde_json::Value) -> CmdResult<()> {
    state.0.set_ui_state(value.clone()).map_err(err)?;
    // The main and mini windows each keep their own copy of the settings; this lets the other one catch up.
    let _ = app.emit("ui-state-changed", value);
    Ok(())
}

// ---- library ----

#[tauri::command(async)]
fn library_folders(state: State<AppState>) -> Vec<PathBuf> {
    state.0.library_folders()
}
#[tauri::command(async)]
fn add_library_folder(state: State<AppState>, folder: PathBuf) -> CmdResult<bool> {
    state.0.add_library_folder(&folder).map_err(err)
}
#[tauri::command(async)]
fn remove_library_folder(state: State<AppState>, folder: PathBuf) -> CmdResult<bool> {
    state.0.remove_library_folder(&folder).map_err(err)
}

/// Rescans the library folders on a worker thread, sending `scan-progress` events (at most about
/// twenty a second) until it finishes.
#[tauri::command]
async fn scan_library(app: tauri::AppHandle, state: State<'_, AppState>) -> CmdResult<ScanReport> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut last = Instant::now().checked_sub(Duration::from_secs(1)).unwrap_or_else(Instant::now);
        core.scan_library(&mut |p| {
            if p.done >= p.total || last.elapsed() >= Duration::from_millis(50) {
                last = Instant::now();
                let _ = app.emit("scan-progress", &p);
            }
        })
    })
    .await
    .map_err(err)?
    .map_err(err)
}
#[tauri::command(async)]
fn is_scanning(state: State<AppState>) -> bool {
    state.0.is_scanning()
}
#[tauri::command(async)]
fn library_tracks(state: State<AppState>) -> Vec<TrackMeta> {
    state.0.tracks()
}
#[tauri::command(async)]
fn search_library(state: State<AppState>, query: String) -> Vec<TrackMeta> {
    state.0.search(&query)
}
#[tauri::command(async)]
fn library_albums(state: State<AppState>) -> Vec<Album> {
    state.0.albums()
}
#[tauri::command(async)]
fn library_artists(state: State<AppState>) -> Vec<Artist> {
    state.0.artists()
}
#[tauri::command(async)]
fn recently_added(state: State<AppState>, limit: usize) -> Vec<TrackMeta> {
    state.0.recently_added(limit)
}
#[tauri::command(async)]
fn track_meta(state: State<AppState>, path: PathBuf) -> CmdResult<TrackMeta> {
    state.0.track_meta(&path).map_err(err)
}
/// The track's loudness outline, for waveform seek bars. Decodes the file on a worker thread the
/// first time; later calls for the same file are instant.
#[tauri::command]
async fn waveform(state: State<'_, AppState>, path: PathBuf, buckets: usize) -> CmdResult<redshift_core::waveform::Overview> {
    let core = state.0.clone();
    let overview = tauri::async_runtime::spawn_blocking(move || core.waveform(&path, buckets)).await.map_err(err)?.map_err(err)?;
    Ok((*overview).clone())
}
#[tauri::command(async)]
fn lyrics(state: State<AppState>, path: PathBuf) -> Option<Lyrics> {
    state.0.lyrics(&path)
}

// ---- tag editor ----

#[tauri::command(async)]
fn tag_form(state: State<AppState>, path: PathBuf) -> CmdResult<redshift_core::tags::TagForm> {
    state.0.tag_form(&path).map_err(err)
}
/// Saves tags, cover art and embedded lyrics. Tells every window afterwards so lists, the
/// now-playing view and the mini player pick the change up.
#[tauri::command]
async fn write_tags(app: AppHandle, state: State<'_, AppState>, path: PathBuf, edit: redshift_core::tags::TagEdit) -> CmdResult<TrackMeta> {
    let core = state.0.clone();
    let p = path.clone();
    let meta = tauri::async_runtime::spawn_blocking(move || core.write_tags(&p, &edit)).await.map_err(err)?.map_err(err)?;
    let _ = app.emit("tags-changed", &path);
    Ok(meta)
}
#[tauri::command(async)]
fn save_lyrics_file(state: State<AppState>, path: PathBuf, text: String, synced: bool) -> CmdResult<PathBuf> {
    state.0.save_lyrics_file(&path, &text, synced).map_err(err)
}
// ---- skins (looks) as files ----

const LOOK_FILE_MAX: u64 = 256 * 1024;
fn is_json(path: &std::path::Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("json"))
}
/// Saves a skin file. Only `.json` files, and only a small amount of text.
#[tauri::command(async)]
fn write_look_file(path: PathBuf, text: String) -> CmdResult<()> {
    if !is_json(&path) || text.len() as u64 > LOOK_FILE_MAX {
        return Err("a skin file is a small .json file".into());
    }
    std::fs::write(&path, text).map_err(err)
}
/// Reads a skin file. Refuses anything that isn't a small `.json` file.
#[tauri::command(async)]
fn read_look_file(path: PathBuf) -> CmdResult<String> {
    if !is_json(&path) {
        return Err("not a .json file".into());
    }
    if std::fs::metadata(&path).map_err(err)?.len() > LOOK_FILE_MAX {
        return Err("that file is too large to be a skin".into());
    }
    std::fs::read_to_string(&path).map_err(err)
}
/// A picture file, shrunk, as raw bytes (not JSON) so the editor can show it before saving.
#[tauri::command(async)]
fn image_preview(path: PathBuf) -> CmdResult<tauri::ipc::Response> {
    let c = redshift_core::tags::preview_image(&path, 640).map_err(err)?;
    Ok(tauri::ipc::Response::new(c.data))
}

// ---- playlists ----

#[tauri::command(async)]
fn playlists(state: State<AppState>) -> Vec<PlaylistSummary> {
    state.0.playlists()
}
#[tauri::command(async)]
fn playlist(state: State<AppState>, id: PlaylistId) -> Option<Playlist> {
    state.0.playlist(id)
}
#[tauri::command(async)]
fn create_playlist(state: State<AppState>, name: String, tracks: Vec<PathBuf>) -> CmdResult<PlaylistId> {
    state.0.create_playlist(&name, tracks).map_err(err)
}
#[tauri::command(async)]
fn rename_playlist(state: State<AppState>, id: PlaylistId, name: String) -> CmdResult<()> {
    state.0.rename_playlist(id, &name).map_err(err)
}
#[tauri::command(async)]
fn delete_playlist(state: State<AppState>, id: PlaylistId) -> CmdResult<()> {
    state.0.delete_playlist(id).map_err(err)
}
#[tauri::command(async)]
fn move_playlist(state: State<AppState>, id: PlaylistId, to: usize) -> CmdResult<()> {
    state.0.move_playlist(id, to).map_err(err)
}
#[tauri::command(async)]
fn add_to_playlist(state: State<AppState>, id: PlaylistId, tracks: Vec<PathBuf>, position: Option<usize>) -> CmdResult<()> {
    state.0.add_to_playlist(id, &tracks, position).map_err(err)
}
#[tauri::command(async)]
fn remove_from_playlist(state: State<AppState>, id: PlaylistId, positions: Vec<usize>) -> CmdResult<usize> {
    state.0.remove_from_playlist(id, &positions).map_err(err)
}
#[tauri::command(async)]
fn playlist_membership(state: State<AppState>, paths: Vec<PathBuf>) -> Vec<redshift_core::playlists::Membership> {
    state.0.playlist_membership(&paths)
}
#[tauri::command(async)]
fn remove_songs_from_playlist(state: State<AppState>, id: PlaylistId, paths: Vec<PathBuf>) -> CmdResult<usize> {
    state.0.remove_songs_from_playlist(id, &paths).map_err(err)
}
#[tauri::command(async)]
fn move_in_playlist(state: State<AppState>, id: PlaylistId, from: usize, to: usize) -> CmdResult<()> {
    state.0.move_in_playlist(id, from, to).map_err(err)
}
#[tauri::command]
async fn import_m3u(state: State<'_, AppState>, file: PathBuf) -> CmdResult<ImportReport> {
    // Matching entries against the library touches the disk, so keep it off the UI thread.
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.import_m3u(&file)).await.map_err(err)?.map_err(err)
}
#[tauri::command]
async fn playlist_import_preview(state: State<'_, AppState>, input: String) -> CmdResult<redshift_core::playlist_import::Preview> {
    // May fetch a web page and then match against the library: never on the UI thread.
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.playlist_import_preview(&input)).await.map_err(err)?.map_err(err)
}
#[tauri::command]
async fn relink_playlist(state: State<'_, AppState>, id: PlaylistId) -> CmdResult<RelinkReport> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.relink_playlist(id)).await.map_err(err)?.map_err(err)
}
#[tauri::command]
async fn paths_exist(state: State<'_, AppState>, paths: Vec<PathBuf>) -> CmdResult<Vec<bool>> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.paths_exist(&paths)).await.map_err(err)
}
#[tauri::command(async)]
fn export_m3u(state: State<AppState>, id: PlaylistId, dest: PathBuf) -> CmdResult<()> {
    state.0.export_m3u(id, &dest).map_err(err)
}
#[tauri::command(async)]
fn play_playlist(state: State<AppState>, id: PlaylistId, start: usize) -> CmdResult<()> {
    state.0.play_playlist(id, start).map_err(err)
}

// ---- favourites and play history ----

#[tauri::command(async)]
fn favourite_paths(state: State<AppState>) -> Vec<PathBuf> {
    state.0.favourite_paths()
}
#[tauri::command(async)]
fn favourites(state: State<AppState>) -> Vec<TrackMeta> {
    state.0.favourites()
}
#[tauri::command(async)]
fn set_favourite(app: AppHandle, state: State<AppState>, paths: Vec<PathBuf>, on: bool) -> usize {
    let n = state.0.set_favourite(&paths, on);
    // Both the main window and the mini player show hearts, so tell them both.
    let _ = app.emit("favourites-changed", n);
    // A heart on a YouTube Music song is a like on the account too (when signed in and kept in sync),
    // done in the background so the heart answers at once; a failure is told to the page.
    let songs: Vec<PathBuf> = paths.into_iter().filter(|p| redshift_core::util::ytmusic_song_id(p).is_some()).collect();
    if !songs.is_empty() {
        let core = state.0.clone();
        let handle = app.clone();
        std::thread::spawn(move || {
            for p in songs {
                if let Err(e) = core.ytmusic_like(&p, on) {
                    let _ = handle.emit_to("main", "ytm-like-failed", err(e));
                    break;
                }
            }
        });
    }
    n
}
// ---- listening history, stats and mixes ----

/// How much was heard in each `[from, to)` range (seconds since the epoch).
#[tauri::command(async)]
fn listening_totals(state: State<AppState>, ranges: Vec<(u64, u64)>) -> Vec<Heard> {
    state.0.listening_totals(&ranges)
}
#[tauri::command(async)]
fn listening_report(state: State<AppState>, from: u64, to: u64, tz_offset_min: i32) -> Report {
    state.0.listening_report(from, to, tz_offset_min)
}
#[tauri::command(async)]
fn listening_streak(state: State<AppState>, tz_offset_min: i32) -> Streak {
    state.0.listening_streak(tz_offset_min)
}
#[tauri::command(async)]
fn mixes(state: State<AppState>) -> Vec<Mix> {
    state.0.mixes()
}
#[tauri::command(async)]
fn clear_history(state: State<AppState>) -> CmdResult<()> {
    state.0.clear_history().map_err(err)
}
#[tauri::command]
fn set_count_percent(state: State<AppState>, percent: u8) {
    state.0.set_count_percent(percent);
}
#[tauri::command]
fn set_record_history(state: State<AppState>, on: bool) {
    state.0.set_record_history(on);
}
#[tauri::command(async)]
fn history_exclusions(state: State<AppState>) -> Vec<redshift_core::app::ExclusionView> {
    state.0.exclusions()
}
#[tauri::command(async)]
fn set_history_exclusion(state: State<AppState>, rules: Vec<redshift_core::exclude::Rule>, on: bool) -> CmdResult<Vec<redshift_core::app::ExclusionView>> {
    state.0.set_excluded(rules, on).map_err(err)
}

#[tauri::command(async)]
fn play_stats(state: State<AppState>) -> Vec<PlayStat> {
    state.0.play_stats()
}
/// What the Help & about page shows about this install.
#[derive(serde::Serialize)]
struct AppInfo {
    version: &'static str,
    data_dir: PathBuf,
    os: &'static str,
}
#[tauri::command]
fn app_info(state: State<AppState>) -> AppInfo {
    AppInfo { version: env!("CARGO_PKG_VERSION"), data_dir: state.0.data_dir().to_path_buf(), os: std::env::consts::OS }
}
/// Opens the folder holding Redshift's own files (library, playlists, settings) in the file manager.
#[tauri::command]
fn open_data_folder(state: State<AppState>) -> CmdResult<()> {
    let dir = state.0.data_dir().to_path_buf();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let opener = if cfg!(windows) { "explorer" } else if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    // Explorer reports failure even when it opened the folder, so only a failure to start counts.
    std::process::Command::new(opener).arg(&dir).spawn().map(|_| ()).map_err(|e| e.to_string())
}

#[tauri::command(async)]
fn song_info(state: State<AppState>, path: PathBuf) -> CmdResult<SongInfo> {
    state.0.song_info(&path).map_err(err)
}
#[tauri::command(async)]
fn reset_play_stats(state: State<AppState>, path: Option<PathBuf>) {
    state.0.reset_play_stats(path.as_deref());
}

// ---- fonts ----

#[tauri::command(async)]
fn fonts(state: State<AppState>) -> Vec<FontEntry> {
    state.0.fonts()
}
#[tauri::command(async)]
fn import_font(state: State<AppState>, path: PathBuf) -> CmdResult<FontEntry> {
    state.0.import_font(&path).map_err(err)
}
#[tauri::command(async)]
fn remove_font(state: State<AppState>, file: String) -> bool {
    state.0.remove_font(&file)
}

// ---- opening files, and the mini player ----

/// Plays what the player was opened with (files, folders or playlists) and tells the UI.
fn open_files(app: &AppHandle, inputs: &[PathBuf]) {
    let Some(state) = app.try_state::<AppState>() else { return };
    let n = state.0.open_paths(inputs);
    if n > 0 {
        let _ = app.emit("files-opened", n);
    }
}

/// Paths from a command line: everything that isn't a flag, so `Redshift.exe song.flac` and
/// "Open with Redshift" both work.
fn paths_from_args(args: impl IntoIterator<Item = String>) -> Vec<PathBuf> {
    args.into_iter().filter(|a| !a.starts_with('-')).map(PathBuf::from).collect()
}

const MINI_LABEL: &str = "mini";

/// The mini player's two layouts, in logical pixels: the size it opens at and how far it may be
/// resized by its corner. The compact strip stays a strip; the expanded card can grow into a small player.
struct MiniLayout { open: (f64, f64), min: (f64, f64), max: (f64, f64) }
const MINI_COMPACT: MiniLayout = MiniLayout { open: (404.0, 108.0), min: (320.0, 92.0), max: (720.0, 180.0) };
const MINI_EXPANDED: MiniLayout = MiniLayout { open: (720.0, 252.0), min: (520.0, 220.0), max: (1100.0, 700.0) };

fn mini_layout(expanded: bool) -> &'static MiniLayout { if expanded { &MINI_EXPANDED } else { &MINI_COMPACT } }

/// Applies a layout's limits to the mini window and sets its size: `size` if given (kept inside the
/// limits), otherwise the layout's own default.
fn fit_mini(mini: &tauri::WebviewWindow, expanded: bool, size: Option<(f64, f64)>) -> CmdResult<()> {
    let l = mini_layout(expanded);
    let (w, h) = size.unwrap_or(l.open);
    let (w, h) = (w.clamp(l.min.0, l.max.0), h.clamp(l.min.1, l.max.1));
    // Widen the limits first so the new size is never refused by the old ones.
    mini.set_min_size(Some(tauri::LogicalSize::new(l.min.0.min(MINI_COMPACT.min.0), l.min.1.min(MINI_COMPACT.min.1)))).map_err(err)?;
    mini.set_max_size(Some(tauri::LogicalSize::new(l.max.0.max(MINI_EXPANDED.max.0), l.max.1.max(MINI_EXPANDED.max.1)))).map_err(err)?;
    mini.set_size(tauri::LogicalSize::new(w, h)).map_err(err)?;
    mini.set_min_size(Some(tauri::LogicalSize::new(l.min.0, l.min.1))).map_err(err)?;
    mini.set_max_size(Some(tauri::LogicalSize::new(l.max.0, l.max.1))).map_err(err)?;
    Ok(())
}

/// Switches the mini player between its compact and expanded layout, at `width` by `height` (what the
/// person last chose for that layout) or the default size.
#[tauri::command(async)]
fn mini_size(app: AppHandle, expanded: bool, width: Option<f64>, height: Option<f64>) -> CmdResult<()> {
    if let Some(mini) = app.get_webview_window(MINI_LABEL) {
        fit_mini(&mini, expanded, width.zip(height))?;
    }
    Ok(())
}

/// Keeps the mini player above other windows, or lets it sit among them.
#[tauri::command(async)]
fn mini_on_top(app: AppHandle, on: bool) -> CmdResult<()> {
    if let Some(mini) = app.get_webview_window(MINI_LABEL) {
        mini.set_always_on_top(on).map_err(err)?;
    }
    Ok(())
}

/// Whether the mini player starts above other windows: the saved setting, on unless switched off.
fn mini_starts_on_top(app: &AppHandle) -> bool {
    app.try_state::<AppState>().and_then(|s| s.0.ui_state().pointer("/mini/onTop").and_then(serde_json::Value::as_bool)).unwrap_or(true)
}

/// Opens the small player, tucking the main window away (or closes it and brings the main window
/// back). Returns whether the mini player is now showing.
#[tauri::command(async)]
fn toggle_mini_player(app: AppHandle) -> CmdResult<bool> {
    if let Some(mini) = app.get_webview_window(MINI_LABEL) {
        let _ = mini.close();
        show_main_window(&app);
        return Ok(false);
    }
    let mini = WebviewWindowBuilder::new(&app, MINI_LABEL, WebviewUrl::App("index.html?mini=1".into()))
        .title("Redshift mini player")
        .inner_size(MINI_COMPACT.open.0, MINI_COMPACT.open.1)
        .min_inner_size(MINI_COMPACT.min.0, MINI_COMPACT.min.1)
        .max_inner_size(MINI_COMPACT.max.0, MINI_COMPACT.max.1)
        .resizable(true)
        .maximizable(false)
        .decorations(false)
        // Transparent and shadowless: the page draws its own rounded card, so the system adds no border.
        .transparent(true)
        .shadow(false)
        .always_on_top(mini_starts_on_top(&app))
        .build()
        .map_err(err)?;
    let _ = mini.set_focus();
    if let Some(main) = app.get_webview_window("main") {
        let _ = main.minimize();
        sync_main_sleep(&app);
    }
    Ok(true)
}

// ---- tray ----

const TRAY_ID: &str = "redshift";

fn show_main_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        sync_main_sleep(app);
    }
}

// ---- sleeping while out of sight ----

static MAIN_ASLEEP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// When the main window can't be seen (hidden to the tray, or minimised) the page behind it has nothing
/// to draw: tell it, and have the system browser engine suspend it, as Edge does for a background tab.
/// Audio is played by the Rust side and carries on. Called whenever the window may have changed.
fn sync_main_sleep(app: &AppHandle) {
    use std::sync::atomic::Ordering;
    let Some(w) = app.get_webview_window("main") else { return };
    let asleep = !w.is_visible().unwrap_or(true) || w.is_minimized().unwrap_or(false);
    if MAIN_ASLEEP.swap(asleep, Ordering::SeqCst) == asleep {
        return;
    }
    if asleep {
        let _ = app.emit_to("main", "host-visible", false);
        webview_sleep(&w, true);
    } else {
        webview_sleep(&w, false);
        let _ = app.emit_to("main", "host-visible", true);
    }
}

#[cfg(windows)]
fn webview_sleep(window: &tauri::WebviewWindow, asleep: bool) {
    use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2_3;
    use webview2_com::TrySuspendCompletedHandler;
    use windows_core::Interface;
    let _ = window.with_webview(move |wv| unsafe {
        let controller = wv.controller();
        let core3 = controller.CoreWebView2().ok().and_then(|c| c.cast::<ICoreWebView2_3>().ok());
        if asleep {
            let _ = controller.SetIsVisible(false);
            if let Some(c) = core3 {
                let _ = c.TrySuspend(&TrySuspendCompletedHandler::create(Box::new(|_, _| Ok(()))));
            }
        } else {
            if let Some(c) = core3 {
                let _ = c.Resume();
            }
            let _ = controller.SetIsVisible(true);
        }
    });
}

#[cfg(not(windows))]
fn webview_sleep(_window: &tauri::WebviewWindow, _asleep: bool) {}

/// Adds or removes the tray icon so it's there exactly when one of the tray options is on.
fn sync_tray(app: &AppHandle, tray: TraySettings) -> tauri::Result<()> {
    let wanted = tray.minimize_to_tray || tray.close_to_tray;
    if !wanted {
        let _ = app.remove_tray_by_id(TRAY_ID);
        return Ok(());
    }
    if app.tray_by_id(TRAY_ID).is_some() {
        return Ok(());
    }
    let menu = Menu::with_items(
        app,
        &[
            &MenuItem::with_id(app, "show", "Show Redshift", true, None::<&str>)?,
            &PredefinedMenuItem::separator(app)?,
            &MenuItem::with_id(app, "toggle", "Play / Pause", true, None::<&str>)?,
            &MenuItem::with_id(app, "next", "Next", true, None::<&str>)?,
            &MenuItem::with_id(app, "previous", "Previous", true, None::<&str>)?,
            &PredefinedMenuItem::separator(app)?,
            &MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?,
        ],
    )?;
    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip("Redshift")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| {
            let Some(state) = app.try_state::<AppState>() else { return };
            match event.id().as_ref() {
                "show" => show_main_window(app),
                "toggle" => state.0.player.toggle_pause(),
                "next" => state.0.player.next(),
                "previous" => state.0.player.previous(),
                "quit" => app.exit(0),
                _ => {}
            }
        })
        .on_tray_icon_event(|icon, event| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                show_main_window(icon.app_handle());
            }
        });
    // The tray has its own picture: the mark with room around it. The big app icon, shrunk to 16-32 px,
    // looked cramped there. 64x64 raw RGBA (no PNG decoder needed); Windows scales it to the tray size.
    builder = builder.icon(tauri::image::Image::new(include_bytes!("../icons/tray-64.rgba"), 64, 64));
    builder.build(app)?;
    Ok(())
}

/// Stops the music after that many minutes, or at the end of the song with no minutes given.
#[tauri::command]
fn set_sleep_timer(state: State<AppState>, minutes: Option<u32>) -> redshift_core::app::SleepStatus {
    state.0.set_sleep_timer(minutes);
    state.0.sleep_status()
}
#[tauri::command]
fn cancel_sleep_timer(state: State<AppState>) {
    state.0.cancel_sleep_timer();
}
#[tauri::command]
fn sleep_status(state: State<AppState>) -> redshift_core::app::SleepStatus {
    state.0.sleep_status()
}
#[tauri::command]
fn set_watch_folders(state: State<AppState>, on: bool) {
    state.0.set_watch_folders(on);
}
#[tauri::command]
fn set_queue_options(state: State<AppState>, no_duplicates: bool, keep_shuffle: bool, shuffle_whole_queue: bool) {
    state.0.set_queue_options(no_duplicates, keep_shuffle, shuffle_whole_queue);
}
// ---- online ----

/// Changes the online switches (the main one, lyrics, automatic lyrics, update check).
#[tauri::command]
fn set_online(state: State<AppState>, online: OnlineSettings) {
    state.0.set_online(online);
}
/// Searches the radio station directory (online features and the radio switch must be on).
#[tauri::command]
async fn radio_search(state: State<'_, AppState>, query: redshift_core::net::radiobrowser::Query) -> CmdResult<Vec<redshift_core::radio::Station>> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.radio_search(&query)).await.map_err(err)?.map_err(err)
}
// ---- your own server (Navidrome / Subsonic) ----

#[tauri::command]
fn server_settings(state: State<AppState>) -> redshift_core::app::ServerSettings {
    state.0.server_settings()
}
/// Saves the server's address and login. A password of `null` keeps the saved one.
#[tauri::command]
fn set_server_settings(state: State<AppState>, url: String, user: String, password: Option<String>) -> CmdResult<()> {
    state.0.set_server_settings(&url, &user, password.as_deref()).map_err(err)
}
#[tauri::command]
async fn server_test(state: State<'_, AppState>) -> CmdResult<redshift_core::net::subsonic::ServerStatus> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.server_test()).await.map_err(err)?.map_err(err)
}
#[tauri::command]
async fn server_albums(state: State<'_, AppState>, kind: String, offset: usize, size: usize) -> CmdResult<Vec<redshift_core::net::subsonic::ServerAlbum>> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.server_albums(&kind, offset, size)).await.map_err(err)?.map_err(err)
}
#[tauri::command]
async fn server_artists(state: State<'_, AppState>) -> CmdResult<Vec<redshift_core::net::subsonic::ServerArtist>> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.server_artists()).await.map_err(err)?.map_err(err)
}
#[tauri::command]
async fn server_artist(state: State<'_, AppState>, id: String) -> CmdResult<redshift_core::app::ServerArtistView> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.server_artist(&id)).await.map_err(err)?.map_err(err)
}
#[tauri::command]
async fn server_album(state: State<'_, AppState>, id: String) -> CmdResult<redshift_core::app::ServerAlbumView> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.server_album(&id)).await.map_err(err)?.map_err(err)
}
#[tauri::command]
async fn server_playlists(state: State<'_, AppState>) -> CmdResult<Vec<redshift_core::net::subsonic::ServerPlaylist>> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.server_playlists()).await.map_err(err)?.map_err(err)
}
#[tauri::command]
async fn server_playlist(state: State<'_, AppState>, id: String) -> CmdResult<redshift_core::app::ServerPlaylistView> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.server_playlist(&id)).await.map_err(err)?.map_err(err)
}
#[tauri::command]
async fn archive_search(state: State<'_, AppState>, query: redshift_core::net::archive::ArchiveQuery) -> CmdResult<redshift_core::net::archive::ArchiveSearch> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.archive_search(&query)).await.map_err(err)?.map_err(err)
}
#[tauri::command]
fn archive_cached(state: State<AppState>, query: redshift_core::net::archive::ArchiveQuery) -> Option<redshift_core::net::archive::ArchiveSearch> {
    state.0.archive_cached(&query)
}
#[tauri::command]
async fn archive_item(state: State<'_, AppState>, identifier: String, lossless_only: bool) -> CmdResult<redshift_core::net::archive::ArchiveItem> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.archive_item(&identifier, lossless_only)).await.map_err(err)?.map_err(err)
}
#[tauri::command]
fn archive_play(state: State<AppState>, paths: Vec<String>, start: usize) -> CmdResult<()> {
    state.0.archive_play(&paths, start).map_err(err)
}
#[tauri::command]
async fn ytmusic_search(state: State<'_, AppState>, query: String, filter: Option<String>) -> CmdResult<redshift_core::net::ytm_parse::YtPage> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.ytmusic_search(&query, filter.as_deref())).await.map_err(err)?.map_err(err)
}
#[tauri::command]
async fn ytmusic_page(state: State<'_, AppState>, id: String, params: Option<String>) -> CmdResult<redshift_core::net::ytm_parse::YtPage> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.ytmusic_page(&id, params.as_deref())).await.map_err(err)?.map_err(err)
}
#[tauri::command]
async fn ytmusic_more(state: State<'_, AppState>, token: String) -> CmdResult<(Vec<redshift_core::net::ytm_parse::YtSection>, Option<String>)> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.ytmusic_more(&token)).await.map_err(err)?.map_err(err)
}
#[tauri::command]
async fn ytmusic_watch(state: State<'_, AppState>, video_id: Option<String>, playlist_id: Option<String>, radio: bool) -> CmdResult<redshift_core::net::ytmusic::WatchQueue> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.ytmusic_watch(video_id.as_deref(), playlist_id.as_deref(), radio)).await.map_err(err)?.map_err(err)
}
#[tauri::command]
async fn ytmusic_page_songs(state: State<'_, AppState>, id: String, params: Option<String>) -> CmdResult<Vec<redshift_core::net::ytm_parse::YtItem>> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.ytmusic_page_songs(&id, params.as_deref())).await.map_err(err)?.map_err(err)
}
#[tauri::command(async)]
fn ytmusic_hint(state: State<AppState>, id: String) {
    state.0.ytmusic_hint(&id);
}
#[tauri::command]
fn ytmusic_play(state: State<AppState>, ids: Vec<String>, start: usize) -> CmdResult<()> {
    state.0.ytmusic_play(&ids, start).map_err(err)
}
#[tauri::command]
async fn ytmusic_tools(state: State<'_, AppState>) -> CmdResult<redshift_core::net::ytdlp::ToolStatus> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.ytmusic_tools()).await.map_err(err)
}
#[tauri::command]
fn ytmusic_install(state: State<AppState>) -> CmdResult<()> {
    state.0.ytmusic_install().map_err(err)
}
#[tauri::command]
fn ytmusic_install_state(state: State<AppState>) -> redshift_core::app::InstallState {
    state.0.ytmusic_install_state()
}
#[tauri::command]
async fn ytmusic_test(state: State<'_, AppState>) -> CmdResult<Vec<redshift_core::app::TestStep>> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.ytmusic_test()).await.map_err(err)
}
#[tauri::command]
async fn ytmusic_probe(state: State<'_, AppState>) -> CmdResult<Vec<redshift_core::app::TestStep>> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.ytmusic_probe()).await.map_err(err)?.map_err(err)
}
#[tauri::command]
async fn ytmusic_save_diagnostic(state: State<'_, AppState>) -> CmdResult<String> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.ytmusic_save_diagnostic()).await.map_err(err)?.map(|p| p.to_string_lossy().into_owned()).map_err(err)
}
// ---- YouTube Music account ------------------------------------------------------------------
//
// Signing in happens on Google's own page in a window of its own. That window is not one of the
// app's windows: it has no access to Redshift's commands (the capability file lists only "main"
// and "mini"), it keeps its cookies in a folder of its own, and it is closed and wiped as soon as
// the session has been read. Redshift never sees a password; it reads the cookies the page set,
// checks that YouTube Music accepts them, and keeps them sealed by Windows (see net::ytauth).

const SIGNIN_LABEL: &str = "ytm-signin";
const SIGNIN_URL: &str = "https://accounts.google.com/ServiceLogin?service=youtube&hl=en&passive=false&continue=https%3A%2F%2Fmusic.youtube.com%2F";
const SIGNIN_HOME: &str = "https://music.youtube.com/";

fn signin_profile(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app.path().app_data_dir().map_err(err)?.join("ytm-signin-profile"))
}

/// Removes the sign-in window's own cookie folder. The window may still be letting go of it, so it retries.
fn wipe_signin_profile(dir: PathBuf) {
    std::thread::spawn(move || {
        for _ in 0..10 {
            if !dir.exists() || std::fs::remove_dir_all(&dir).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(700));
        }
    });
}

fn signin_event(app: &AppHandle, state: &str, detail: serde_json::Value) {
    let _ = app.emit_to("main", "ytm-signin", serde_json::json!({ "state": state, "detail": detail }));
}

/// Opens the sign-in window and watches it. The result arrives as a `ytm-signin` event:
/// `ok` (with the account), `error` (with a message) or `closed` (the person closed the window).
#[tauri::command]
async fn ytm_sign_in_open(app: AppHandle, state: State<'_, AppState>) -> CmdResult<()> {
    let core = state.0.clone();
    if !core.online().enabled || !core.online().ytmusic {
        return Err("Turn on YouTube Music in Settings > Online first.".into());
    }
    if let Some(w) = app.get_webview_window(SIGNIN_LABEL) {
        let _ = w.set_focus();
        return Ok(());
    }
    let profile = signin_profile(&app)?;
    let _ = std::fs::remove_dir_all(&profile);
    let url: tauri::Url = SIGNIN_URL.parse().map_err(err)?;
    let mut builder = WebviewWindowBuilder::new(&app, SIGNIN_LABEL, WebviewUrl::External(url))
        .title("Sign in to YouTube Music")
        .inner_size(500.0, 720.0)
        .min_inner_size(420.0, 560.0)
        .data_directory(profile.clone());
    if let Some(main) = app.get_webview_window("main") {
        builder = builder.parent(&main).map_err(err)?;
    }
    let win = builder.build().map_err(err)?;
    let _ = win.set_focus();
    let handle = app.clone();
    // Reading cookies from the window has to happen off the main thread and off any event handler
    // (on Windows it waits for the window's own thread), hence a plain thread of its own.
    std::thread::spawn(move || {
        let home: tauri::Url = SIGNIN_HOME.parse().expect("constant address");
        let started = Instant::now();
        let mut tries = 0u32;
        loop {
            std::thread::sleep(Duration::from_millis(1500));
            let Some(win) = handle.get_webview_window(SIGNIN_LABEL) else {
                signin_event(&handle, "closed", serde_json::Value::Null);
                break;
            };
            if started.elapsed() > Duration::from_secs(20 * 60) {
                let _ = win.close();
                signin_event(&handle, "error", "The sign-in took too long, so it was closed. Try again.".into());
                break;
            }
            // Only look once the page is back on YouTube Music: that is when Google is done with the person.
            let on_music = win.url().map(|u| u.host_str() == Some("music.youtube.com")).unwrap_or(false);
            if !on_music {
                continue;
            }
            let Ok(cookies) = win.cookies_for_url(home.clone()) else { continue };
            let pairs: Vec<(String, String)> = cookies.iter().map(|c| (c.name().to_string(), c.value().to_string())).collect();
            let Ok(auth) = redshift_core::net::ytauth::YtAuth::from_window_cookies(pairs) else { continue };
            if !auth.looks_signed_in() {
                continue;
            }
            tries += 1;
            match core.ytmusic_sign_in(auth) {
                Ok(account) => {
                    let _ = win.close();
                    wipe_signin_profile(signin_profile(&handle).unwrap_or_default());
                    signin_event(&handle, "ok", serde_json::to_value(account).unwrap_or_default());
                    break;
                }
                // The cookies can arrive a moment before the session is complete: try a few times before giving up.
                Err(_) if tries < 4 => continue,
                Err(e) => {
                    let _ = win.close();
                    wipe_signin_profile(signin_profile(&handle).unwrap_or_default());
                    signin_event(&handle, "error", err(e).into());
                    break;
                }
            }
        }
    });
    Ok(())
}

/// Closes the sign-in window if it is open.
#[tauri::command]
fn ytm_sign_in_cancel(app: AppHandle) {
    if let Some(w) = app.get_webview_window(SIGNIN_LABEL) {
        let _ = w.close();
    }
}

#[tauri::command]
fn ytm_account_status(state: State<AppState>) -> redshift_core::app::AccountStatus {
    state.0.ytmusic_account_status()
}

/// Asks YouTube Music who is signed in (shows whether the saved session still works).
#[tauri::command]
async fn ytm_account(state: State<'_, AppState>) -> CmdResult<redshift_core::net::ytauth::YtAccount> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.ytmusic_account()).await.map_err(err)?.map_err(err)
}

/// The fallback: cookies pasted by hand.
#[tauri::command]
async fn ytm_sign_in_cookies(state: State<'_, AppState>, text: String) -> CmdResult<redshift_core::net::ytauth::YtAccount> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.ytmusic_sign_in_text(&text)).await.map_err(err)?.map_err(err)
}

// ---- YouTube Music account changes (see net::ytwrite) ----

/// Tells the windows a sync finished (the page shows "synced just now"), and that hearts changed if they did.
fn announce_sync(app: &AppHandle, r: &redshift_core::app::SyncReport) {
    if r.added + r.removed > 0 {
        let _ = app.emit("favourites-changed", r.added + r.removed);
    }
    let _ = app.emit("ytm-synced", r);
}
/// The last copy of Home, Explore or a Library page, shown while the fresh one loads.
#[tauri::command(async)]
fn ytmusic_page_cached(state: State<AppState>, id: String, params: Option<String>) -> Option<redshift_core::app::CachedPage> {
    state.0.ytmusic_page_cached(&id, params.as_deref())
}
/// "Sync now": compares the account's liked songs with the hearts here (both ways).
#[tauri::command]
async fn ytm_sync(app: AppHandle, state: State<'_, AppState>) -> CmdResult<redshift_core::app::SyncReport> {
    let core = state.0.clone();
    let r = tauri::async_runtime::spawn_blocking(move || core.ytmusic_sync()).await.map_err(err)?.map_err(err)?;
    announce_sync(&app, &r);
    Ok(r)
}
// ---- scrobbling (ListenBrainz, Last.fm) ----

#[tauri::command(async)]
fn scrobble_status(state: State<AppState>) -> redshift_core::app::ScrobbleStatus {
    state.0.scrobble_status()
}
#[tauri::command]
async fn scrobble_connect_listenbrainz(state: State<'_, AppState>, token: String) -> CmdResult<redshift_core::app::ScrobbleStatus> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.scrobble_connect_listenbrainz(&token)).await.map_err(err)?.map_err(err)
}
#[tauri::command]
async fn scrobble_connect_lastfm(state: State<'_, AppState>, key: String, secret: String, user: String, password: String) -> CmdResult<redshift_core::app::ScrobbleStatus> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.scrobble_connect_lastfm(&key, &secret, &user, &password)).await.map_err(err)?.map_err(err)
}
#[tauri::command(async)]
fn offline_status(state: State<AppState>) -> redshift_core::app::OfflineStatus {
    state.0.offline_status()
}
#[tauri::command(async)]
fn offline_keep(state: State<AppState>, paths: Vec<String>) -> CmdResult<usize> {
    state.0.offline_keep(paths).map_err(err)
}
#[tauri::command(async)]
fn offline_remove(state: State<AppState>, paths: Vec<String>) -> usize {
    state.0.offline_remove(paths)
}
#[tauri::command(async)]
fn offline_clear(state: State<AppState>) -> usize {
    state.0.offline_clear()
}
#[tauri::command(async)]
fn offline_set_cap(state: State<AppState>, cap_mb: u64) -> redshift_core::app::OfflineStatus {
    state.0.offline_set_cap(cap_mb);
    state.0.offline_status()
}
#[tauri::command(async)]
fn scrobble_set_enabled(state: State<AppState>, service: String, on: bool) -> redshift_core::app::ScrobbleStatus {
    state.0.scrobble_set_enabled(&service, on)
}
#[tauri::command(async)]
fn scrobble_disconnect(state: State<AppState>, service: String) -> redshift_core::app::ScrobbleStatus {
    state.0.scrobble_disconnect(&service)
}
#[tauri::command]
async fn scrobble_send_now(state: State<'_, AppState>) -> CmdResult<redshift_core::app::ScrobbleStatus> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.scrobble_send_now()).await.map_err(err)
}
#[tauri::command]
async fn ytm_save(state: State<'_, AppState>, playlist_id: String, save: bool) -> CmdResult<()> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.ytmusic_save(&playlist_id, save)).await.map_err(err)?.map_err(err)
}
#[tauri::command]
async fn ytm_create_playlist(state: State<'_, AppState>, title: String, description: String, privacy: String, paths: Vec<PathBuf>) -> CmdResult<String> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.ytmusic_create_playlist(&title, &description, &privacy, &paths)).await.map_err(err)?.map_err(err)
}
#[tauri::command]
async fn ytm_delete_playlist(state: State<'_, AppState>, playlist_id: String) -> CmdResult<()> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.ytmusic_delete_playlist(&playlist_id)).await.map_err(err)?.map_err(err)
}
#[tauri::command]
async fn ytm_rename_playlist(state: State<'_, AppState>, playlist_id: String, title: String, description: Option<String>) -> CmdResult<()> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.ytmusic_rename_playlist(&playlist_id, &title, description.as_deref())).await.map_err(err)?.map_err(err)
}
#[tauri::command]
async fn ytm_playlist_add(state: State<'_, AppState>, playlist_id: String, paths: Vec<PathBuf>) -> CmdResult<usize> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.ytmusic_playlist_add(&playlist_id, &paths)).await.map_err(err)?.map_err(err)
}
#[tauri::command]
async fn ytm_playlist_remove(state: State<'_, AppState>, playlist_id: String, songs: Vec<(String, String)>) -> CmdResult<()> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.ytmusic_playlist_remove(&playlist_id, &songs)).await.map_err(err)?.map_err(err)
}
#[tauri::command]
async fn ytm_follow(state: State<'_, AppState>, channel_id: String, follow: bool) -> CmdResult<()> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.ytmusic_follow(&channel_id, follow)).await.map_err(err)?.map_err(err)
}
#[tauri::command]
fn ytm_sign_out(app: AppHandle, state: State<AppState>) {
    state.0.ytmusic_sign_out();
    if let Some(w) = app.get_webview_window(SIGNIN_LABEL) {
        let _ = w.close();
    }
    if let Ok(dir) = signin_profile(&app) {
        wipe_signin_profile(dir);
    }
}
#[tauri::command]
fn ytmusic_clear_cache(state: State<AppState>) {
    state.0.ytmusic_clear_cache()
}
#[tauri::command]
async fn server_search(state: State<'_, AppState>, query: String) -> CmdResult<redshift_core::net::subsonic::ServerSearch> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.server_search(&query)).await.map_err(err)?.map_err(err)
}
#[tauri::command]
fn radio_favourites(state: State<AppState>) -> Vec<redshift_core::radio::Station> {
    state.0.radio_favourites()
}
#[tauri::command]
fn radio_recent(state: State<AppState>) -> Vec<redshift_core::radio::Station> {
    state.0.radio_recent()
}
#[tauri::command]
fn radio_set_favourite(state: State<AppState>, station: redshift_core::radio::Station, on: bool) -> CmdResult<()> {
    state.0.radio_set_favourite(&station, on).map_err(err)
}
#[tauri::command]
fn radio_station_from_url(state: State<AppState>, url: String) -> CmdResult<redshift_core::radio::Station> {
    state.0.radio_station_from_url(&url).map_err(err)
}
#[tauri::command]
fn radio_play(state: State<AppState>, station: redshift_core::radio::Station) -> CmdResult<()> {
    state.0.radio_play(&station).map_err(err)
}
/// Turns Discord rich presence on or off and sets what it shows.
#[tauri::command]
fn set_presence(state: State<AppState>, presence: redshift_core::presence::PresenceSettings) {
    state.0.set_presence(presence);
}

/// Whether the Discord profile line is connected, waiting for Discord, or off.
#[tauri::command]
fn presence_status(state: State<AppState>) -> redshift_core::presence::PresenceStatus {
    state.0.presence_status()
}

/// The Discord card as it would look under `presence` (the song playing, or a sample): `[card, sample]`.
#[tauri::command]
fn presence_preview(state: State<AppState>, presence: redshift_core::presence::PresenceSettings, paused: bool) -> (redshift_core::presence::Card, bool) {
    state.0.presence_preview(&presence, paused)
}

/// Looks for lyrics online. `None` when nothing was found; an error says why a lookup could not be made
/// (online features off, no connection, the service being down).
#[tauri::command]
async fn online_lyrics(state: State<'_, AppState>, path: PathBuf, provider: Option<redshift_core::app::LyricsProvider>) -> CmdResult<Option<OnlineLyrics>> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.online_lyrics(&path, provider)).await.map_err(err)?.map_err(err)
}
#[tauri::command]
async fn check_updates(state: State<'_, AppState>, force: bool) -> CmdResult<UpdateInfo> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || core.check_updates(force)).await.map_err(err)?.map_err(err)
}
/// Progress of an update download, sent to the page as `update-progress`.
#[derive(serde::Serialize, Clone)]
struct UpdateProgress {
    done: u64,
    total: Option<u64>,
}
/// Downloads the update file chosen by `check_updates` (only from this project's releases) and
/// returns where it was saved. The page is told how far it got.
#[tauri::command]
async fn download_update(app: AppHandle, state: State<'_, AppState>, asset: redshift_core::net::updates::UpdateAsset) -> CmdResult<PathBuf> {
    let core = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut last = std::time::Instant::now() - std::time::Duration::from_secs(1);
        core.download_update(&asset, &mut |done, total| {
            // a few times a second is plenty for a progress bar
            if last.elapsed() >= std::time::Duration::from_millis(150) || total == Some(done) {
                last = std::time::Instant::now();
                let _ = app.emit("update-progress", UpdateProgress { done, total });
            }
        })
    })
    .await
    .map_err(err)?
    .map_err(err)
}
/// Starts `program` a couple of seconds from now, from a helper that outlives this process, so the
/// installer or the new copy does not meet a still-running Redshift (the single-instance guard would
/// otherwise hand it over to the old one).
fn start_after_exit(program: &std::path::Path, args: &str) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let line = format!("ping -n 3 127.0.0.1 >nul & start \"\" \"{}\" {}", program.display(), args);
        // raw: the line has its own quotes, which the usual argument escaping would turn into \" (cmd does not read that)
        std::process::Command::new("cmd").raw_arg(format!("/S /C \"{line}\"")).creation_flags(0x0800_0000).spawn().map(|_| ())
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new(program).args(args.split_whitespace()).spawn().map(|_| ())
    }
}
/// Installs a downloaded update and restarts: the installer is run for an installed copy, and the
/// new program replaces the old one (which is kept aside until the next start) for a bare `.exe`.
/// Only a file that `download_update` saved can be run.
#[tauri::command]
fn install_update(app: AppHandle, state: State<AppState>, path: PathBuf, kind: String) -> CmdResult<()> {
    let file = state.0.downloaded_update(&path).map_err(err)?;
    if kind == "installer" {
        start_after_exit(&file, "/UPDATE").map_err(|e| e.to_string())?;
    } else {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mut old = exe.clone().into_os_string();
        old.push(".old");
        let old = PathBuf::from(old);
        let _ = std::fs::remove_file(&old);
        // a running program can be renamed on Windows, just not overwritten
        std::fs::rename(&exe, &old).map_err(|e| format!("could not move the running program aside: {e}"))?;
        if let Err(e) = std::fs::copy(&file, &exe) {
            let _ = std::fs::remove_file(&exe);
            let _ = std::fs::rename(&old, &exe);
            return Err(format!("could not put the new program in place: {e}"));
        }
        if let Err(e) = start_after_exit(&exe, "") {
            let _ = std::fs::remove_file(&exe);
            let _ = std::fs::rename(&old, &exe);
            return Err(e.to_string());
        }
    }
    let handle = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        handle.exit(0);
    });
    Ok(())
}
/// What Redshift has sent over the network lately, newest first, plus how much is kept on disk.
#[derive(serde::Serialize)]
struct NetReport {
    log: Vec<RequestRecord>,
    cached_items: usize,
    cached_bytes: u64,
}
#[tauri::command]
fn net_report(state: State<AppState>) -> NetReport {
    let (cached_items, cached_bytes) = state.0.net_cache_stats();
    NetReport { log: state.0.net_log(), cached_items, cached_bytes }
}
#[tauri::command]
fn clear_net_data(state: State<AppState>) -> usize {
    state.0.clear_net_log();
    state.0.clear_net_cache()
}
/// Opens one of the project's own pages, or the BetterLyrics site it credits, in the default browser.
/// Anything else is refused.
#[tauri::command]
fn open_project_page(url: String) -> CmdResult<()> {
    let ours = url.starts_with("https://github.com/mysticninja487/redshift") || url == "https://better-lyrics.boidu.dev" || url.starts_with("https://better-lyrics.boidu.dev/")
        // An Internet Archive item page (to credit the source) and the licence text an item names.
        || url.starts_with("https://archive.org/details/")
        // Where a person gets their own scrobbling token or API key.
        || url == "https://listenbrainz.org/settings/"
        || url == "https://www.last.fm/api/account/create"
        || url.starts_with("https://creativecommons.org/licenses/")
        || url.starts_with("https://creativecommons.org/publicdomain/");
    if !ours || url.chars().any(|c| c.is_whitespace() || c == '"' || c == '^' || c == '`') {
        return Err("that address cannot be opened from here".into());
    }
    let opener = if cfg!(windows) { "explorer" } else if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    std::process::Command::new(opener).arg(&url).spawn().map(|_| ()).map_err(|e| e.to_string())
}
#[tauri::command]
fn set_notify_on_track(state: State<AppState>, on: bool) {
    state.0.set_notify_on_track(on);
}
/// Whether Windows starts Redshift when you sign in. Read from the system each time, since it can also be
/// changed outside the app (Task Manager > Startup).
#[tauri::command]
fn launch_on_startup(app: AppHandle) -> bool {
    use tauri_plugin_autostart::ManagerExt;
    app.autolaunch().is_enabled().unwrap_or(false)
}
#[tauri::command]
fn set_launch_on_startup(app: AppHandle, on: bool) -> CmdResult<bool> {
    use tauri_plugin_autostart::ManagerExt;
    let launcher = app.autolaunch();
    if on { launcher.enable() } else { launcher.disable() }.map_err(err)?;
    Ok(launcher.is_enabled().unwrap_or(on))
}

/// A notification for the song that just started, when the player is out of sight: no Redshift window
/// is focused (it is minimised, in the tray, behind another app, or you are in the mini player's shadow).
/// Waits a moment so a song that was only just started has begun playing; a queue restored paused at
/// launch stays quiet that way.
fn notify_track(app: AppHandle, core: Arc<App>) {
    use tauri_plugin_notification::NotificationExt;
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(250));
        if !core.notify_on_track() || core.player.status() != redshift_core::engine::Status::Playing {
            return;
        }
        if app.webview_windows().values().any(|w| w.is_focused().unwrap_or(false)) {
            return;
        }
        let Some(current) = core.player.queue().current else { return };
        let Ok(meta) = core.track_meta(&current.path) else { return };
        let who = [meta.artist.as_str(), meta.album.as_str()].into_iter().filter(|s| !s.is_empty() && !s.starts_with("Unknown ")).collect::<Vec<_>>().join(" \u{2014} ");
        let _ = app.notification().builder().title(&meta.title).body(who).show();
    });
}

#[tauri::command]
fn set_restore_session(state: State<AppState>, on: bool) {
    state.0.set_restore_session(on);
}
#[tauri::command]
fn set_tray(app: AppHandle, state: State<AppState>, minimize_to_tray: bool, close_to_tray: bool) -> CmdResult<()> {
    let tray = TraySettings { minimize_to_tray, close_to_tray };
    state.0.set_tray(tray);
    sync_tray(&app, tray).map_err(err)
}

/// Serves cover art for `cover://localhost/<percent-encoded audio file path>`. `?s=<pixels>` asks for a
/// copy no bigger than that (lists and grids use it; the full picture is only for the big views).
fn serve_cover(app: &tauri::AppHandle, uri_path: &str, query: Option<&str>) -> tauri::http::Response<Cow<'static, [u8]>> {
    let path = percent_decode(uri_path.trim_start_matches('/'));
    let size = query
        .and_then(|q| q.split('&').find_map(|kv| kv.strip_prefix("s=")))
        .and_then(|v| v.parse::<u32>().ok())
        .map(|px| px.clamp(16, 2048));
    let cover = app.try_state::<AppState>().and_then(|s| match size {
        Some(px) => s.0.cover_sized(Path::new(&path), px),
        None => s.0.cover(Path::new(&path)),
    });
    match cover {
        Some(c) => tauri::http::Response::builder()
            .header("Content-Type", c.mime.clone())
            .header("Cache-Control", "max-age=3600")
            // The UI reads cover pixels (to theme itself from the artwork), which a canvas only
            // allows for images served with CORS enabled.
            .header("Access-Control-Allow-Origin", "*")
            .body(Cow::Owned(c.data.clone())),
        None => tauri::http::Response::builder().status(404).body(Cow::Borrowed(&[][..])),
    }
    .expect("static headers are valid")
}

/// Serves imported fonts for `font://localhost/<file name>`.
fn serve_font(app: &tauri::AppHandle, uri_path: &str) -> tauri::http::Response<Cow<'static, [u8]>> {
    let file = percent_decode(uri_path.trim_start_matches('/'));
    match app.try_state::<AppState>().and_then(|s| s.0.font_bytes(&file)) {
        Some((bytes, mime)) => tauri::http::Response::builder()
            .header("Content-Type", mime)
            .header("Cache-Control", "max-age=3600")
            .header("Access-Control-Allow-Origin", "*")
            .body(Cow::Owned(bytes)),
        None => tauri::http::Response::builder().status(404).body(Cow::Borrowed(&[][..])),
    }
    .expect("static headers are valid")
}

/// Answers cover and font requests on a few worker threads. Opening the library asks for dozens of
/// covers at once; a thread per request would flood the machine (and the disk) every time.
///
/// Pictures that come over the network (a server's, the Internet Archive's) have their own, larger
/// pool: each one can take a second or more, and they must not make the library's own covers wait
/// behind them (nor the other way round).
fn run_off_thread(remote: bool, job: impl FnOnce() + Send + 'static) {
    type Job = Box<dyn FnOnce() + Send>;
    static LOCAL: OnceLock<Sender<Job>> = OnceLock::new();
    static REMOTE: OnceLock<Sender<Job>> = OnceLock::new();
    fn pool(cell: &'static OnceLock<Sender<Job>>, name: &'static str, workers: usize) -> &'static Sender<Job> {
        cell.get_or_init(|| {
            let (tx, rx) = channel::<Job>();
            let rx: Arc<Mutex<Receiver<Job>>> = Arc::new(Mutex::new(rx));
            for n in 0..workers {
                let rx = rx.clone();
                let _ = std::thread::Builder::new().name(format!("{name}-{n}")).spawn(move || loop {
                    // Hold the lock only while waiting for the next job, never while running one.
                    let next = rx.lock().map(|r| r.recv());
                    match next {
                        Ok(Ok(job)) => { let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job)); }
                        _ => break,
                    }
                });
            }
            tx
        })
    }
    let tx = if remote { pool(&REMOTE, "redshift-remote-cover", 8) } else { pool(&LOCAL, "redshift-protocol", 4) };
    let _ = tx.send(Box::new(job));
}

/// Whether a cover request is for a picture that has to come over the network.
fn is_remote_cover(uri_path: &str) -> bool {
    let p = percent_decode(uri_path.trim_start_matches('/')).to_ascii_lowercase();
    ["archive://", "archive-cover://", "subsonic://", "subsonic-cover://", "ytmusic://", "ytmusic-cover://"].iter().any(|prefix| p.starts_with(prefix))
}

fn main() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, None::<Vec<&str>>))
        // These answer on a worker thread: reading a cover means parsing a whole audio file's tags,
        // which would otherwise freeze the window while it happens.
        .register_asynchronous_uri_scheme_protocol("cover", |ctx, request, responder| {
            let (app, path, query) = (ctx.app_handle().clone(), request.uri().path().to_string(), request.uri().query().map(str::to_string));
            let remote = is_remote_cover(&path);
            run_off_thread(remote, move || responder.respond(serve_cover(&app, &path, query.as_deref())));
        })
        .register_asynchronous_uri_scheme_protocol("font", |ctx, request, responder| {
            let (app, path) = (ctx.app_handle().clone(), request.uri().path().to_string());
            run_off_thread(false, move || responder.respond(serve_font(&app, &path)));
        })
        .plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            // A second launch ("Open with Redshift", a double-click) hands its files to this one.
            open_files(app, &paths_from_args(argv.into_iter().skip(1)));
            show_main_window(app);
        }))
        .on_window_event(|window, event| {
            if window.label() != "main" {
                return;
            }
            let app = window.app_handle();
            // Files dropped on the window play; the UI shows a hint while they hover.
            if let WindowEvent::DragDrop(drag) = event {
                match drag {
                    DragDropEvent::Enter { .. } => { let _ = app.emit("drop-hover", true); }
                    DragDropEvent::Leave => { let _ = app.emit("drop-hover", false); }
                    DragDropEvent::Drop { paths, .. } => {
                        let _ = app.emit("drop-hover", false);
                        open_files(app, paths);
                    }
                    _ => {}
                }
                return;
            }
            let Some(state) = app.try_state::<AppState>() else { return };
            let tray = state.0.settings().tray;
            match event {
                WindowEvent::CloseRequested { api, .. } if tray.close_to_tray => {
                    api.prevent_close();
                    let _ = window.hide();
                    sync_main_sleep(app);
                }
                WindowEvent::CloseRequested { .. } => {
                    // Quitting for real: don't leave the mini player running on its own.
                    if let Some(mini) = app.get_webview_window(MINI_LABEL) {
                        let _ = mini.close();
                    }
                }
                WindowEvent::Resized(_) if tray.minimize_to_tray && window.is_minimized().unwrap_or(false) && app.get_webview_window(MINI_LABEL).is_none() => {
                    let _ = window.hide();
                    sync_main_sleep(app);
                }
                WindowEvent::Focused(true) => {
                    sync_main_sleep(app);
                    // Back from the website, maybe: look at the account's likes if the last look was a while ago.
                    let (core, handle) = (state.0.clone(), app.clone());
                    if core.ytmusic_sync_due_after(45) {
                        let _ = std::thread::Builder::new().name("ytm-sync-focus".into()).spawn(move || {
                            if let Ok(r) = core.ytmusic_sync() {
                                announce_sync(&handle, &r);
                            }
                        });
                    }
                }
                WindowEvent::Resized(_) | WindowEvent::Focused(_) => sync_main_sleep(app),
                _ => {}
            }
        })
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            let (core, events) = App::new(data_dir, PlayerConfig::default())?;
            let core = Arc::new(core);
            // Back to where you left off (paused), unless that is switched off or you started it
            // with files, which replace the queue a moment later.
            core.restore_session();
            // leftovers of an earlier update (the downloaded file, the replaced program)
            core.clean_update_leftovers();

            // Player events go to the UI as they happen.
            let handle = app.handle().clone();
            let notifier = core.clone();
            std::thread::Builder::new().name("player-events".into()).spawn(move || {
                for event in events {
                    let _ = handle.emit("player-event", &event);
                    if let redshift_core::engine::PlayerEvent::Error { message } = &event {
                        notifier.note_player_error(message);
                    }
                    if matches!(event, redshift_core::engine::PlayerEvent::TrackChanged { entry_id: Some(_) }) {
                        // YouTube Music songs next in the queue are looked up now, off the player's thread.
                        notifier.ytmusic_started();
                        notifier.ytmusic_prefetch_ahead();
                    }
                    if matches!(event, redshift_core::engine::PlayerEvent::TrackChanged { entry_id: Some(_) }) && notifier.notify_on_track() {
                        notify_track(handle.clone(), notifier.clone());
                    }
                }
            })?;
            // Settings changed by sliders are written in batches rather than once per mouse move.
            let saver = core.clone();
            std::thread::Builder::new().name("settings-saver".into()).spawn(move || loop {
                std::thread::sleep(Duration::from_secs(2));
                let _ = saver.flush();
            })?;

            // Counting plays needs a regular look at what the player is doing.
            let counter = core.clone();
            // The sleep timer rides on the same thread. It wakes ten times a second only while a
            // timer is running, so the fade is smooth and an idle player isn't kept busy.
            std::thread::Builder::new().name("play-counter".into()).spawn(move || {
                let mut last_poll = std::time::Instant::now();
                loop {
                    let busy = counter.sleep_timer_running();
                    std::thread::sleep(Duration::from_millis(if busy { 100 } else { 500 }));
                    if busy {
                        counter.tick_sleep_timer();
                    }
                    if last_poll.elapsed() >= Duration::from_millis(450) {
                        last_poll = std::time::Instant::now();
                        counter.poll_playback();
                    }
                }
            })?;

            // Discord rich presence: a look every second. It does nothing while the setting is off,
            // and its own thread keeps a slow Discord from holding anything else up.
            let presence = core.clone();
            std::thread::Builder::new().name("discord-presence".into()).spawn(move || loop {
                std::thread::sleep(Duration::from_secs(1));
                presence.presence_tick();
            })?;

            // Notices new, changed and removed songs in the library folders: a quick look every
            // minute, and a scan only when something differs. Quiet: it only tells the window
            // when the library actually changed.
            let watcher = core.clone();
            let watch_handle = app.handle().clone();
            std::thread::Builder::new().name("library-watch".into()).spawn(move || {
                std::thread::sleep(Duration::from_secs(20));
                loop {
                    if let Ok(Some(report)) = watcher.auto_rescan(&mut |_| {}) {
                        if report.added + report.updated + report.removed > 0 {
                            let _ = watch_handle.emit("library-updated", &report);
                        }
                    }
                    std::thread::sleep(Duration::from_secs(60));
                }
            })?;

            // YouTube Music account: likes made on the account since the last look are hearted here (and likes
            // taken back are unhearted). A look every minute decides whether the five minutes are up, so a sign-in
            // or the switch being turned on is noticed within a minute. Quiet unless something changed.
            let ytm_core = core.clone();
            let ytm_handle = app.handle().clone();
            std::thread::Builder::new().name("ytm-sync".into()).spawn(move || {
                std::thread::sleep(Duration::from_secs(15));
                loop {
                    if ytm_core.ytmusic_sync_due() {
                        if let Ok(r) = ytm_core.ytmusic_sync() {
                            announce_sync(&ytm_handle, &r);
                        }
                    }
                    std::thread::sleep(Duration::from_secs(60));
                }
            })?;

            // Scrobbling: sends what is waiting (a song just heard, or what could not be sent before) from a thread of
            // its own, since it waits on the network.
            let scrobble_core = core.clone();
            std::thread::Builder::new().name("scrobble".into()).spawn(move || loop {
                std::thread::sleep(Duration::from_secs(3));
                scrobble_core.scrobble_work();
            })?;

            // Songs kept for offline listening are fetched one at a time on a thread of their own (a song can take a while).
            let offline_core = core.clone();
            std::thread::Builder::new().name("offline".into()).spawn(move || loop {
                std::thread::sleep(Duration::from_secs(2));
                offline_core.offline_work();
            })?;

            let tray = core.settings().tray;
            app.manage(AppState(core.clone()));
            sync_tray(app.handle(), tray)?;
            media::start(app.handle(), core);
            // Started with files ("Open with Redshift", or dragged onto the exe)?
            let opened = paths_from_args(std::env::args().skip(1));
            if !opened.is_empty() {
                open_files(app.handle(), &opened);
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            set_queue, set_queue_options, set_notify_on_track, set_online, radio_search, radio_favourites, radio_recent, radio_set_favourite, radio_station_from_url, radio_play, server_settings, set_server_settings, server_test, server_albums, server_artists, server_artist, server_album, server_playlists, server_playlist, server_search, archive_search, archive_cached, archive_item, archive_play, ytmusic_search, ytmusic_page, ytmusic_more, ytmusic_watch, ytmusic_page_songs, ytmusic_play, ytmusic_hint, ytmusic_tools, ytmusic_install, ytmusic_install_state, ytmusic_test, ytmusic_probe, ytmusic_save_diagnostic, ytmusic_clear_cache, ytm_sign_in_open, ytm_sign_in_cancel, ytm_account_status, ytm_account, ytm_sign_in_cookies, ytm_sign_out, ytm_save, ytm_sync, scrobble_status, scrobble_connect_listenbrainz, scrobble_connect_lastfm, scrobble_set_enabled, scrobble_disconnect, scrobble_send_now, offline_status, offline_keep, offline_remove, offline_clear, offline_set_cap, ytmusic_page_cached, ytm_create_playlist, ytm_delete_playlist, ytm_rename_playlist, ytm_playlist_add, ytm_playlist_remove, ytm_follow, set_presence, presence_status, presence_preview, online_lyrics, check_updates, download_update, install_update, net_report, clear_net_data, open_project_page, launch_on_startup, set_launch_on_startup, set_restore_session, set_watch_folders, set_sleep_timer, cancel_sleep_timer, sleep_status, play_entry, pause, resume, toggle_pause, stop, next, previous, seek,
            queue_append, queue_play_next, queue_remove, queue_move, queue_clear, player_state, queue_view,
            get_settings, set_volume, set_muted, set_shuffle, set_repeat, set_crossfade_secs, set_rate, set_replaygain, set_exclusive, set_bit_perfect,
            output_devices, set_output_device,
            eq_info, set_eq_enabled, set_eq_preamp_db, set_eq_band_db, set_eq_gains_db, apply_eq_preset, eq_curve,
            save_eq_preset, delete_eq_preset, set_tray, toggle_mini_player, mini_size, mini_on_top, favourite_paths, favourites, set_favourite, play_stats,
            listening_totals, listening_report, listening_streak, mixes, clear_history, set_record_history, history_exclusions, set_history_exclusion, set_count_percent,
            reset_play_stats, song_info, app_info, open_data_folder, fonts, import_font, remove_font, relink_playlist, paths_exist,
            viz_frame, configure_viz, ui_state, set_ui_state,
            library_folders, add_library_folder, remove_library_folder, scan_library, is_scanning,
            library_tracks, search_library, library_albums, library_artists, recently_added, track_meta, lyrics, tag_form, write_tags, save_lyrics_file, write_look_file, read_look_file, image_preview, waveform,
            playlists, playlist, create_playlist, rename_playlist, delete_playlist, move_playlist,
            add_to_playlist, remove_from_playlist, playlist_membership, remove_songs_from_playlist, move_in_playlist, import_m3u, playlist_import_preview, export_m3u, play_playlist,
        ])
        .build(tauri::generate_context!())
        .expect("failed to build the Redshift window");

    app.run(|handle, event| {
        if let RunEvent::Exit = event {
            if let Some(state) = handle.try_state::<AppState>() {
                let _ = state.0.save_session(true);
                let _ = state.0.save_history(true);
                let _ = state.0.flush();
            }
        }
    });
}
