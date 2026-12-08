// Title, artist, album and the file's technical details.

import { setView, toggleFavourite } from '../controller.js';
import { get } from '../prefs.js';
import { isLive, state } from '../state.js';
import { isFavStation, radio, refreshStations, setStationFavourite, stationPlaying } from '../radio.js';
import { fmtKhz, h } from '../util.js';
import { pathChip } from '../output.js';
import { icon } from '../ui/icons.js';
import { lifecycle } from './common.js';

export function cover(cls = 'i-cover') {
  const img = h('img', { class: 'cover-img', alt: '', draggable: 'false' });
  const ph = h('div', { class: 'cover-ph' }, icon('note', 40));
  const el = h('div', { class: cls }, ph, img);
  const set = (url) => {
    if (!url) { img.removeAttribute('src'); el.classList.remove('has-cover'); return; }
    img.onload = () => el.classList.add('has-cover');
    img.onerror = () => el.classList.remove('has-cover');
    if (img.getAttribute('src') !== url) { el.classList.remove('has-cover'); img.src = url; }
  };
  return { el, set };
}

/** Text is only written when it differs, so a steady label is not redrawn on every update. */
const put = (el, text) => { if (el.textContent !== text) el.textContent = text; };

const CODEC = { flac: 'FLAC', opus: 'Opus', mp3: 'MP3', vorbis: 'Vorbis', wav: 'WAV', pcm: 'WAV', aac: 'AAC', alac: 'ALAC' };

export function mount(el) {
  const L = lifecycle();
  const art = cover();
  const title = h('h2', { class: 'i-title' });
  const heart = h('button', { class: 'fav-btn i-fav', type: 'button', title: 'Favourite', 'aria-label': 'Favourite', onclick: () => (isLive() ? favouriteStation() : state.trackPath && toggleFavourite([state.trackPath])) }, icon('heart', 20));
  const infoBtn = h('button', { class: 'i-infobtn', type: 'button', title: 'Song info (I)', 'aria-label': 'Song info', onclick: () => state.trackPath && import('../ui/songinfo.js').then((m) => m.openSongInfo(state.trackPath)) }, icon('info', 17));
  const titleRow = h('div', { class: 'i-title-row' }, title, h('span', { class: 'i-title-btns' }, infoBtn, heart));
  // Right-clicking the title (or anything in the title row) opens the same menu as a song in the library.
  titleRow.addEventListener('contextmenu', async (ev) => {
    if (!state.trackPath || isLive()) return;
    ev.preventDefault();
    const [{ showMenu }, { trackMenuItems }] = await Promise.all([import('../ui/menu.js'), import('../ui/trackmenu.js')]);
    showMenu(await trackMenuItems([state.trackPath]), ev.clientX, ev.clientY);
  });
  const artist = h('div', { class: 'i-artist' });
  const album = h('div', { class: 'i-album' });
  const pos = h('div', { class: 'i-pos' });
  const tech = h('ul', { class: 'i-tech' });
  const empty = h('div', { class: 'i-empty' },
    h('p', null, 'Add a music folder to start listening.'),
    h('button', { class: 'btn primary', type: 'button', onclick: () => setView('library') }, icon('folder', 16), 'Open library'));
  const text = h('div', { class: 'i-text' }, pos, titleRow, artist, album, tech, empty);
  el.append(h('div', { class: 'info' }, art.el, text));

  // The heart on a station keeps the station (not a file) in the Radio screen's favourites.
  async function favouriteStation() {
    const st = stationPlaying();
    if (st) await setStationFavourite(st, !isFavStation(st.url));
  }

  // In a side column the panel has to fit the column's height: it never cuts text off. If it is too tall, the
  // details become a row of chips, then the title and number shrink; the small cover takes the room that is left
  // (Auto), or the size chosen in Settings, and goes only when there is no room for even a small one.
  const infoEl = el.querySelector('.info'), SIZES = { small: 88, medium: 150, large: Infinity };
  let fitKey = '', watched = null;
  function fit(force = false) {
    const slot = el.closest('.slot');
    const mode = get('info.coverSize') ?? 'auto';
    if (slot && slot !== watched) { watched = slot; ro.observe(slot); }
    if (!slot || !slot.clientHeight) { if (infoEl.dataset.squeeze || fitKey) { delete infoEl.dataset.squeeze; delete infoEl.dataset.coverFit; infoEl.style.removeProperty('--ic'); fitKey = ''; } return; }
    const keyOf = () => [slot.clientHeight, infoEl.clientWidth, title.textContent, artist.textContent, techKey, albumKey, mode, !!get('info.cover'), !!get('info.format')].join('|');
    if (!force && keyOf() === fitKey) return;
    // The room is what the column, and any box inside it that clips, can show.
    let room = Infinity;
    for (let a = infoEl.parentElement; a; a = a.parentElement) {
      const cs = getComputedStyle(a);
      if (a === slot || cs.overflowY !== 'visible') room = Math.min(room, a.clientHeight - parseFloat(cs.paddingTop) - parseFloat(cs.paddingBottom));
      if (a === slot) break;
    }
    room -= 10; // a little clear space under the last line
    const column = getComputedStyle(infoEl).flexDirection === 'column';
    const colW = infoEl.clientWidth, gap = parseFloat(getComputedStyle(infoEl).rowGap) || 0, wantCover = column && !!get('info.cover');
    infoEl.dataset.measure = '1'; delete infoEl.dataset.coverFit; infoEl.style.removeProperty('--ic');
    let avail = 0, lvl = 0;
    const fixed = mode === 'auto' ? 0 : Math.min(SIZES[mode] ?? colW, colW);
    for (; lvl <= 4; lvl++) {
      infoEl.dataset.squeeze = String(lvl);
      avail = room - infoEl.offsetHeight - (column ? gap : 0);
      const need = !wantCover ? 0 : mode === 'auto' ? Math.min(colW, 120) : fixed;
      if (column ? avail >= need : infoEl.offsetHeight <= room) break;
    }
    delete infoEl.dataset.measure;
    if (!column && get('info.cover') && colW < 300) infoEl.dataset.coverFit = 'hide'; // a row too narrow for a cover and its text
    if (wantCover) {
      const size = mode === 'auto' ? Math.min(colW, avail) : Math.min(fixed, Math.max(avail, 0));
      if (size < 64) infoEl.dataset.coverFit = 'hide'; else infoEl.style.setProperty('--ic', `${Math.floor(size)}px`);
    }
    fitKey = keyOf();
  }
  const ro = new ResizeObserver(() => fit());
  ro.observe(el);
  L.add(() => ro.disconnect());

  // The panel is drawn on every position update; the lines are only rebuilt when their words change.
  let albumKey = null, techKey = null;
  function render() { draw(); fit(); }
  function draw() {
    const t = state.track, idle = !t, live = !idle && isLive();
    el.classList.toggle('is-idle', idle);
    art.el.hidden = !get('info.cover');
    art.set(state.coverUrl);
    put(title, idle ? 'Nothing playing' : t.title || 'Untitled');
    if (title.title !== title.textContent) title.title = title.textContent;
    heart.hidden = idle;
    infoBtn.hidden = idle || live;
    const fav = live ? isFavStation(state.trackPath) : !!state.trackPath && state.favs.has(state.trackPath);
    heart.classList.toggle('on', fav);
    if (heart.getAttribute('aria-pressed') !== String(fav)) heart.setAttribute('aria-pressed', String(fav));
    const heartTip = live ? (fav ? 'Remove station from favourites' : 'Add station to favourites') : fav ? 'Remove from favourites' : 'Add to favourites';
    if (heart.title !== heartTip) heart.title = heart.ariaLabel = heartTip;
    put(artist, idle ? '' : t.artist || '');
    const ak = idle ? '' : `${t.album || ''}\n${t.year || ''}`;
    if (ak !== albumKey) {
      albumKey = ak;
      album.replaceChildren(...(idle ? [] : [h('span', { class: 'i-album-name' }, t.album || ''), t.year ? h('span', { class: 'i-year' }, String(t.year)) : null].filter(Boolean)));
    }
    const idx = state.queue.entries.findIndex((e) => e.id === state.queue.current_entry);
    put(pos, idle || idx < 0 || live ? '' : `${String(idx + 1).padStart(2, '0')} / ${String(state.queue.entries.length).padStart(2, '0')}`);
    empty.hidden = !(idle && state.queue.entries.length === 0);
    if (idle || !get('info.format')) { if (techKey !== '') { techKey = ''; tech.replaceChildren(); } return; }
    const c = state.queue.current, now = live ? state.player.live : null;
    const bits = [];
    if (live) bits.push({ text: now?.reconnecting ? 'Reconnecting\u2026' : 'LIVE', tone: now?.reconnecting ? 'warn' : 'live' });
    if (c?.codec) bits.push(CODEC[c.codec] ?? c.codec.toUpperCase());
    if (c?.source_rate) bits.push(fmtKhz(c.source_rate));
    if (c?.bits_per_sample) bits.push(`${c.bits_per_sample}-bit`);
    else if (t.bitrate_kbps) bits.push(`${t.bitrate_kbps} kbps`);
    if (c?.source_channels) bits.push(c.source_channels === 1 ? 'Mono' : c.source_channels === 2 ? 'Stereo' : `${c.source_channels} ch`);
    if (live && now) {
      bits.push(now.lossless ? { text: 'Lossless', tone: 'perfect' } : { text: 'Lossy', tone: 'lossy' });
      if (!now.secure) bits.push({ text: 'Not encrypted', tone: 'warn' });
    }
    const chip = pathChip(state.player, c);
    if (chip) bits.push({ text: chip.text, tone: chip.tone });
    const rg = state.player.replaygain !== 'off' && !state.player.bit_perfect_mode && get('info.replaygain');
    const db = state.player.replaygain === 'album' ? t.replaygain_album_db ?? t.replaygain_track_db : t.replaygain_track_db ?? t.replaygain_album_db;
    if (rg && db != null) bits.push(`${db > 0 ? '+' : ''}${db.toFixed(1)} dB`);
    const tk = JSON.stringify(bits);
    if (tk !== techKey) {
      techKey = tk;
      tech.replaceChildren(...bits.map((b) => (typeof b === 'string' ? h('li', null, b) : h('li', { class: `tech-${b.tone}` }, b.text))));
    }
  }
  L.on(['track', 'queue', 'ui', 'player-event', 'favs', 'player', 'radio'], render);
  if (!radio.loaded) refreshStations();
  L.on('status', render);
  render();
  return { destroy: () => L.destroy() };
}
