// The only file that talks to the Tauri backend. Everything else calls these functions, which
// keeps the rest of the UI testable in a plain browser against dev/mock.js.

const T = () => window.__TAURI__;

/** The controller plugs in here, so a song asked for shows on screen at once (before the backend has opened it). */
export const hooks = { starting: null, restart: null, skip: null };

export const invoke = (cmd, args) => T().core.invoke(cmd, args);
export const listen = (event, cb) => T().event.listen(event, (e) => cb(e.payload));

const isWindows = /Windows/i.test(navigator.userAgent);

// Covers are cached by address, so a track whose artwork was just edited gets a new one.
const coverEdits = new Map();
export function bumpCover(path) { coverEdits.set(path, (coverEdits.get(path) ?? 0) + 1); }

/** URL of a track's cover art (served by the app; 404 if the track has none). Pass `size` (pixels) for a smaller copy. */
export function coverUrl(path, size) {
  if (!path) return null;
  if (window.__REDSHIFT_COVER__) return window.__REDSHIFT_COVER__(path, coverEdits.get(path));
  const enc = encodeURIComponent(path), v = coverEdits.get(path);
  const q = size || v ? `?${[size && `s=${size}`, v && `v=${v}`].filter(Boolean).join('&')}` : '';
  return `${isWindows ? `http://cover.localhost/${enc}` : `cover://localhost/${enc}`}${q}`;
}
/** Sizes for covers shown small: a row or tile, a grid card, and the big now-playing picture. */
export const COVER = { row: 96, card: 320, big: 1400 };

/** URL of an imported font file (served by the app). */
export function fontUrl(file) {
  if (window.__REDSHIFT_FONT__) return window.__REDSHIFT_FONT__(file);
  const enc = encodeURIComponent(file);
  return isWindows ? `http://font.localhost/${enc}` : `font://localhost/${enc}`;
}

export async function pickFolder() {
  const r = await T().dialog.open({ directory: true, multiple: false });
  return typeof r === 'string' ? r : null;
}
export async function pickFile(filters) {
  const r = await T().dialog.open({ multiple: false, filters });
  return typeof r === 'string' ? r : null;
}
export async function pickSave(defaultPath, filters) {
  const r = await T().dialog.save({ defaultPath, filters });
  return typeof r === 'string' ? r : null;
}

export const api = {
  // transport and queue
  setQueue: (paths, start = 0, autoplay = true) => { if (autoplay) hooks.starting?.(paths[start]); return invoke('set_queue', { paths, start, autoplay }); },
  playEntry: (id) => { hooks.starting?.(null, null, id); return invoke('play_entry', { id }); },
  pause: () => invoke('pause'), resume: () => invoke('resume'), togglePause: () => invoke('toggle_pause'), stop: () => invoke('stop'),
  next: () => { hooks.skip?.(1); return invoke('next'); }, previous: () => { hooks.skip?.(-1); return invoke('previous'); }, seek: (secs) => invoke('seek', { secs }),
  queueAppend: (paths) => invoke('queue_append', { paths }), queuePlayNext: (paths) => invoke('queue_play_next', { paths }),
  queueRemove: (id) => invoke('queue_remove', { id }), queueMove: (from, to) => invoke('queue_move', { from, to }),
  queueClear: () => invoke('queue_clear'),
  playerState: () => invoke('player_state'), queueView: () => invoke('queue_view'),
  // sound
  getSettings: () => invoke('get_settings'),
  setVolume: (volume) => invoke('set_volume', { volume }), setMuted: (muted) => invoke('set_muted', { muted }),
  setShuffle: (on) => invoke('set_shuffle', { on }), setRepeat: (mode) => invoke('set_repeat', { mode }),
  setCrossfade: (secs) => invoke('set_crossfade_secs', { secs }),
  setRate: (speed, pitchSemitones, keepPitch) => invoke('set_rate', { speed, pitchSemitones, keepPitch }),
  setReplayGain: (mode, preampDb) => invoke('set_replaygain', { mode, preampDb }),
  radioSearch: (query) => invoke('radio_search', { query }),
  radioFavourites: () => invoke('radio_favourites'),
  radioRecent: () => invoke('radio_recent'),
  radioSetFavourite: (station, on) => invoke('radio_set_favourite', { station, on }),
  radioStationFromUrl: (url) => invoke('radio_station_from_url', { url }),
  radioPlay: (station) => invoke('radio_play', { station }),
  // your own server (Navidrome / Subsonic)
  serverSettings: () => invoke('server_settings'),
  setServerSettings: (url, user, password) => invoke('set_server_settings', { url, user, password }),
  serverTest: () => invoke('server_test'),
  serverAlbums: (kind, offset = 0, size = 60) => invoke('server_albums', { kind, offset, size }),
  serverArtists: () => invoke('server_artists'),
  serverArtist: (id) => invoke('server_artist', { id }),
  serverAlbum: (id) => invoke('server_album', { id }),
  serverPlaylists: () => invoke('server_playlists'),
  serverPlaylist: (id) => invoke('server_playlist', { id }),
  serverSearch: (query) => invoke('server_search', { query }),
  // the Internet Archive
  archiveSearch: (query) => invoke('archive_search', { query }),
  archiveCached: (query) => invoke('archive_cached', { query }),
  archiveItem: (identifier, losslessOnly = true) => invoke('archive_item', { identifier, losslessOnly }),
  archivePlay: (paths, start = 0) => invoke('archive_play', { paths, start }),
  ytmusicSearch: (query, filter = null) => invoke('ytmusic_search', { query, filter }),
  ytmusicPage: (id, params = null) => invoke('ytmusic_page', { id, params }),
  ytmusicMore: (token) => invoke('ytmusic_more', { token }),
  ytmusicWatch: (videoId = null, playlistId = null, radio = false) => invoke('ytmusic_watch', { videoId, playlistId, radio }),
  ytmusicPageSongs: (id, params = null) => invoke('ytmusic_page_songs', { id, params }),
  ytmusicPlay: (ids, start = 0, hint = null) => { if (ids[start]) hooks.starting?.(`ytmusic://${ids[start]}`, hint); return invoke('ytmusic_play', { ids, start }); },
  ytmusicHint: (id) => invoke('ytmusic_hint', { id }),
  ytmusicTools: () => invoke('ytmusic_tools'),
  ytmusicInstall: () => invoke('ytmusic_install'),
  ytmusicInstallState: () => invoke('ytmusic_install_state'),
  ytmusicTest: () => invoke('ytmusic_test'),
  ytmusicProbe: () => invoke('ytmusic_probe'),
  ytmusicSaveDiagnostic: () => invoke('ytmusic_save_diagnostic'),
  ytmusicClearCache: () => invoke('ytmusic_clear_cache'),
  ytmSave: (playlistId, save) => invoke('ytm_save', { playlistId, save }),
  ytmSync: () => invoke('ytm_sync'),
  scrobbleStatus: () => invoke('scrobble_status'),
  scrobbleConnectListenbrainz: (token) => invoke('scrobble_connect_listenbrainz', { token }),
  scrobbleConnectLastfm: (key, secret, user, password) => invoke('scrobble_connect_lastfm', { key, secret, user, password }),
  scrobbleSetEnabled: (service, on) => invoke('scrobble_set_enabled', { service, on }),
  scrobbleDisconnect: (service) => invoke('scrobble_disconnect', { service }),
  scrobbleSendNow: () => invoke('scrobble_send_now'),
  offlineStatus: () => invoke('offline_status'),
  offlineKeep: (paths) => invoke('offline_keep', { paths }),
  offlineRemove: (paths) => invoke('offline_remove', { paths }),
  offlineClear: () => invoke('offline_clear'),
  offlineSetCap: (capMb) => invoke('offline_set_cap', { capMb }),
  ytmusicPageCached: (id, params) => invoke('ytmusic_page_cached', { id, params }),
  ytmCreatePlaylist: (title, description, privacy, paths) => invoke('ytm_create_playlist', { title, description, privacy, paths }),
  ytmDeletePlaylist: (playlistId) => invoke('ytm_delete_playlist', { playlistId }),
  ytmRenamePlaylist: (playlistId, title, description = null) => invoke('ytm_rename_playlist', { playlistId, title, description }),
  ytmPlaylistAdd: (playlistId, paths) => invoke('ytm_playlist_add', { playlistId, paths }),
  ytmPlaylistRemove: (playlistId, songs) => invoke('ytm_playlist_remove', { playlistId, songs }),
  ytmFollow: (channelId, follow) => invoke('ytm_follow', { channelId, follow }),
  ytmAccountStatus: () => invoke('ytm_account_status'),
  ytmAccount: () => invoke('ytm_account'),
  ytmSignInOpen: () => invoke('ytm_sign_in_open'),
  ytmSignInCancel: () => invoke('ytm_sign_in_cancel'),
  ytmSignInCookies: (text) => invoke('ytm_sign_in_cookies', { text }),
  ytmSignOut: () => invoke('ytm_sign_out'),
  setExclusive: (on) => invoke('set_exclusive', { on }),
  setBitPerfect: (on) => invoke('set_bit_perfect', { on }),
  outputDevices: () => invoke('output_devices'), setOutputDevice: (id) => invoke('set_output_device', { id }),
  // eq
  eqInfo: () => invoke('eq_info'), eqEnabled: (on) => invoke('set_eq_enabled', { on }), eqPreamp: (db) => invoke('set_eq_preamp_db', { db }),
  eqBand: (band, db) => invoke('set_eq_band_db', { band, db }), eqGains: (gains) => invoke('set_eq_gains_db', { gains }),
  eqPreset: (name) => invoke('apply_eq_preset', { name }), saveEqPreset: (name) => invoke('save_eq_preset', { name }),
  deleteEqPreset: (name) => invoke('delete_eq_preset', { name }), eqCurve: (points) => invoke('eq_curve', { points }),
  // visualisation
  vizFrame: () => invoke('viz_frame'), configureViz: (config) => invoke('configure_viz', { config }),
  // ui state
  uiState: () => invoke('ui_state'), setUiState: (value) => invoke('set_ui_state', { value }),
  // library
  libraryFolders: () => invoke('library_folders'), addFolder: (folder) => invoke('add_library_folder', { folder }),
  removeFolder: (folder) => invoke('remove_library_folder', { folder }), scanLibrary: () => invoke('scan_library'),
  isScanning: () => invoke('is_scanning'), tracks: () => invoke('library_tracks'), search: (query) => invoke('search_library', { query }),
  albums: () => invoke('library_albums'), artists: () => invoke('library_artists'), recent: (limit = 30) => invoke('recently_added', { limit }),
  trackMeta: (path) => invoke('track_meta', { path }), lyrics: (path) => invoke('lyrics', { path }),
  // tag editor: the form's values, saving (only what changed), a .lrc file, and a picture file shrunk for preview
  tagForm: (path) => invoke('tag_form', { path }), writeTags: (path, edit) => invoke('write_tags', { path, edit }),
  writeLookFile: (path, text) => invoke('write_look_file', { path, text }), readLookFile: (path) => invoke('read_look_file', { path }),
  saveLyricsFile: (path, text, synced) => invoke('save_lyrics_file', { path, text, synced }),
  imagePreview: async (path) => new Blob([await invoke('image_preview', { path })]),
  waveform: (path, buckets) => invoke('waveform', { path, buckets }),
  // playlists
  playlists: () => invoke('playlists'), playlist: (id) => invoke('playlist', { id }),
  createPlaylist: (name, tracks = []) => invoke('create_playlist', { name, tracks }),
  renamePlaylist: (id, name) => invoke('rename_playlist', { id, name }), deletePlaylist: (id) => invoke('delete_playlist', { id }),
  movePlaylist: (id, to) => invoke('move_playlist', { id, to }),
  addToPlaylist: (id, tracks, position = null) => invoke('add_to_playlist', { id, tracks, position }),
  removeFromPlaylist: (id, positions) => invoke('remove_from_playlist', { id, positions }),
  playlistMembership: (paths) => invoke('playlist_membership', { paths }),
  removeSongsFromPlaylist: (id, paths) => invoke('remove_songs_from_playlist', { id, paths }),
  moveInPlaylist: (id, from, to) => invoke('move_in_playlist', { id, from, to }),
  importM3u: (file) => invoke('import_m3u', { file }), playlistImportPreview: (input) => invoke('playlist_import_preview', { input }), exportM3u: (id, dest) => invoke('export_m3u', { id, dest }),
  playPlaylist: (id, start = 0) => invoke('play_playlist', { id, start }),
  relinkPlaylist: (id) => invoke('relink_playlist', { id }), pathsExist: (paths) => invoke('paths_exist', { paths }),
  // favourites and play history
  listeningTotals: (ranges) => invoke('listening_totals', { ranges }),
  listeningReport: (from, to, tzOffsetMin) => invoke('listening_report', { from, to, tzOffsetMin }),
  appInfo: () => invoke('app_info'),
  openDataFolder: () => invoke('open_data_folder'),
  songInfo: (path) => invoke('song_info', { path }),
  listeningStreak: (tzOffsetMin) => invoke('listening_streak', { tzOffsetMin }),
  mixes: () => invoke('mixes'),
  clearHistory: () => invoke('clear_history'),
  setRecordHistory: (on) => invoke('set_record_history', { on }),
  historyExclusions: () => invoke('history_exclusions'), setHistoryExclusion: (rules, on) => invoke('set_history_exclusion', { rules, on }),
  favouritePaths: () => invoke('favourite_paths'), setFavourite: (paths, on) => invoke('set_favourite', { paths, on }),
  playStats: () => invoke('play_stats'), resetPlayStats: (path = null) => invoke('reset_play_stats', { path }),
  // fonts and tray
  fonts: () => invoke('fonts'), importFont: (path) => invoke('import_font', { path }), removeFont: (file) => invoke('remove_font', { file }),
  toggleMiniPlayer: () => invoke('toggle_mini_player'), miniSize: (expanded, size) => invoke('mini_size', { expanded, width: size?.[0] ?? null, height: size?.[1] ?? null }),
  miniOnTop: (on) => invoke('mini_on_top', { on }),
  setSleepTimer: (minutes) => invoke('set_sleep_timer', { minutes }), cancelSleepTimer: () => invoke('cancel_sleep_timer'), sleepStatus: () => invoke('sleep_status'),
  setCountPercent: (percent) => invoke('set_count_percent', { percent: Math.round(percent) }),
  setWatchFolders: (on) => invoke('set_watch_folders', { on }),
  setQueueOptions: (noDuplicates, keepShuffle, shuffleWholeQueue) => invoke('set_queue_options', { noDuplicates, keepShuffle, shuffleWholeQueue }),
  setNotifyOnTrack: (on) => invoke('set_notify_on_track', { on }),
  // online (everything here fails with "online features are turned off" until the main switch is on)
  setOnline: (online) => invoke('set_online', { online }),
  setPresence: (presence) => invoke('set_presence', { presence }),
  presenceStatus: () => invoke('presence_status'),
  /** The Discord card as it would look: `[card, isSample]`. */
  presencePreview: (presence, paused) => invoke('presence_preview', { presence, paused }),
  onlineLyrics: (path, provider = null) => invoke('online_lyrics', { path, provider }),
  checkUpdates: (force = false) => invoke('check_updates', { force }),
  downloadUpdate: (asset) => invoke('download_update', { asset }),
  installUpdate: (path, kind) => invoke('install_update', { path, kind }),
  netReport: () => invoke('net_report'), clearNetData: () => invoke('clear_net_data'),
  openProjectPage: (url) => invoke('open_project_page', { url }),
  launchOnStartup: () => invoke('launch_on_startup'),
  setLaunchOnStartup: (on) => invoke('set_launch_on_startup', { on }),
  setRestoreSession: (on) => invoke('set_restore_session', { on }),
  setTray: (minimizeToTray, closeToTray) => invoke('set_tray', { minimizeToTray, closeToTray }),
};
