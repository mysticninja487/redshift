// Everything the UI knows about playback right now, in one object. Components read it and
// subscribe to the bus topics that say when parts of it change.

export const state = {
  player: { status: 'stopped', position_secs: 0, volume: 1, muted: false, crossfade_secs: 0, rate: { speed: 1, pitch_semitones: 0, keep_pitch: true }, replaygain: 'off', replaygain_preamp_db: 0, device_name: '', sample_rate: 48000 },
  queue: { entries: [], current_entry: null, current: null, shuffle: false, repeat: 'off' },
  settings: null,          // saved core settings (volume, eq, ...)
  track: null,             // tags of the playing track
  trackPath: null,
  coverUrl: null,          // image URL of the playing track's cover, or null
  art: null,               // colours pulled from that cover (see theme.js)
  lyrics: null,
  lyricsLocal: null,       // the song's own lyrics (a .lrc file or its tags), whichever is shown
  lyricsOnline: null,      // lyrics fetched from the internet: { text, tag_text, synced, word_synced, instrumental, provider }
  lyricsFetched: {},       // answers so far by service id: a result, or 'none'
  lyricsSource: '',        // the id of the online service whose lyrics are shown ('better_lyrics' | 'lrclib')
  lyricsView: '',          // which of the two `lyrics` is: '' (none) | 'local' | 'online'
  lyricsStatus: '',        // '' | 'searching' | 'none' | 'instrumental' | 'error' (an online lookup)
  lyricsError: '',
  waveform: null,          // { peaks, rms, duration_secs } for the playing track
  favs: new Set(),         // favourite track paths
  favOrder: [],            // the same, most recently added first
  stats: new Map(),        // path -> { plays, last_played } for tracks that have been played
  view: 'now',             // 'now' | 'library' | 'radio' | 'server' | 'archive' | 'ytmusic' | 'stats' | 'settings'
  scan: null,              // library scan progress while one runs
  stamp: 0,                // performance.now() when player.position_secs was read
  pending: null,           // a song just asked for and not playing yet: { path, at, duration } (shown at once, position 0)
};

/** How long a song that was asked for may stay "starting" before the screen goes back to what the player says. */
const PENDING_MAX_MS = 30000;
/** The song that was just asked for, if it has not started yet. */
export function starting() {
  const s = state.pending;
  if (s && performance.now() - s.at > PENDING_MAX_MS) state.pending = null;
  return state.pending;
}

/** Playback position in seconds, moving smoothly between the backend's updates. */
export function position() {
  if (starting()) return 0;
  const p = state.player;
  if (p.status !== 'playing') return p.position_secs;
  return p.position_secs + (performance.now() - state.stamp) / 1000;
}

/** Length of the playing track, from the player or the tags. */
export function duration() {
  const s = starting();
  if (s) return s.duration ?? 0;
  return state.queue.current?.duration_secs ?? state.track?.duration_secs ?? state.waveform?.duration_secs ?? 0;
}
export const isPlaying = () => state.player.status === 'playing';
/** A web address in the queue is an internet radio station (or another live stream): no length, no seeking. */
export const isStreamPath = (p) => /^https?:\/\//i.test(p ?? '');
/** A song that lives online, on the person's own Navidrome / Subsonic server, on the Internet Archive or on YouTube Music: it plays
 *  like a file (it has a length and can be sought) but there is no file here to edit. */
export const isServerPath = (p) => /^(subsonic|archive|ytmusic):\/\//i.test(p ?? '');
export const isYtmusicPath = (p) => /^ytmusic:\/\//i.test(p ?? '');
export const isArchivePath = (p) => /^archive:\/\//i.test(p ?? '');
export const isLive = () => isStreamPath(state.queue.current?.path ?? state.trackPath);
