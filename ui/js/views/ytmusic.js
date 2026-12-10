// YouTube Music: Home, Explore, search and the album, artist and playlist pages, played as a stream
// (nothing is saved). The service's pages come back as shelves of songs and cards; this view draws
// them the way the Library draws local music, and songs it opens behave like any other song in the
// queue, playlists, favourites and stats.

import { api, coverUrl, COVER } from '../api.js';
import { on } from '../bus.js';
import { act, queueAdd, queueNext, setView, toggleFavourite } from '../controller.js';
import { askToEnableYoutube, askToGoOnline, online } from '../online.js';
import { getPrefs } from '../prefs.js';
import { state } from '../state.js';
import { ago, debounce, fmtTime, h, toast } from '../util.js';
import { button } from '../ui/controls.js';
import { icon } from '../ui/icons.js';
import { showMenu } from '../ui/menu.js';
import { trackMenuItems } from '../ui/trackmenu.js';
import { confirmDialog, promptText } from '../ui/dialog.js';
import { syncNow, syncQuietly, ytAccount } from '../ytaccount.js';

const TABS = [['home', 'Home'], ['explore', 'Explore']];
const FILTERS = [['', 'All'], ['songs', 'Songs'], ['videos', 'Videos'], ['albums', 'Albums'], ['artists', 'Artists'], ['playlists', 'Playlists']];
const PAGE_ID = { home: 'FEmusic_home', explore: 'FEmusic_explore' };
/** The Library tab (needs a sign-in): its parts and the service page each one is. */
const LIB = [['playlists', 'Playlists', 'FEmusic_liked_playlists'], ['songs', 'Liked songs', 'LM'], ['albums', 'Albums', 'FEmusic_liked_albums'], ['artists', 'Artists', 'FEmusic_library_corpus_artists'], ['history', 'History', 'FEmusic_history']];
const SHELF_SHOWN = 8;

const songPath = (id) => `ytmusic://${id}`;
const isSong = (it) => it.kind === 'song' || it.kind === 'video';
const hex = (s) => [...new TextEncoder().encode(s)].map((b) => b.toString(16).padStart(2, '0')).join('');
const coverOf = (thumb, id) => (thumb ? `ytmusic-cover://u.${hex(thumb)}` : id && /^[\w-]{11}$/.test(id) ? `ytmusic-cover://${id}` : '');
const msg = (e) => String(e?.message ?? e);
const names = (refs) => (refs ?? []).map((r) => r.name).join(', ');

export function mountYtmusic(root) {
  let tab = 'home', filter = '', text = '', libTab = 'playlists';
  /** The Home chip that is on (its params), and the chips the plain Home page offered. */
  let mood = '', homeChips = [];
  /** What the screen shows: a tab's own page, or pages opened from it (newest last). */
  let stack = [];
  let view = null; // { key, page, status, error, at (ms), refreshing }
  let tools = null, token = 0;
  const cache = new Map();

  const search = h('input', { class: 'text-input lib-search', type: 'search', placeholder: 'Search YouTube Music', 'aria-label': 'Search YouTube Music',
    oninput: debounce((e) => { text = e.target.value.trim(); stack = []; load(); }, 450) });
  const head = h('header', { class: 'v-head' }, h('h1', { class: 'v-title' }, 'YouTube Music'), h('div', { class: 'lib-tools' }, search));
  const body = h('div', { class: 'v-body lib-body sv-body yt-body' });
  root.append(head, body);

  const ready = () => { const o = online(); return !!(o.enabled && o.ytmusic); };
  const current = () => stack[stack.length - 1] ?? (text ? { kind: 'search' } : { kind: 'tab' });

  // ---- loading ----

  const keyOf = (c) => (c.kind === 'search' ? `s|${text}|${filter}` : c.kind === 'tab' ? `t|${tab}|${tab === 'home' ? mood : tab === 'library' ? libTab : ''}` : `p|${c.id}|${c.params ?? ''}`);

  async function fetchFor(c) {
    if (c.kind === 'search') return api.ytmusicSearch(text, filter || null);
    if (c.kind === 'tab') return api.ytmusicPage(tab === 'library' ? LIB.find((l) => l[0] === libTab)[2] : PAGE_ID[tab], tab === 'home' && mood ? mood : null);
    return api.ytmusicPage(c.id, c.params ?? null);
  }

  /** How long a page may be shown as it is before it is asked for again in the background. */
  const ttlFor = (c) => (c.kind === 'tab' ? (tab === 'library' ? 45e3 : tab === 'home' ? 5 * 60e3 : 20 * 60e3) : Infinity);
  const trim = () => { while (cache.size > 30) cache.delete(cache.keys().next().value); };
  const takeChips = (c, page) => { if (c.kind === 'tab' && tab === 'home' && !mood && page.chips?.length) homeChips = page.chips; };
  const same = (a, b) => { try { return JSON.stringify(a) === JSON.stringify(b); } catch { return false; } };

  /** Asks again behind the page that is showing, and swaps the answer in only if it differs (no redraw, no blink). */
  async function revalidate(c, key) {
    if (!view || view.key !== key || view.refreshing) return;
    view.refreshing = true; render();
    try {
      const page = await fetchFor(c);
      cache.set(key, { page, at: Date.now() }); trim();
      if (view?.key === key) {
        const unchanged = view.page && same(view.page, page);
        view = { key, page: unchanged ? view.page : page, status: 'done', at: Date.now(), el: unchanged ? view.el : null };
        takeChips(c, page);
      }
    } catch (e) {
      if (view?.key === key) { view.refreshing = false; view.failed = msg(e); }
    }
    if (view?.key === key) render();
  }

  async function load(force = false) {
    if (!ready()) { render(); return; }
    const c = current(), key = keyOf(c), mine = ++token;
    // Opening the Library is a good moment to look at the account's likes (quietly, if the last look was a while ago).
    if (c.kind === 'tab' && tab === 'library') syncQuietly();
    const hit = cache.get(key);
    if (!force && hit) {
      takeChips(c, hit.page);
      view = { key, page: hit.page, status: 'done', at: hit.at };
      render();
      if (Date.now() - hit.at > ttlFor(c)) revalidate(c, key);
      return;
    }
    // Nothing in memory: the copy kept on disk (Home, Explore, Library) shows at once while the fresh one loads.
    let kept = null;
    if (!force && c.kind === 'tab') {
      try { kept = await api.ytmusicPageCached(tab === 'library' ? LIB.find((l) => l[0] === libTab)[2] : PAGE_ID[tab], tab === 'home' && mood ? mood : null); } catch { kept = null; }
      if (mine !== token) return;
    }
    if (kept?.page?.sections?.length) {
      takeChips(c, kept.page);
      view = { key, page: kept.page, status: 'done', at: Date.now() - kept.age_secs * 1000, refreshing: true };
    } else view = { key, page: null, status: 'loading' };
    render();
    try {
      const page = await fetchFor(c);
      if (mine !== token) return;
      cache.set(key, { page, at: Date.now() }); trim();
      takeChips(c, page);
      const unchanged = view.page && same(view.page, page);
      view = { key, page: unchanged ? view.page : page, status: 'done', at: Date.now(), el: unchanged ? view.el : null };
    } catch (e) {
      if (mine !== token) return;
      view = kept ? { ...view, refreshing: false, failed: msg(e) } : { key, page: null, status: 'error', error: msg(e) };
    }
    render();
  }

  /** The Refresh button: asks again, keeping what is shown. */
  const refreshNow = () => { const c = current(); if (view?.status === 'done') revalidate(c, view.key); else load(true); };


  const open = (item) => {
    if (item.kind === 'category') stack.push({ kind: 'page', id: item.id, params: item.params, title: item.title });
    else if (isSong(item)) { play([item], 0, true); return; }
    else stack.push({ kind: 'page', id: item.id, title: item.title });
    load();
  };
  const back = () => { stack.pop(); load(); };
  const gotoRef = (ref) => { if (ref?.id) { stack.push({ kind: 'page', id: ref.id, title: ref.name }); load(); } };

  // ---- playing ----

  /** The song's tags as the list shows them, so Now playing can fill in the moment it is clicked. */
  const hintOf = (s) => ({ title: s.title, artist: (s.artists ?? []).map((a) => a.name).join(', '), album: s.album?.name ?? '', duration_secs: s.duration_secs ?? 0 });
  const idsOf = (items) => items.filter(isSong).map((i) => i.id);

  /** Plays songs from a list, starting at `at`. A lone song (`radio`) starts at once and its radio is queued behind it. */
  async function play(items, at, radio) {
    const songs = items.filter(isSong);
    const song = items[at];
    if (!song || !isSong(song)) return;
    if (radio) {
      await act(api.ytmusicPlay([song.id], 0, hintOf(song)));
      try {
        const q = await api.ytmusicWatch(song.id, null, true);
        const next = q.items.filter((i) => isSong(i) && i.id !== song.id).map((i) => songPath(i.id));
        if (next.length && state.trackPath === songPath(song.id)) await act(api.queueAppend(next));
      } catch (e) { /* the song plays; only the follow-ups are missing */ if (getPrefs().library.playMode === 'list') toast(msg(e), 'error'); }
      return;
    }
    await act(api.ytmusicPlay(songs.map((s) => s.id), songs.indexOf(song), hintOf(song)));
  }

  async function songsOfPage(c, page) {
    if (c?.kind === 'page' && (page.kind === 'album' || page.kind === 'playlist')) {
      try { return (await api.ytmusicPageSongs(c.id, c.params ?? null)).filter(isSong); } catch (e) { toast(msg(e), 'error'); return []; }
    }
    return page.sections.flatMap((s) => s.items.filter(isSong));
  }

  async function playPage(c, page, mode) {
    // An artist plays their radio; albums and playlists play every song they list.
    if (page.kind === 'artist' || (!page.kind && page.play_video_id)) {
      const vid = page.play_video_id ?? page.sections.flatMap((s) => s.items).find(isSong)?.id;
      if (!vid) { toast('Nothing to play here', 'error'); return; }
      try {
        const q = await api.ytmusicWatch(vid, null, true);
        const ids = [vid, ...q.items.filter((i) => isSong(i) && i.id !== vid).map((i) => i.id)];
        if (mode === 'queue') return queueAdd(ids.map(songPath));
        const at = mode === 'shuffle' ? Math.floor(Math.random() * ids.length) : 0;
        await act(api.ytmusicPlay(ids, at));
        if (mode === 'shuffle') await act(api.setShuffle(true));
      } catch (e) { toast(msg(e), 'error'); }
      return;
    }
    const songs = await songsOfPage(c, page);
    if (!songs.length) { toast('Nothing to play here', 'error'); return; }
    const ids = idsOf(songs);
    if (mode === 'queue') return queueAdd(ids.map(songPath));
    const at = mode === 'shuffle' ? Math.floor(Math.random() * ids.length) : 0;
    await act(api.ytmusicPlay(ids, at));
    if (mode === 'shuffle') await act(api.setShuffle(true));
  }

  async function startRadio(item) {
    try {
      const q = await api.ytmusicWatch(isSong(item) ? item.id : null, item.playlist_id ?? (isSong(item) ? null : item.id), true);
      const ids = q.items.filter(isSong).map((i) => i.id);
      if (!ids.length) { toast('YouTube Music has no radio for that', 'error'); return; }
      await act(api.ytmusicPlay(ids, 0));
    } catch (e) { toast(msg(e), 'error'); }
  }

  // ---- the account: library, playlists, following ----

  /** The person's playlists (kept for a minute), for "Add to YouTube Music playlist". */
  let mine = null;
  async function myPlaylists() {
    if (!ytAccount.signedIn) return [];
    if (mine && Date.now() - mine.at < 60000) return mine.lists;
    const page = await api.ytmusicPage('FEmusic_liked_playlists');
    const all = page.sections.flatMap((s) => s.items).filter((i) => i.kind === 'playlist' && i.id !== 'LM' && i.id !== 'SE');
    const name = ytAccount.account?.name;
    const owned = name ? all.filter((i) => (i.subtitle ?? '').includes(name)) : [];
    mine = { at: Date.now(), lists: owned.length ? owned : all };
    return mine.lists;
  }
  /** Something about the account changed: what was kept is stale. */
  const changedAccount = () => { mine = null; cache.clear(); if (view) view.el = null; };
  const attempt = async (fn, done) => { try { await fn(); if (done) toast(done); return true; } catch (e) { toast(msg(e), 'error'); return false; } };

  async function newPlaylist(paths = []) {
    const title = await promptText('New YouTube Music playlist', { ok: 'Create', placeholder: 'Name' });
    if (!title) return;
    if (await attempt(() => api.ytmCreatePlaylist(title, '', 'PRIVATE', paths), `Made \u201c${title}\u201d (private)`)) { changedAccount(); if (tab === 'library' && !stack.length) load(true); }
  }
  const addToPlaylist = (list, paths) => attempt(async () => { const n = await api.ytmPlaylistAdd(list.id, paths); toast(`Added ${n === 1 ? 'the song' : `${n} songs`} to \u201c${list.title}\u201d`); }).then(() => { cache.delete(`p|${list.id}|`); });
  async function ytPlaylistMenuItem(paths) {
    let lists = [];
    try { lists = await myPlaylists(); } catch { /* the rest of the menu still works */ }
    return { label: 'Add to YouTube Music playlist', submenu: [{ label: 'New playlist\u2026', onClick: () => newPlaylist(paths) }, ...(lists.length ? [{ sep: true }] : []), ...lists.slice(0, 30).map((l) => ({ label: l.title, onClick: () => addToPlaylist(l, paths) }))] };
  }

  async function removeFromPlaylist(c, it) {
    if (await attempt(() => api.ytmPlaylistRemove(c.id, [[it.id, it.set_id]]), 'Removed from the playlist')) { cache.clear(); load(true); }
  }
  async function renamePlaylist(c, page) {
    const title = await promptText('Rename playlist', { value: page.title, ok: 'Save' });
    if (title && title !== page.title && await attempt(() => api.ytmRenamePlaylist(c.id, title), 'Renamed')) { page.title = title; c.title = title; changedAccount(); render(); }
  }
  async function deletePlaylist(c, page) {
    if (!(await confirmDialog('Delete this playlist?', `\u201c${page.title}\u201d will be deleted from your YouTube Music account. This cannot be undone.`, { ok: 'Delete' }))) return;
    if (await attempt(() => api.ytmDeletePlaylist(c.id), 'Playlist deleted')) { stack.pop(); changedAccount(); load(true); }
  }
  async function toggleSaved(page) {
    const to = !page.saved;
    if (await attempt(() => api.ytmSave(page.save_id, to), to ? 'Saved to your library' : 'Removed from your library')) { page.saved = to; changedAccount(); render(); }
  }
  async function toggleFollow(page) {
    const to = !page.subscribed;
    if (await attempt(() => api.ytmFollow(page.channel_id, to), to ? 'Following' : 'No longer following')) { page.subscribed = to; changedAccount(); render(); }
  }
  /** The buttons a signed-in person gets on a page: save, follow, or change their own playlist. */
  function accountButtons(c, page) {
    if (!ytAccount.signedIn) return [];
    const out = [];
    if (page.editable && c.kind === 'page') out.push(button('Rename', () => renamePlaylist(c, page)), button('Delete', () => deletePlaylist(c, page)));
    else if (page.save_id) out.push(button(page.saved ? 'Remove from library' : 'Save to library', () => toggleSaved(page), { iconName: 'heart' }));
    if (page.channel_id) out.push(button(page.subscribed ? 'Following' : 'Follow', () => toggleFollow(page)));
    return out;
  }

  // ---- pieces ----

  function cover(thumb, id, cls = 'lib-cover', px = COVER.card) {
    const img = h('img', { class: 'cover-img', alt: '', loading: 'lazy', draggable: 'false' });
    const el = h('div', { class: cls }, h('div', { class: 'cover-ph' }, icon('note', 32)), img);
    const src = coverOf(thumb, id);
    if (src) { img.onload = () => el.classList.add('has-cover'); img.src = coverUrl(src, px) ?? ''; }
    return el;
  }

  const sub = (it) => {
    if (it.kind === 'artist') return it.subtitle || 'Artist';
    return it.subtitle || [names(it.artists), it.year].filter(Boolean).join(' · ');
  };

  function itemMenu(it, list, i, inList = false) {
    return async (ev) => {
      ev.preventDefault();
      const items = [];
      if (isSong(it)) {
        items.push({ label: 'Play', onClick: () => play(list, i, !inList) },
          { label: 'Start radio', onClick: () => startRadio(it) });
        if (it.artists?.[0]?.id) items.push({ label: `Go to ${it.artists[0].name}`, onClick: () => gotoRef(it.artists[0]) });
        if (it.album?.id) items.push({ label: 'Go to album', onClick: () => gotoRef(it.album) });
        if (ytAccount.signedIn) {
          items.push({ sep: true }, await ytPlaylistMenuItem([songPath(it.id)]));
          const c = current();
          if (view?.page?.editable && it.set_id && c.kind === 'page') items.push({ label: 'Remove from this playlist', onClick: () => removeFromPlaylist(c, it) });
        }
        items.push({ sep: true });
        showMenu([...items, ...(await trackMenuItems([songPath(it.id)]))], ev.clientX, ev.clientY);
        return;
      }
      items.push({ label: 'Open', onClick: () => open(it) });
      if (it.kind !== 'category') {
        items.push({ label: 'Play', onClick: () => playPage({ kind: 'page', id: it.id }, { kind: it.kind }, 'play') },
          { label: 'Shuffle', onClick: () => playPage({ kind: 'page', id: it.id }, { kind: it.kind }, 'shuffle') },
          { label: 'Add to queue', onClick: () => playPage({ kind: 'page', id: it.id }, { kind: it.kind }, 'queue') });
      }
      showMenu(items, ev.clientX, ev.clientY);
    };
  }

  /** A square card for an album, artist, playlist or category. */
  function card(it) {
    const round = it.kind === 'artist';
    const el = h('div', { class: `album-card yt-card${round ? ' is-artist' : ''}${it.kind === 'category' ? ' is-category' : ''}`, role: 'button', tabindex: '0', onclick: () => open(it), onkeydown: (e) => { if (e.key === 'Enter') open(it); } },
      it.kind === 'category' ? h('span', { class: 'yt-cat-name' }, it.title) : cover(it.thumb, it.id),
      it.kind === 'category' ? null : h('span', { class: 'ac-title', translate: 'no' }, it.title),
      it.kind === 'category' ? null : h('span', { class: 'ac-artist', translate: 'no' }, sub(it) || ' '));
    el.addEventListener('contextmenu', itemMenu(it, [it], 0));
    return el;
  }

  /** The pointer rests on a song: it is looked up now, so it starts at once when played. Once per song. */
  const hinted = new Set();
  let hintTimer = 0;
  const hintOn = (id) => { clearTimeout(hintTimer); if (hinted.has(id)) return; hintTimer = setTimeout(() => { hinted.add(id); if (hinted.size > 200) hinted.clear(); api.ytmusicHint(id).catch(() => {}); }, 150); };
  const hintOff = () => clearTimeout(hintTimer);

  /** A song as a row: number or picture, title, artist, album, heart, time. */
  function songRow(it, list, i, opts = {}) {
    const path = songPath(it.id), playing = state.trackPath === path, fav = state.favs.has(path);
    const go = () => play(list, i, !opts.inList);
    const r = h('div', { class: `t-row yt-row${playing ? ' current' : ''}${opts.numbered ? '' : ' with-art'}`, role: 'listitem', tabindex: '-1', ondblclick: go, onpointerenter: () => hintOn(it.id), onpointerleave: hintOff, onkeydown: (e) => { if (e.key === 'Enter') go(); } },
      h('span', { class: 't-no' }, opts.numbered ? h('span', { class: 't-num' }, playing ? icon('play', 12) : String(i + 1)) : cover(it.thumb, it.id, 'yt-thumb', COVER.row),
        h('button', { class: 'row-play', type: 'button', title: 'Play', 'aria-label': `Play ${it.title}`, onclick: (e) => { e.stopPropagation(); go(); } }, icon('play', 12))),
      h('span', { class: 't-title', translate: 'no' }, it.title, it.explicit ? h('span', { class: 'yt-explicit', title: 'Explicit' }, 'E') : null),
      h('span', { class: 't-artist', translate: 'no' }, names(it.artists) || it.subtitle),
      h('span', { class: 't-album', translate: 'no' }, it.album?.name ?? ''),
      h('button', { class: `fav-btn${fav ? ' on' : ''}`, type: 'button', title: 'Favourite', 'aria-label': 'Favourite', 'aria-pressed': String(fav), onclick: (e) => { e.stopPropagation(); toggleFavourite([path]); } }, icon('heart', 15)),
      h('span', { class: 't-dur' }, it.duration_secs ? fmtTime(it.duration_secs) : ''));
    r.addEventListener('contextmenu', itemMenu(it, list, i, !!opts.inList));
    return r;
  }

  const note = (t, cls = '') => h('p', { class: `rd-note ${cls}`.trim() }, t);
  const crumb = (label, fn) => button(label, fn, { iconName: 'chevronLeft', cls: 'crumb' });

  /** One shelf: songs as rows, anything else as a row of cards that scrolls sideways. */
  function shelf(s, page, c) {
    if (!s.items.length) return null;
    const songs = s.items.filter(isSong), mostly = songs.length >= s.items.length / 2;
    const inList = page.kind === 'album' || page.kind === 'playlist' || (c.kind === 'tab' && tab === 'library' && (libTab === 'songs' || libTab === 'history'));
    const head = h('div', { class: 'yt-shelf-head' }, s.title ? h('h2', { class: 'yt-shelf-title', translate: 'no' }, s.title) : null,
      s.more ? button('Show all', () => { stack.push({ kind: 'page', id: s.more.browse_id, params: s.more.params, title: s.title }); load(); }, { cls: 'crumb' }) : null);
    let bodyEl;
    if (mostly) {
      const rows = s.items.filter(isSong);
      const list = h('div', { class: 'yt-songs', role: 'list' });
      let shown = Math.min(rows.length, inList || s.items.length <= SHELF_SHOWN + 2 ? rows.length : SHELF_SHOWN);
      const fill = () => { list.replaceChildren(...rows.slice(0, shown).map((it, i) => songRow(it, rows, i, { numbered: inList, inList: inList || page.kind === 'artist' }))); };
      fill();
      const wrap = h('div', { class: 't-table yt-table' }, list);
      if (shown < rows.length) wrap.append(button(`Show ${rows.length - shown} more`, (e) => { shown = rows.length; fill(); e.currentTarget.remove(); }, { cls: 'sv-more' }));
      bodyEl = wrap;
    } else {
      const categories = s.items.every((i) => i.kind === 'category');
      const cards = h('div', { class: `yt-cards${categories ? ' is-categories' : ''}`, style: { '--tile': `${Math.min(getPrefs().library.albumSize ?? 190, 200)}px` } }, s.items.map(card));
      // A row of cards scrolls sideways: arrows appear on hover (or focus) and move it by most of a screenful.
      const slide = (dir) => cards.scrollBy({ left: dir * Math.max(200, cards.clientWidth * 0.85), behavior: 'smooth' });
      bodyEl = categories ? cards : h('div', { class: 'yt-rail' }, cards,
        h('button', { class: 'yt-arrow left', type: 'button', title: 'Scroll left', 'aria-label': 'Scroll left', onclick: () => slide(-1) }, icon('chevronLeft', 18)),
        h('button', { class: 'yt-arrow right', type: 'button', title: 'Scroll right', 'aria-label': 'Scroll right', onclick: () => slide(1) }, icon('chevronRight', 18)));
    }
    const more = s.continuation ? button('Show more', async (e) => {
      const b = e.currentTarget; b.disabled = true;
      try {
        const [sections, next] = await api.ytmusicMore(s.continuation);
        s.items.push(...sections.flatMap((x) => x.items)); s.continuation = next ?? null;
        render();
      } catch (err) { toast(msg(err), 'error'); b.disabled = false; }
    }, { cls: 'sv-more' }) : null;
    return h('section', { class: 'yt-shelf' }, head, bodyEl, more);
  }

  /** An artist's page opens with a wide banner: their picture large behind the name and the main buttons. */
  function artistHero(page, c) {
    const meta = [page.subtitle, page.stats].filter(Boolean).join(' \u00b7 ');
    const bg = coverOf(page.thumb, '');
    return h('div', { class: 'yt-hero', style: bg ? { '--hero': `url("${bg}")` } : {} },
      h('div', { class: 'yt-hero-text' },
        h('h2', { class: 'yt-hero-title', translate: 'no' }, page.title),
        meta ? h('div', { class: 'yt-hero-meta' }, meta) : null,
        h('div', { class: 'detail-actions' },
          button('Shuffle', () => playPage(c, page, 'shuffle'), { cls: 'primary', iconName: 'shuffle' }),
          button('Radio', () => playPage(c, page, 'play'), { iconName: 'radio' }),
          button('Add to queue', () => playPage(c, page, 'queue'), { iconName: 'queue' }),
          ...accountButtons(c, page))),
      page.description ? h('p', { class: 'yt-hero-desc', translate: 'no' }, page.description) : null);
  }

  /** The best match for a search: a large card with its picture, what it is, and a play button. */
  function topCard(it, page) {
    const kindName = { song: 'Song', video: 'Video', album: 'Album', artist: 'Artist', playlist: 'Playlist' }[it.kind] ?? '';
    const el = h('div', { class: `yt-topcard${it.kind === 'artist' ? ' is-artist' : ''}`, role: 'button', tabindex: '0', onclick: () => open(it), onkeydown: (e) => { if (e.key === 'Enter') open(it); } },
      cover(it.thumb, it.id, 'yt-top-cover', 480),
      h('div', { class: 'yt-top-text' },
        h('span', { class: 'yt-top-title', translate: 'no' }, it.title),
        h('span', { class: 'yt-top-sub', translate: 'no' }, [kindName, sub(it)].filter(Boolean).join(' \u00b7 ')),
        h('button', { class: 'btn primary yt-top-play', type: 'button', title: isSong(it) ? 'Play' : 'Open', 'aria-label': `${isSong(it) ? 'Play' : 'Open'} ${it.title}`, onclick: (e) => { e.stopPropagation(); open(it); } }, icon(isSong(it) ? 'play' : 'chevronRight', 16), isSong(it) ? ' Play' : ' Open')));
    el.addEventListener('contextmenu', itemMenu(it, [it], 0));
    return el;
  }

  function pageHead(page, c) {
    if (page.kind === 'artist') return artistHero(page, c);
    const round = page.kind === 'artist';
    const meta = [page.subtitle, page.stats].filter(Boolean).join(' · ');
    return h('div', { class: 'detail-head' }, cover(page.thumb, '', `detail-cover${round ? ' is-artist' : ''}`, 480),
      h('div', { class: 'detail-text' },
        h('h2', { class: 'detail-title', translate: 'no' }, page.title),
        page.artists?.length && page.kind !== 'artist' ? h('div', { class: 'detail-sub', translate: 'no' }, page.artists.map((a, i) => [i ? ', ' : '', a.id ? h('a', { class: 'yt-link', href: '#', onclick: (e) => { e.preventDefault(); gotoRef(a); } }, a.name) : a.name]).flat()) : null,
        meta ? h('div', { class: 'detail-meta' }, meta) : null,
        h('div', { class: 'detail-actions' },
          button(round ? 'Play radio' : 'Play', () => playPage(c, page, 'play'), { cls: 'primary', iconName: 'play' }),
          button('Shuffle', () => playPage(c, page, 'shuffle'), { iconName: 'shuffle' }),
          button('Add to queue', () => playPage(c, page, 'queue'), { iconName: 'queue' }),
          ...accountButtons(c, page))));
  }

  // ---- screens ----

  function setupBanner() {
    if (!tools || (tools.ytdlp_version && tools.deno_version)) return null;
    return h('div', { class: 'yt-banner' }, icon('info', 16),
      h('span', null, 'Browsing works now. To play songs, Redshift needs two helper programs (yt-dlp and Deno). It downloads them from GitHub and checks them against their published checksums.'),
      button('Set up', () => setView('settings'), { cls: 'primary' }));
  }

  function tabs() {
    return h('div', { class: 'yt-tabs', role: 'tablist', 'aria-label': 'YouTube Music' },
      (ytAccount.signedIn ? [...TABS, ['library', 'Library']] : TABS).map(([id, label]) => h('button', { class: 'yt-tab', type: 'button', role: 'tab', 'aria-selected': String(!text && tab === id && !stack.length), onclick: () => { tab = id; text = ''; search.value = ''; stack = []; load(); } }, label)),
      refreshBox());
  }

  /** How old the page is and a button to ask again (the pages are also refreshed by themselves when they get old). */
  function refreshBox() {
    if (!view || view.status !== 'done' || current().kind !== 'tab') return null;
    const busy = !!view.refreshing;
    const note = view.failed ? 'Could not refresh' : busy ? 'Updating\u2026' : view.at ? `Updated ${ago(view.at / 1000)}` : '';
    return h('div', { class: 'yt-refresh' },
      note ? h('span', { class: `hint yt-age${view.failed ? ' is-error' : ''}`, title: view.failed ?? '' }, note) : null,
      h('button', { class: 'btn yt-icon', type: 'button', title: 'Refresh this page', 'aria-label': 'Refresh this page', disabled: busy, onclick: refreshNow }, icon('refresh', 16)));
  }

  /** The mood chips of Home. Choosing one loads Home for that mood; choosing it again goes back. */
  function chips() {
    if (tab !== 'home' || !homeChips.length) return null;
    return h('div', { class: 'yt-chips', role: 'group', 'aria-label': 'Mood' },
      homeChips.map((c) => h('button', { class: 'yt-chip', type: 'button', 'aria-pressed': String(mood === c.params), onclick: () => { mood = mood === c.params ? '' : c.params; load(); } }, c.title)));
  }

  /** The parts of the Library, and a button to make a playlist. */
  function libChips() {
    if (tab !== 'library' || !ytAccount.signedIn) return null;
    return h('div', { class: 'yt-chips', role: 'group', 'aria-label': 'Library' },
      LIB.map(([id, label]) => h('button', { class: 'yt-chip', type: 'button', 'aria-pressed': String(libTab === id), onclick: () => { libTab = id; load(); } }, label)),
      libTab === 'playlists' ? button('New playlist', () => newPlaylist(), { cls: 'yt-chip', iconName: 'plus' }) : null,
      h('span', { class: 'yt-grow' }),
      h('span', { class: 'hint yt-age' }, ytAccount.syncing ? 'Syncing\u2026' : ytAccount.lastSync ? `Likes synced ${ago(ytAccount.lastSync)}` : 'Likes not synced yet'),
      button('Sync now', () => syncNow(), { cls: 'yt-chip', iconName: 'refresh' }));
  }

  function filters() {
    return h('div', { class: 'yt-filters', role: 'group', 'aria-label': 'Search for' },
      FILTERS.map(([id, label]) => h('button', { class: 'yt-chip', type: 'button', 'aria-pressed': String(filter === id), onclick: () => { filter = id; load(); } }, label)));
  }

  const skeleton = () => h('div', { class: 'detail ar-loading', 'aria-busy': 'true' },
    h('p', { class: 'hint ar-wait' }, 'Asking YouTube Music…'),
    h('div', { class: 'album-grid', style: { '--tile': `${getPrefs().library.albumSize ?? 190}px` } }, Array.from({ length: 10 }, () => h('div', { class: 'album-card ar-skel', 'aria-hidden': 'true' }, h('div', { class: 'lib-cover' }), h('span', { class: 'ar-skel-line' }), h('span', { class: 'ar-skel-line short' })))));

  function pageView(c, page) {
    const isPage = c.kind === 'page';
    const detailed = isPage && (page.kind === 'album' || page.kind === 'artist' || page.kind === 'playlist') && page.title;
    let sections = page.sections.map((s) => shelf(s, page, c)).filter(Boolean);
    // On a search for everything, the Top result sits beside the first list of songs, as in other music apps.
    if (c.kind === 'search' && !filter) {
      const ti = page.sections.findIndex((s) => s.title === 'Top result' && s.items.length);
      const si = page.sections.findIndex((s) => s.items.filter(isSong).length >= 2);
      if (ti >= 0 && si >= 0 && ti !== si) {
        const top = page.sections[ti], list = page.sections[si];
        const side = shelf({ ...list, items: list.items.slice(0, 5), more: null, continuation: null }, page, c);
        const rest = page.sections.filter((_, i) => i !== ti && i !== si).map((x) => shelf(x, page, c)).filter(Boolean);
        sections = [h('div', { class: 'yt-top' }, topCard(top.items[0], page), side), ...rest];
      }
    }
    const more = page.continuation ? button('Show more', async (e) => {
      const b = e.currentTarget; b.disabled = true;
      try {
        const [secs, next] = await api.ytmusicMore(page.continuation);
        const last = page.sections[page.sections.length - 1];
        for (const s of secs) { if (last && !s.title && s.items.every(isSong)) last.items.push(...s.items); else page.sections.push(s); }
        page.continuation = next ?? null; render();
      } catch (err) { toast(msg(err), 'error'); b.disabled = false; }
    }, { cls: 'sv-more' }) : null;
    const empty = !sections.length ? note(c.kind === 'search' ? 'Nothing found for that.' : 'YouTube Music returned nothing for this page.') : null;
    return h('div', { class: 'detail yt-page' },
      isPage ? crumb(stack.length > 1 ? `Back to ${stack[stack.length - 2].title || 'previous'}` : 'Back', back) : null,
      detailed ? pageHead(page, c) : (isPage && page.title ? h('h2', { class: 'detail-title yt-page-title', translate: 'no' }, page.title) : null),
      detailed && page.description && page.kind !== 'artist' ? h('p', { class: 'ar-desc', translate: 'no' }, page.description) : null,
      ...sections, empty, more);
  }

  function gate() {
    const o = online();
    if (!o.enabled) return h('div', { class: 'rd-gate' }, icon('globe', 28), h('h3', null, 'YouTube Music needs the network'),
      h('p', null, 'Redshift stays offline unless you allow it.'),
      button('Go online', async () => { if (await askToGoOnline()) { if (!online().ytmusic) await askToEnableYoutube(); } }, { cls: 'primary' }));
    return h('div', { class: 'rd-gate yt-intro' }, icon('ytmusic', 28), h('h3', null, 'Play from YouTube Music'),
      h('p', null, 'Browse and search YouTube Music and play its songs here, with your queue, playlists, favourites and stats working the same as for local files. Songs are streamed; if YouTube refuses that, the song being played is kept in a small folder (the newest six). It is lossy audio, and it is not an account: Redshift does not sign in.'),
      button('Turn on YouTube Music', () => askToEnableYoutube(), { cls: 'primary' }));
  }

  function render() {
    const keep = body.scrollTop;
    if (!ready()) { body.replaceChildren(gate()); return; }
    const c = current(), inTab = c.kind === 'tab';
    const bar = [setupBanner(), c.kind === 'search' ? filters() : inTab || !stack.length ? tabs() : null, inTab ? chips() : null, inTab ? libChips() : null];
    let main;
    if (!view || view.status === 'loading') main = skeleton();
    else if (view.status === 'error') main = h('div', { class: 'rd-note is-error' }, h('p', null, `Could not reach YouTube Music: ${view.error}`), button('Try again', () => load(true)));
    // The page is built once per load and put back as it was, so nothing in it (the pictures) is redrawn.
    else main = (view.el ??= pageView(c, view.page));
    body.replaceChildren(...bar.filter(Boolean), main);
    body.scrollTop = keep;
  }

  const refreshTools = async () => { try { tools = await api.ytmusicTools(); } catch { tools = null; } };
  const settled = debounce(() => { if (view?.status === 'done') render(); }, 300);
  on('settings', async () => { const was = ready(); if (was) await refreshTools(); if (was && !view) load(); else render(); });
  let acctWas = null;
  on('ytmusic-account', (a) => {
    const now = `${a.signedIn}|${a.account?.handle ?? ''}`;
    if (acctWas === null) { acctWas = now; return; }
    if (now === acctWas) return;
    acctWas = now; cache.clear(); homeChips = []; mine = null; // Home and the shelves are personal once signed in
    if (!a.signedIn && tab === 'library') { tab = 'home'; stack = []; }
    if (ready() && view) load(true); else render();
  });
  // The regular check (or Sync now) finished: what the Library shows may have changed, so it asks again behind the page.
  on('ytm-synced', () => { if (ready() && view?.status === 'done' && tab === 'library' && current().kind === 'tab') revalidate(current(), view.key); else for (const k of [...cache.keys()]) if (k.startsWith('t|library|')) cache.delete(k); });
  on('ytmusic-account', () => { if (view?.status === 'done') settled(); });
  on('player', settled);
  on('favs', settled);
  on('ytmusic-tools', async () => {
    const before = JSON.stringify(tools);
    await refreshTools();
    if (JSON.stringify(tools) !== before) render(); // the setup banner is the only thing that can change
  });
  render();
  if (ready()) refreshTools().then(() => load());
  return { reload: async () => { if (!ready()) { render(); return; } await refreshTools(); if (!view) load(); else render(); } };
}
