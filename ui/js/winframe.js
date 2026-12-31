// The window frame. Redshift draws its own title bar: the top bar is the drag handle and carries the
// minimise, maximise and close buttons, so the window looks the same as the rest of the app. The
// person can turn that off in Settings > Window to get the Windows title bar back. The mini player
// has its own look and never gets this.

import { h } from './util.js';

const win = () => window.__TAURI__?.window?.getCurrentWindow?.();
const KEY = 'redshift.frame';
const isMini = () => new URLSearchParams(location.search).has('mini');

/** True while Redshift draws the title bar itself. */
export const frameCustom = () => {
  if (isMini()) return false;
  try { return localStorage.getItem(KEY) !== 'system'; } catch { return true; }
};

const SVG = {
  min: '<path d="M2 6h8"/>',
  max: '<rect x="2.5" y="2.5" width="7" height="7"/>',
  restore: '<rect x="2.5" y="3.5" width="6" height="6"/><path d="M4 3.5V2.5h6v6h-1"/>',
  close: '<path d="M2.5 2.5l7 7M9.5 2.5l-7 7"/>',
};
const glyph = (name) => { const s = h('span', { class: 'wc-glyph', 'aria-hidden': 'true' }); s.innerHTML = `<svg viewBox="0 0 12 12" width="12" height="12" fill="none" stroke="currentColor" stroke-width="1">${SVG[name]}</svg>`; return s; };

const INTERACTIVE = 'button, a, input, select, textarea, label, [role="slider"], [role="tab"], [role="menuitem"], .select, .more-group';
const EDGES = [['North', 'n'], ['South', 's'], ['East', 'e'], ['West', 'w'], ['NorthWest', 'nw'], ['NorthEast', 'ne'], ['SouthWest', 'sw'], ['SouthEast', 'se']];

/** The three buttons, or null when the window keeps the system frame. */
export function windowControls() {
  if (!frameCustom()) return null;
  const w = win();
  const maxBtn = h('button', { class: 'wc wc-max', type: 'button', title: 'Maximise', 'aria-label': 'Maximise', onclick: () => w?.toggleMaximize?.() }, glyph('max'));
  const paint = async () => {
    let max = false;
    try { max = !!(await w?.isMaximized?.()); } catch { /* no window API: leave it as it was */ }
    document.documentElement.dataset.maximized = String(max);
    maxBtn.title = maxBtn.ariaLabel = max ? 'Restore' : 'Maximise';
    maxBtn.replaceChildren(glyph(max ? 'restore' : 'max'));
  };
  w?.onResized?.(paint);
  paint();
  return h('div', { class: 'win-ctl', role: 'group', 'aria-label': 'Window' },
    h('button', { class: 'wc wc-min', type: 'button', title: 'Minimise', 'aria-label': 'Minimise', onclick: () => w?.minimize?.() }, glyph('min')),
    maxBtn,
    h('button', { class: 'wc wc-close', type: 'button', title: 'Close', 'aria-label': 'Close', onclick: () => w?.close?.() }, glyph('close')));
}

/** Dragging by the top bar (double-click maximises), edge handles for resizing, and the system frame when asked for. */
export function initFrame(chrome) {
  const w = win();
  if (isMini()) return;
  if (!frameCustom()) { document.documentElement.dataset.frame = 'system'; w?.setDecorations?.(true)?.catch?.(() => {}); return; }
  document.documentElement.dataset.frame = 'custom';
  w?.setDecorations?.(false)?.catch?.(() => {});
  // mousedown, not pointerdown: only mouse events carry the click count in `detail` (a pointerdown's is always 0).
  // The second press maximises here too, as Windows' own drag may swallow the dblclick event.
  const press = (e) => { if (e.button !== 0) return; if (e.detail === 1) w?.startDragging?.(); else if (e.detail === 2) w?.toggleMaximize?.(); };
  chrome.addEventListener('mousedown', (e) => { if (!e.target.closest(INTERACTIVE)) press(e); });
  // Classic has no top bar, so a strip across the top of the page does the dragging there.
  const strip = h('div', { class: 'win-strip', 'aria-hidden': 'true' });
  strip.addEventListener('mousedown', press);
  document.body.append(strip);
  // Resize handles. Windows keeps a resize border on a window without a title bar, but not everywhere, so these cover the edges too.
  const grips = h('div', { class: 'win-grips', 'aria-hidden': 'true' }, EDGES.map(([dir, cls]) =>
    h('i', { class: `wg wg-${cls}`, onpointerdown: (e) => { if (e.button !== 0) return; e.preventDefault(); w?.startResizeDragging?.(dir); } })));
  document.body.append(grips);
  const fs = () => { document.documentElement.dataset.fullscreen = String(!!document.fullscreenElement); };
  document.addEventListener('fullscreenchange', fs);
}

/** Switch between Redshift's title bar and the system one. The page is rebuilt so the buttons appear or go. */
export function setFrame(custom) {
  try { localStorage.setItem(KEY, custom ? 'custom' : 'system'); } catch { /* it just comes back the old way next time */ }
  win()?.setDecorations?.(!custom)?.catch?.(() => {});
  location.reload();
}
