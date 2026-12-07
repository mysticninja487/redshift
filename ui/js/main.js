// Starts the app: loads saved settings, builds the page, wires the views.

import { on } from './bus.js';
import { api, listen } from './api.js';
import { initController, setView, toggleSettings } from './controller.js';
import { startupChecks } from './online.js';
import { loadImportedFonts } from './fonts.js';
import { eqDrawerOpen, onEqDrawer, toggleEqDrawer } from './ui/eqdrawer.js';
import { initI18n } from './i18n.js';
import { initKeys } from './keys.js';
import { mountLayout } from './layout.js';
import { toggleAmbient } from './ambient.js';
import { sleepButton } from './sleep.js';
import { speedButton } from './speed.js';
import { frameCustom, initFrame, windowControls } from './winframe.js';
import { initHost } from './host.js';
import { cfg, featureOn, flushPrefs, followOtherWindows, getPrefs, isComparing, loadPrefs, set, setPref, setSkin, takeMigrated } from './prefs.js';
import { skins } from './skins.js';
import { state } from './state.js';
import { applyTheme } from './theme.js';
import { debounce, h, toast } from './util.js';
import { iconButton, select } from './ui/controls.js';
import { icon } from './ui/icons.js';

// The top bar has five places; the online sources are sub-tabs of Online.
const NAV = [['now', 'Now playing', 'record'], ['library', 'Local', 'library'], ['online', 'Online', 'globe'], ['stats', 'Stats', 'stats'], ['settings', 'Settings', 'settings']];
const ONLINE = [['radio', 'Radio', 'radio'], ['server', 'Your server', 'server'], ['archive', 'Internet Archive', 'archive'], ['ytmusic', 'YouTube Music', 'ytmusic']];
const isOnlineView = (v) => ONLINE.some(([id]) => id === v);
const LAST_ONLINE_KEY = 'redshift.online.tab';
/** Online opens on the source that was used last. */
const lastOnline = () => { try { const v = localStorage.getItem(LAST_ONLINE_KEY); if (isOnlineView(v)) return v; } catch { /* storage may be blocked */ } return ONLINE[0][0]; };
const rememberOnline = (v) => { try { localStorage.setItem(LAST_ONLINE_KEY, v); } catch { /* storage may be blocked */ } };
/** The row of sources at the top of each online screen. */
const onlineTabs = (active) => h('div', { class: 'lib-tabs subnav', role: 'tablist', 'aria-label': 'Online sources' },
  ONLINE.map(([id, label]) => h('button', { class: 'lib-tab', type: 'button', role: 'tab', 'aria-selected': String(id === active), onclick: () => setView(id) }, label)));

function buildChrome() {
  const nav = h('nav', { class: 'nav', 'aria-label': 'Sections' }, NAV.map(([id, label, ic]) =>
    h('button', { class: 'nav-btn', type: 'button', title: label, 'aria-label': label, dataset: { view: id }, onclick: () => (id === 'settings' ? toggleSettings() : setView(id === 'online' ? lastOnline() : id)) }, icon(ic, 16), h('span', null, label))));
  const skinSel = select({ label: 'Skin', value: getPrefs().skin, options: [], onChange: (v) => setSkin(v) });
  skinSel.classList.add('skin-select');
  // Shows the mode a click switches to: a sun while it's dark, a moon while it's light.
  const scheme = h('button', { class: 'btn icon-btn scheme-btn', type: 'button', onclick: () => set('color.scheme', document.documentElement.dataset.scheme === 'dark' ? 'light' : 'dark') });
  const paintScheme = () => {
    const dark = document.documentElement.dataset.scheme === 'dark';
    const label = dark ? 'Switch to light mode' : 'Switch to dark mode';
    scheme.title = label;
    scheme.setAttribute('aria-label', label);
    scheme.dataset.mode = dark ? 'dark' : 'light';
    scheme.replaceChildren(icon(dark ? 'sun' : 'moon', 20));
  };
  on('theme', paintScheme);
  paintScheme();

  // Quick switches for the Now Playing screen: lyrics, visualisers and the equaliser drawer.
  const lyricsBtn = iconButton('lyrics', 'Lyrics', () => setPref('features.lyrics', !featureOn('lyrics')), { cls: 'tool-btn tool-lyrics' });
  const vizBtn = iconButton('viz', 'Visualisers', () => setPref('features.viz', !featureOn('viz')), { cls: 'tool-btn tool-viz' });
  const queueBtn = iconButton('queue', 'Queue', () => setPref('features.queue', !featureOn('queue')), { cls: 'tool-btn tool-queue' });
  const eqBtn = iconButton('eq', 'Equaliser', (e) => toggleEqDrawer(e.currentTarget), { cls: 'tool-btn tool-eq' });
  const paintTools = () => {
    const l = featureOn('lyrics'), v = featureOn('viz'), q = featureOn('queue');
    lyricsBtn.setAttribute('aria-pressed', String(l)); lyricsBtn.title = lyricsBtn.ariaLabel = l ? 'Lyrics: on (click to hide)' : 'Lyrics: off (click to show)';
    vizBtn.setAttribute('aria-pressed', String(v)); vizBtn.title = vizBtn.ariaLabel = v ? 'Visualisers: on (click to hide)' : 'Visualisers: off (click to show)';
    queueBtn.setAttribute('aria-pressed', String(q)); queueBtn.title = queueBtn.ariaLabel = q ? 'Queue: on (click to hide)' : 'Queue: off (click to show)';
    eqBtn.setAttribute('aria-pressed', String(eqDrawerOpen()));
    lyricsBtn.classList.toggle('is-off', !l); vizBtn.classList.toggle('is-off', !v); queueBtn.classList.toggle('is-off', !q);
  };
  on('ui', paintTools);
  onEqDrawer(paintTools);
  paintTools();
  const nowTools = h('div', { class: 'now-tools', role: 'group', 'aria-label': 'Now playing tools' }, lyricsBtn, vizBtn, queueBtn, eqBtn);
  // Always visible whatever the skin does with the navigation links: settings are one click away.
  const mini = iconButton('pip', 'Mini player (Ctrl+M)', () => api.toggleMiniPlayer(), { cls: 'mini-btn-open' });
  const ambient = iconButton('ambient', 'Ambient mode (A)', () => toggleAmbient(), { cls: 'ambient-btn' });
  const full = iconButton('fullscreen', 'Fullscreen', () => (document.fullscreenElement ? document.exitFullscreen() : document.documentElement.requestFullscreen?.().catch(() => {})), { cls: 'full-btn' });
  // The menu lists the built-in skins and the person's own; it is rebuilt when that list changes.
  let listed = '';
  const fillSkins = () => {
    const key = skins.map((s) => `${s.id}\n${s.name}`).join('\n');
    if (key !== listed) { listed = key; skinSel.replaceChildren(...skins.map((s) => h('option', { value: s.id }, s.name))); }
    skinSel.set(getPrefs().skin);
  };
  fillSkins();
  on('ui', fillSkins);
  const current = (b, v) => (b.dataset.view === 'online' ? isOnlineView(v) : b.dataset.view === v);
  on('view', (v) => { if (isOnlineView(v)) rememberOnline(v); nav.querySelectorAll('.nav-btn').forEach((b) => b.setAttribute('aria-current', String(current(b, v)))); });
  nav.querySelectorAll('.nav-btn').forEach((b) => b.setAttribute('aria-current', String(current(b, state.view))));
  // With Redshift's own title bar the right-hand corner belongs to the window buttons, so the occasional
  // tools (speed, sleep timer, ambient, mini player, fullscreen) sit behind a "more" button.
  const custom = frameCustom();
  const secondary = [speedButton(), sleepButton(), ambient, mini, full];
  let tools = secondary;
  if (custom) {
    const group = h('div', { class: 'more-group', role: 'group', 'aria-label': 'More tools', hidden: true }, secondary);
    const moreBtn = iconButton('more', 'More: speed, sleep timer, ambient mode, mini player, fullscreen', () => setMore(group.hidden), { cls: 'more-btn', size: 20 });
    const away = (e) => { if (!group.contains(e.target) && !moreBtn.contains(e.target) && !e.target.closest('.rate-pop, .menu')) setMore(false); };
    const key = (e) => { if (e.key === 'Escape') { setMore(false); moreBtn.focus(); } };
    const setMore = (open) => {
      group.hidden = !open;
      moreBtn.setAttribute('aria-expanded', String(open));
      document[open ? 'addEventListener' : 'removeEventListener']('pointerdown', away, true);
      document[open ? 'addEventListener' : 'removeEventListener']('keydown', key, true);
    };
    moreBtn.setAttribute('aria-haspopup', 'true'); moreBtn.setAttribute('aria-expanded', 'false');
    // A dot on the button while the speed is changed or a sleep timer runs, since their badges are out of sight.
    new MutationObserver(() => moreBtn.classList.toggle('has-active', !!group.querySelector('.sleep-left:not([hidden])'))).observe(group, { subtree: true, attributes: true, attributeFilter: ['hidden'] });
    tools = [h('div', { class: 'more-wrap' }, moreBtn, group)];
  }
  const header = h('header', { class: 'chrome' },
    h('div', { class: 'brand' }, h('span', { class: 'brand-mark', 'aria-hidden': 'true' }), h('span', { class: 'brand-name' }, 'Redshift')),
    nav, h('div', { class: 'chrome-tools' }, nowTools, skinSel, scheme, ...tools), windowControls());
  initFrame(header);
  return header;
}

/** Background layers that skins show or hide with CSS: ghost type, sun, rings, side labels. */
function buildDecor() {
  const title = h('span', { class: 'd-title' }), artist = h('span', { class: 'd-artist' });
  const side = h('span', { class: 'd-side' }, 'REDSHIFT · MUSIC PLAYER');
  const el = h('div', { class: 'decor', 'aria-hidden': 'true' },
    h('i', { class: 'd-split' }), h('i', { class: 'd-sun' }), h('i', { class: 'd-ring' }), h('i', { class: 'd-ring d-ring2' }), h('i', { class: 'd-record' }),
    h('i', { class: 'd-ticks' }), title, artist, side, h('i', { class: 'd-corner tl' }), h('i', { class: 'd-corner tr' }), h('i', { class: 'd-corner bl' }), h('i', { class: 'd-corner br' }));
  const render = () => {
    const t = state.track;
    title.textContent = t?.title ?? 'Redshift';
    artist.textContent = t?.artist ?? '';
    document.title = t ? `${t.title}${t.artist ? ` · ${t.artist}` : ''}` : 'Redshift';
  };
  on('track', render); render();
  return el;
}

function buildViews(app) {
  const now = h('div', { id: 'now', class: 'view stage-grid' });
  const library = h('div', { id: 'library', class: 'view', hidden: true });
  const radio = h('div', { id: 'radio', class: 'view', hidden: true });
  const server = h('div', { id: 'server', class: 'view', hidden: true });
  const archive = h('div', { id: 'archive', class: 'view', hidden: true });
  const ytmusic = h('div', { id: 'ytmusic', class: 'view', hidden: true });
  const stats = h('div', { id: 'stats', class: 'view', hidden: true });
  const settings = h('div', { id: 'settings', class: 'view', hidden: true });
  for (const [id, el] of [['radio', radio], ['server', server], ['archive', archive], ['ytmusic', ytmusic]]) el.append(onlineTabs(id));
  const main = h('main', { class: 'views' }, now, library, radio, server, archive, ytmusic, stats, settings);
  app.append(main);
  mountLayout(now);
  const mounted = {};
  const loaders = { ytmusic: () => import('./views/ytmusic.js').then((m) => m.mountYtmusic(ytmusic)), archive: () => import('./views/archive.js').then((m) => m.mountArchive(archive)), server: () => import('./views/server.js').then((m) => m.mountServer(server)), radio: () => import('./views/radio.js').then((m) => m.mountRadio(radio)), library: () => import('./views/library.js').then((m) => m.mountLibrary(library)), stats: () => import('./views/stats.js').then((m) => m.mountStats(stats)), settings: () => import('./views/settings.js').then((m) => m.mountSettings(settings)) };
  // On a wide window Settings sits beside the live Now Playing view, so a change can be seen as it is made.
  // On a narrow one it fills the window, and "Hold to compare" shows Now Playing for as long as it is held.
  const SPLIT_MIN = 1020;
  const show = async (v) => {
    const root = document.documentElement;
    const split = v === 'settings' && innerWidth >= SPLIT_MIN;
    const peek = v === 'settings' && !split && isComparing();
    root.dataset.view = split || peek ? 'now' : v;
    root.dataset.split = String(split);
    root.dataset.compare = String(isComparing());
    now.hidden = !(v === 'now' || split || peek); library.hidden = v !== 'library'; radio.hidden = v !== 'radio'; server.hidden = v !== 'server'; archive.hidden = v !== 'archive'; ytmusic.hidden = v !== 'ytmusic'; stats.hidden = v !== 'stats'; settings.hidden = v !== 'settings';
    if (v !== 'now' && !mounted[v]) {
      mounted[v] = true;
      try { mounted[v] = await loaders[v](); } catch (e) { console.error(e); toast(`Could not open ${v}`, 'error'); mounted[v] = false; }
    } else if (v === 'library') mounted.library?.reload?.();
    else if (v === 'radio') mounted.radio?.reload?.();
    else if (v === 'server') mounted.server?.reload?.();
    else if (v === 'archive') mounted.archive?.reload?.();
    else if (v === 'ytmusic') mounted.ytmusic?.reload?.();
  };
  on('view', show);
  on('compare', () => show(state.view));
  addEventListener('resize', debounce(() => { if (state.view === 'settings') show('settings'); }, 150));
  show(state.view);
  addEventListener('keydown', (e) => { if (e.key === 'Escape' && state.view !== 'now' && !document.querySelector('.dialog-back,.popover,.menu')) { if (state.view === 'settings') toggleSettings(); else setView('now'); } });
}

async function bootMini() {
  document.documentElement.dataset.mini = 'true';
  const app = document.getElementById('app');
  const { mountMini } = await import('./mini.js');
  mountMini(app);
  document.documentElement.dataset.ready = 'true';
}

async function boot() {
  if (!window.__TAURI__) await import('../dev/mock.js');
  await loadPrefs();
  await initI18n();
  try { followOtherWindows(listen); } catch { /* plain browser: there is no other window */ }
  await loadImportedFonts();
  applyTheme();
  const app = document.getElementById('app');
  if (new URLSearchParams(location.search).has('mini')) {
    try { await initController(); } catch (e) { console.error(e); }
    return bootMini();
  }
  app.replaceChildren(h('div', { class: 'bg' }), buildDecor(), buildChrome());
  buildViews(app);
  import('./dock.js').then((m) => m.mountDock(app)).catch((e) => console.error('player bar', e));
  app.append(h('div', { class: 'grain' }));
  initKeys();
  initHost();
  import('./ytaccount.js').then((m) => m.initYtAccount()).catch((e) => console.warn(e));
  if (takeMigrated()) setTimeout(() => toast('Redshift now opens in the new Classic layout. Your other skins are still in the skin menu and Settings.'), 800);
  try { await initController(); } catch (e) { console.error(e); toast('Could not reach the audio engine', 'error'); }
  document.documentElement.dataset.ready = 'true';
  // Ask GitHub about a newer version a few seconds after start (the main window only, once).
  startupChecks();
  // Files opened with the player, or dropped on it, start playing; a hint shows while they hover.
  const drop = h('div', { class: 'drop-hint', hidden: true, 'aria-hidden': 'true' }, h('div', {}, icon('play', 28), h('b', {}, 'Drop to play'), h('span', {}, 'Songs, folders and playlists')));
  app.append(drop);
  try { listen('drop-hover', (on) => { drop.hidden = !on; }); listen('files-opened', (n) => { setView('now'); toast(n === 1 ? 'Playing 1 song' : `Playing ${n} songs`); }); } catch (e) { console.warn(e); }
  addEventListener('pagehide', flushPrefs);
  addEventListener('beforeunload', flushPrefs);
  // Pointer-down on a bare panel area drops focus from buttons so Space always means play/pause.
  window.__redshift = { cfg, state };
}

boot().catch((e) => { console.error(e); document.body.append(h('pre', { class: 'fatal' }, `Redshift could not start.\n${e?.stack ?? e}`)); });
