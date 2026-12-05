// The player bar that stays on every screen except Now playing, so the position and the main
// controls are never lost. Three levels: a thin bar (a line, play/pause, previous, next and a few
// small controls), the normal bar (the skin's own position bar and transport), and Now playing.

import { api } from './api.js';
import { on } from './bus.js';
import { act, setView, toggleFavourite } from './controller.js';
import { getPrefs, setPref } from './prefs.js';
import { duration, isLive, position, state } from './state.js';
import { clamp, h } from './util.js';
import { iconButton } from './ui/controls.js';
import { icon } from './ui/icons.js';
import { lifecycle } from './panels/common.js';
import * as seekPanel from './panels/seek.js';
import * as transportPanel from './panels/transport.js';

const LEVELS = { thin: 1, normal: 2 };
const level = () => (getPrefs().dock?.level === LEVELS.thin ? LEVELS.thin : LEVELS.normal);

export function mountDock(app) {
  const L = lifecycle();
  const put = (el, text) => { if (el.textContent !== text) el.textContent = text; };
  const setIcon = (btn, name, size) => { if (btn.dataset.ic !== name) { btn.dataset.ic = name; btn.replaceChildren(icon(name, size)); } };
  const setAttr = (el, k, v) => { if (el.getAttribute(k) !== v) el.setAttribute(k, v); };

  const title = h('span', { class: 'dk-title', translate: 'no' });
  const artist = h('span', { class: 'dk-artist', translate: 'no' });
  const info = h('div', { class: 'dk-info' }, title, artist);

  // ---- the thin level ----
  const fill = h('i');
  const line = h('div', { class: 'dk-line', role: 'slider', tabindex: '0', 'aria-label': 'Position', 'aria-valuemin': '0' }, fill);
  const prev = iconButton('prev', 'Previous', () => act(api.previous()), { size: 18, cls: 'dk-btn' });
  const play = h('button', { class: 'btn dk-play', type: 'button', 'aria-label': 'Play' });
  play.addEventListener('click', () => act(state.queue.entries.length ? api.togglePause() : Promise.resolve()));
  const next = iconButton('next', 'Next', () => act(api.next()), { size: 18, cls: 'dk-btn' });
  const heart = iconButton('heart', 'Favourite', () => { if (state.trackPath && !isLive()) toggleFavourite([state.trackPath]); }, { size: 17, cls: 'dk-btn fav-btn' });
  const mute = iconButton('volume', 'Mute', () => act(api.setMuted(!state.player.muted)), { size: 18, cls: 'dk-btn' });
  const time = h('span', { class: 'dk-time' });
  const thinControls = h('div', { class: 'dk-thin' }, prev, play, next, time, heart, mute);

  // ---- the normal level: the skin's own panels ----
  const normal = h('div', { class: 'dk-normal' });
  let panels = [];
  const mountNormal = () => {
    const t = h('div', { class: 'dk-transport' }), s = h('div', { class: 'dk-seek' });
    normal.replaceChildren(t, s);
    panels = [transportPanel.mount(t), seekPanel.mount(s)];
  };
  const unmountNormal = () => { panels.forEach((p) => { try { p?.destroy?.(); } catch (e) { console.error(e); } }); panels = []; normal.replaceChildren(); };

  // ---- the buttons at the end ----
  const size = h('button', { class: 'btn icon-btn dk-btn dk-size', type: 'button' });
  size.addEventListener('click', () => setPref('dock.level', level() === LEVELS.normal ? LEVELS.thin : LEVELS.normal));
  const open = iconButton('expand', 'Open Now playing', () => setView('now'), { size: 18, cls: 'dk-btn' });
  const ends = h('div', { class: 'dk-ends' }, size, open);

  const root = h('section', { class: 'dock', 'aria-label': 'Player bar', hidden: true }, line, info, thinControls, normal, ends);

  const paintSize = () => {
    const thin = level() === LEVELS.thin;
    root.dataset.level = thin ? 'thin' : 'normal';
    setIcon(size, thin ? 'chevronUp' : 'chevronDown', 18);
    const label = thin ? 'Bigger player bar' : 'Smaller player bar';
    if (size.title !== label) size.title = label;
    setAttr(size, 'aria-label', label);
    if (thin && panels.length) unmountNormal();
    else if (!thin && !panels.length) mountNormal();
  };

  const paint = () => {
    const t = state.track;
    root.hidden = !(t || state.trackPath);
    put(title, t?.title ?? '');
    put(artist, t?.artist ?? '');
    const playing = state.player.status === 'playing';
    setIcon(play, playing ? 'pause' : 'play', 20);
    setAttr(play, 'aria-label', playing ? 'Pause' : 'Play');
    const fav = !!state.trackPath && state.favs.has(state.trackPath);
    setAttr(heart, 'aria-pressed', String(fav));
    heart.classList.toggle('on', fav);
    heart.hidden = isLive();
    const m = state.player.muted;
    setIcon(mute, m || state.player.volume === 0 ? 'mute' : 'volume', 18);
    setAttr(mute, 'aria-pressed', String(m));
  };

  // The thin line and the time are moved by hand (a width, no canvas), only while the thin bar is showing.
  let scrub = null;
  const fmt = (s) => { s = Math.max(0, Math.floor(s)); return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`; };
  const tick = () => {
    if (root.hidden || root.dataset.level !== 'thin') return;
    const d = duration(), p = isLive() ? 1 : scrub ?? (d > 0 ? clamp(position() / d, 0, 1) : 0);
    const w = `${(p * 100).toFixed(2)}%`;
    if (fill.style.width !== w) fill.style.width = w;
    const secs = scrub != null ? scrub * d : position();
    put(time, isLive() ? 'LIVE' : `${fmt(secs)} / ${fmt(d)}`);
    setAttr(line, 'aria-valuenow', String(Math.round(secs)));
    setAttr(line, 'aria-valuemax', String(Math.round(d)));
  };
  const frac = (ev) => { const r = line.getBoundingClientRect(); return clamp((ev.clientX - r.left) / r.width, 0, 1); };
  line.addEventListener('pointerdown', (ev) => { if (ev.button !== 0 || !duration() || isLive()) return; line.setPointerCapture(ev.pointerId); scrub = frac(ev); tick(); });
  line.addEventListener('pointermove', (ev) => { if (scrub != null) { scrub = frac(ev); tick(); } });
  line.addEventListener('pointerup', () => {
    if (scrub == null) return;
    const target = scrub * duration(); scrub = null;
    state.player.position_secs = target; state.stamp = performance.now();
    act(api.seek(target)); tick();
  });
  line.addEventListener('pointercancel', () => { scrub = null; tick(); });
  line.addEventListener('keydown', (ev) => {
    const d = { ArrowRight: 5, ArrowLeft: -5, PageUp: 30, PageDown: -30 }[ev.key];
    if (d === undefined) return;
    ev.preventDefault();
    if (!isLive()) act(api.seek(clamp(position() + d, 0, duration())));
  });

  L.frame(tick, { whenPlaying: true });
  L.on(['status', 'track', 'player', 'queue', 'favs', 'ui'], () => { paint(); paintSize(); tick(); });
  on('view', () => tick());
  paint(); paintSize(); tick();
  app.append(root);
  // The views end above the bar (--dock-h), so it never covers anything.
  const reserve = () => { const hgt = root.offsetHeight; document.documentElement.style.setProperty('--dock-h', hgt ? `${hgt + 14}px` : '0px'); };
  const watch = new ResizeObserver(reserve);
  watch.observe(root);
  on('view', () => requestAnimationFrame(reserve));
  on('compare', () => requestAnimationFrame(reserve));
  addEventListener('resize', reserve);
  return { destroy: () => { watch.disconnect(); unmountNormal(); L.destroy(); root.remove(); } };
}
