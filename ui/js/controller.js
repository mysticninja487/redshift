// Connects the backend to `state`: initial load, the player's events, position polling, and
// loading the details (tags, cover, lyrics, waveform) of whatever starts playing.

import { api, bumpCover, COVER, coverUrl, hooks, listen } from './api.js';
import { asleep as hostAsleep } from './host.js';
import { emit } from './bus.js';
import { getPrefs, setPref } from './prefs.js';
import { isStreamPath, position, state } from './state.js';
import { updateArt } from './theme.js';
import { plural, toast } from './util.js';

const metaCache = new Map();

/** Tags for any path, cached. Resolves to null when the file can't be read. */
export function getMeta(path) {
  if (!metaCache.has(path)) metaCache.set(path, api.trackMeta(path).then((m) => { if (m) known.set(path, m); return m; }).catch(() => null));
  return metaCache.get(path);
}
export function forgetMeta() { metaCache.clear(); known.clear(); }
// The tags that have been read, so a song asked for again can be shown without waiting.
const known = new Map();

/**
 * Shows a song as the one playing right now, before the backend has opened it: its title, artist and cover, with the
 * position at 0:00. A song from the internet can take seconds to start; without this the click seems not to count.
 * `path` is the song (or null and `entryId`, a song of the queue); `hint` are its tags when the caller has them.
 * The real answer replaces all of this when the player says the song has started (or failed).
 */
function showStarting(path, hint = null, entryId = null) {
  path = path ?? state.queue.entries.find((e) => e.id === entryId)?.path ?? null;
  if (!path) return;
  ++loadToken; // what was being read for the song before is of no use now
  const meta = hint ? { path, album: '', artist: '', ...hint } : known.get(path) ?? { path, title: path.split(/[\\/]/).pop(), artist: '', album: '' };
  state.pending = { path, at: performance.now(), duration: meta.duration_secs ?? null };
  state.player.position_secs = 0; state.stamp = performance.now();
  state.trackPath = path;
  state.track = meta;
  state.lyrics = null; state.lyricsLocal = null; state.lyricsOnline = null; state.lyricsFetched = {}; state.lyricsSource = ''; state.lyricsView = ''; state.lyricsStatus = ''; state.lyricsError = '';
  state.waveform = null;
  // A song of YouTube Music has no picture to ask for until the player has it registered; the real load sets it.
  state.coverUrl = isStreamPath(path) || (/^ytmusic:/i.test(path) && !known.has(path)) ? null : coverUrl(path, COVER.big);
  emit('track'); emit('lyrics'); emit('waveform'); emit('player');
  if (!hint && !known.has(path)) {
    api.trackMeta(path).then((m) => { if (m && m.title !== 'YouTube Music song' && state.pending?.path === path) { known.set(path, m); state.track = m; state.pending.duration = m.duration_secs ?? null; emit('track'); } }).catch(() => {});
  }
}

/** Next or Previous was pressed: show the song that will follow (as far as it can be told), or the same one from the start. */
function showSkip(dir) {
  const { entries, current_entry: cur, repeat, shuffle } = state.queue;
  const wanted = state.pending?.path; // pressed again before the first one started: go on from there
  const i = wanted ? entries.findIndex((e) => e.path === wanted) : entries.findIndex((e) => e.id === cur);
  if (i < 0 || !entries.length || repeat === 'one') return;
  if (dir < 0 && !wanted && position() > 3) { // the player restarts the song instead of going back
    state.player.position_secs = 0; state.stamp = performance.now(); emit('player');
    return;
  }
  let j = i + dir;
  if (j < 0 || j >= entries.length) { if (repeat === 'all' && !shuffle) j = (j + entries.length) % entries.length; else return; }
  showStarting(entries[j].path);
}
hooks.starting = showStarting;
hooks.skip = showSkip;

/** Runs a backend call, showing any error as a toast instead of leaving it unhandled. */
export async function act(promise) {
  try { return await promise; } catch (e) { toast(String(e?.message ?? e), 'error'); return undefined; }
}

let loadToken = 0;

async function loadTrack(entryId) {
  const mine = ++loadToken;
  state.pending = null;
  const path = state.queue.entries.find((e) => e.id === entryId)?.path ?? state.queue.current?.path ?? null;
  if (!path) {
    Object.assign(state, { track: null, trackPath: null, coverUrl: null, lyrics: null, lyricsLocal: null, lyricsOnline: null, lyricsFetched: {}, lyricsSource: '', lyricsView: '', lyricsStatus: '', lyricsError: '', waveform: null });
    emit('track'); emit('lyrics'); emit('waveform');
    updateArt(null);
    return;
  }
  state.trackPath = path;
  const live = isStreamPath(path);
  state.lyrics = null; state.waveform = null; state.lyricsLocal = null; state.lyricsOnline = null; state.lyricsFetched = {}; state.lyricsSource = ''; state.lyricsView = ''; state.lyricsStatus = ''; state.lyricsError = '';
  state.coverUrl = live ? null : coverUrl(path, COVER.big);
  state.track = (await getMeta(path)) ?? { path, title: path.split(/[\\/]/).pop(), artist: '', album: '' };
  if (mine !== loadToken) return;
  emit('track'); emit('lyrics'); emit('waveform');
  if (live) { updateArt(null); return; } // a station has no lyrics, waveform or cover of its own
  // The rest can arrive later; each is dropped if another track has started since.
  api.lyrics(path).then((l) => {
    if (mine !== loadToken) return;
    state.lyricsLocal = l ?? null; state.lyrics = state.lyricsLocal; state.lyricsView = l ? 'local' : ''; emit('lyrics');
    const o = state.settings?.online;
    if (!l && o?.enabled && o.lyrics && o.auto_lyrics) searchOnlineLyrics();
    // The person last chose the online lyrics over the ones in the file, so they are shown again.
    else if (l && lyricsPreference() !== 'local' && lyricsOnlineAllowed()) searchOnlineLyrics({ only: lyricsPreference() });
  }).catch(() => {});
  api.waveform(path, 900).then((w) => { if (mine === loadToken) { state.waveform = w; emit('waveform'); } }).catch(() => {});
  coverLoads(state.coverUrl).then((ok) => { if (mine === loadToken) { if (!ok) state.coverUrl = null; emit('track'); updateArt(ok ? state.coverUrl : null); } });
}

/** Whether online lyrics may be asked for: the main online switch and the lyrics switch are both on. */
export function lyricsOnlineAllowed() {
  const o = state.settings?.online;
  return !!(o?.enabled && o.lyrics);
}
/** The online lyrics services the lyrics panel can switch between: [id, name]. The id is what the backend calls them. */
export const LYRICS_SERVICES = [['better_lyrics', 'BetterLyrics'], ['lrclib', 'LRCLIB'], ['youtube_music', 'YouTube Music', 'YT Music']];
const serviceId = (name) => LYRICS_SERVICES.find(([, n]) => n === name)?.[0] ?? '';
/**
 * Which lyrics the person last chose for songs that have their own: 'local' (the ones in the file) or the id of an
 * online service. (An older 'online' meant "whichever the settings pick" and is passed on as null.)
 */
export const lyricsPreference = () => { const v = getPrefs().lyricsSource; return v === 'local' || !v ? 'local' : v === 'online' ? null : v; };

/**
 * Looks for lyrics of the playing song on the internet: at one service if `only` is its id, otherwise as chosen in
 * Settings (BetterLyrics, then LRCLIB). Found lyrics are shown right away, unless `show` is false, and are not saved
 * anywhere until the user chooses to. The status says what happened, so the lyrics panel can tell "searching",
 * "nothing found" and "could not reach it" apart.
 */
export async function searchOnlineLyrics({ show = true, only = null } = {}) {
  const path = state.trackPath, mine = loadToken;
  if (!path) return;
  state.lyricsStatus = 'searching'; state.lyricsError = ''; emit('lyrics');
  try {
    const r = await api.onlineLyrics(path, only);
    if (mine !== loadToken) return;
    if (!r) { state.lyricsStatus = 'none'; if (only) state.lyricsFetched[only] = 'none'; }
    else if (r.instrumental && !r.lyrics) { state.lyricsStatus = 'instrumental'; }
    else {
      const id = serviceId(r.provider);
      state.lyricsFetched[id] = r; state.lyricsStatus = '';
      if (show) { state.lyricsView = 'online'; state.lyricsSource = id; state.lyricsOnline = r; state.lyrics = r.lyrics; }
    }
  } catch (e) {
    if (mine !== loadToken) return;
    state.lyricsStatus = 'error'; state.lyricsError = String(e?.message ?? e);
  }
  emit('lyrics');
}

/**
 * Switches what the lyrics panel shows: 'local' (the song's own lyrics) or the id of an online service. The choice
 * is remembered for songs that have lyrics of their own. A service is asked the first time it is wanted.
 */
export async function chooseLyrics(which) {
  if (which === 'local') {
    if (!state.lyricsLocal) return;
    setPref('lyricsSource', 'local');
    state.lyricsView = 'local'; state.lyrics = state.lyricsLocal; state.lyricsStatus = '';
    emit('lyrics');
    return;
  }
  if (state.lyricsLocal) setPref('lyricsSource', which);
  const got = state.lyricsFetched[which];
  if (got?.lyrics) {
    state.lyricsView = 'online'; state.lyricsSource = which; state.lyricsOnline = got; state.lyrics = got.lyrics; state.lyricsStatus = '';
    emit('lyrics');
  } else {
    await searchOnlineLyrics({ only: which });
  }
}

/** Re-reads the playing song's own lyrics after something else saved some (the lookup for a whole album, say). */
export async function reloadLyrics() {
  const path = state.trackPath, mine = loadToken;
  const l = await api.lyrics(path).catch(() => null);
  if (mine !== loadToken) return;
  state.lyricsLocal = l ?? null;
  if (state.lyricsView !== 'online') { state.lyrics = state.lyricsLocal; state.lyricsView = l ? 'local' : ''; }
  emit('lyrics');
}

/** After online lyrics were saved they are the song's own lyrics: read them back and show them as such. */
async function adoptSaved() {
  const path = state.trackPath, mine = loadToken;
  const l = await api.lyrics(path).catch(() => null);
  if (mine !== loadToken || !l) return; // nothing readable yet: what is on screen stays
  state.lyricsLocal = l ?? null; state.lyricsOnline = null; state.lyricsFetched = {}; state.lyricsSource = ''; state.lyricsStatus = '';
  state.lyricsView = l ? 'local' : ''; state.lyrics = l ?? null;
  setPref('lyricsSource', 'local');
  emit('lyrics');
}

/** Saves the lyrics that came from the internet next to the song as a .lrc (or .txt) file, with word timing when there is some. */
export async function saveOnlineLyrics() {
  const o = state.lyricsOnline, path = state.trackPath;
  if (!o || !path) return false;
  const file = await act(api.saveLyricsFile(path, o.text, o.synced));
  if (file == null) return false;
  await adoptSaved();
  return true;
}

/**
 * Writes the lyrics that came from the internet into the song's own tags (line by line, which every player
 * understands). Asks first when that would replace lyrics already in the tags.
 */
export async function saveOnlineLyricsToTags(confirm) {
  const o = state.lyricsOnline, path = state.trackPath;
  if (!o || !path) return false;
  if (state.lyricsLocal?.source === 'embedded' && !await confirm()) return false;
  const done = await act(api.writeTags(path, { lyrics: o.tag_text || o.text }));
  if (done == null) return false;
  await adoptSaved();
  return true;
}

/** True if the cover image exists (the app answers 404 for tracks without one). */
function coverLoads(url) {
  return new Promise((resolve) => {
    const img = new Image();
    img.onload = () => resolve(true);
    img.onerror = () => resolve(false);
    img.src = url;
  });
}

// A track change and a queue change usually arrive together; one fetch of the (possibly very
// long) queue serves both, and a request that comes in mid-fetch triggers exactly one more.
let queueFetch = null, queueAgain = false;
export function refreshQueue() {
  if (queueFetch) { queueAgain = true; return queueFetch; }
  queueFetch = (async () => {
    do {
      queueAgain = false;
      const prev = state.queue.current_entry;
      state.queue = await api.queueView();
      emit('queue');
      if (state.queue.current_entry !== prev) await loadTrack(state.queue.current_entry);
    } while (queueAgain);
  })().finally(() => { queueFetch = null; });
  return queueFetch;
}

/** The song a radio station says is playing changes while the stream runs: fetch the tags again when it does. */
let liveKey = '';
function followLiveTitle(p) {
  const key = p.live ? `${p.live.url}\n${p.live.title}` : '';
  if (key === liveKey) return;
  liveKey = key;
  const path = state.trackPath;
  if (!p.live || !path || !isStreamPath(path)) return;
  metaCache.delete(path);
  const mine = loadToken;
  getMeta(path).then((m) => { if (m && mine === loadToken && state.trackPath === path) { state.track = m; emit('track'); } });
}

export async function refreshPlayer() {
  const p = await api.playerState();
  const wasStatus = state.player.status;
  state.player = p;
  state.stamp = performance.now();
  followLiveTitle(p);
  emit('player');
  if (wasStatus !== p.status) emit('status');
}

export async function refreshSettings() {
  state.settings = await api.getSettings();
  emit('settings');
}

export async function initController() {
  await Promise.all([refreshPlayer(), refreshQueue(), refreshSettings(), refreshFavs().catch(() => {}), refreshStats().catch(() => {})]);
  await listen('player-event', async (ev) => {
    if (ev.type === 'track_changed' || ev.type === 'queue_changed') await refreshQueue();
    // What was shown at once is now the player's own answer (or the song was the one already playing: nothing else says so).
    if (ev.type === 'track_changed' && state.pending) { state.pending = null; await loadTrack(state.queue.current_entry); await refreshPlayer(); }
    if (ev.type === 'error') {
      reportPlayError(ev.message);
      if (state.pending) { state.pending = null; loadTrack(state.queue.current_entry).catch(() => {}); }
    }
    if (ev.type === 'track_changed') refreshStats().catch(() => {});
    if (ev.type === 'device_changed') await refreshPlayer();
    if (ev.type === 'ended') await refreshPlayer();
    emit('player-event', ev);
  });
  // Tags were edited (here or in the other window): drop what was remembered, refresh the lists and,
  // if it is the song playing, its details, cover and lyrics. Many songs saved at once refresh once.
  let tagTimer = 0; const edited = new Set();
  await listen('tags-changed', (path) => {
    edited.add(path); bumpCover(path); forgetMeta();
    clearTimeout(tagTimer);
    tagTimer = setTimeout(() => {
      const playing = state.trackPath && edited.has(state.trackPath);
      edited.clear();
      emit('library');
      if (playing) loadTrack(state.queue.current_entry).catch(() => {});
    }, 200);
  });
  // The app noticed songs added, changed or removed in the library folders and updated the library.
  await listen('library-updated', (r) => {
    if (state.scan?.running) return;
    forgetMeta(); emit('library');
    const bits = [];
    if (r?.added) bits.push(`${r.added} new`);
    if (r?.updated) bits.push(`${r.updated} updated`);
    if (r?.removed) bits.push(`${r.removed} removed`);
    if (bits.length) toast(`Library updated: ${bits.join(', ')}`);
  });
  // Favourites changed in the other window (the mini player and the main window are separate pages).
  await listen('favourites-changed', () => { refreshFavs().catch(() => {}); });
  await listen('scan-progress', (p) => { state.scan = { ...p, running: true }; emit('scan'); });
  // Position and volume come from a light poll; the interpolation in position() fills the gaps.
  // It slows down while paused or hidden, when nothing on screen is moving.
  let busy = false;
  const poll = async () => {
    if (!busy) {
      busy = true;
      try { await refreshPlayer(); } catch { /* the backend may be busy; try again next tick */ } finally { busy = false; }
    }
    setTimeout(poll, hostAsleep() ? 4000 : state.player.status === 'playing' ? 250 : 600);
  };
  setTimeout(poll, 250);
  document.addEventListener('visibilitychange', () => { if (!hostAsleep()) refreshPlayer().catch(() => {}); });
}

// A queue with many missing files would otherwise raise one error per file; gather those that
// arrive together into a single message.
let errBuf = [], errTimer = 0;
function reportPlayError(message) {
  errBuf.push(message);
  clearTimeout(errTimer);
  errTimer = setTimeout(() => {
    const [first] = errBuf, n = errBuf.length;
    errBuf = [];
    toast(n === 1 ? first : `${n} tracks couldn't be played. First: ${first}`, 'error');
  }, 400);
}

export async function refreshFavs() {
  state.favOrder = await api.favouritePaths();
  state.favs = new Set(state.favOrder);
  emit('favs');
}
export async function refreshStats() {
  const rows = await api.playStats();
  state.stats = new Map(rows.map((r) => [r.path, r]));
  emit('stats');
}
/** Adds `paths` to the favourites, or removes them if they all are favourites already. */
export async function toggleFavourite(paths, { quiet = false } = {}) {
  const list = [...new Set(paths)];
  if (!list.length) return;
  const remove = list.every((p) => state.favs.has(p));
  await act(api.setFavourite(list, !remove));
  await refreshFavs();
  if (!quiet) toast(remove ? 'Removed from favourites' : list.length > 1 ? `Added ${list.length} tracks to favourites` : 'Added to favourites');
}

export function setView(view) {
  if (state.view === view) return;
  if (view === 'settings') state.viewBeforeSettings = state.view;
  state.view = view;
  emit('view', view);
}

/** Opens the library with only the songs of one genre (the Genres tab, the Stats genre list). */
export function showGenreInLibrary(name) {
  state.libraryRequest = { genre: name };
  if (state.view === 'library') emit('library-request');
  else setView('library');
}

// ---- actions the panels share ----

export const playPaths = (paths, start = 0) => act(api.setQueue(paths, start, true));
/** Plays the given tracks in random order (turning shuffle on). */
export async function shufflePlay(paths) {
  if (!paths.length) return;
  // Start the queue first: unless "keep shuffle" is on, opening a queue turns shuffle off.
  await playPaths(paths, Math.floor(Math.random() * paths.length));
  return act(api.setShuffle(true));
}
// With "no duplicates" on, songs already queued are skipped; say so rather than claim they were added.
const alreadyQueued = (paths) => {
  if (!(state.settings?.queue_no_duplicates ?? false)) return 0;
  const have = new Set((state.queue?.entries ?? []).map((e) => e.path)), seen = new Set();
  return paths.filter((p) => have.has(p) || seen.has(p) || !seen.add(p)).length;
};
export const queueNext = (paths) => {
  const dup = alreadyQueued(paths);
  return act(api.queuePlayNext(paths)).then(() => toast(dup === paths.length && paths.length === 1 ? 'Already in the queue, moved to play next' : 'Added to play next'));
};
export const queueAdd = (paths) => {
  const dup = alreadyQueued(paths), added = paths.length - dup;
  return act(api.queueAppend(paths)).then(() => toast(
    added === 0 ? (paths.length > 1 ? 'Those are all in the queue already' : 'Already in the queue')
      : dup ? `Added ${plural(added, 'track')} to the queue (${dup} already there)`
        : paths.length > 1 ? `Added ${paths.length} tracks to the queue` : 'Added to the queue'));
};

export async function rescanLibrary() {
  if (state.scan?.running) return;
  state.scan = { running: true, done: 0, total: 0, phase: 'discovering' };
  emit('scan');
  try {
    const report = await api.scanLibrary();
    state.scan = null;
    forgetMeta();
    emit('library');
    emit('scan');
    const bits = [];
    if (report.added) bits.push(`${report.added} new`);
    if (report.updated) bits.push(`${report.updated} updated`);
    if (report.removed) bits.push(`${report.removed} removed`);
    toast(bits.length ? `Library scanned: ${bits.join(', ')}` : 'Library is up to date');
    if (report.failed?.length) toast(`${report.failed.length} files couldn't be read`, 'error');
  } catch (e) {
    state.scan = null; emit('scan');
    toast(String(e?.message ?? e), 'error');
  }
}

/** Opens Settings, or, when it is already open, goes back to the screen you came from. */
export function toggleSettings() {
  if (state.view !== 'settings') return setView('settings');
  const back = state.viewBeforeSettings;
  setView(back && back !== 'settings' ? back : 'now');
}
