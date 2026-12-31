// Settings: every choice the person can make, grouped into tabs. Controls write straight to the
// current skin's overrides (prefs.set), so each skin keeps its own colours, fonts and layout.

import { frameCustom, setFrame } from '../winframe.js';
import { api, pickFile, pickSave } from '../api.js';
import { promptText } from '../ui/dialog.js';
import { emit, on } from '../bus.js';
import { t } from '../i18n.js';
import { setExcluded } from '../ui/exclude.js';
import { refreshServer } from '../server.js';
import { act, refreshPlayer, refreshSettings, refreshStats, setView } from '../controller.js';
import { ACTIONS, captureKeys, comboFor, comboFromEvent, prettyCombo, setCombo } from '../keys.js';
import { importFontFile, importedFonts, removeImportedFont } from '../fonts.js';
import { DEFAULT_AMBIENT, DEFAULT_MINI, DEFAULT_PREFS, setComparing, cfg, featureOn, getPrefs, isOverridden, resetSkin, set, setPref, setSkin, deleteLook, importLook, isCustomSkin, lookFile, renameLook, saveLook } from '../prefs.js';
import { ACCENTS, FONTS, PANELS, SLOTS, cleanFontName, fitsSlot, getSkin, skins } from '../skins.js';
import { icon } from '../ui/icons.js';
import { state } from '../state.js';
import { tokens } from '../theme.js';
import * as Col from '../color.js';
import { ago, clear, clone, getPath, h, toast } from '../util.js';
import { cancelSignIn, checkAccount, signIn, signInWithCookies, signOut, syncNow, ytAccount } from '../ytaccount.js';
import { askToEnableYoutube, askToGoOnline, checkForUpdates, online, openUpdateDialog, setOnline, updateStatus } from '../online.js';
import { changedKeys } from './changes.js';
import { VIZ, getViz, vizOptions } from '../viz/index.js';
import { mountViz } from '../viz/engine.js';
import { button, colorInput, iconButton, segmented, select, slider as bareSlider, toggle } from '../ui/controls.js';
import { mount as mountEq } from '../panels/eq.js';
import { confirmDialog } from '../ui/dialog.js';
import { aboutBlock, openHelp } from '../ui/help.js';
import { LANGUAGES } from '../i18n.js';
import { scrobbleGroup } from '../scrobbling.js';
import { offlineGroup } from '../offlinegroup.js';
import { outputLine, pathVerdict } from '../output.js';
import { MAX_PITCH, MAX_SPEED, MIN_SPEED, formatPitch, formatSpeed, getRate, isNormal, resetRate, setRate } from '../rate.js';

// [id, label, icon]. A tab with `SUBS` shows those as a second row of choices above its page.
const TABS = [
  ['general', 'General', 'settings'], ['appearance', 'Appearance', 'palette'], ['playback', 'Playback', 'play'], ['online', 'Online', 'globe'], ['discord', 'Discord', 'chat'], ['windows', 'Mini & ambient', 'pip'],
  ['keys', 'Shortcuts', 'keyboard'], ['help', 'Help & about', 'info'],
];
// The second row. The 'skin' entry only exists for skins that have options of their own, and is named after the skin.
const SUBS = {
  appearance: [['look', 'Skin & colour'], ['layout', 'Layout'], ['now', 'Now playing'], ['visual', 'Visualisers'], ['skin', '']],
  playback: [['playback', 'Playback'], ['eq', 'Equaliser']],
  windows: [['mini', 'Mini player'], ['ambient', 'Ambient mode']],
};
const PROVIDERS = [{ value: 'youtube_music', label: 'YouTube Music' }, { value: 'spotify', label: 'Spotify' }, { value: 'apple_music', label: 'Apple Music' }, { value: 'youtube', label: 'YouTube' }, { value: 'lastfm', label: 'Last.fm' }];
const HERO_MODES = [{ value: 'art', label: 'Cover art' }, { value: 'turntable', label: 'Turntable' }, { value: 'viz', label: 'Visualiser' }, { value: 'none', label: 'Nothing' }];
const SLOT_NAMES = { top: 'Top', left: 'Left', stage: 'Centre', right: 'Right', bottom: 'Bottom' };

// Rows that can be changed, so they can show it as it happens. Emptied each time a tab is drawn.
let liveRows = [];

/**
 * A labelled settings row. `path` (a setting of the current skin) or `gpath` (one every skin shares)
 * marks the row and adds a "back to default" button while the value differs from its default.
 */
function row(label, control, { hint, path, gpath, redo } = {}) {
  const key = path ? `skin:${path}` : gpath ? `shared:${gpath}` : null;
  const reset = key ? h('button', { class: 'row-reset', type: 'button', title: path ? 'Back to this skin\'s default' : 'Back to the default', 'aria-label': `Reset ${label}`, hidden: true,
    onclick: () => { if (path) set(path, undefined); else setPref(gpath, getPath(DEFAULT_PREFS, gpath)); (redo ?? (() => liveRender?.()))(); } }, 'Reset') : null;
  const el = h('div', { class: 'set-row' }, h('div', { class: 'set-label' }, h('span', null, label), hint && h('small', null, hint)), h('div', { class: 'set-control' }, control, reset));
  if (key) { liveRows.push({ key, el, reset }); markRow({ key, el, reset }, new Set(changedKeys(getPrefs()))); }
  return el;
}
let liveRender = null;
function markRow({ key, el, reset }, changed) {
  const on = changed.has(key);
  el.dataset.changed = String(on);
  if (reset) reset.hidden = !on;
}
const group = (title, ...rows) => h('section', { class: 'set-group' }, h('h3', null, title), ...rows);
const num = (v, d = 2) => +Number(v).toFixed(d);

/** A slider with its current value written out beside it, so the number is never a guess. */
function slider(opts) {
  const fmt = opts.format ?? ((v) => String(num(v)));
  const out = h('output', { class: 'set-val', 'aria-hidden': 'true' }, fmt(opts.value));
  const s = bareSlider({ ...opts, onInput: (v) => { out.textContent = fmt(v); opts.onInput?.(v); } });
  const move = s.set;
  s.set = (v) => { move(v); out.textContent = fmt(v); };
  return h('div', { class: 'set-slider' }, s, out);
}

export function mountSettings(root) {
  let tab = 'general';
  const sub = { appearance: 'look', playback: 'playback', windows: 'mini' }; // the remembered second-row choice of each tab
  const tabs = h('nav', { class: 'set-nav', role: 'tablist', 'aria-orientation': 'vertical', 'aria-label': 'Settings sections' }, TABS.map(([id, name, ic]) =>
    h('button', { class: 'set-tab', type: 'button', role: 'tab', dataset: { tab: id }, onclick: () => { tab = id; render(); body.scrollTop = 0; } }, icon(ic, 18), h('span', null, name))));
  // Hold to see the skin as it is without your changes: what did that setting actually do?
  const compareBtn = h('button', { class: 'cmp-btn', type: 'button', title: 'Hold to see this skin without your changes' }, icon('eye', 16), h('span', null, 'Hold to compare'));
  const badge = h('div', { class: 'cmp-badge', role: 'status', hidden: true });
  const hold = (on) => { setComparing(on); compareBtn.setAttribute('aria-pressed', String(on)); };
  compareBtn.addEventListener('pointerdown', (e) => { if (e.button === 0) hold(true); });
  compareBtn.addEventListener('keydown', (e) => { if ((e.key === ' ' || e.key === 'Enter') && !e.repeat) { e.preventDefault(); hold(true); } });
  compareBtn.addEventListener('keyup', (e) => { if (e.key === ' ' || e.key === 'Enter') hold(false); });
  for (const ev of ['pointerup', 'pointercancel', 'blur']) addEventListener(ev, () => hold(false));
  on('compare', (v) => {
    const any = changedKeys(getPrefs()).some((k) => k.startsWith('skin:'));
    badge.textContent = any ? `${getSkin(getPrefs().skin).name} without your changes` : 'You haven\'t changed this skin yet';
    badge.hidden = !v;
  });
  const head = h('header', { class: 'v-head' }, iconButton('close', 'Close and go back to Now playing', () => setView('now'), { cls: 'v-back' }), h('h1', { class: 'v-title' }, 'Settings'), compareBtn);
  const body = h('div', { class: 'v-body set-body' });
  root.append(head, h('div', { class: 'set-shell' }, tabs, body), badge);
  let previews = [];
  let renderedSkin = null;

  /** Rebuilds the current tab. Controls don't rebuild themselves while being dragged. */
  function render() {
    previews.forEach((p) => p.destroy?.()); previews = [];
    liveRows = [];
    captureKeys(false);
    renderedSkin = getPrefs().skin;
    const mine = getSkin(getPrefs().skin);
    const hasSkinOptions = !!mine.options?.length;
    if (sub.appearance === 'skin' && !hasSkinOptions) sub.appearance = 'look';
    tabs.querySelectorAll('.set-tab').forEach((b) => b.setAttribute('aria-selected', String(b.dataset.tab === tab)));
    const subs = (SUBS[tab] ?? []).filter(([id]) => id !== 'skin' || hasSkinOptions);
    const subNav = subs.length ? h('div', { class: 'set-subnav', role: 'tablist', 'aria-label': 'Section' }, subs.map(([id, name]) =>
      h('button', { class: 'set-subtab', type: 'button', role: 'tab', 'aria-selected': String(sub[tab] === id), onclick: () => { sub[tab] = id; render(); body.scrollTop = 0; } }, id === 'skin' ? `${mine.name} options` : name))) : null;
    const st = body.scrollTop;
    clear(body).append(...(subNav ? [subNav] : []), TAB_BUILDERS[subs.length ? `${tab}/${sub[tab]}` : tab]());
    body.scrollTop = st;
  }
  const again = () => render();
  liveRender = render;

  // Rows that differ from their default carry a dot and a Reset button; they follow along as things change.
  on('ui', () => {
    if (state.view !== 'settings') return;
    const keys = new Set(changedKeys(getPrefs()));
    liveRows = liveRows.filter((r) => r.el.isConnected);
    liveRows.forEach((r) => markRow(r, keys));
  });

  // ---------- Appearance ----------
  function appearance() {
    const c = cfg(), skin = skins.find((s) => s.id === getPrefs().skin);
    const cards = h('div', { class: 'skin-cards' }, skins.map((s) => {
      const p = s.palette[s.scheme];
      return h('button', { class: 'skin-card', type: 'button', 'aria-pressed': String(s.id === skin.id), onclick: () => { setSkin(s.id); render(); },
        style: { '--p-bg': p.bg, '--p-bg2': p.bg2, '--p-fg': p.fg, '--p-accent': p.accent } },
        h('span', { class: 'sc-preview' }, h('i', { class: 'sc-a' }), h('i', { class: 'sc-b' }), h('i', { class: 'sc-c' })),
        h('span', { class: 'sc-name' }, s.name, s.custom ? h('span', { class: 'sc-mine' }, 'Yours') : null), h('span', { class: 'sc-blurb' }, s.blurb));
    }));
    const mineRow = h('div', { class: 'set-row set-actions' },
      button('Save this look as a new skin…', async () => {
        const name = await promptText('Name your skin', { value: isCustomSkin() ? `${skin.name} copy` : `My ${skin.name}`, ok: 'Save skin' });
        if (name === null) return;
        if (!saveLook(name)) toast('That\'s the most skins you can keep. Delete one first.', 'error'); else toast(`Saved “${name}”`);
        render();
      }),
      isCustomSkin() ? button('Rename', async () => { const name = await promptText('Rename skin', { value: skin.name, ok: 'Rename' }); if (name !== null) { renameLook(skin.id, name); render(); } }) : null,
      isCustomSkin() ? button('Delete this skin', async () => { if (await confirmDialog('Delete skin?', `“${skin.name}” will be removed. Your music and the built-in skins aren\'t touched.`, { ok: 'Delete' })) { deleteLook(skin.id); render(); } }, { cls: 'danger' }) : null);

    const mode = c.color.mode;
    const colorBits = h('div', { class: 'color-bits' });
    // What the picker took from the cover that is playing, so a wrong-looking accent can be traced (hover for the colour codes).
    const artColours = () => {
      const a = state.art;
      if (!a) return h('span', { class: 'hint' }, '');
      const hex = (lch) => Col.lchToHex({ L: lch.L, C: lch.C, h: lch.h });
      const parts = a.grey ? [['Main tone', tokens.accent]] : [['Main tone', hex({ ...a.dominant, L: Math.min(Math.max(a.dominant.L, 0.25), 0.7), C: Math.max(a.dominant.C, 0.05) })], ['Accent', a.accent], ['Second accent', a.accent2]];
      return h('div', { class: 'swatches art-read' }, parts.map(([name, c]) => h('span', { class: 'swatch', title: `${name}: ${c}`, 'aria-label': `${name}: ${c}`, style: { '--sw': c } })));
    };
    const buildColorBits = () => {
      const m = cfg().color.mode, cc = cfg().color;
      clear(colorBits);
      if (m === 'preset') colorBits.append(h('div', { class: 'swatches', role: 'radiogroup', 'aria-label': 'Accent presets' }, ACCENTS.map((a) => h('button', { class: 'swatch', type: 'button', role: 'radio', title: a.name, 'aria-label': a.name, 'aria-checked': String(cc.preset === a.id), style: { '--sw': a.hex }, onclick: () => { set('color.preset', a.id); buildColorBits(); } }))));
      if (m === 'custom') colorBits.append(
        row('Accent', colorInput({ value: cc.accent ?? tokens.accent, label: 'Accent colour', onInput: (v) => set('color.accent', v) })),
        row('Background', colorInput({ value: cc.bg ?? tokens.bg, label: 'Background colour', onInput: (v) => set('color.bg', v) }), { hint: 'Leave alone to keep the skin\'s own.' }),
        row('Text', colorInput({ value: cc.fg ?? tokens.fg, label: 'Text colour', onInput: (v) => set('color.fg', v) })),
        h('div', { class: 'set-row' }, button('Clear custom colours', () => { set('color.accent', undefined); set('color.bg', undefined); set('color.fg', undefined); render(); })));
      if (m === 'art') colorBits.append(
        row('Cover strength', slider({ min: 0, max: 1, step: 0.05, value: cc.artMix, label: 'Cover colour strength', onInput: (v) => set('color.artMix', v), format: (v) => `${Math.round(v * 100)}%` }), { hint: 'How much the cover tints the whole interface. Black, white and grey covers give a grey or white accent.', path: 'color.artMix', redo: again }),
        row('Taken from the playing cover', artColours(), { hint: state.art ? '' : 'Nothing taken: no cover is playing, or it has no colour.' }));
    };
    buildColorBits();

    return h('div', { class: 'set-page' },
      group('Skin', h('p', { class: 'hint' }, 'A skin is a whole look: layout, type, decoration and a default visualiser. Your changes are remembered separately for each one. Like how this one turned out? Save it as a skin of your own.'), cards, mineRow,
        h('div', { class: 'set-row' }, button(isCustomSkin() ? 'Undo my changes to this skin' : 'Reset this skin to its defaults', async () => { if (await confirmDialog('Reset skin?', `All your changes to ${skin.name} since you ${isCustomSkin() ? 'saved it' : 'started'} will be forgotten.`, { ok: 'Reset' })) { resetSkin(); render(); } }))),
      group('Colour',
        row('Light or dark', segmented({ label: 'Colour scheme', options: [{ value: 'skin', label: 'Skin default' }, { value: 'dark', label: 'Dark' }, { value: 'light', label: 'Light' }], value: c.color.scheme, onChange: (v) => set('color.scheme', v) })),
        row('Accent from', segmented({ label: 'Where the accent colour comes from', options: [{ value: 'skin', label: 'Skin' }, { value: 'preset', label: 'Preset' }, { value: 'custom', label: 'Custom' }, { value: 'art', label: 'Album art' }], value: mode, onChange: (v) => { set('color.mode', v); buildColorBits(); } }), { hint: 'Album art follows the cover of whatever is playing.' }),
        colorBits,
        row('Glow', slider({ min: 0, max: 1, step: 0.05, value: c.color.glow, label: 'Glow', onInput: (v) => set('color.glow', v), format: (v) => `${Math.round(v * 100)}%` }), { path: 'color.glow', redo: again })),
      group('Type',
        row('Display font', fontSelect('type.display', skin.fonts.display), { hint: 'Titles and big numerals.', path: 'type.display', redo: again }),
        row('Body font', fontSelect('type.body', skin.fonts.body), { path: 'type.body', redo: again }),
        row('Mono font', fontSelect('type.mono', skin.fonts.mono), { hint: 'Times and technical details.', path: 'type.mono', redo: again }),
        importedFontList(),
        row('Text size', slider({ min: 0.8, max: 1.4, step: 0.05, value: c.type.scale, label: 'Text size', reset: 1, onInput: (v) => set('type.scale', v), format: (v) => `${Math.round(v * 100)}%` }), { path: 'type.scale', redo: again }),
        row('Letter spacing', slider({ min: -0.04, max: 0.2, step: 0.005, value: c.type.tracking, label: 'Letter spacing', reset: 0, onInput: (v) => set('type.tracking', v), format: (v) => `${num(v, 3)} em` }), { path: 'type.tracking', redo: again })),
      group('Shape & surface',
        row('Corner radius', slider({ min: 0, max: 40, step: 1, value: c.shape.radius ?? 4, label: 'Corner radius', onInput: (v) => set('shape.radius', v), format: (v) => `${v}px` }), { path: 'shape.radius', redo: again }),
        row('Spacing', segmented({ label: 'Spacing', options: [{ value: 'compact', label: 'Compact' }, { value: 'cozy', label: 'Cozy' }, { value: 'roomy', label: 'Roomy' }], value: c.shape.density, onChange: (v) => set('shape.density', v) }), { path: 'shape.density', redo: again }),
        row('Line weight', slider({ min: 0, max: 3, step: 0.5, value: c.shape.border, label: 'Line weight', onInput: (v) => set('shape.border', v), format: (v) => `${v}px` }), { path: 'shape.border', redo: again }),
        row('Shadows', slider({ min: 0, max: 2, step: 0.1, value: c.shape.shadow, label: 'Shadows', onInput: (v) => set('shape.shadow', v), format: (v) => `${Math.round(v * 100)}%` }), { path: 'shape.shadow', redo: again }),
        row('Frosted glass', slider({ min: 0, max: 1, step: 0.05, value: c.shape.glass, label: 'Frosted glass', onInput: (v) => set('shape.glass', v), format: (v) => `${Math.round(v * 100)}%` }), { path: 'shape.glass', redo: again }),
        row('Film grain', slider({ min: 0, max: 1, step: 0.05, value: c.shape.grain, label: 'Film grain', onInput: (v) => set('shape.grain', v), format: (v) => `${Math.round(v * 100)}%` }), { path: 'shape.grain', redo: again }),
        skin.hasDecor === false ? null : row('Decoration', toggle({ label: 'Decoration', value: c.decor, onChange: (v) => set('decor', v) }), { hint: 'Ghost headings, background shapes and similar flourishes.', path: 'decor', redo: again }),
        row('Reduce motion', segmented({ label: 'Reduce motion', options: [{ value: 'system', label: 'Follow system' }, { value: 'on', label: 'On' }, { value: 'off', label: 'Off' }], value: c.motion.reduce === true ? 'on' : c.motion.reduce === false ? 'off' : c.motion.reduce, onChange: (v) => set('motion.reduce', v) }), { path: 'motion.reduce', redo: again })),
      shareGroup(),
      resetGroup());
  }
  /**
   * A font chooser: the built-in fonts, fonts the person imported, any font installed on the PC
   * (typed by name), and a shortcut to import a font file. The choice is stored per skin.
   */
  function fontSelect(path, def) {
    const cur = cfg().type[path.split('.')[1]] ?? def;
    const builtin = FONTS.map((f) => ({ value: f.id, label: f.label }));
    const imported = importedFonts().map((f) => ({ value: `file:${f.file}`, label: `${f.family} (imported)` }));
    const extra = [];
    if (cur.startsWith('local:')) extra.push({ value: cur, label: `${cleanFontName(cur.slice(6))} (installed)` });
    if (cur.startsWith('file:') && !imported.some((o) => o.value === cur)) extra.push({ value: cur, label: `${cur.slice(5)} (missing)` });
    const options = [...builtin, ...imported, ...extra, { value: '__local', label: 'Installed font by name…' }, { value: '__import', label: 'Import a font file…' }];
    const sel = select({ label: path, value: cur, options, onChange: async (v) => {
      if (v === '__local') {
        const name = cleanFontName((await promptText('Installed font', { ok: 'Use font', placeholder: 'Font name, e.g. Segoe UI or Consolas' })) ?? '');
        if (name) set(path, `local:${name}`);
        return render();
      }
      if (v === '__import') {
        const f = await pickFile([{ name: 'Fonts', extensions: ['ttf', 'otf', 'woff', 'woff2'] }]).catch(() => null);
        if (f) {
          const entry = await act(importFontFile(f));
          if (entry) { set(path, `file:${entry.file}`); toast(`Imported ${entry.family}`); }
        }
        return render();
      }
      set(path, v);
    } });
    sel.classList.add('font-select');
    return sel;
  }
  function importedFontList() {
    const list = importedFonts();
    if (!list.length) return null;
    return h('div', { class: 'font-list' }, list.map((f) => h('div', { class: 'font-item' },
      h('span', { class: 'font-sample', style: { fontFamily: `"${cleanFontName(`Redshift import ${f.file}`)}", sans-serif` } }, f.family), h('small', null, f.file),
      iconButton('trash', `Remove ${f.family}`, async () => { if (await confirmDialog('Remove font?', `${f.family} will be deleted from Redshift's font folder. Skins using it fall back to a default font.`, { ok: 'Remove' })) { await act(removeImportedFont(f.file)); render(); } }, { size: 16 }))));
  }

  // ---------- Layout ----------
  function layout() {
    const c = cfg(), slots = clone(c.layout.slots);
    for (const s of SLOTS) slots[s] ??= [];
    const placement = (id) => SLOTS.find((s) => slots[s].includes(id)) ?? 'hidden';
    const commit = () => { set('layout.slots', slots); render(); };
    // A slot that is already full can't take another panel: it would run off the window.
    const roomIn = (slot, id) => placement(id) === slot || fitsSlot(slot, [...slots[slot], id]);
    const move = (id, to) => { if (to !== 'hidden' && !roomIn(to, id)) { toast(`The ${SLOT_NAMES[to].toLowerCase()} slot is full. Move or hide something there first.`); render(); return; } for (const s of SLOTS) slots[s] = slots[s].filter((x) => x !== id); if (to !== 'hidden') slots[to].push(id); commit(); };
    const nudge = (id, d) => { const s = placement(id); const a = slots[s]; const i = a.indexOf(id), j = i + d; if (j < 0 || j >= a.length) return; [a[i], a[j]] = [a[j], a[i]]; commit(); };

    const map = h('div', { class: 'layout-map', 'aria-label': 'Where each panel sits' }, SLOTS.map((s) => h('div', { class: `lm-slot lm-${s}` }, h('b', null, SLOT_NAMES[s]), slots[s].map((id) => h('span', { class: 'lm-chip' }, PANELS.find((p) => p.id === id)?.name ?? id)))));
    const table = h('div', { class: 'panel-table' }, PANELS.map((p) => {
      const where = placement(p.id);
      return h('div', { class: `pt-row${where === 'hidden' ? ' off' : ''}` },
        h('div', { class: 'pt-name' }, h('b', null, p.name), h('small', null, p.blurb)),
        select({ label: `${p.name} position`, value: where, options: [...SLOTS.map((s) => (roomIn(s, p.id) ? { value: s, label: SLOT_NAMES[s] } : { value: s, label: `${SLOT_NAMES[s]} (full)`, disabled: true })), { value: 'hidden', label: 'Hidden' }], onChange: (v) => move(p.id, v) }),
        h('span', { class: 'pt-order' }, iconButton('chevronDown', `Move ${p.name} later`, () => nudge(p.id, 1), { size: 16, cls: 'down' }), iconButton('chevronDown', `Move ${p.name} earlier`, () => nudge(p.id, -1), { size: 16, cls: 'up' })));
    }));
    const size = (key, label, max) => { const side = key === 'left' || key === 'right'; return row(label, slider({ min: side ? 180 : 0, max, step: 10, value: Math.max(side ? 180 : 0, c.layout.sizes[key] || 0), label, onInput: (v) => set(`layout.sizes.${key}`, v), format: (v) => (v ? `${v}px` : 'Auto') }), { path: `layout.sizes.${key}`, redo: again }); };
    return h('div', { class: 'set-page' },
      group('Panels', h('p', { class: 'hint' }, 'Put each panel where you want it, or hide it. A panel adapts its look to the slot it lands in. A column holds about three tall panels and a strip five, so a full slot is greyed out.'),
        row('Show queue', toggle({ label: 'Show queue', value: featureOn('queue'), onChange: (v) => setPref('features.queue', v) }), { hint: 'A quick switch for the queue panel in every skin. Also on the Now Playing tools (Shift+Q).', gpath: 'features.queue' }), map, table,
        h('div', { class: 'set-row' }, button('Default layout for this skin', () => { set('layout.slots', undefined); render(); }))),
      group('Sizes', size('left', 'Left column', 560), size('right', 'Right column', 560), size('top', 'Top strip', 300), size('bottom', 'Bottom strip', 300),
        row('Mirror left and right', toggle({ label: 'Mirror left and right', value: c.layout.flip, onChange: (v) => set('layout.flip', v) }), { path: 'layout.flip', redo: again })));
  }


  /** The turntable centrepiece's own settings: shared by the Turntable skin's page and the centrepiece group. */
  function turntableRows() {
    const c = cfg();
    return [
      row('Spinning record', toggle({ label: 'Spinning record', value: c.motion.spin, onChange: (v) => set('motion.spin', v) }), { hint: 'The record turns while a song plays.', path: 'motion.spin', redo: again }),
      row('Tonearm', toggle({ label: 'Tonearm', value: c.hero.tonearm, onChange: (v) => set('hero.tonearm', v) }), { path: 'hero.tonearm', redo: again }),
      row('Plinth', toggle({ label: 'Plinth', value: c.hero.plinth, onChange: (v) => set('hero.plinth', v) }), { path: 'hero.plinth', redo: again }),
      row('Label', segmented({ label: 'Record label', options: [{ value: 'art', label: 'Cover' }, { value: 'accent', label: 'Accent' }], value: c.hero.label, onChange: (v) => set('hero.label', v) }), { path: 'hero.label', redo: again }),
    ];
  }

  // ---------- Skin options (only the current skin's own) ----------
  function skinTab() {
    const c = cfg(), skin = getSkin(getPrefs().skin);
    const REG = {
      turntable: () => group('Turntable', ...turntableRows()),
      glitch: () => group('Glitch', row('Glitch on the beat', toggle({ label: 'Glitch on the beat', value: c.hero.glitch, onChange: (v) => set('hero.glitch', v) }), { hint: 'The cover and title tear briefly on strong beats.', path: 'hero.glitch', redo: again })),
      paper: () => group('Print look',
        row('Red sun', toggle({ label: 'Sun behind the cover', value: c.hero.sun, onChange: (v) => set('hero.sun', v) }), { path: 'hero.sun', redo: again }),
        row('Halftone cover', toggle({ label: 'Halftone cover', value: c.hero.halftone, onChange: (v) => set('hero.halftone', v) }), { hint: 'Prints the cover as a coarse dot screen.', path: 'hero.halftone', redo: again })),
    };
    const o = skin.options ?? [], parts = [];
    if (o.includes('tonearm')) parts.push(REG.turntable());
    if (o.includes('glitch')) parts.push(REG.glitch());
    if (o.includes('sun') || o.includes('halftone')) parts.push(REG.paper());
    return h('div', { class: 'set-page' }, h('p', { class: 'hint' }, `These only exist in ${skin.name}. Switch skin and they are replaced by that skin's own options, if it has any.`), ...parts);
  }


  // ---------- Ambient mode ----------
  function ambientPage() {
    const a = { ...DEFAULT_AMBIENT, ...(getPrefs().ambient ?? {}) };
    const put = (k) => (v) => setPref(`ambient.${k}`, v);
    const vizOpts = [{ value: 'auto', label: 'Same as the skin' }, ...VIZ.map((v) => ({ value: v.id, label: v.name }))];
    return h('div', { class: 'set-page' },
      group('Ambient mode', h('p', { class: 'hint' }, 'Turns the whole window into one thing to look at: the visualiser, the lyrics, or both. Open it with the top-bar button or A, leave with Esc. Inside it, 1, 2 and 3 switch views and V changes the visualiser.'),
        row('Opens as', segmented({ label: 'Ambient mode opens as', options: [{ value: 'viz', label: 'Visualiser' }, { value: 'lyrics', label: 'Lyrics' }, { value: 'both', label: 'Both' }], value: a.mode, onChange: put('mode') }), { hint: 'It also remembers the last view you used.', gpath: 'ambient.mode' }),
        row('Fullscreen', toggle({ label: 'Go fullscreen', value: a.fullscreen, onChange: put('fullscreen') }), { hint: 'Fills the screen. Off keeps it inside the window. The screen is kept awake either way while ambient mode is open.', gpath: 'ambient.fullscreen' })),
      group('Look',
        row('Visualiser', select({ label: 'Ambient visualiser', value: a.viz, options: vizOpts, onChange: put('viz') }), { hint: 'Its own options are under Visualisers.', gpath: 'ambient.viz' }),
        row('Background', segmented({ label: 'Ambient background', options: [{ value: 'cover', label: 'Blurred cover' }, { value: 'theme', label: 'Skin colour' }, { value: 'black', label: 'Black' }], value: a.bg, onChange: put('bg') }), { hint: 'Blurred cover is the heaviest on the graphics card. Reduce effects softens it.', gpath: 'ambient.bg' }),
        row('Lyrics size', slider({ min: 0.6, max: 1.6, step: 0.05, value: a.lyricsSize, label: 'Ambient lyrics size', onInput: put('lyricsSize'), format: (v) => `${Math.round(v * 100)}%` }), { gpath: 'ambient.lyricsSize' })),
      group('Controls',
        row('Hide controls after', segmented({ label: 'Hide controls after', options: [{ value: 2, label: '2 s' }, { value: 3, label: '3 s' }, { value: 5, label: '5 s' }, { value: 0, label: 'Never' }], value: a.hideAfter, onChange: put('hideAfter') }), { hint: 'Move the mouse to bring them back.', gpath: 'ambient.hideAfter' }),
        row('Track title', segmented({ label: 'Track title', options: [{ value: 'controls', label: 'With controls' }, { value: 'always', label: 'Always' }, { value: 'never', label: 'Never' }], value: a.title, onChange: put('title') }), { hint: 'With controls also shows it for a few seconds when a new song starts.', gpath: 'ambient.title' })),
      group('Reset', h('div', { class: 'set-row' }, button('Back to the defaults', () => { setPref('ambient', { ...DEFAULT_AMBIENT }); render(); }))));
  }

  // ---------- Mini player ----------
  function miniPage() {
    const m = { ...DEFAULT_MINI, ...(getPrefs().mini ?? {}) };
    const put = (k) => (v) => setPref(`mini.${k}`, v);
    const pct = (v) => `${Math.round(v)}%`;
    return h('div', { class: 'set-page' },
      group('Window',
        row('Keep on top', toggle({ label: 'Keep the mini player on top', value: m.onTop, onChange: put('onTop') }), { hint: 'It stays above other windows. Also the pin button on the mini player itself.', gpath: 'mini.onTop' }),
        row('Opens as', segmented({ label: 'Mini player opens as', options: [{ value: 'last', label: 'Last used' }, { value: 'compact', label: 'Compact' }, { value: 'expanded', label: 'Expanded' }], value: m.open, onChange: put('open') }), { hint: 'Drag the bottom-right corner of the mini player to resize it. Each size is remembered.', gpath: 'mini.open' }),
        row('Expanded list', segmented({ label: 'Expanded list', options: [{ value: 'queue', label: 'Up next' }, { value: 'lyrics', label: 'Lyrics' }], value: m.list, onChange: put('list') }), { hint: 'What the expanded player shows beside the cover.', gpath: 'mini.list' })),
      group('Look',
        row('Background', segmented({ label: 'Mini player background', options: [{ value: 'cover', label: 'Blurred cover' }, { value: 'theme', label: 'Skin colour' }, { value: 'accent', label: 'Accent tint' }], value: m.bg, onChange: put('bg') }), { gpath: 'mini.bg' }),
        row('Opacity', slider({ min: 40, max: 100, step: 5, value: m.opacity, label: 'Mini player opacity', onInput: put('opacity'), format: pct }), { hint: 'Lower lets what is behind it show through.', gpath: 'mini.opacity' }),
        row('Corner radius', slider({ min: 0, max: 32, step: 2, value: m.radius, label: 'Mini player corner radius', onInput: put('radius'), format: (v) => `${v} px` }), { gpath: 'mini.radius' }),
        h('p', { class: 'hint' }, 'The mini player takes its colours and fonts from the current skin.')),
      group('Show',
        row('Cover in the compact player', toggle({ label: 'Cover in the compact player', value: m.cover, onChange: put('cover') }), { gpath: 'mini.cover' }),
        row('Artist and album', toggle({ label: 'Artist and album', value: m.artist, onChange: put('artist') }), { gpath: 'mini.artist' }),
        row('Progress line in the compact player', toggle({ label: 'Progress line in the compact player', value: m.progress, onChange: put('progress') }), { gpath: 'mini.progress' })),
      group('Reset', h('div', { class: 'set-row' }, button('Back to the defaults', () => { setPref('mini', { ...DEFAULT_MINI }); render(); }))));
  }

  // ---------- Visualisers ----------
  function visual() {
    const c = cfg();
    const pickGrid = (target, current) => h('div', { class: 'viz-grid' }, VIZ.map((v) => {
      const cv = h('canvas', { class: 'viz-thumb', width: 160, height: 80 });
      const card = h('button', { class: 'viz-card', type: 'button', 'aria-pressed': String(v.id === current), onclick: () => { set(target, v.id); render(); } }, cv, h('span', { class: 'vc-name' }, v.name), h('span', { class: 'vc-blurb' }, v.blurb));
      requestAnimationFrame(() => { try { previews.push(mountViz(cv, { id: v.id })); } catch (e) { console.warn('preview failed', v.id, e); } });
      return card;
    }));
    const heroTarget = c.hero.mode === 'viz' ? 'hero.viz' : 'viz.main';
    const optionsFor = (id) => {
      const v = getViz(id);
      if (!v) return null;
      return h('div', { class: 'viz-options' }, v.options.map((o) => {
        const cur = vizOptions(id)[o.key];
        const ctl = o.type === 'toggle'
          ? toggle({ label: o.label, value: cur, onChange: (val) => set(`viz.opts.${id}.${o.key}`, val) })
          : slider({ min: o.min, max: o.max, step: o.step, value: cur, label: o.label, reset: o.def, onInput: (val) => set(`viz.opts.${id}.${o.key}`, val), format: (val) => String(num(val)) });
        return row(o.label, ctl, { path: `viz.opts.${id}.${o.key}`, redo: again });
      }));
    };
    const cur = c.hero.mode === 'viz' ? c.hero.viz : c.viz.main;
    return h('div', { class: 'set-page' },
      group('Visualisers', row('Show visualisers', toggle({ label: 'Show visualisers', value: featureOn('viz'), onChange: (v) => setPref('features.viz', v) }), { hint: 'Switch off to hide every visualiser and the level meters in all skins. Also on the Now Playing top bar (Shift+V).', gpath: 'features.viz' })),
      group('Centrepiece', row('Shows', segmented({ label: 'Centrepiece', options: HERO_MODES, value: c.hero.mode, onChange: (v) => { set('hero.mode', v); render(); } }), { path: 'hero.mode', redo: again }),
        // A skin that owns these shows them under its own heading instead (see skinTab).
        c.hero.mode === 'turntable' && !getSkin(getPrefs().skin).options?.includes('tonearm') ? h('div', null, ...turntableRows()) : null),
      group(c.hero.mode === 'viz' ? 'Centrepiece visualiser' : 'Main visualiser', pickGrid(heroTarget, cur), optionsFor(cur)),
      group('Visualiser panel', h('p', { class: 'hint' }, 'The Visualiser and Level meters panels can sit anywhere (see Layout).'), pickGrid('viz.side', c.viz.side), optionsFor(c.viz.side)),
      group('Drawing',
        row('Colour', select({ label: 'Visualiser colour', value: c.viz.color, options: [{ value: 'accent', label: 'Accent' }, { value: 'fg', label: 'Text colour' }, { value: 'gradient', label: 'Accent gradient' }, { value: 'art', label: 'Cover colours' }, { value: 'rainbow', label: 'Rainbow' }], onChange: (v) => set('viz.color', v) }), { path: 'viz.color', redo: again }),
        row('Frame rate', segmented({ label: 'Visualiser frame rate', options: [{ value: 30, label: '30' }, { value: 60, label: '60' }, { value: 120, label: '120' }], value: c.viz.fps, onChange: (v) => set('viz.fps', v) }), { hint: 'Lower saves battery.', path: 'viz.fps', redo: again })),
      group('Performance', h('p', { class: 'hint' }, 'Redshift stops animating when nothing is moving, so a paused player is nearly idle. These two cut the cost while music plays.'),
        row('Reduce effects', toggle({ label: 'Reduce effects', value: !!getPrefs().perf?.lite, onChange: (v) => setPref('perf.lite', v) }), { hint: 'Drops the blur behind panels, blend modes and film grain, and caps the visualiser at 30 fps. Looks a little flatter; uses much less GPU.', gpath: 'perf.lite' }),
        row('Slow down in the background', toggle({ label: 'Slow down in the background', value: getPrefs().perf?.background !== false, onChange: (v) => setPref('perf.background', v) }), { hint: 'Caps the visualiser at 20 fps while the window is not focused.', gpath: 'perf.background' })));
  }

  // ---------- Equaliser ----------
  // The same equaliser panel as the Now Playing drawer, mounted here so it can be set without leaving Settings.
  function eqTab() {
    const host = h('div', { class: 'eq-host eq-inline' });
    const panel = mountEq(host);
    previews.push(panel);
    return h('div', { class: 'set-page' }, group('Equaliser', h('p', { class: 'hint' }, 'Ten bands, a pre-amp, built-in presets and your own saved presets. Changes apply immediately. Press E on the Now Playing screen to open it as a drawer instead. Double-click a band to reset it.'), host));
  }

  // ---------- Playback ----------
  /** What the sound path is doing right now; keeps itself current while Settings is open. */
  function outputReadout() {
    const box = h('div', { class: 'out-read', role: 'status' });
    const paint = () => {
      const p = state.player, cur = state.queue.current, v = pathVerdict(p, cur);
      const line = outputLine(p);
      const kids = [h('div', { class: 'out-line' }, line || 'No output yet')];
      if (p.exclusive && !p.output?.exclusive && p.output?.fallback) kids.push(h('div', { class: 'out-note warn' }, `Exclusive mode didn’t start: ${p.output.fallback}`));
      if (v) kids.push(h('div', { class: `out-note ${v.kind}` }, v.kind === 'perfect' ? 'Bit-perfect: this song reaches the device untouched.' : v.reasons.join(' · ')));
      box.replaceChildren(...kids);
    };
    paint();
    const offs = [on('player', paint), on('track', paint)];
    previews.push({ destroy: () => offs.forEach((f) => f()) });
    return box;
  }

  function playback() {
    const p = state.player;
    const dev = h('div', { class: 'set-row-inline' }, select({ label: 'Output device', value: '', options: [{ value: '', label: 'Loading…' }] }));
    api.outputDevices().then((list) => {
      const sel = select({ label: 'Output device', value: state.settings?.device ?? '', options: [{ value: '', label: 'System default' }, ...list.map((d) => ({ value: d.id, label: d.is_default ? `${d.name} (default)` : d.name }))], onChange: async (v) => { await act(api.setOutputDevice(v || null)); refreshPlayer(); } });
      dev.replaceChildren(sel);
    }).catch(() => dev.replaceChildren(h('span', { class: 'hint' }, 'Devices unavailable.')));
    return h('div', { class: 'set-page' },
      group('Transitions', row('Crossfade', slider({ min: 0, max: 12, step: 0.5, value: p.crossfade_secs, label: 'Crossfade', onChange: (v) => act(api.setCrossfade(v)).then(refreshSettings), onInput: (v) => api.setCrossfade(v).catch(() => {}), format: (v) => (v ? `${v} s` : 'Off (gapless)') }), { hint: 'Songs overlap for this long. Off plays them gap-free.' })),
      group('Speed and pitch',
        row('Speed', slider({ min: MIN_SPEED, max: MAX_SPEED, step: 0.05, value: getRate().speed, reset: 1, label: 'Speed', format: formatSpeed, onInput: (v) => setRate({ speed: v }) }),
          { hint: 'How fast songs play. Quick access: the gauge button in the top bar, and < and > on the keyboard.' }),
        row('Pitch', slider({ min: -MAX_PITCH, max: MAX_PITCH, step: 0.5, value: getRate().pitch_semitones, center: true, reset: 0, label: 'Pitch in semitones', format: formatPitch, onInput: (v) => setRate({ pitch_semitones: v }) }),
          { hint: 'Raises or lowers every note, in semitones (12 is an octave). Independent of speed.' }),
        row('Keep pitch when changing speed', toggle({ label: 'Keep pitch when changing speed', value: getRate().keep_pitch, onChange: (v) => setRate({ keep_pitch: v }) }),
          { hint: 'On: faster or slower, same notes. Off: tape style, where the pitch follows the speed like a record on a turntable.' }),
        h('div', { class: 'set-row set-actions' }, button('Back to normal speed and pitch', async () => { await resetRate(); render(); })),
        h('p', { class: 'hint' }, 'Speed and pitch apply to everything you play and are remembered. Time stretching is done by Redshift itself, so it works with every file type.')),
      group('Loudness',
        row('ReplayGain', segmented({ label: 'ReplayGain', options: [{ value: 'off', label: 'Off' }, { value: 'track', label: 'Track' }, { value: 'album', label: 'Album' }], value: p.replaygain, onChange: (v) => act(api.setReplayGain(v, state.player.replaygain_preamp_db)).then(refreshPlayer) }), { hint: 'Evens out loudness using tags in the files. Never pushes a song past clipping.' }),
        row('Pre-amp', slider({ min: -12, max: 12, step: 0.5, value: p.replaygain_preamp_db, center: true, reset: 0, label: 'ReplayGain pre-amp', onChange: (v) => act(api.setReplayGain(state.player.replaygain, v)).then(refreshPlayer), format: (v) => `${v > 0 ? '+' : ''}${v} dB` }))),
      group('Output',
        row('Device', dev),
        row('Exclusive mode', toggle({ label: 'Exclusive mode', value: !!p.exclusive, onChange: async (v) => { await act(api.setExclusive(v)); await refreshSettings(); await refreshPlayer(); } }),
          { hint: 'Takes the device for Redshift alone and opens it at each song’s own sample rate, so nothing is mixed in or resampled. Other apps go quiet while it is on, and songs at a new rate start with a brief pause. If the device refuses, Redshift plays the usual way and says why below.' }),
        row('Bit-perfect mode', toggle({ label: 'Bit-perfect mode', value: !!p.bit_perfect_mode, onChange: async (v) => { await act(api.setBitPerfect(v)); await refreshSettings(); await refreshPlayer(); } }),
          { hint: 'Switches off the equaliser, ReplayGain, speed, pitch and crossfade, so the file’s own samples are what gets played. Keep the volume at 100% for the exact signal.' }),
        outputReadout()),
      group('Queue', queueOptions()));
  }


  /** Your own Navidrome / Subsonic server: where it is, who to log in as, and a way to check it works. */
  function serverGroup(serverFlag) {
    const status = h('p', { class: 'hint set-status' });
    const url = h('input', { class: 'text-input', type: 'url', placeholder: 'https://music.example.com', 'aria-label': 'Server address', translate: 'no', autocomplete: 'off', spellcheck: 'false' });
    const user = h('input', { class: 'text-input', type: 'text', placeholder: 'User name', 'aria-label': 'Server user name', translate: 'no', autocomplete: 'off', spellcheck: 'false' });
    const pass = h('input', { class: 'text-input', type: 'password', placeholder: 'Password', 'aria-label': 'Server password', translate: 'no', autocomplete: 'off' });
    const warn = h('p', { class: 'hint set-warn', hidden: true }, 'This address is plain http, so your login token and your music cross the network unencrypted. That is usual on a home network; use https for anything reached over the internet.');
    const paintWarn = () => { const v = url.value.trim().toLowerCase(); warn.hidden = !v.startsWith('http://'); };
    url.addEventListener('input', paintWarn);
    api.serverSettings().then((st) => {
      url.value = st.url; user.value = st.user;
      pass.placeholder = st.has_password ? 'Saved (leave empty to keep it)' : 'Password';
      paintWarn();
    }).catch(() => {});
    const save = async () => {
      await act(api.setServerSettings(url.value.trim(), user.value.trim(), pass.value ? pass.value : null));
      pass.value = '';
      const st = await api.serverSettings();
      pass.placeholder = st.has_password ? 'Saved (leave empty to keep it)' : 'Password';
      await refreshServer();
    };
    const test = async () => {
      status.textContent = 'Connecting\u2026'; status.dataset.kind = '';
      try {
        await save();
        const r = await api.serverTest();
        status.textContent = `Connected to ${r.server_name}${r.server_version ? ` ${r.server_version}` : ''}.${r.encrypted ? '' : ' The connection is not encrypted.'}`;
        status.dataset.kind = 'ok';
      } catch (e) { status.textContent = `Could not connect: ${e?.message ?? e}`; status.dataset.kind = 'bad'; }
    };
    const forget = async () => {
      if (!await confirmDialog('Forget this server?', 'The address, user name and saved password are removed from this computer. Songs from it that are in your queue or playlists stay listed but cannot play until you set it up again.', { ok: 'Forget', danger: true })) return;
      await act(api.setServerSettings('', '', null));
      url.value = ''; user.value = ''; pass.value = ''; pass.placeholder = 'Password'; status.textContent = ''; paintWarn(); await refreshServer();
    };
    return group('Your own server (Navidrome, Subsonic)',
      serverFlag,
      row('Address', url, { hint: 'The web address of your Navidrome or other Subsonic-compatible server, for example https://music.example.com or http://192.168.1.20:4533.' }),
      row('User name', user),
      row('Password', pass),
      warn,
      h('div', { class: 'set-row set-actions' }, button('Save and test connection', test, { cls: 'primary' }), button('Save', async () => { await save(); toast('Saved'); }), button('Forget this server', forget)),
      status,
      h('p', { class: 'hint' }, 'Redshift talks only to this one address, and only while Go online is on. It logs in with a one-time token made from your password (the password itself is never sent) and plays the original files, so a lossless library stays lossless. It sends the server what you browse, search and play. The password is kept as plain text in a file in this app\u2019s data folder, because the login needs it; use an account made for Redshift. Songs from your server are counted in your Stats and history like any other.'));
  }

  // ---------- Online ----------
  function onlineTab() {
    const o = online();
    const sub = (...kids) => { const el = h('div', { class: 'set-sub' }, ...kids); el.inert = !o.enabled; el.classList.toggle('is-off', !o.enabled); return el; };
    const flag = (key, label, hint) => row(label, toggle({ label, value: o[key], onChange: async (v) => { await setOnline({ [key]: v }); render(); } }), { hint });

    const master = toggle({ label: 'Go online', value: o.enabled, onChange: async (v) => {
      if (v && !await askToGoOnline()) { master.set(false); return; }
      if (!v) await setOnline({ enabled: false });
      render();
    } });

    // The update check: what it found, in words.
    const status = h('p', { class: 'hint set-status' });
    const releaseBtn = button('Open release page', () => act(api.openProjectPage(updateStatus.info.url)));
    const updateBtn = button('Update now', () => openUpdateDialog(), { cls: 'primary' });
    const paintStatus = () => {
      const { info, checking, error } = updateStatus;
      releaseBtn.hidden = !info?.newer;
      updateBtn.hidden = !info?.newer;
      status.textContent = checking ? 'Checking\u2026' : error ? `Could not check: ${error}`
        : !info ? '' : info.newer ? `Redshift ${info.latest} is available. You have ${info.current}.`
        : info.latest ? `You have the latest version (${info.current}).` : 'No releases have been published yet.';
    };
    paintStatus();

    // What has gone over the network: loaded when the tab opens.
    const logBox = h('div', { class: 'net-log' });
    const clearBtn = button('Clear the log and saved answers', async () => { await act(api.clearNetData()); loadLog(); });
    async function loadLog() {
      let r;
      try { r = await api.netReport(); } catch { return; }
      logBox.replaceChildren(...(r.log.length ? r.log.slice(0, 12).map((q) => {
        let url = q.url; try { url = decodeURI(q.url); } catch { /* keep it as sent */ }
        const result = q.error ? q.error : q.cached ? 'from saved answer' : `answer ${q.status}`;
        return h('div', { class: `net-item${q.error ? ' bad' : ''}` },
          h('div', { class: 'net-head' }, h('b', {}, q.purpose), h('span', { translate: 'no' }, q.host), h('span', {}, result), h('span', {}, ago(q.time))),
          h('code', { translate: 'no' }, url));
      }) : [h('p', { class: 'hint' }, 'Nothing has been sent yet.')]));
      clearBtn.disabled = !r.log.length && !r.cached_items;
      sizeNote.textContent = r.cached_items ? `${r.cached_items} saved ${r.cached_items === 1 ? 'answer' : 'answers'} on this computer, ${Math.max(1, Math.round(r.cached_bytes / 1024))} KB.` : '';
    }
    const sizeNote = h('p', { class: 'hint' });
    loadLog();


    // ---- YouTube Music: the switch, the two helper programs, and a way to check it all works ----
    const ytStatus = h('p', { class: 'hint set-status' });
    const ytTest = h('div', { class: 'yt-test' });
    const ytBar = h('div', { class: 'yt-progress', hidden: true }, h('i'));
    let ytPoll = 0;
    const mb = (n) => `${(n / 1048576).toFixed(1)} MB`;
    const ytInstallBtn = button('Download helpers', async () => { try { await api.ytmusicInstall(); } catch (e) { toast(String(e?.message ?? e), 'error'); } pollYt(); }, { cls: 'primary' });
    const ytTestBtn = button('Test YouTube Music', async () => {
      ytTestBtn.disabled = true; ytTest.replaceChildren(h('p', { class: 'hint' }, 'Testing… this asks YouTube Music for a song and plays a few seconds of its audio in memory.'));
      try {
        const steps = await api.ytmusicTest();
        ytTest.replaceChildren(...steps.map((t) => h('div', { class: `yt-step ${t.ok ? 'is-ok' : 'is-bad'}` }, icon(t.ok ? 'check' : 'close', 14), h('span', { class: 'yt-step-name' }, t.name), h('span', { class: 'yt-step-detail', translate: 'no' }, t.detail))));
      } catch (e) { ytTest.replaceChildren(h('p', { class: 'rd-note is-error' }, String(e?.message ?? e))); }
      ytTestBtn.disabled = false; loadLog();
    });
    const ytProbeBtn = button('Test song delivery', async () => {
      ytProbeBtn.disabled = true; ytTest.replaceChildren(h('p', { class: 'hint' }, 'Checking how YouTube hands out audio. This takes about half a minute.'));
      try {
        const steps = await api.ytmusicProbe();
        ytTest.replaceChildren(...steps.map((t) => h('div', { class: `yt-step ${t.ok ? 'is-ok' : 'is-bad'}` }, icon(t.ok ? 'check' : 'close', 14), h('span', { class: 'yt-step-name' }, t.name), h('span', { class: 'yt-step-detail', translate: 'no' }, t.detail))));
      } catch (e) { ytTest.replaceChildren(h('p', { class: 'rd-note is-error' }, String(e?.message ?? e))); }
      ytProbeBtn.disabled = false; loadLog();
    });
    const ytDiagBtn = button('Save a diagnostic file', async () => {
      try { const path = await api.ytmusicSaveDiagnostic(); toast('Saved. It is in the Redshift data folder.'); ytStatus.textContent = `Saved ${path}`; } catch (e) { toast(String(e?.message ?? e), 'error'); }
    });
    const ytClearBtn = button('Forget remembered songs', async () => { await api.ytmusicClearCache(); toast('Cleared'); });
    async function pollYt() {
      clearTimeout(ytPoll);
      let st = null;
      try { st = await api.ytmusicInstallState(); } catch { /* the line stays as it was */ }
      if (!st || !ytStatus.isConnected) return;
      const t = st.status ?? await api.ytmusicTools().catch(() => null);
      ytBar.hidden = !st.running;
      if (st.running && st.total) ytBar.firstChild.style.width = `${Math.min(100, Math.round((st.done / st.total) * 100))}%`;
      ytStatus.textContent = st.running ? `${st.step}${st.total ? ` (${mb(st.done)} of ${mb(st.total)})` : ''}`
        : st.error ? `Could not download: ${st.error}`
        : t?.ytdlp_version && t?.deno_version ? `Ready: yt-dlp ${t.ytdlp_version}, Deno ${t.deno_version}. Kept in ${t.folder}.`
        : 'The helpers are not downloaded yet.';
      ytInstallBtn.disabled = st.running;
      ytInstallBtn.lastChild.textContent = t?.ytdlp_version ? 'Update helpers' : 'Download helpers';
      if (st.running) ytPoll = setTimeout(pollYt, 400); else emit('ytmusic-tools');
    }
    if (o.ytmusic) pollYt();
    // The account: Google's own sign-in page in a window of its own, or cookies pasted by hand.
    const acctBox = h('div', { class: 'yt-account' });
    const paintAccount = () => {
      if (!acctBox.isConnected && acctBox.dataset.shown) { offAcct(); return; }
      acctBox.dataset.shown = '1';
      const a = ytAccount.account;
      const line = ytAccount.signedIn
        ? h('p', { class: 'yt-who' }, h('strong', null, a?.name || 'Signed in'), a?.handle ? h('span', { class: 'hint', translate: 'no' }, ` ${a.handle}`) : null)
        : h('p', { class: 'yt-who hint' }, ytAccount.busy ? 'Waiting for you to finish signing in…' : 'Not signed in');
      const paste = h('textarea', { class: 'text-input yt-cookies', rows: 3, spellcheck: false, placeholder: 'SID=…; SAPISID=…; …', 'aria-label': 'Cookies' });
      const pasteBtn = button('Use these cookies', async () => { if (await signInWithCookies(paste.value)) paste.value = ''; });
      acctBox.replaceChildren(...[line,
        ytAccount.error ? h('p', { class: 'rd-note is-error' }, ytAccount.error) : null,
        h('div', { class: 'set-row set-actions' },
          ytAccount.signedIn ? button('Sign out', signOut) : ytAccount.busy ? button('Cancel', cancelSignIn) : button('Sign in', signIn, { cls: 'primary' }),
          ytAccount.signedIn ? button('Check the sign-in', checkAccount) : null,
          ytAccount.signedIn ? button(ytAccount.syncing ? 'Syncing\u2026' : 'Sync now', syncNow, { iconName: 'refresh' }) : null),
        ytAccount.signedIn ? h('p', { class: 'hint' }, ytAccount.lastSync ? `Likes last synced ${ago(ytAccount.lastSync)}.` : 'Likes not synced yet.') : null,
        ytAccount.signedIn ? null : h('details', { class: 'yt-paste' }, h('summary', null, 'Paste cookies instead'),
          h('p', { class: 'hint' }, 'If the window cannot sign in, copy the Cookie line of a request to music.youtube.com from a browser you are signed in with (developer tools, Network tab) and paste it here.'), paste, pasteBtn)].filter(Boolean));
    };
    const offAcct = on('ytmusic-account', paintAccount);
    paintAccount();
    const youtubeGroup = group('YouTube Music',
      row('YouTube Music', toggle({ label: 'YouTube Music', value: !!o.ytmusic, onChange: async (v) => {
        if (v && !await askToEnableYoutube()) { render(); return; }
        if (!v) await setOnline({ ytmusic: false });
        render();
      } }), { hint: 'Browse YouTube Music and play its songs as a stream, nothing is saved unless you choose Keep offline on a song. It sends music.youtube.com what you search and open, www.youtube.com a request to find a song’s audio address, and googlevideo.com a request for the audio, plus your IP address and the name and version of this app, as with any website. Nothing of your account is used unless you sign in below. It goes against YouTube’s terms of service, the audio is lossy (about 128 kbit/s AAC) and it can stop working when YouTube changes something.' }),
      o.ytmusic ? [
        h('p', { class: 'hint' }, 'Playing needs two helper programs that Redshift downloads for you: yt-dlp (finds a song’s audio address) and Deno (lets it solve YouTube’s checks). They come from their GitHub release pages (github.com), are checked against the checksums published there, are kept in this app’s data folder and are never run on anything but YouTube Music requests.'),
        h('div', { class: 'set-row set-actions' }, ytInstallBtn, ytTestBtn, ytProbeBtn, ytDiagBtn, ytClearBtn),
        ytBar, ytStatus, ytTest,
        h('h4', { class: 'set-sub' }, 'Account'),
        h('p', { class: 'hint' }, 'Signing in gives you your own Home, library and playlists. It happens on Google\u2019s own page in a separate window: Redshift never sees your password. Afterwards it keeps the sign-in cookies that page set, sealed by Windows so only your Windows user can open them, and sends them only to music.youtube.com. Sign out removes them. Google may not welcome sign-ins from apps it does not know, so use an account you can afford to lose rather than your main one.'),
        acctBox,
        flag('ytmusic_sync_likes', 'Keep likes in sync', 'The heart on a YouTube Music song also likes it on your account, and taking the heart off takes the like back. Redshift also looks at your account\u2019s liked songs every five minutes while it is open, when you come back to its window and when you open the Library (and when you press Sync now): a song you liked elsewhere gets a heart here, and a like you took back elsewhere loses it. The first time, nothing is taken away. Needs a sign-in.'),
        flag('ytmusic_history', 'Add what I play to my history', 'Tells YouTube Music about each song that counted as played here (your \u201cCounts as played after\u201d setting), so it shows in your history there and shapes its recommendations. Off by default. Needs a sign-in.'),
        h('p', { class: 'hint' }, 'If something does not work, press Test YouTube Music: it says which step fails. Save a diagnostic file writes the last replies Redshift got (never your cookies or password, but when you are signed in they can show your name and what is recommended to you) so the problem can be fixed.'),
      ] : null);

    return h('div', { class: 'set-page' },
      group('Online features',
        row('Go online', master, { hint: 'Off by default. While this is off, Redshift sends nothing over the internet, and everything below is switched off.' }),
        h('p', { class: 'hint' }, 'Your music files, your library and your listening history are never sent anywhere. Each feature below lists exactly what it sends.')),
      sub(
        group('Internet radio',
          flag('radio', 'Internet radio', 'Lets the Radio screen search the free radio-browser.info directory (de1, de2 and fi1.api.radio-browser.info), which is sent your search words, and play a station. Playing connects straight to that station\u2019s own server, so it sees your IP address and the name and version of this app, as with any website. Plain http stations are labelled Not encrypted. Radio is not counted in your Stats or history.')),
        serverGroup(flag('server', 'Play from my server', 'Lets the Server screen browse and play your Navidrome / Subsonic server, once an address is set up below.')),
        group('Internet Archive',
          flag('archive', 'Internet Archive', 'Lets the Archive screen search archive.org, which is sent your search words, and play its audio (Redshift streams the files from archive.org and its download servers, nothing else). Choose Lossless only there to see just FLAC, WAV and Apple Lossless. Nothing about your library is sent.'),
          h('p', { class: 'hint' }, 'The Archive is a free public library: live concert recordings, netlabel releases and public-domain audio. Some items can be taken down or restricted, and those cannot be played.'),
          h('div', { class: 'set-row set-actions' }, button('Visit the Live Music Archive', () => act(api.openProjectPage('https://archive.org/details/etree'))))),
        youtubeGroup,
        scrobbleGroup({ row, group, online: () => !!o.enabled }),
        offlineGroup({ row, group }),
        group('Lyrics',
          flag('lyrics', 'Look up lyrics online', 'Finds lyrics at BetterLyrics (api.betterlyrics.org) and LRCLIB (lrclib.net), two free community services. They are sent the song\u2019s title, artist, album and length in seconds, plus your IP address and the name and version of this app, as with any website.'),
          row('Lyrics service', segmented({ label: 'Lyrics service', options: [{ value: 'auto', label: 'Automatic' }, { value: 'better_lyrics', label: 'BetterLyrics' }, { value: 'lrclib', label: 'LRCLIB' }], value: o.lyrics_provider, onChange: (v) => setOnline({ lyrics_provider: v }) }),
            { hint: 'Automatic asks BetterLyrics first, which times every word, and LRCLIB for the songs it does not have. BetterLyrics only answers for songs it already knows; it cannot be asked to look new ones up.' }),
          flag('auto_lyrics', 'Find missing lyrics automatically', 'When a song has no lyrics of its own, look for them as the song starts. Off, a Find lyrics online button appears instead. Found lyrics are only shown; nothing is saved unless you press Save to tags or Save as .lrc.'),
          h('div', { class: 'set-row set-actions' }, h('span', { class: 'hint' }, 'Word-by-word lyrics come from BetterLyrics, made by boidushya.'), button('Visit the BetterLyrics site', () => act(api.openProjectPage('https://better-lyrics.boidu.dev'))))),
        group('Updates',
          flag('updates', 'Check for updates at startup', 'Asks api.github.com (or, when GitHub is limiting requests, this project\u2019s public release feed on github.com) for the newest release when Redshift starts and every few hours after, sending only the name and version of this app. If there is one, you are asked whether to install it. Nothing is downloaded or installed unless you press Update now, and then only the release file from this project\u2019s GitHub page (github.com), checked against the checksum GitHub lists for it.'),
          h('div', { class: 'set-row set-actions' }, button('Check now', async () => { const p = checkForUpdates(true); paintStatus(); await p; paintStatus(); loadLog(); }), updateBtn, releaseBtn),
          status)),
      group('Discord cover art',
        h('p', { class: 'hint' }, 'The Discord tab can show the album\u2019s cover on your profile. To find it, Redshift asks itunes.apple.com (Apple\u2019s search service) for the song\u2019s artist and title, plus your IP address and the name and version of this app, as with any website, once per song. This only happens while Go online is on and the card shows album art. Without it the Redshift logo is used.'),
        h('div', { class: 'set-row set-actions' }, button('Open Discord settings', () => { tab = 'discord'; render(); body.scrollTop = 0; }))),
      group('Playlist import',
        h('p', { class: 'hint' }, 'Library > Playlists > Import online can read a public Deezer, Spotify or YouTube playlist from its link. Only when you press Find songs, Redshift asks that service (api.deezer.com, open.spotify.com or www.youtube.com) for the playlist\u2019s page, which sends the link\u2019s address, plus your IP address and the name and version of this app, as with any website. No account or sign-in is used, so only public playlists work. Your music and library are never sent.')),
      group('What has been sent', logBox, sizeNote,
        h('div', { class: 'set-row set-actions' }, clearBtn),
        h('p', { class: 'hint' }, 'Answers are kept for a while so the same song is not asked about twice.')));
  }


  // ---------- Discord ----------
  // Rich presence: what other people see on your Discord profile. It talks to the Discord app on this
  // computer, so the switch is independent of Go online; only the optional cover lookup uses the network.
  const PRES_DEFAULTS = { enabled: false, status_line: 'line2', app_name: '', line1: 'title', line2: 'artist', cover: true, line3: 'album', link_line1: false, link_line2: false, link_cover: false,
    link_provider: 'youtube_music', timestamps: true, badge: true, show_paused: false, hide_details: false, button1: 'listen', button2: 'app', client_id: '' };
  const pres = () => ({ ...PRES_DEFAULTS, ...(state.settings?.presence ?? {}) });
  const setPres = async (patch) => { await act(api.setPresence({ ...pres(), ...patch })); await refreshSettings(); };
  const fmtClock = (secs) => { const t = Math.max(0, Math.round(secs)); return `${Math.floor(t / 60)}:${String(t % 60).padStart(2, '0')}`; };
  let presPaused = false; // the preview's own play/pause switch, not a setting

  function discordTab() {
    const p = pres();
    const status = h('p', { class: 'hint set-status' });
    const paintStatus = async () => {
      let st = { state: 'off', detail: '' };
      try { st = await api.presenceStatus(); } catch { /* keep the blank line */ }
      status.textContent = !pres().enabled ? '' : st.state === 'connected' ? 'Connected to Discord.'
        : st.state === 'waiting' ? 'Waiting for Discord. Open the Discord app on this computer.'
        : st.state === 'no_id' ? 'Redshift has no Discord application yet. Open Advanced below and paste an Application ID.'
        : st.state === 'error' ? `Discord said: ${st.detail}` : '';
    };
    paintStatus();
    const timer = setInterval(() => { if (!status.isConnected) clearInterval(timer); else paintStatus(); }, 2000);

    // The card, drawn from what the core would send: the same code makes both.
    const card = h('div', { class: 'dc-card', 'aria-label': 'Preview of your Discord card', role: 'group' });
    const note = h('p', { class: 'hint dc-note' });
    let shown = null, tick = null;
    const paintCard = () => {
      clearInterval(tick);
      if (!shown) { card.replaceChildren(); return; }
      const c = shown.card, who = c.name ?? 'Redshift';
      const header = c.status_type === 0 ? who : c.status_type === 2 ? c.details : (c.state ?? c.details);
      const real = /^https:/.test(c.large_image);
      const art = h('div', { class: 'dc-art' }, real ? h('span', { class: 'dc-cover', title: c.large_text ?? '' }, icon('note', 26)) : h('span', { class: 'dc-logo brand-mark', title: c.large_text ?? '' }),
        c.small_image ? h('span', { class: 'dc-badge brand-mark', title: c.small_text ?? '' }) : null);
      const bar = c.start != null ? h('div', { class: 'dc-time' }, h('span', { translate: 'no' }), h('i', null, h('b')), h('span', { translate: 'no' })) : null;
      const buttons = c.buttons?.length ? h('div', { class: 'dc-buttons' }, c.buttons.map((b) => h('span', { class: 'dc-btn', translate: 'no' }, b.label))) : null;
      const link = (t, url) => h('div', { class: `dc-line${url ? ' is-link' : ''}`, translate: 'no' }, t);
      card.replaceChildren(
        h('div', { class: 'dc-head' }, icon('note', 14), h('span', null, 'Listening to ', h('b', { translate: 'no' }, header))),
        h('div', { class: 'dc-body' }, art, h('div', { class: 'dc-text' },
          h('div', { class: `dc-line dc-l1${c.details_url ? ' is-link' : ''}`, translate: 'no' }, c.details),
          c.state ? link(c.state, c.state_url) : null,
          c.large_text && c.large_image ? h('div', { class: 'dc-line dc-l3', translate: 'no' }, c.large_text) : null,
          bar)),
        buttons);
      if (bar) {
        const [a, fill, z] = [bar.firstChild, bar.querySelector('b'), bar.lastChild];
        const draw = () => {
          const el = Math.max(0, (Date.now() - c.start) / 1000), total = c.end ? (c.end - c.start) / 1000 : 0;
          a.textContent = fmtClock(total ? Math.min(el, total) : el);
          z.textContent = total ? fmtClock(total) : '';
          fill.style.width = total ? `${Math.min(100, (el / total) * 100)}%` : '0%';
        };
        draw();
        tick = setInterval(() => { if (!bar.isConnected) clearInterval(tick); else draw(); }, 1000);
      }
    };
    let seq = 0;
    const refreshCard = async () => {
      const mine = ++seq;
      let r = null;
      try { r = await api.presencePreview(pres(), presPaused); } catch { /* no preview */ }
      if (mine !== seq || !card.isConnected) return;
      shown = r ? { card: r[0], sample: r[1] } : null;
      paintCard();
      const q = pres();
      note.replaceChildren(...(!shown ? [] : [h('span', null, shown.sample ? 'A sample song, because nothing is playing.' : 'The song that is playing now.'),
        q.cover && !q.hide_details && !online().enabled ? h('span', { class: 'dc-gap' }, 'Go online is off, so the Redshift logo is shown instead of the cover.') : null].filter(Boolean)));
    };
    refreshCard();

    /** Saves a change; the page is rebuilt only when it changes which rows exist. */
    const change = async (patch, rebuild) => { await setPres(patch); if (rebuild) render(); else { refreshCard(); paintStatus(); } };
    const flag = (key, label, hint, rebuild) => row(label, toggle({ label, value: p[key], onChange: (v) => change({ [key]: v }, rebuild) }), { hint });
    const seg = (key, label, options, hint) => row(label, segmented({ label, options, value: p[key], onChange: (v) => change({ [key]: v }) }), { hint });
    const provider = PROVIDERS.find((x) => x.value === p.link_provider)?.label ?? 'YouTube Music';
    const buttonOptions = [{ value: 'listen', label: `Listen on ${provider}` }, { value: 'album', label: 'Album search' }, { value: 'artist', label: 'Artist search' }, { value: 'app', label: 'Get Redshift' }, { value: 'off', label: 'Off' }];
    const L1 = [{ value: 'title', label: 'Title' }, { value: 'artist', label: 'Artist' }, { value: 'album', label: 'Album' }];
    const L2 = [...L1, { value: 'artist_album', label: 'Artist — Album' }, { value: 'off', label: 'Off' }];
    const L3 = [{ value: 'album', label: 'Album' }, { value: 'title', label: 'Title' }, { value: 'artist', label: 'Artist' }, { value: 'off', label: 'Off' }];

    const nameInput = h('input', { class: 'text-input', type: 'text', maxlength: 60, value: p.app_name, placeholder: 'Redshift', 'aria-label': 'App name', translate: 'no',
      onchange: (e) => change({ app_name: e.target.value.trim() }) });
    const idInput = h('input', { class: 'text-input', type: 'text', inputmode: 'numeric', value: p.client_id, placeholder: 'Built in', 'aria-label': 'Discord application ID', translate: 'no',
      onchange: async (e) => { await setPres({ client_id: e.target.value.trim() }); paintStatus(); } });
    const previewState = segmented({ label: 'Preview as', options: [{ value: 'playing', label: 'Playing' }, { value: 'paused', label: 'Paused' }], value: presPaused ? 'paused' : 'playing', onChange: (v) => { presPaused = v === 'paused'; refreshCard(); } });

    const rest = p.hide_details ? [] : [
      group('Status',
        seg('status_line', 'Status text', [{ value: 'app', label: 'App name' }, { value: 'line1', label: 'Line 1' }, { value: 'line2', label: 'Line 2' }],
          'What Discord writes after “Listening to” in the member list and on your profile.'),
        row('App name', nameInput, { hint: 'Replaces “Redshift” in that spot. Leave it empty to keep the name.' })),
      group('Card',
        seg('line1', 'Line 1', L1), seg('line2', 'Line 2', L2),
        flag('cover', 'Album art', 'Shows the album’s cover, found online when Go online is on. Otherwise, or when none is found, the Redshift logo is shown.', true),
        ...(p.cover ? [seg('line3', 'Line 3', L3, 'Shown under line 2 and when someone hovers over the picture.'), flag('badge', 'Redshift badge', 'A small Redshift logo in the corner of the cover.')] : []),
        flag('timestamps', 'Progress bar', 'The elapsed and remaining time. It is left off while paused, because Discord would keep it running.')),
      group('Links',
        h('p', { class: 'hint' }, 'Redshift plays your own files, so it cannot link to the exact song. A link opens a search for it instead.'),
        row('Search on', select({ label: 'Search on', options: PROVIDERS, value: p.link_provider, onChange: (v) => change({ link_provider: v }, true) })),
        flag('link_line1', 'Link line 1', 'Clicking the first line opens a search for what it shows.'),
        flag('link_line2', 'Link line 2', 'The same for the second line.'),
        ...(p.cover ? [flag('link_cover', 'Link the album art', 'Clicking the picture searches for the album.')] : [])),
      group('Buttons',
        h('p', { class: 'hint' }, 'Other people see up to two buttons under the card. You do not see them on your own profile.'),
        row('First button', select({ label: 'First button', options: buttonOptions, value: p.button1, onChange: (v) => change({ button1: v }) })),
        row('Second button', select({ label: 'Second button', options: buttonOptions, value: p.button2, onChange: (v) => change({ button2: v }) }))),
    ];

    // The preview floats beside the settings panel when the window is wide enough for one, and stays at
    // the top of the page (always in view while you scroll) when it is not.
    const dock = group('Preview', h('div', { class: 'dc-bar' }, previewState), card, note);
    dock.classList.add('dc-dock');
    return h('div', { class: 'set-page' },
      dock,
      group('Discord',
        row('Show on Discord', toggle({ label: 'Show on Discord', value: p.enabled, onChange: (v) => change({ enabled: v }, true) }),
          { hint: 'Puts “Listening to” and the song on your Discord profile while music plays. Off by default. It only talks to the Discord app on this computer, which shows it to other people; it does not use the Go online switch.' }),
        status,
        flag('show_paused', 'Show while paused', 'Keeps the card up when you pause, without the progress bar. Nothing is shown until you have played something.'),
        flag('hide_details', 'Hide details', 'Says only that you are listening to music: no title, artist, album, cover, links or buttons.', true)),
      ...rest,
      group('Advanced',
        row('Application ID', idInput, { hint: 'Redshift shows itself as its own Discord application, so you normally leave this empty. To use an application of your own (its name and icon are what Discord shows), paste its Application ID.' })));
  }

  // ---------- General ----------
  function general() {
    return h('div', { class: 'set-page' },
      group('Language', row('Language', select({ label: 'Language', value: getPrefs().language ?? 'auto',
        options: [{ value: 'auto', label: 'Automatic (follow the system)' }, ...LANGUAGES.map(([value, label]) => ({ value, label }))],
        onChange: (v) => setPref('language', v) }),
      { hint: 'Menus and labels are translated as you go; anything that isn\u2019t translated yet stays in English. Song titles and lyrics are never changed.' })),
      group('Startup', startup()),
      group('Notifications', row('Song notifications', toggle({ label: 'Song notifications', value: state.settings?.notify_on_track ?? false, onChange: async (v) => { await act(api.setNotifyOnTrack(v)); await refreshSettings(); render(); } }),
        { hint: 'Shows a notification with the title and artist when a new song starts while Redshift is minimised, in the tray or behind another window.' })),
      group('Window', frameRow(), tray()),
      group('Library',
        row('Playing a track from a list', segmented({ label: 'Playing a track from a list', options: [{ value: 'single', label: 'Just that track' }, { value: 'list', label: 'Continue through the list' }], value: getPrefs().library.playMode ?? 'single', onChange: (v) => setPref('library.playMode', v) }),
          { hint: 'What double-clicking a track or pressing its play button does. The right-click menu always offers both.' }),
        row('Watch music folders', toggle({ label: 'Watch music folders', value: state.settings?.watch_folders ?? true, onChange: async (v) => { await act(api.setWatchFolders(v)); await refreshSettings(); render(); } }),
          { hint: 'Looks at your library folders about once a minute and adds, updates or removes songs when files change. Turn it off to rescan only by hand.' })),
      group('Play counts and history',
        row('A song counts as played after', slider({ min: 1, max: 100, step: 1, value: state.settings?.count_percent ?? 50, reset: 50, label: 'Percentage of a song to hear before it counts as played', format: (v) => `${Math.round(v)}%`,
          onChange: async (v) => { await act(api.setCountPercent(v)); await refreshSettings(); } }),
          { hint: 'How much of a song you need to hear for it to count as a play, as a share of its length. It sets the play counts, the Most played lists, the Stats screen and your mixes. Skipping past a song doesn\'t count. Double-click the slider to go back to 50%. Songs that are already counted stay counted.' }),
        row('Keep a listening history', toggle({ label: 'Keep a listening history', value: state.settings?.record_history ?? true, onChange: async (v) => { await act(api.setRecordHistory(v)); await refreshSettings(); render(); } }),
          { hint: 'Remembers when and for how long you listen, for the Stats screen and your mixes. It is stored on this computer only and never sent anywhere.' })),
      exclusionsGroup(),
      libraryDataGroup());
  }

  /** How songs get added to, and replace, the queue. */
  function queueOptions() {
    const s = state.settings ?? {};
    const cur = { no: s.queue_no_duplicates ?? false, keep: s.keep_shuffle ?? true, whole: s.shuffle_whole_queue ?? true };
    const save = async (patch) => {
      const n = { ...cur, ...patch };
      await act(api.setQueueOptions(n.no, n.keep, n.whole));
      await refreshSettings();
      render();
    };
    return h('div', null,
      row('Prevent duplicate songs in the queue', toggle({ label: 'Prevent duplicate songs in the queue', value: cur.no, onChange: (v) => save({ no: v }) }),
        { hint: 'Avoids adding songs that are already in the current queue. Play next moves a song that is already queued up to the front instead.' }),
      row('Keep shuffle on across queues', toggle({ label: 'Keep shuffle on across queues', value: cur.keep, onChange: (v) => save({ keep: v }) }),
        { hint: 'Leave off and shuffle applies only to what is playing: opening an album or playlist afterwards plays it in order. The Shuffle buttons on albums and playlists still shuffle.' }),
      row('Shuffle the whole queue', toggle({ label: 'Shuffle the whole queue', value: cur.whole, onChange: (v) => save({ whole: v }) }),
        { hint: 'With shuffle on, songs you add with Add to queue are mixed in with the playlist. Leave off and they play after it, in the order you added them. Play next always plays next.' }));
  }

  /** What Redshift does when it opens. */
  function startup() {
    const on = state.settings?.restore_session ?? true;
    // Whether Windows launches Redshift at sign-in is the system's to say (it can be changed in Task Manager too).
    const login = h('div', { class: 'set-row-inline' });
    const paintLogin = (enabled) => {
      const t = toggle({ label: 'Launch on startup', value: enabled, onChange: async (v) => {
        try { t.set(await api.setLaunchOnStartup(v)); } catch (e) { toast(`Couldn’t change that: ${e}`, 'error'); t.set(!v); }
      } });
      login.replaceChildren(t);
    };
    paintLogin(false);
    api.launchOnStartup().then((v) => paintLogin(!!v)).catch(() => login.replaceChildren(h('span', { class: 'hint' }, 'Unavailable here.')));
    return h('div', null,
      row('Continue where you left off', toggle({ label: 'Continue where you left off', value: on, onChange: async (v) => { await act(api.setRestoreSession(v)); await refreshSettings(); render(); } }),
        { hint: 'Opens with your last queue loaded and the song you were on paused at the place you stopped. Nothing plays until you press play.' }),
      row('Launch on startup', login, { hint: 'Automatically start Redshift when you sign in to Windows.' }));
  }

  /** Redshift's own title bar, or the one Windows draws. Saved on this computer; switching reloads the page. */
  function frameRow() {
    if (new URLSearchParams(location.search).has('mini')) return h('div');
    return row('Windows title bar', toggle({ label: 'Use the Windows title bar', value: !frameCustom(), onChange: (v) => setFrame(!v) }),
      { hint: 'Redshift draws its own title bar by default, with the window buttons in the top right corner. Turn this on to use the standard Windows one.' });
  }

  /** Minimise-to-tray options. They're saved by the app and also tell it to show or hide the tray icon. */
  function tray() {
    const t = state.settings?.tray ?? { minimize_to_tray: false, close_to_tray: false };
    const save = async (patch) => {
      const next = { ...t, ...patch };
      await act(api.setTray(next.minimize_to_tray, next.close_to_tray));
      await refreshSettings();
      render();
    };
    return h('div', null,
      row('Minimise to tray', toggle({ label: 'Minimise to tray', value: t.minimize_to_tray, onChange: (v) => save({ minimize_to_tray: v }) }), { hint: 'Minimising hides Redshift in the system tray. Music keeps playing. Click the tray icon to bring it back.' }),
      row('Close button hides to tray', toggle({ label: 'Close button hides to tray', value: t.close_to_tray, onChange: (v) => save({ close_to_tray: v }) }), { hint: 'The X button hides the window instead of quitting. Use Quit in the tray menu to exit.' }));
  }

  // ---------- Lyrics & info ----------
  /** The real lyrics styling (this skin's own CSS included) on made-up lines, stepping along like a song. */
  function lyricsPreview() {
    const text = ['Streetlights hum along the shore', 'I counted every passing car', 'Your name was written in the rain', 'Now the colours start to bend', 'Everything is moving slow', 'Hold me where the signal fades', 'Let the static carry on'];
    const lines = text.map((t) => h('p', { class: 'ly-line' }, t));
    const scroller = h('div', { class: 'ly-scroll' }, lines);
    const inner = h('div', { class: 'lyrics' }, scroller);
    const wrap = h('div', { class: 'panel ly-preview', dataset: { panel: 'lyrics', slot: 'right', synced: 'true' } }, inner);
    let at = 2;
    const paint = (jump = false) => {
      wrap.style.setProperty('--ly-size', String(cfg().lyrics.size));
      wrap.style.setProperty('--ly-dim', String(cfg().lyrics.dim));
      wrap.style.setProperty('--ly-blur', `${cfg().lyrics.blur}px`);
      wrap.dataset.align = inner.dataset.align = cfg().lyrics.align;
      lines.forEach((p, i) => { p.classList.toggle('active', i === at); p.classList.toggle('past', i < at); p.dataset.d = String(Math.min(4, Math.abs(i - at))); });
      const p = lines[at];
      scroller.scrollTo({ top: p.offsetTop - scroller.clientHeight / 2 + p.offsetHeight / 2, behavior: jump ? 'auto' : 'smooth' });
    };
    const off = on('ui', () => paint(true));
    const timer = setInterval(() => { at = (at + 1) % lines.length; paint(); }, 2600);
    previews.push({ destroy: () => { clearInterval(timer); off(); } });
    requestAnimationFrame(() => paint(true));
    return wrap;
  }

  function lyricsTab() {
    const c = cfg();
    const sample = lyricsPreview();
    return h('div', { class: 'set-page' },
      group('Lyrics', row('Show lyrics', toggle({ label: 'Show lyrics', value: featureOn('lyrics'), onChange: (v) => setPref('features.lyrics', v) }), { hint: 'Switch off to hide the lyrics panel in all skins. Also on the Now Playing top bar (L).', gpath: 'features.lyrics' }), sample,
        row('Text size', slider({ min: 0.7, max: 1.8, step: 0.05, value: c.lyrics.size, label: 'Lyrics size', reset: 1, onInput: (v) => set('lyrics.size', v), format: (v) => `${Math.round(v * 100)}%` }), { path: 'lyrics.size', redo: again }),
        row('Alignment', segmented({ label: 'Lyrics alignment', options: [{ value: 'left', label: 'Left' }, { value: 'center', label: 'Centre' }, { value: 'right', label: 'Right' }], value: c.lyrics.align, onChange: (v) => set('lyrics.align', v) }), { path: 'lyrics.align', redo: again }),
        row('Fade other lines', slider({ min: 0, max: 0.9, step: 0.05, value: c.lyrics.dim, label: 'Fade other lines', onInput: (v) => set('lyrics.dim', v), format: (v) => `${Math.round(v * 100)}%` }), { path: 'lyrics.dim', redo: again }),
        row('Blur distant lines', slider({ min: 0, max: 4, step: 0.25, value: c.lyrics.blur, label: 'Blur distant lines', onInput: (v) => set('lyrics.blur', v), format: (v) => `${v}px` }), { path: 'lyrics.blur', redo: again }),
        row('Word-by-word highlight', toggle({ label: 'Word highlight', value: c.lyrics.words, onChange: (v) => set('lyrics.words', v) }), { hint: 'Only for files whose lyrics carry word timing.', path: 'lyrics.words', redo: again })),
      group('Now playing',
        row('Technical details', toggle({ label: 'Technical details', value: c.info.format, onChange: (v) => set('info.format', v) }), { hint: 'Codec, sample rate and bit depth.', path: 'info.format', redo: again }),
        row('ReplayGain note', toggle({ label: 'ReplayGain note', value: c.info.replaygain, onChange: (v) => set('info.replaygain', v) }), { path: 'info.replaygain', redo: again }),
        row('Small cover', toggle({ label: 'Small cover', value: c.info.cover, onChange: (v) => set('info.cover', v) }), { path: 'info.cover', redo: again }),
        c.info.cover ? row('Cover size', select({ label: 'Cover size', value: c.info.coverSize ?? 'auto', options: [{ value: 'auto', label: 'Auto' }, { value: 'small', label: 'Small' }, { value: 'medium', label: 'Medium' }, { value: 'large', label: 'Large' }], onChange: (v) => { set('info.coverSize', v); } }), { hint: 'In a side column. Auto uses the room that is left under the song details.', path: 'info.coverSize', redo: again }) : null),
      group('Progress bar',
        row('Style', segmented({ label: 'Progress bar style', options: [{ value: 'line', label: 'Line' }, { value: 'wave', label: 'Waveform' }, { value: 'ticks', label: 'Ruler' }, { value: 'dots', label: 'Dots' }], value: c.seek.style, onChange: (v) => set('seek.style', v) }), { path: 'seek.style', redo: again }),
        row('Show times', toggle({ label: 'Show times', value: c.seek.times, onChange: (v) => set('seek.times', v) }), { path: 'seek.times', redo: again }),
        row('Click total time for time left', toggle({ label: 'Click total time for time left', value: featureOn('timeLeft'), onChange: (v) => setPref('features.timeLeft', v) }), { hint: 'Clicking the right-hand time switches between the track length and the time remaining.' })),
      group('Controls',
        row('Volume control', segmented({ label: 'Volume control', options: [{ value: 'slider', label: 'Slider' }, { value: 'knob', label: 'Knob' }], value: c.transport.volume, onChange: (v) => set('transport.volume', v) }), { path: 'transport.volume', redo: again }),
        row('Mute button', toggle({ label: 'Mute button', value: c.transport.mute, onChange: (v) => set('transport.mute', v) }), { path: 'transport.mute', redo: again })));
  }

  // ---------- Shortcuts ----------
  function keysTab() {
    const rows = ACTIONS.map((a) => {
      const btn = h('button', { class: 'key-btn', type: 'button' }, prettyCombo(comboFor(a.id)));
      const stop = () => { captureKeys(false); btn.classList.remove('capturing'); btn.textContent = prettyCombo(comboFor(a.id)); document.removeEventListener('keydown', onKey, true); };
      function onKey(e) {
        e.preventDefault(); e.stopPropagation();
        if (e.key === 'Escape') return stop();
        const combo = comboFromEvent(e);
        if (!combo) return;
        const clash = ACTIONS.find((o) => o.id !== a.id && comboFor(o.id) === combo);
        if (clash) { toast(`${prettyCombo(combo)} is already used for "${clash.label}"`, 'error'); return; }
        setCombo(a.id, combo); stop();
        render();
      }
      btn.addEventListener('click', () => { captureKeys(true); btn.classList.add('capturing'); btn.textContent = 'Press a key…'; document.addEventListener('keydown', onKey, true); btn.addEventListener('blur', stop, { once: true }); });
      const custom = getPrefs().keys[a.id];
      return h('div', { class: 'set-row' }, h('div', { class: 'set-label' }, h('span', null, a.label)), h('div', { class: 'set-control' }, btn, custom && h('button', { class: 'row-reset', type: 'button', onclick: () => { setCombo(a.id, null); render(); } }, 'Reset')));
    });
    return h('div', { class: 'set-page' }, group('Keyboard', h('p', { class: 'hint' }, 'Click a shortcut, then press the keys you want. Escape cancels.'), ...rows, h('div', { class: 'set-row' }, button('Restore all defaults', () => { import('../prefs.js').then((m) => { m.setPref('keys', {}); render(); }); }))));
  }

  // ---------- Help ----------
  function helpTab() {
    return h('div', { class: 'set-page' },
      group('Help', h('p', { class: 'hint' }, 'A short guide to what Redshift can do, and every keyboard shortcut. F1 opens it from anywhere.'),
        h('div', { class: 'set-row set-actions' },
          button('Open the guide', () => openHelp('guide')),
          button('Shortcut list', () => openHelp('keys')))),
      group('About', aboutBlock()));
  }

  // ---------- Data ----------
  const shareGroup = () =>
      group('Share a look', h('p', { class: 'hint' }, 'Save the current skin, with your changes, as a small file, or add a skin someone sent you. A loaded skin shows up with your own.'),
        h('div', { class: 'set-row set-actions' },
          button('Export this skin to a file…', async () => {
            const file = lookFile();
            const dest = await pickSave(`${file.name.replace(/[^\w .-]+/g, '').trim() || 'skin'}.redshift-skin.json`, [{ name: 'Redshift skin', extensions: ['json'] }]).catch(() => null);
            if (!dest) return;
            try { await api.writeLookFile(dest, JSON.stringify(file, null, 2)); toast('Skin saved'); } catch (e) { toast(`Couldn't save the file: ${e}`, 'error'); }
          }),
          button('Add a skin from a file…', async () => {
            const src = await pickFile([{ name: 'Redshift skin', extensions: ['json'] }]).catch(() => null);
            if (!src) return;
            let data = null;
            try { data = JSON.parse(await api.readLookFile(src)); } catch { /* reported below */ }
            const look = data ? importLook(data) : null;
            if (look) { toast(`Added “${look.name}”`); render(); } else toast('That file isn\'t a Redshift skin, or you have too many skins already.', 'error');
          }),
          button('Add a skin from the clipboard', async () => {
            let data = null;
            try { data = JSON.parse(await navigator.clipboard.readText()); } catch { /* reported below */ }
            const look = data ? importLook(data) : null;
            if (look) { toast(`Added “${look.name}”`); render(); } else toast('The clipboard doesn\'t contain a Redshift skin.', 'error');
          })));
  const resetGroup = () =>
      group('Reset', row('Everything', button('Reset all appearance settings', async () => {
        if (!await confirmDialog('Reset all appearance settings?', 'Every skin goes back to its defaults: colours, type, shape, layout and visualiser. Shortcuts, your music, playlists and playback settings are untouched.', { ok: 'Reset appearance' })) return;
        const { setPref } = await import('../prefs.js'); setPref('skins', {}); render();
      }, { cls: 'danger' })));
  /** What has been left out of the listening history, with a way back. */
  function exclusionsGroup() {
    const kinds = { song: 'Song', album: 'Album', artist: 'Artist', genre: 'Genre', folder: 'Folder', playlist: 'Playlist' };
    const list = h('div', { class: 'ex-list' });
    api.historyExclusions().then((rows) => {
      list.append(...(rows.length ? rows.map((e) => row(e.title || kinds[e.rule.kind],
        button('Count again', async () => { await setExcluded([e.rule], false); render(); }),
        { hint: [t(kinds[e.rule.kind]), e.detail].filter(Boolean).join(' \u00b7 ') })) : [h('p', { class: 'hint' }, 'Nothing is left out.')]));
      list.querySelectorAll('.set-label > span').forEach((s) => s.setAttribute('translate', 'no'));
    }).catch((e) => console.error('exclusions', e));
    return group('Left out of the listening history',
      h('p', { class: 'hint' }, 'Right-click a song, album, artist, genre, folder or playlist to leave it out. It is not logged, counted or scrobbled, and what was already recorded stays hidden until you count it again.'),
      list);
  }

  /** Wipes the play counts that drive Most played, Recently played and Not played. The Stats history is separate. */
  const libraryDataGroup = () =>
    group('Library data',
      h('div', { class: 'set-row set-actions' }, button('Reset play counts…', async () => {
        if (!await confirmDialog('Reset all play counts?', 'Every song goes back to never played, so Most played, Recently played and Not played start again. Favourites, playlists and the Stats screen are not touched.', { ok: 'Reset play counts' })) return;
        try { await act(api.resetPlayStats()); await refreshStats(); toast('Play counts reset'); } catch (e) { toast(`Could not reset them: ${e}`, 'error'); }
      }, { cls: 'danger' })),
      h('p', { class: 'hint' }, 'Clears how often and when each song was played. Your listening history for the Stats screen is cleared from the Stats screen itself.'));
      group('Reset', row('Everything', button('Reset all appearance settings', async () => { if (await confirmDialog('Reset everything?', 'Every skin goes back to its defaults and shortcuts are restored. Your music, playlists and playback settings are untouched.', { ok: 'Reset all' })) { const { setPref } = await import('../prefs.js'); setPref('skins', {}); setPref('keys', {}); render(); } }, { cls: 'danger' })));

  const TAB_BUILDERS = {
    general, online: onlineTab, discord: discordTab, keys: keysTab, help: helpTab,
    'appearance/look': appearance, 'appearance/layout': layout, 'appearance/now': lyricsTab, 'appearance/visual': visual, 'appearance/skin': skinTab,
    'playback/playback': playback, 'playback/eq': eqTab,
    'windows/mini': miniPage, 'windows/ambient': ambientPage,
  };
  on('ui', () => { if (state.view === 'settings' && getPrefs().skin !== renderedSkin) render(); });
  on('view', (v) => { if (v === 'settings') render(); else { previews.forEach((p) => p.destroy?.()); previews = []; } });
  render();
  return { render };
}
