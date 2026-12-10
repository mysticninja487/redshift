// Settings > Online > Scrobbling: ListenBrainz and Last.fm. Draws itself and keeps itself up to date
// while it is on screen. The secrets are typed in here and never shown again; the typed fields are
// made once, so a refresh never wipes what someone is in the middle of typing.

import { api } from './api.js';
import { act } from './controller.js';
import { ago, h, toast } from './util.js';
import { button, toggle } from './ui/controls.js';

const plural = (n, one) => `${n} ${n === 1 ? one : `${one}s`}`;

/** `row` and `group` are the settings page's own builders, so this block looks like the rest of the page. */
export function scrobbleGroup({ row, group, online }) {
  let st = null;
  let shown = '';
  let busy = '';
  let error = '';
  const box = h('div', { class: 'scrobble-box' });

  const field = (label, { secret = false, placeholder = label } = {}) =>
    h('input', { class: 'text-input', type: secret ? 'password' : 'text', placeholder, spellcheck: false, autocomplete: 'off', 'aria-label': label });
  const token = field('User token', { secret: true });
  const key = field('API key');
  const secret = field('Shared secret', { secret: true });
  const user = field('User name');
  const pass = field('Password', { secret: true });

  async function run(name, call, done) {
    busy = name; error = ''; paint(true);
    try {
      st = await call();
      done?.();
    } catch (e) {
      error = String(e?.message ?? e);
    }
    busy = ''; paint(true);
  }

  const state = (s) => (s.connected ? (s.enabled ? `Sending as ${s.user || 'you'}.` : `Connected as ${s.user || 'you'}, but switched off.`) : 'Not connected.');

  function status(s) {
    return [
      h('p', { class: 'hint' }, state(s) + (s.pending ? ` ${plural(s.pending, 'song')} waiting to be sent.` : '')),
      s.error ? h('p', { class: 'rd-note is-error' }, s.error) : null,
    ];
  }

  function listenbrainz(s) {
    if (s.connected) {
      return [...status(s),
        row('Send to ListenBrainz', toggle({ label: 'Send to ListenBrainz', value: s.enabled, onChange: (v) => run('lb-on', () => api.scrobbleSetEnabled('listenbrainz', v)) })),
        h('div', { class: 'set-row set-actions' }, button('Disconnect', () => run('lb-off', () => api.scrobbleDisconnect('listenbrainz'))))];
    }
    return [...status(s),
      row('User token', token, { hint: 'Found on your ListenBrainz settings page. It is checked with ListenBrainz when you connect.' }),
      h('div', { class: 'set-row set-actions' },
        button(busy === 'lb' ? 'Checking…' : 'Connect', () => run('lb', () => api.scrobbleConnectListenbrainz(token.value), () => { token.value = ''; toast('ListenBrainz connected'); }), { cls: 'primary' }),
        button('Open my settings page', () => act(api.openProjectPage('https://listenbrainz.org/settings/'))))];
  }

  function lastfm(s) {
    if (s.connected) {
      return [...status(s),
        row('Send to Last.fm', toggle({ label: 'Send to Last.fm', value: s.enabled, onChange: (v) => run('lfm-on', () => api.scrobbleSetEnabled('lastfm', v)) })),
        h('div', { class: 'set-row set-actions' }, button('Disconnect', () => run('lfm-off', () => api.scrobbleDisconnect('lastfm'))))];
    }
    if (s.key && !key.value) key.value = s.key;
    return [...status(s),
      row('API key', key, { hint: 'Last.fm gives every app its own key. Make one for yourself on the page the button below opens (any name will do), then paste its key and shared secret here.' }),
      row('Shared secret', secret),
      row('User name', user),
      row('Password', pass, { hint: 'Sent once, to Last.fm, to sign in. It is not kept; the session Last.fm returns is.' }),
      h('div', { class: 'set-row set-actions' },
        button(busy === 'lfm' ? 'Signing in…' : 'Connect', () => run('lfm', () => api.scrobbleConnectLastfm(key.value, secret.value, user.value, pass.value), () => { secret.value = ''; pass.value = ''; toast('Last.fm connected'); }), { cls: 'primary' }),
        button('Create an API account', () => act(api.openProjectPage('https://www.last.fm/api/account/create'))))];
  }

  function paint(force = false) {
    const sig = JSON.stringify([st, busy, error, online()]);
    if (!force && sig === shown) return;
    shown = sig;
    if (!st) { box.replaceChildren(h('p', { class: 'hint' }, 'Loading…')); return; }
    const waiting = st.listenbrainz.pending + st.lastfm.pending;
    box.replaceChildren(...[
      online() ? null : h('p', { class: 'rd-note' }, 'Go online is off, so nothing is sent. Songs you hear meanwhile are kept and sent when it is on.'),
      error ? h('p', { class: 'rd-note is-error' }, error) : null,
      h('h4', { class: 'scrobble-sub' }, 'ListenBrainz'), ...listenbrainz(st.listenbrainz),
      h('h4', { class: 'scrobble-sub' }, 'Last.fm'), ...lastfm(st.lastfm),
      h('div', { class: 'set-row set-actions' },
        button(busy === 'send' ? 'Sending…' : 'Send now', () => run('send', () => api.scrobbleSendNow()), { iconName: 'refresh' }),
        h('span', { class: 'hint' }, waiting ? `${plural(waiting, 'song')} waiting.` : st.last_sent ? `Last sent ${ago(st.last_sent)}.` : 'Nothing sent yet.')),
    ].filter(Boolean));
  }

  let timer = 0;
  async function refresh() {
    if (timer && !box.isConnected) { timer = 0; return; } // the page was left
    if (!busy) { try { st = await api.scrobbleStatus(); } catch { /* the block stays as it was */ } paint(); }
    timer = setTimeout(refresh, 5000);
  }
  paint();
  timer = 1; // set before the first await so a re-render of the page cannot start a second loop
  setTimeout(refresh, 0);

  return group('Scrobbling',
    h('p', { class: 'hint' }, 'Tells your ListenBrainz or Last.fm account what you listened to. A song is sent once it has been heard for half its length or four minutes, whichever comes first, and only if it is at least 30 seconds long and has a title and an artist; the song playing now is shown on your profile too. What is sent is the artist, title, album and length of the song and when you started it, plus your IP address and the name and version of this app, to api.listenbrainz.org and ws.audioscrobbler.com. Radio stations are never sent. Songs that cannot be sent (no connection, a busy service) are kept and tried again every minute; Last.fm accepts nothing older than two weeks. The token and session are kept sealed by Windows for your user only.'),
    box);
}
