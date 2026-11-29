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
import { debounce, fmtTime, h, toast } from '../util.js';
import { button } from '../ui/controls.js';
import { icon } from '../ui/icons.js';
import { showMenu } from '../ui/menu.js';
import { trackMenuItems } from '../ui/trackmenu.js';

const TABS = [['home', 'Home'], ['explore', 'Explore']];
const FILTERS = [['', 'All'], ['songs', 'Songs'], ['videos', 'Videos'], ['albums', 'Albums'], ['artists', 'Artists'], ['playlists', 'Playlists']];
const PAGE_ID = { home: 'FEmusic_home', explore: 'FEmusic_explore' };
const SHELF_SHOWN = 8;

const songPath = (id) => `ytmusic://${id}`;
const isSong = (it) => it.kind === 'song' || it.kind === 'video';
const hex = (s) => [...new TextEncoder().encode(s)].map((b) => b.toString(16).padStart(2, '0')).join('');
const coverOf = (thumb, id) => (thumb ? `ytmusic-cover://u.${hex(thumb)}` : id && /^[\w-]{11}$/.test(id) ? `ytmusic-cover://${id}` : '');
const msg = (e) => String(e?.message ?? e);
const names = (refs) => (refs ?? []).map((r) => r.name).join(', ');

export function mountYtmusic(root) {
  let tab = 'home', filter = '', text = '';
  /** What the screen shows: a tab's own page, or pages opened from it (newest last). */
  let stack = [];
  let view = null; // { key, page, status, error, token }
  let tools = null, token = 0;
  const cache = new Map();
  /** Pictures that already loaded once, so a screen that is drawn again does not flash empty squares. */
  const shown = new Set();

  const search = h('input', { class: 'text-input lib-search', type: 'search', placeholder: 'Search YouTube Music', 'aria-label': 'Search YouTube Music',
    oninput: debounce((e) => { text = e.target.value.trim(); stack = []; load(); }, 450) });
  const head = h('header', { class: 'v-head' }, h('h1', { class: 'v-title' }, 'YouTube Music'), h('div', { class: 'lib-tools' }, search));
  const body = h('div', { class: 'v-body lib-body sv-body yt-body' });
  root.append(head, body);

  const ready = () => { const o = online(); return !!(o.enabled && o.ytmusic); };
  const current = () => stack[stack.length - 1] ?? (text ? { kind: 'search' } : { kind: 'tab' });

  // ---- loading ----

  const keyOf = (c) => (c.kind === 'search' ? `s|${text}|${filter}` : c.kind === 'tab' ? `t|${tab}` : `p|${c.id}|${c.params ?? ''}`);

  async function fetchFor(c) {
    if (c.kind === 'search') return api.ytmusicSearch(text, filter || null);
    if (c.kind === 'tab') return api.ytmusicPage(PAGE_ID[tab], null);
    return api.ytmusicPage(c.id, c.params ?? null);
  }

  async function load(force = false) {
    if (!ready()) { render(); return; }
    const c = current(), key = keyOf(c), mine = ++token;
    if (!force && cache.has(key)) { view = { key, page: cache.get(key), status: 'done' }; render(); return; }
    view = { key, page: null, status: 'loading' }; render();
    try {
      const page = await fetchFor(c);
      if (mine !== token) return;
      cache.set(key, page);
      if (cache.size > 30) cache.delete(cache.keys().next().value);
      view = { key, page, status: 'done' };
    } catch (e) {
      if (mine !== token) return;
      view = { key, page: null, status: 'error', error: msg(e) };
    }
    render();
  }

  const open = (item) => {
    if (item.kind === 'category') stack.push({ kind: 'page', id: item.id, params: item.params, title: item.title });
    else if (isSong(item)) { play([item], 0, true); return; }
    else stack.push({ kind: 'page', id: item.id, title: item.title });
    load();
  };
  const back = () => { stack.pop(); load(); };
  const gotoRef = (ref) => { if (ref?.id) { stack.push({ kind: 'page', id: ref.id, title: ref.name }); load(); } };

  // ---- playing ----

  const idsOf = (items) => items.filter(isSong).map((i) => i.id);

  /** Plays songs from a list, starting at `at`. A lone song (`radio`) starts at once and its radio is queued behind it. */
  async function play(items, at, radio) {
    const songs = items.filter(isSong);
    const song = items[at];
    if (!song || !isSong(song)) return;
    if (radio) {
      await act(api.ytmusicPlay([song.id], 0));
      try {
        const q = await api.ytmusicWatch(song.id, null, true);
        const next = q.items.filter((i) => isSong(i) && i.id !== song.id).map((i) => songPath(i.id));
        if (next.length && state.trackPath === songPath(song.id)) await act(api.queueAppend(next));
      } catch (e) { /* the song plays; only the follow-ups are missing */ if (getPrefs().library.playMode === 'list') toast(msg(e), 'error'); }
      return;
    }
    await act(api.ytmusicPlay(songs.map((s) => s.id), songs.indexOf(song)));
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

  // ---- pieces ----

  function cover(thumb, id, cls = 'lib-cover', px = COVER.card) {
    const img = h('img', { class: 'cover-img', alt: '', loading: 'lazy', draggable: 'false' });
    const el = h('div', { class: cls }, h('div', { class: 'cover-ph' }, icon('note', 32)), img);
    const src = coverOf(thumb, id), url = src ? coverUrl(src, px) : null;
    if (url) {
      if (shown.has(url)) el.classList.add('has-cover');
      img.onload = () => { shown.add(url); el.classList.add('has-cover'); };
      img.src = url;
    }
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

  /** A song as a row: number or picture, title, artist, album, heart, time. */
  function songRow(it, list, i, opts = {}) {
    const path = songPath(it.id), playing = state.trackPath === path, fav = state.favs.has(path);
    const go = () => play(list, i, !opts.inList);
    const r = h('div', { class: `t-row yt-row${playing ? ' current' : ''}${opts.numbered ? '' : ' with-art'}`, role: 'listitem', tabindex: '-1', 'data-path': path, ondblclick: go, onkeydown: (e) => { if (e.key === 'Enter') go(); } },
      h('span', { class: 't-no' }, opts.numbered ? h('span', { class: 't-num', 'data-n': String(i + 1) }, playing ? icon('play', 12) : String(i + 1)) : cover(it.thumb, it.id, 'yt-thumb', COVER.row),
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
    const inList = page.kind === 'album' || page.kind === 'playlist';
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
      bodyEl = h('div', { class: `yt-cards${s.items.every((i) => i.kind === 'category') ? ' is-categories' : ''}`, style: { '--tile': `${Math.min(getPrefs().library.albumSize ?? 190, 200)}px` } }, s.items.map(card));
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

  function pageHead(page, c) {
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
          button('Add to queue', () => playPage(c, page, 'queue'), { iconName: 'queue' }))));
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
      TABS.map(([id, label]) => h('button', { class: 'yt-tab', type: 'button', role: 'tab', 'aria-selected': String(!text && tab === id && !stack.length), onclick: () => { tab = id; text = ''; search.value = ''; stack = []; load(); } }, label)));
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
    const sections = page.sections.map((s) => shelf(s, page, c)).filter(Boolean);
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
      detailed && page.description ? h('p', { class: 'ar-desc', translate: 'no' }, page.description) : null,
      ...sections, empty, more);
  }

  function gate() {
    const o = online();
    if (!o.enabled) return h('div', { class: 'rd-gate' }, icon('globe', 28), h('h3', null, 'YouTube Music needs the network'),
      h('p', null, 'Redshift stays offline unless you allow it.'),
      button('Go online', async () => { if (await askToGoOnline()) { if (!online().ytmusic) await askToEnableYoutube(); } }, { cls: 'primary' }));
    return h('div', { class: 'rd-gate yt-intro' }, icon('ytmusic', 28), h('h3', null, 'Play from YouTube Music'),
      h('p', null, 'Browse and search YouTube Music and play its songs here, with your queue, playlists, favourites and stats working the same as for local files. Songs are streamed, never saved. It is lossy audio, and it is not an account: Redshift does not sign in.'),
      button('Turn on YouTube Music', () => askToEnableYoutube(), { cls: 'primary' }));
  }

  function render() {
    const keep = body.scrollTop;
    if (!ready()) { body.replaceChildren(gate()); return; }
    const c = current(), inTab = c.kind === 'tab';
    const bar = [setupBanner(), c.kind === 'search' ? filters() : inTab || !stack.length ? tabs() : null];
    let main;
    if (!view || view.status === 'loading') main = skeleton();
    else if (view.status === 'error') main = h('div', { class: 'rd-note is-error' }, h('p', null, `Could not reach YouTube Music: ${view.error}`), button('Try again', () => load(true)));
    else main = pageView(c, view.page);
    body.replaceChildren(...bar.filter(Boolean), main);
    body.scrollTop = keep;
  }

  const refreshTools = async () => { try { tools = await api.ytmusicTools(); } catch { tools = null; } };
  /** The playing song and the hearts change often; the rows are updated where they stand, never rebuilt. */
  const sync = debounce(() => {
    for (const r of body.querySelectorAll('.yt-row')) {
      const path = r.dataset.path, playing = state.trackPath === path, fav = state.favs.has(path);
      if (r.classList.contains('current') !== playing) {
        r.classList.toggle('current', playing);
        const n = r.querySelector('.t-num');
        if (n) n.replaceChildren(...(playing ? [icon('play', 12)] : [n.dataset.n]));
      }
      const f = r.querySelector('.fav-btn');
      if (f && f.classList.contains('on') !== fav) { f.classList.toggle('on', fav); f.setAttribute('aria-pressed', String(fav)); }
    }
  }, 150);
  let drawnReady = null;
  on('settings', async () => {
    const now = ready();
    if (now === drawnReady && view) return; // nothing that this screen shows has changed
    drawnReady = now;
    if (now) await refreshTools();
    if (now && !view) load(); else render();
  });
  on('player', sync);
  on('favs', sync);
  on('ytmusic-tools', async () => { await refreshTools(); render(); });
  drawnReady = ready();
  render();
  if (ready()) refreshTools().then(() => load());
  return { reload: async () => { if (!ready()) { render(); return; } await refreshTools(); if (!view) load(); else render(); } };
}
