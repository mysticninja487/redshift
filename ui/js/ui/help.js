// Help & about: a short guide, the shortcut list (with whatever you've changed them to), and the
// version and data folder. Opens with F1 or from Settings > Help & about.

import { api } from '../api.js';
import { ACTIONS, comboFor, prettyCombo } from '../keys.js';
import { h, toast } from '../util.js';
import { button } from './controls.js';
import { modal } from './dialog.js';

const ISSUES = 'https://github.com/mysticninja487/redshift/issues';

const GUIDE = [
  ['Getting started', [
    ['Add your music', 'Open Library > Folders and choose Add folder. Redshift reads your files and never changes them. New songs show up by themselves within about a minute.'],
    ['Play something', 'Double-click a song to play it, or press play on an album, artist, folder or playlist. Right-click anything for Play next, Add to queue, Add to playlist and Edit tags.'],
    ['Open files from Windows', 'Right-click a song, folder or playlist and choose Open with > Redshift, or drag it onto the window.'],
  ]],
  ['Listening', [
    ['Queue', 'The queue is on the right of Now Playing. Drag songs to reorder them, and right-click one to remove it.'],
    ['Favourites and playlists', 'Click the heart on any song, or right-click > Add to playlist. M3U and M3U8 playlists can be imported and exported.'],
    ['Lyrics', 'Synced lyrics come from a .lrc file next to the song or from its tags. In the tag editor you can add lyrics and time them line by line or, with Words in the Sync lyrics tool, word by word (word timing is kept in a .lrc file; the tags take line timing). With online features on, missing lyrics can be looked up at BetterLyrics (word by word) or LRCLIB, for one song or for a whole album or selection from the right-click menu. Found lyrics can be kept in the song\u2019s tags or in a .lrc file, and a song that has lyrics of its own gets a switch above them between its Embedded lyrics and each online service.'],
    ['Discord', 'Settings > Discord can show what you are listening to on your Discord profile while music plays. Choose what each line says, whether to show the album cover, a progress bar, links and up to two buttons, and watch the preview change as you go. It is off by default and only talks to the Discord app on this computer. Cover art is looked up online, only while Go online is on.'],
    ['Online features', 'Optional and off until you turn them on in Settings > Online. They can find missing lyrics (at BetterLyrics and LRCLIB, from the song\u2019s title, artist, album and length) check GitHub for a new version, find a cover for the Discord card and, when you ask, search for radio stations, play one or read a public playlist link, and, once you connect your account, tell ListenBrainz or Last.fm which songs you listened to. A song from your server, the Archive or YouTube Music can be saved with Keep offline (right-click) and then plays without the network. Nothing else leaves your computer, and the same page lists every request that was made.'],
    ['Internet radio', 'Press 5 for Radio. Search the free radio-browser.info directory by name or genre, or paste a station\u2019s web address and press Play address. Lossless (FLAC) stations are marked and listed first; everything else is labelled Lossy, and plain http stations say Not encrypted. Now Playing shows LIVE instead of a length, the song the station says is playing, and the stream\u2019s codec and bitrate. Heart a station to keep it under Favourites. Radio is not counted in your Stats or history. It needs Go online and Settings > Online > Internet radio. HLS and HE-AAC stations are not supported yet.'],
    ['Your own server', 'Press 6 for Server. Add the address, user name and password of your Navidrome (or any Subsonic-compatible server) in Settings > Online > Your own server, then press Save and test connection. Browse its albums, artists and playlists or search it, and play songs as their original files, so a lossless library stays lossless; each song is marked Lossless or Lossy, and an address that is plain http says Not encrypted. Songs can be sought anywhere without downloading the whole file, are queued, favourited, added to playlists and counted in your Stats like your own files, and have no tags to edit. Redshift talks only to the address you set, only while Go online is on, and keeps the password as plain text in its data folder, so use an account made for Redshift.'],
    ['Internet Archive', 'Press 7 for Archive. Search the Internet Archive\u2019s free audio (live concert recordings, netlabel releases and public-domain music) and play it as the original files, mostly FLAC. Lossless only is on by default: it hides items and songs that only exist as lossy files. Each song uses the best file the item has for it, and is marked Lossless or Lossy. Needs Go online and Settings > Online > Internet Archive; it sends archive.org your search words and nothing about your library.'],
    ['YouTube Music', 'Press 8 for YouTube Music. Browse Home and Explore, search songs, videos, albums, artists and playlists, open album, artist and playlist pages, and play songs or start a radio. Songs are streamed (when YouTube refuses that, the song being played is saved into a small folder, the newest six, which Forget remembered songs empties), and they go through the queue, favourites, playlists, history and Stats like any other. It is lossy audio (about 128 kbit/s) and it goes against YouTube\u2019s terms of service. Turn it on in Settings > Online > YouTube Music, which also downloads the two helper programs playing needs (yt-dlp and Deno) and has a Test button. It sends YouTube your search words and what you open, and uses no account.'],
    ['Search and filter the library', 'Type in the Library search box to find songs by title, artist, album, genre or file name. The Filters button adds rules on any tag or file property (year, length, sample rate, bit depth, format and more), play history, dates, favourites and playlists, matching all or any of them, with quick filters such as Lossless, Hi-res and Never played. Click a song to select it; Ctrl-click, Shift-click, the tick boxes or Ctrl+A select more, and the bar above the list plays, queues, favourites or adds the selection to a playlist. Save as playlist keeps the results.'],
    ['Genres', 'A song can have several genres, written Rock//Pop//Jazz in its tags; each one counts on its own. The Genres tab lists them all, the Genre filter finds songs with any, all or none of the ones you pick, and Stats ranks the ones you listen to most.'],
    ['Import a playlist', 'In Library > Playlists, Import online turns a public Deezer, Spotify or YouTube playlist link, or a pasted list of songs (Artist - Title on each line, or a Spotify CSV export), into a playlist of the matching files in your library. Songs are matched by title and artist, and the ones that are not in your library are listed so you can copy them. Links need Go online; pasted lists work offline. Spotify and YouTube links show only the first 100 songs.'],
    ['Sleep timer', 'The clock in the top bar stops playback after a set time or at the end of the song, fading the volume out over the last ten seconds.'],
    ['Speed and pitch', 'The gauge in the top bar (or < and > on the keyboard) plays songs from half speed to double, and shifts the pitch up or down by up to an octave. Turn off Keep pitch for a tape or record feel.'],
    ['Exclusive and bit-perfect', 'Settings > Playback > Output. Exclusive mode takes your sound device for Redshift alone and opens it at each song\u2019s own sample rate, so nothing is resampled; other apps go quiet while it is on. Bit-perfect mode also switches off the equaliser, ReplayGain, speed, pitch and crossfade. Now Playing shows a Bit-perfect tag when the file\u2019s own samples reach the device, and Song info says what changes them when it does not.'],
    ['Song info', 'Right-click a song > Song info, press I, or use the info button beside the title on Now Playing.'],
  ]],
  ['Your listening', [
    ['Stats', 'Press 4. See how long you listened today, this week, this month and this year, your top song, artist and album, your taste, a listening streak and mixes made from your history.'],
    ['What counts as a play', 'A song counts once you have heard a set share of it (Settings > General, 50% by default). Songs you only flick past still show up in recently played, but not in most played, taste or mixes.'],
    ['Starting over', 'Settings > General has Reset play counts, which empties Most played, Recently played and Not played. The Stats screen has its own Reset listening history, which asks twice. Neither touches favourites or playlists.'],
  ]],
  ['Making it yours', [
    ['Skins', 'Press ] and [ to switch skins. Change one until it looks right, then Settings > Appearance > Save this look as a new skin.'],
    ['Mini player', 'Ctrl+M opens a small always-on-top player with the cover, controls and a heart. Its corner arrow expands it to show the queue or the lyrics.'],
    ['Ambient mode', 'Press A for the whole window as a visualiser or lyrics screen.'],
    ['Settings', 'A dot beside a setting means it differs from the default. Hold to compare shows the player with everything at its default.'],
  ]],
];

function guide() {
  return h('div', { class: 'hp-guide' }, GUIDE.map(([title, items]) => h('section', { class: 'hp-sec' },
    h('h4', { class: 'si-h' }, title),
    h('dl', { class: 'hp-list' }, items.map(([k, v]) => [h('dt', null, k), h('dd', null, v)])))));
}

function shortcuts() {
  return h('div', { class: 'hp-keys' },
    h('p', { class: 'hint' }, 'Change any of these in Settings > Shortcuts.'),
    h('dl', { class: 'hp-keylist' }, ACTIONS.map((a) => [h('dt', null, a.label), h('dd', null, h('kbd', null, prettyCombo(comboFor(a.id)) || '—'))])));
}

/** Version, data folder and where to report a problem. Used by the dialog and the Settings page. */
export function aboutBlock() {
  const box = h('div', { class: 'hp-about' });
  const copy = async (text, what) => { try { await navigator.clipboard.writeText(text); toast(`${what} copied`); } catch { toast('Couldn’t copy that'); } };
  api.appInfo().then((i) => {
    box.replaceChildren(
      h('p', { class: 'hp-name' }, h('b', null, 'Redshift'), h('span', null, `version ${i.version}`)),
      h('p', { class: 'hint' }, 'A music player for your own files first. Online sources are optional extras, and nothing about you is tracked.'),
      h('dl', { class: 'hp-list' },
        h('dt', null, 'Your data'), h('dd', null, h('span', { class: 'si-path' }, i.data_dir), h('span', { class: 'hp-hint' }, 'Library, playlists, play counts, history and settings. Nothing in your music folders is ever changed.')),
        h('dt', null, 'Problems'), h('dd', null, h('span', { class: 'si-path' }, ISSUES))),
      h('div', { class: 'dialog-actions hp-actions' },
        button('Open data folder', () => api.openDataFolder().catch((e) => toast(`Couldn’t open it: ${e}`))),
        button('Copy data path', () => copy(i.data_dir, 'Path')),
        button('Copy issues link', () => copy(ISSUES, 'Link'))));
  }).catch(() => box.replaceChildren(h('p', { class: 'hint' }, 'Version information isn’t available here.')));
  return box;
}

/** Opens the help dialog on the given tab ('guide', 'keys' or 'about'). */
export function openHelp(start = 'guide') {
  return modal((box, done) => {
    box.classList.add('si-dialog', 'hp-dialog');
    const panes = { guide: guide, keys: shortcuts, about: aboutBlock };
    const names = { guide: 'Guide', keys: 'Shortcuts', about: 'About' };
    const body = h('div', { class: 'si-body', role: 'tabpanel' });
    const tabs = h('div', { class: 'hp-tabs', role: 'tablist', 'aria-label': 'Help sections' });
    const show = (id) => {
      for (const b of tabs.children) { const on = b.dataset.id === id; b.setAttribute('aria-selected', String(on)); b.tabIndex = on ? 0 : -1; }
      body.replaceChildren(panes[id]());
      body.scrollTop = 0;
    };
    for (const id of Object.keys(panes)) tabs.append(h('button', { class: 'hp-tab', type: 'button', role: 'tab', 'data-id': id, onclick: () => show(id) }, names[id]));
    tabs.addEventListener('keydown', (e) => {
      const ids = Object.keys(panes), i = ids.indexOf(document.activeElement?.dataset?.id);
      if (i < 0 || !['ArrowLeft', 'ArrowRight'].includes(e.key)) return;
      e.preventDefault();
      const next = ids[(i + (e.key === 'ArrowRight' ? 1 : ids.length - 1)) % ids.length];
      show(next); tabs.querySelector(`[data-id="${next}"]`).focus();
    });
    box.append(h('h3', { class: 'dialog-title' }, 'Help & about'), tabs, body, h('div', { class: 'dialog-actions' }, button('Close', () => done(), { cls: 'primary' })));
    show(start);
  });
}
