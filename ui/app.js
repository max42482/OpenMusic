'use strict';

const tauri = window.__TAURI__;
const invoke = tauri.core.invoke;
const assetUrl = tauri.core.convertFileSrc;
const appWindow = tauri.window.getCurrentWindow();
const root = document.documentElement;

const S = {
  library: { folders: [], tracks: [] },
  byId: new Map(),
  collection: { liked: [], likedMissing: [], playlists: [], recent: [] },
  settings: { volume: 0.8, theme: 'dark' },
  initial: '?',
  view: { name: 'home' },
  history: [],
  future: [],
  queue: [],
  original: null,
  index: -1,
  currentId: null,
  playing: false,
  position: 0,
  duration: 0,
  palette: null,
  popped: null,
  shuffle: false,
  repeat: false,
  search: '',
  mutedFrom: null,
  source: 'local',
  spotify: false,
  spot: null,
  queueOpen: false,
  stage: false,
};

const $ = (id) => document.getElementById(id);

/* ---------- small helpers ---------- */

function h(tag, props, ...children) {
  const el = document.createElement(tag);
  for (const [key, value] of Object.entries(props || {})) {
    if (value == null || value === false) continue;
    if (key === 'class') el.className = value;
    else if (key === 'style') Object.assign(el.style, value);
    else if (key === 'vars') for (const [k, v] of Object.entries(value)) el.style.setProperty(k, v);
    else if (key === 'icon') el.innerHTML = iconSvg(value, props.size || 20);
    else if (key === 'size') continue;
    else if (key.startsWith('on')) el.addEventListener(key.slice(2), value);
    else el.setAttribute(key, value === true ? '' : value);
  }
  for (const child of children.flat(Infinity)) {
    if (child == null || child === false) continue;
    el.append(child instanceof Node ? child : String(child));
  }
  return el;
}

function icon(name, size = 20) {
  return h('span', { class: 'ic', icon: name, size });
}

function setIcon(el, name, size) {
  el.innerHTML = iconSvg(name, size);
}

function fmt(seconds) {
  const s = Number.isFinite(seconds) && seconds > 0 ? Math.floor(seconds) : 0;
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
}

function songs(n) {
  return n === 1 ? '1 song' : `${n} songs`;
}

function hue(text) {
  let x = 0;
  for (const c of text) x = (x * 31 + c.charCodeAt(0)) >>> 0;
  return x % 360;
}

function colorOf(track) {
  if (!track) return '#8e8e93';
  return track.color || `hsl(${hue(track.id)} 80% 62%)`;
}

function artSrc(track) {
  return track && (track.cover ? assetUrl(track.cover) : track.image);
}

function art(track, cls) {
  const src = artSrc(track);
  if (src) {
    return h('img', { class: cls, src, alt: '', draggable: 'false', loading: 'lazy' });
  }
  const base = track ? hue(track.id) : 0;
  return h('span', {
    class: cls,
    style: { background: `linear-gradient(150deg, hsl(${base} 70% 60%), hsl(${(base + 50) % 360} 60% 24%))` },
  });
}

/* The cover, blurred huge behind the content, so the page takes on the song's colors. */
function backdrop(track) {
  const src = artSrc(track);
  return h('div', { class: 'backdrop', 'aria-hidden': 'true' }, src ? h('img', { src, alt: '', draggable: 'false' }) : null);
}

function eq() {
  return h('span', { class: 'eq', 'data-live': '' }, h('i'), h('i'), h('i'), h('i'));
}

function linkedArt(song) {
  return { id: `${song.title}|${song.artist}`, cover: song.cover || null };
}

function coverFor(ids, extra = []) {
  const tracks = [];
  const seenCovers = new Set();
  const candidates = [...ids.map((id) => S.byId.get(id)), ...extra.filter((m) => m.cover).map(linkedArt)];
  for (const t of candidates) {
    if (!t) continue;
    const key = t.cover || t.id;
    if (seenCovers.has(key)) continue;
    seenCovers.add(key);
    tracks.push(t);
    if (tracks.length === 4) break;
  }
  if (tracks.length === 0) return h('span', { class: 'cover-empty', icon: 'music', size: 22 });
  if (tracks.length < 4) return art(tracks[0], 'cover-one');
  return h('span', { class: 'mosaic' }, tracks.map((t) => art(t, '')));
}

function playlistById(id) {
  return S.collection.playlists.find((p) => p.id === id);
}

function idsOf(key) {
  if (key === 'liked') return S.collection.liked.filter((id) => S.byId.has(id));
  const p = playlistById(key);
  return p ? p.tracks.filter((id) => S.byId.has(id)) : [];
}

function countOf(key) {
  if (key === 'liked') return idsOf('liked').length;
  const p = playlistById(key);
  return p ? idsOf(key).length + (p.missing || []).length : 0;
}

function spotifySong(id) {
  const lists = [S.collection.likedMissing || [], ...S.collection.playlists.map((p) => p.missing || [])];
  for (const list of lists) {
    const song = list.find((m) => m.spotify === id);
    if (song) return song;
  }
  const f = foundSongs.get(id);
  return f ? { title: f.title, artist: f.artist, cover: null, image: f.image, spotify: id } : null;
}

function spotifyIdsOf(missing) {
  return missing.filter((m) => m.spotify).map((m) => m.spotify);
}

/* What the bar shows: a file from the library, or what the Spotify app is playing. */
function nowTrack() {
  if (S.source === 'local') return S.byId.get(S.currentId);
  if (!S.spot) return null;
  const known = spotifySong(S.spot.id);
  return {
    id: S.spot.id,
    title: S.spot.title || known?.title || '',
    artist: S.spot.artist || known?.artist || '',
    color: known?.color || null,
    cover: known?.cover || null,
    image: S.spot.image || known?.image || null,
    duration: S.spot.duration || 0,
  };
}

function sortedPlaylists() {
  return [...S.collection.playlists].sort((a, b) => Number(b.pinned) - Number(a.pinned));
}

let toastTimer = null;
function toast(message) {
  const el = $('toast');
  el.textContent = String(message);
  el.classList.add('show');
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => el.classList.remove('show'), 4000);
}

async function call(command, args) {
  try {
    return await invoke(command, args);
  } catch (error) {
    toast(error);
    throw error;
  }
}

function setLibrary(library) {
  S.library = library;
  S.byId = new Map(library.tracks.map((t) => [t.id, t]));
}

function setCollection(collection) {
  S.collection = collection;
  render();
}

/* ---------- menus and dialogs ---------- */

let menuEl = null;

function closeMenu() {
  if (menuEl) {
    menuEl.remove();
    menuEl = null;
  }
}

function openMenu(anchor, items) {
  closeMenu();
  const menu = h(
    'div',
    { class: 'menu', role: 'menu' },
    items.map((item) => {
      if (item === 'gap') return h('span', { class: 'gap' });
      if (item.note) return h('div', { class: 'note' }, item.note);
      return h(
        'button',
        {
          role: 'menuitem',
          onclick: (e) => {
            e.stopPropagation();
            closeMenu();
            item.run();
          },
        },
        icon(item.icon, 18),
        item.label,
      );
    }),
  );
  document.body.append(menu);
  const r = anchor.getBoundingClientRect();
  const w = menu.offsetWidth;
  const ht = menu.offsetHeight;
  let x = r.right + 8;
  if (x + w > window.innerWidth - 8) x = r.left - w - 8;
  if (x < 8) x = Math.max(8, r.right - w);
  let y = r.top;
  if (y + ht > window.innerHeight - 8) y = Math.max(8, window.innerHeight - 8 - ht);
  menu.style.left = `${x}px`;
  menu.style.top = `${y}px`;
  menuEl = menu;
  const first = menu.querySelector('button');
  if (first) first.focus();
}

document.addEventListener('pointerdown', (e) => {
  if (menuEl && !menuEl.contains(e.target)) closeMenu();
});

function dialog({ title, text, value, confirm = 'Save', input = false }) {
  return new Promise((resolve) => {
    const field = input ? h('input', { value: value || '', 'aria-label': title, maxlength: '80', spellcheck: 'false' }) : null;
    const done = (result) => {
      back.remove();
      resolve(result);
    };
    const back = h(
      'div',
      { class: 'modal-back', onpointerdown: (e) => { if (e.target === back) done(null); } },
      h(
        'form',
        {
          class: 'modal',
          onsubmit: (e) => {
            e.preventDefault();
            done(input ? field.value.trim() || null : true);
          },
          onkeydown: (e) => { if (e.key === 'Escape') done(null); },
        },
        h('h3', {}, title),
        text ? h('p', {}, text) : null,
        field,
        h(
          'div',
          { class: 'actions' },
          h('button', { type: 'button', class: 'btn ghost', onclick: () => done(null) }, 'Cancel'),
          h('button', { type: 'submit', class: 'btn solid' }, confirm),
        ),
      ),
    );
    document.body.append(back);
    if (field) {
      field.focus();
      field.select();
    } else {
      back.querySelector('.solid').focus();
    }
  });
}

/* ---------- actions ---------- */

async function newPlaylist(thenAdd) {
  const name = await dialog({ title: 'New playlist', value: 'New playlist', confirm: 'Create', input: true });
  if (!name) return;
  const collection = await call('create_playlist', { name });
  const created = collection.playlists[collection.playlists.length - 1];
  if (thenAdd) {
    setCollection(await call('add_to_playlist', { id: created.id, trackId: thenAdd }));
    toast(`Added to ${created.name}`);
  } else {
    S.collection = collection;
    go({ name: 'list', id: created.id });
  }
}

async function addFolder() {
  toast('Pick a folder. Big libraries take a moment to scan.');
  const result = await call('add_folder');
  if (!result) return;
  setLibrary(result.library);
  render();
  const failed = result.failed.length ? `, ${result.failed.length} files couldn't be read` : '';
  toast(`Added ${songs(result.added)}${failed}`);
  if (result.failed.length) console.warn('Files that could not be read:', result.failed);
}

async function rescan() {
  toast('Scanning your folders…');
  const result = await call('rescan');
  setLibrary(result.library);
  render();
  const failed = result.failed.length ? `, ${result.failed.length} problems` : '';
  toast(`${songs(result.library.tracks.length)} in your library, ${result.added} new${failed}`);
  if (result.failed.length) console.warn('Scan problems:', result.failed);
}

async function importSpotify() {
  if (!S.library.tracks.length) {
    const proceed = await dialog({
      title: 'Import from Spotify',
      text: 'Songs are matched to music files you have. Add your music folder first, or import now and the songs show as missing.',
      confirm: 'Import anyway',
    });
    if (!proceed) return;
  }
  const result = await call('import_spotify');
  if (!result) return;
  setCollection(result.collection);
  toast(`Imported ${result.playlists} playlists: ${result.matched} songs found, ${result.missing} not in your library`);
}

async function setLiked(id, liked) {
  const collection = await call('set_liked', { id, liked });
  S.popped = liked ? id : null;
  setCollection(collection);
  S.popped = null;
}

function isLiked(id) {
  return S.collection.liked.includes(id);
}

async function renamePlaylist(p) {
  const name = await dialog({ title: 'Rename playlist', value: p.name, input: true });
  if (name) setCollection(await call('rename_playlist', { id: p.id, name }));
}

async function deletePlaylist(p) {
  const ok = await dialog({ title: `Delete ${p.name}?`, text: 'The songs stay in your library.', confirm: 'Delete' });
  if (!ok) return;
  const collection = await call('delete_playlist', { id: p.id });
  S.collection = collection;
  S.history = S.history.filter((v) => v.id !== p.id);
  S.future = S.future.filter((v) => v.id !== p.id);
  go({ name: 'home' }, false);
}

function addToPlaylistMenu(anchor, track) {
  const items = sortedPlaylists().map((p) => ({
    icon: 'list-plus',
    label: p.name,
    run: async () => {
      setCollection(await call('add_to_playlist', { id: p.id, trackId: track.id }));
      toast(`Added to ${p.name}`);
    },
  }));
  if (items.length) items.push('gap');
  items.push({ icon: 'plus', label: 'New playlist', run: () => newPlaylist(track.id) });
  openMenu(anchor, items);
}

function songMenu(anchor, track, playlist) {
  const items = [
    { icon: 'list-start', label: 'Play next', run: () => enqueue(track.id, true) },
    { icon: 'list-end', label: 'Add to Up next', run: () => enqueue(track.id, false) },
    { icon: 'list-plus', label: 'Add to playlist', run: () => addToPlaylistMenu(anchor, track) },
    { icon: 'pencil', label: 'Edit title and picture', run: () => editSong(track) },
  ];
  if (playlist) {
    items.push({
      icon: 'list-minus',
      label: 'Remove from this playlist',
      run: async () => setCollection(await call('remove_from_playlist', { id: playlist.id, trackId: track.id })),
    });
  }
  openMenu(anchor, items);
}

function addMenu(anchor) {
  openMenu(anchor, [
    { icon: 'plus', label: 'New playlist', run: () => newPlaylist() },
    { icon: 'list-plus', label: 'Paste from Spotify', run: pasteSpotify },
    { icon: 'import', label: 'Import Spotify download', run: importSpotify },
    { icon: 'file-music', label: 'Add songs', run: addFiles },
    { icon: 'folder-add', label: 'Add music folder', run: addFolder },
  ]);
}

function profileMenu(anchor) {
  openMenu(anchor, [
    { note: `${songs(S.library.tracks.length)} · ${S.collection.playlists.length} playlists · ${S.library.folders.length} folders` },
    { icon: 'palette', label: 'Customize', run: customize },
    { icon: 'sliders-vertical', label: 'Equalizer', run: equalizer },
    { icon: 'refresh-cw', label: 'Rescan library', run: rescan },
    { icon: 'folder-add', label: 'Add music folder', run: addFolder },
    S.spotify
      ? { icon: 'unlink', label: 'Disconnect Spotify', run: disconnectSpotify }
      : { icon: 'link', label: 'Connect Spotify', run: connectSpotify },
  ]);
}

const REDIRECT = 'http://127.0.0.1:43821/callback';

function spotifyDialog() {
  return new Promise((resolve) => {
    const id = h('input', { 'aria-label': 'Client ID', placeholder: 'Client ID', maxlength: '64', spellcheck: 'false' });
    const redirect = h('input', { value: REDIRECT, readonly: true, 'aria-label': 'Redirect URI', onfocus: (e) => e.target.select() });
    const done = (result) => {
      back.remove();
      resolve(result);
    };
    const back = h(
      'div',
      { class: 'modal-back', onpointerdown: (e) => { if (e.target === back) done(null); } },
      h(
        'form',
        {
          class: 'modal',
          onsubmit: (e) => {
            e.preventDefault();
            if (id.value.trim()) done(id.value.trim());
          },
          onkeydown: (e) => { if (e.key === 'Escape') done(null); },
        },
        h('h3', {}, 'Connect Spotify'),
        h('p', {}, 'Songs play through your Spotify app, so keep it open. Setup takes a minute, once:'),
        h(
          'ol',
          { class: 'steps' },
          h('li', {}, 'Open the ', h('button', { type: 'button', class: 'link', onclick: () => call('spotify_open_dashboard') }, 'Spotify dashboard'), ' and create an app.'),
          h('li', {}, 'Add this Redirect URI and tick Web API:'),
        ),
        redirect,
        h('ol', { class: 'steps', start: '3' }, h('li', {}, 'Save, then paste the app\'s Client ID:')),
        id,
        h(
          'div',
          { class: 'actions' },
          h('button', { type: 'button', class: 'btn ghost', onclick: () => done(null) }, 'Cancel'),
          h('button', { type: 'submit', class: 'btn solid' }, 'Connect'),
        ),
      ),
    );
    document.body.append(back);
    id.focus();
  });
}

async function connectSpotify() {
  const clientId = await spotifyDialog();
  if (!clientId) return false;
  toast('Approve OpenMusic in the browser tab that opened');
  await call('spotify_connect', { clientId });
  S.spotify = true;
  toast('Spotify connected');
  return true;
}

async function disconnectSpotify() {
  if (S.source === 'spotify') stopSpotify();
  await call('spotify_disconnect');
  S.spotify = false;
  render();
  toast('Spotify disconnected');
}

function pasteDialog() {
  return new Promise((resolve) => {
    const name = h('input', { value: 'Spotify playlist', 'aria-label': 'Playlist name', maxlength: '80', spellcheck: 'false' });
    const links = h('textarea', { 'aria-label': 'Spotify song links', placeholder: 'https://open.spotify.com/track/…', spellcheck: 'false' });
    const done = (result) => {
      back.remove();
      resolve(result);
    };
    const back = h(
      'div',
      { class: 'modal-back', onpointerdown: (e) => { if (e.target === back) done(null); } },
      h(
        'form',
        {
          class: 'modal',
          onsubmit: (e) => {
            e.preventDefault();
            if (links.value.trim()) done({ name: name.value.trim() || 'Spotify playlist', text: links.value });
          },
          onkeydown: (e) => { if (e.key === 'Escape') done(null); },
        },
        h('h3', {}, 'Paste from Spotify'),
        h('p', {}, 'In Spotify, open a playlist, click a song, press Ctrl+A, then Ctrl+C. Paste the links here.'),
        name,
        links,
        h(
          'div',
          { class: 'actions' },
          h('button', { type: 'button', class: 'btn ghost', onclick: () => done(null) }, 'Cancel'),
          h('button', { type: 'submit', class: 'btn solid' }, 'Import'),
        ),
      ),
    );
    document.body.append(back);
    links.focus();
  });
}

async function pasteSpotify() {
  const input = await pasteDialog();
  if (!input) return;
  toast('Getting song names and covers from Spotify…');
  const result = await call('import_spotify_links', input);
  S.collection = result.collection;
  const created = result.collection.playlists[result.collection.playlists.length - 1];
  go({ name: 'list', id: created.id });
  const total = result.playable + result.spotifyOnly;
  const failed = result.failed.length ? `, ${result.failed.length} couldn't be loaded` : '';
  toast(`Added ${songs(total)}, ${result.playable} playable from your music folders${failed}`);
  if (result.failed.length) console.warn('Spotify lookups that failed:', result.failed);
}

/* ---------- playback ---------- */

/* One queue holds songs from your folders and from Spotify. Spotify entries are "sp:" plus the
   Spotify id; anything else is a library song id. OpenMusic moves through the queue itself and
   asks Spotify for one song at a time, so the order is always the one shown in Up next. */
const SP = 'sp:';
const spKey = (id) => SP + id;
const isSpotifyKey = (key) => key.startsWith(SP);

function currentKey() {
  return S.queue[S.index] ?? null;
}

let pollTimer = null;
let polling = false;
let lastSpotifyError = '';
let advancing = false;

/* Leaves Spotify mode; pauses the Spotify app if it was playing for us. */
function stopSpotify() {
  clearInterval(pollTimer);
  pollTimer = null;
  if (S.source === 'spotify' && S.playing) invoke('spotify_control', { action: 'pause' }).catch(toast);
  S.source = 'local';
  S.spot = null;
  S.playing = false;
}

/* Spotify keeps reporting the old state for a moment after a command, so after a button press
   the bar trusts the press, not polls that started before it settled. */
let holdUntil = 0;

async function pollSpotify() {
  if (polling || S.source !== 'spotify') return;
  polling = true;
  const started = performance.now();
  const wasNearEnd = S.duration > 0 && S.position > S.duration - 3;
  try {
    const state = await invoke('spotify_state');
    const travel = (performance.now() - started) / 2000;
    lastSpotifyError = '';
    if (S.source !== 'spotify' || started < holdUntil || advancing) return;
    const expected = S.spot?.id;
    // The song ended: Spotify stopped at the end or went on to a song of its own.
    const ended = !state || state.id !== expected || (!state.playing && (state.position < 1 || state.position >= state.duration - 1));
    if (wasNearEnd && ended) {
      next(true);
      return;
    }
    if (!state) {
      S.playing = false;
      updateBar();
      return;
    }
    const changed = state.id !== expected;
    S.spot = state;
    S.playing = state.playing;
    S.position = state.playing ? state.position + travel : state.position;
    S.duration = state.duration;
    if (changed) render();
    else updateBar();
  } catch (error) {
    if (String(error) !== lastSpotifyError) toast(error);
    lastSpotifyError = String(error);
  } finally {
    polling = false;
  }
}

async function startSpotify(id) {
  if (!S.spotify && !(await connectSpotify().catch(() => false))) return;
  if (S.source === 'local' && S.currentId && S.playing) invoke('toggle').catch(toast);
  const song = spotifySong(id);
  S.source = 'spotify';
  S.currentId = null;
  S.spot = { id, title: song?.title || '', artist: song?.artist || '', image: song?.image || null, playing: true, position: 0, duration: 0 };
  S.playing = true;
  S.position = 0;
  S.duration = foundSongs.get(id)?.duration || 0;
  render();
  holdUntil = Infinity;
  try {
    await call('spotify_play', { ids: [id], index: 0 });
  } catch {
    holdUntil = 0;
    S.playing = false;
    updateBar();
    return;
  } finally {
    advancing = false;
  }
  holdUntil = performance.now() + 800;
  clearInterval(pollTimer);
  pollTimer = setInterval(pollSpotify, 1000);
  setTimeout(pollSpotify, 900);
}

function spotifyAction(action) {
  holdUntil = Infinity;
  S.playing = action === 'resume';
  updateBar();
  call('spotify_control', { action }).then(
    () => {
      holdUntil = performance.now() + 800;
      setTimeout(pollSpotify, 850);
    },
    () => {
      holdUntil = 0;
      pollSpotify();
    },
  );
}

async function playId(id) {
  advancing = false;
  if (S.source === 'spotify') stopSpotify();
  S.currentId = id;
  S.position = 0;
  S.duration = S.byId.get(id)?.duration || 0;
  S.playing = true;
  render();
  setCollection(await call('play', { id }));
}

function playKey(key) {
  if (isSpotifyKey(key)) startSpotify(key.slice(SP.length));
  else playId(key);
}

function startQueue(keys, index) {
  S.queue = keys.slice();
  S.original = null;
  S.index = Math.max(0, index);
  if (S.shuffle) shuffleRest();
  playKey(S.queue[S.index]);
  renderQueue();
}

function playFrom(ids, id) {
  startQueue(ids, ids.indexOf(id));
}

function playSpotify(ids, index) {
  startQueue(ids.map(spKey), index);
}

function nowKey() {
  if (S.source === 'spotify') return S.spot ? spKey(S.spot.id) : null;
  return S.currentId;
}

/* Puts a song right after the one playing, or at the end of Up next. */
function enqueue(key, soon) {
  if (!nowKey()) {
    startQueue([key], 0);
    return;
  }
  if (currentKey() !== nowKey()) {
    S.queue = [nowKey()];
    S.index = 0;
  }
  const at = S.queue.indexOf(key);
  if (at !== -1 && at !== S.index) {
    S.queue.splice(at, 1);
    if (at < S.index) S.index -= 1;
  }
  if (soon) S.queue.splice(S.index + 1, 0, key);
  else S.queue.push(key);
  if (S.original) S.original.push(key);
  toast(soon ? 'Plays next' : 'Added to Up next');
  renderQueue();
}

function shuffleRest() {
  S.original = S.queue.slice();
  const rest = S.queue.slice(S.index + 1);
  for (let i = rest.length - 1; i > 0; i -= 1) {
    const j = Math.floor(Math.random() * (i + 1));
    [rest[i], rest[j]] = [rest[j], rest[i]];
  }
  S.queue = [...S.queue.slice(0, S.index + 1), ...rest];
}

function toggleShuffle() {
  S.shuffle = !S.shuffle;
  if (S.shuffle && S.queue.length) shuffleRest();
  if (!S.shuffle && S.original) {
    const key = currentKey();
    S.queue = S.original;
    S.original = null;
    S.index = Math.max(0, S.queue.indexOf(key));
  }
  updateBar();
  renderQueue();
}

function next(auto = false) {
  if (!S.queue.length) return;
  let i = S.index + 1;
  if (i >= S.queue.length) {
    if (!S.repeat) {
      if (auto) {
        if (S.source === 'spotify') stopSpotify();
        S.playing = false;
        updateBar();
      }
      return;
    }
    i = 0;
  }
  S.index = i;
  playKey(S.queue[i]);
  renderQueue();
}

function prev() {
  if (S.position > 3 || S.index <= 0) {
    seekTo(0);
    return;
  }
  S.index -= 1;
  playKey(S.queue[S.index]);
  renderQueue();
}

function togglePlay() {
  if (S.source === 'spotify') {
    spotifyAction(S.playing ? 'pause' : 'resume');
    return;
  }
  if (S.currentId) {
    call('toggle');
    return;
  }
  const first = S.collection.recent.find((id) => S.byId.has(id)) || S.library.tracks[0]?.id;
  if (first) playFrom(S.collection.recent.filter((id) => S.byId.has(id)), first);
}

function seekTo(seconds) {
  if (S.source === 'local' && !S.currentId) return;
  S.position = Math.max(0, seconds);
  seekCount += 1;
  updateProgress();
  if (S.source === 'spotify') {
    holdUntil = performance.now() + 1500;
    call('spotify_seek', { seconds: S.position });
  } else call('seek', { seconds: S.position });
}

/* ---------- Up next ---------- */

function entryOf(key) {
  if (isSpotifyKey(key)) {
    const id = key.slice(SP.length);
    const s = spotifySong(id);
    const live = S.spot && S.spot.id === id ? S.spot : null;
    return {
      title: s?.title || live?.title || 'Spotify song',
      artist: s?.artist || live?.artist || '',
      art: { id, cover: s?.cover || null, image: s?.image || live?.image || null },
      duration: foundSongs.get(id)?.duration || live?.duration || 0,
      spotify: true,
    };
  }
  const t = S.byId.get(key);
  return t ? { title: t.title, artist: t.artist, art: t, duration: t.duration, spotify: false } : null;
}

let dragFrom = -1;
function queueRow(key, i, playing) {
  const e = entryOf(key);
  if (!e) return null;
  const row = h(
    'div',
    {
      class: `qrow${playing ? ' playing' : ''}`,
      draggable: playing ? null : 'true',
      vars: { '--i': String(Math.min(i - S.index, 20)) },
      ondragstart: (ev) => {
        dragFrom = i;
        ev.dataTransfer.effectAllowed = 'move';
        ev.dataTransfer.setData('text/plain', key);
        requestAnimationFrame(() => row.classList.add('dragging'));
      },
      ondragend: () => {
        row.classList.remove('dragging');
        for (const r of document.querySelectorAll('.qrow.over')) r.classList.remove('over', 'below');
      },
      ondragover: (ev) => {
        if (dragFrom < 0 || playing) return;
        ev.preventDefault();
        const r = row.getBoundingClientRect();
        const below = ev.clientY > r.top + r.height / 2;
        for (const other of document.querySelectorAll('.qrow.over')) if (other !== row) other.classList.remove('over', 'below');
        row.classList.add('over');
        row.classList.toggle('below', below);
      },
      ondrop: (ev) => {
        ev.preventDefault();
        if (dragFrom < 0 || playing) return;
        const r = row.getBoundingClientRect();
        moveInQueue(dragFrom, ev.clientY > r.top + r.height / 2 ? i + 1 : i);
        dragFrom = -1;
      },
    },
    h(
      'button',
      {
        class: 'qmain',
        onclick: () => {
          if (playing) return;
          S.index = i;
          playKey(key);
          renderQueue();
        },
      },
      playing ? null : h('span', { class: 'grip', icon: 'grip-vertical', size: 14 }),
      art(e.art, 'art'),
      h('span', { class: 'titles' }, h('span', { class: 't1' }, e.title), h('span', { class: 't2' }, e.spotify ? `${e.artist}${e.artist ? ' · ' : ''}Spotify` : e.artist)),
      playing ? eq() : h('span', { class: 'dur' }, e.duration ? fmt(e.duration) : ''),
    ),
    playing
      ? null
      : h('button', { class: 'icon-btn', 'aria-label': 'Remove from Up next', title: 'Remove', icon: 'x', size: 16, onclick: () => removeFromQueue(i) }),
  );
  return row;
}

function moveInQueue(from, to) {
  if (from <= S.index || to <= S.index) to = Math.max(to, S.index + 1);
  if (from === to || from + 1 === to) return renderQueue();
  const [key] = S.queue.splice(from, 1);
  S.queue.splice(to > from ? to - 1 : to, 0, key);
  renderQueue();
}

function removeFromQueue(i) {
  if (i <= S.index) return;
  S.queue.splice(i, 1);
  if (S.original) S.original = S.original.filter((k) => S.queue.includes(k));
  renderQueue();
}

function clearQueue() {
  S.queue = S.queue.slice(0, S.index + 1);
  S.original = null;
  renderQueue();
}

function toggleQueue() {
  S.queueOpen = !S.queueOpen;
  $('queue').setAttribute('aria-pressed', String(S.queueOpen));
  renderQueue();
}

function renderQueue() {
  const old = $('queue-panel');
  if (!S.queueOpen) {
    if (old) {
      old.classList.add('closing');
      setTimeout(() => old.remove(), 220);
    }
    return;
  }
  const key = nowKey();
  const upcoming = S.queue.slice(S.index + 1).map((k, n) => queueRow(k, S.index + 1 + n, false));
  const panel = h(
    'aside',
    { class: `queue-panel${old ? ' stay' : ''}`, id: 'queue-panel', 'aria-label': 'Up next' },
    h(
      'div',
      { class: 'qhead' },
      h('h2', {}, 'Up next'),
      upcoming.length ? h('button', { class: 'btn ghost small', onclick: clearQueue }, 'Clear') : null,
      h('button', { class: 'icon-btn', 'aria-label': 'Close', title: 'Close', icon: 'x', size: 18, onclick: toggleQueue }),
    ),
    key ? h('div', { class: 'qlabel' }, 'Now playing') : null,
    key ? queueRow(key, S.index, true) : null,
    h('div', { class: 'qlabel' }, S.shuffle ? 'Next, shuffled' : 'Next'),
    upcoming.length
      ? h('div', { class: 'qlist' }, upcoming)
      : h('p', { class: 'empty' }, 'Nothing up next. Use ⋮ on any song and pick Add to Up next.'),
  );
  if (old) old.replaceWith(panel);
  else document.body.append(panel);
}

/* ---------- navigation ---------- */

function go(view, remember = true) {
  if (remember) {
    S.history.push(S.view);
    S.future = [];
  }
  S.view = view;
  closeMenu();
  render();
  $('view').scrollTop = 0;
}

function back() {
  if (!S.history.length) return;
  S.future.push(S.view);
  S.view = S.history.pop();
  render();
}

function forward() {
  if (!S.future.length) return;
  S.history.push(S.view);
  S.view = S.future.pop();
  render();
}

/* ---------- rendering ---------- */

function render() {
  renderRail();
  renderView();
  updateBar();
}

function renderRail() {
  const v = S.view;
  $('nav-home').classList.toggle('active', v.name === 'home');
  $('nav-library').classList.toggle('active', v.name === 'library');
  $('nav-liked').classList.toggle('active', v.name === 'list' && v.id === 'liked');
  $('go-back').disabled = !S.history.length;
  $('go-forward').disabled = !S.future.length;
  $('rail-lists').replaceChildren(
    ...sortedPlaylists().map((p) =>
      h(
        'button',
        {
          class: `tile${v.name === 'list' && v.id === p.id ? ' active' : ''}`,
          'aria-label': p.name,
          title: p.name,
          onclick: () => go({ name: 'list', id: p.id }),
        },
        coverFor(p.tracks, p.missing),
        p.pinned ? h('span', { class: 'pin', icon: 'pin', size: 9 }) : null,
      ),
    ),
  );
}

let shownViewKey = '';
let enterTimer = null;
function renderView() {
  const view = $('view');
  const v = S.view;
  if (v.name === 'list' && v.id !== 'liked' && !playlistById(v.id)) S.view = { name: 'home' };
  // Only a new page slides in; re-rendering the same page (a like, a new song) stays still.
  const key = `${S.view.name}:${S.view.id || ''}`;
  if (key !== shownViewKey) {
    shownViewKey = key;
    view.classList.add('enter');
    clearTimeout(enterTimer);
    enterTimer = setTimeout(() => view.classList.remove('enter'), 900);
  }
  if (S.view.name === 'list') view.replaceChildren(viewList(S.view.id));
  else if (S.view.name === 'library') view.replaceChildren(viewLibrary());
  else view.replaceChildren(viewHome());
}

function heartButton(id, size = 18) {
  const on = isLiked(id);
  return h('button', {
    class: `icon-btn heart${on ? ' on' : ''}${S.popped === id ? ' pop' : ''}`,
    'aria-label': on ? 'Unlike' : 'Like',
    title: on ? 'Unlike' : 'Like',
    icon: on ? 'heart' : 'heart-line',
    size,
    onclick: () => setLiked(id, !on),
  });
}

function songRow(track, number, queueIds, playlist) {
  const now = S.source === 'local' && track.id === S.currentId;
  const plain = number == null;
  return h(
    'div',
    { class: `row${now ? ' now' : ''}`, vars: { '--i': String(Math.min(number ?? 0, 24)) } },
    h(
      'button',
      { class: `row-main${plain ? ' plain' : ''}`, onclick: () => playFrom(queueIds, track.id) },
      plain ? null : h('span', { class: 'num' }, now ? eq() : String(number)),
      art(track, 'art'),
      h('span', { class: 'titles' }, h('span', { class: 't1' }, track.title), h('span', { class: 't2' }, track.artist)),
      h('span', { class: 'dur' }, fmt(track.duration)),
    ),
    heartButton(track.id),
    h('button', {
      class: 'icon-btn',
      'aria-label': 'More',
      title: 'More',
      icon: 'ellipsis-vertical',
      size: 18,
      onclick: (e) => songMenu(e.currentTarget, track, playlist),
    }),
  );
}

function missingRow(song, number, spotifyIds) {
  const linked = Boolean(song.cover || song.spotify);
  const now = S.source === 'spotify' && song.spotify && S.spot?.id === song.spotify;
  let title = 'Not in your music folders, so it can\'t play';
  let onclick = null;
  if (song.spotify) {
    title = 'Plays in your Spotify app';
    onclick = () => playSpotify(spotifyIds, spotifyIds.indexOf(song.spotify));
  } else if (linked) {
    title = 'Paste this song again to play it through Spotify';
    onclick = () => toast('Paste this song from Spotify again so it can play. Older pastes didn\'t keep the link.');
  }
  return h(
    'div',
    { class: `row missing${linked ? ' linked' : ''}${song.spotify ? ' playable' : ''}${now ? ' now' : ''}`, title, vars: { '--i': String(Math.min(number, 24)) } },
    h(
      song.spotify ? 'button' : 'div',
      { class: 'row-main', onclick },
      h('span', { class: 'num' }, now ? eq() : String(number)),
      linked ? art(linkedArt(song), 'art') : h('span', { class: 'art cover-empty', icon: 'music', size: 16 }),
      h('span', { class: 'titles' }, h('span', { class: 't1' }, song.title), song.artist ? h('span', { class: 't2' }, song.artist) : null),
      h('span', { class: 'tag' }, linked ? 'Spotify' : 'missing'),
    ),
    song.spotify ? spotifyHeart(song.spotify) : null,
    song.spotify
      ? h('button', { class: 'icon-btn', 'aria-label': 'More', title: 'More', icon: 'ellipsis-vertical', size: 18, onclick: (e) => spotifyMenu(e.currentTarget, song.spotify, spotifyIds) })
      : null,
  );
}

function viewHome() {
  const recentIds = S.collection.recent.filter((id) => S.byId.has(id));
  const spot = nowTrack();
  const featured = (S.source === 'spotify' && spot) || S.byId.get(S.currentId) || S.byId.get(recentIds[0]);
  const hasMusic = S.library.tracks.length > 0;

  let text;
  if (featured) {
    const playingNow = featured === spot || S.currentId === featured.id;
    text = h(
      'div',
      { class: 'hero-text' },
      h('span', { class: 'label' }, playingNow ? 'NOW PLAYING' : 'LAST PLAYED'),
      h('h1', {}, featured.title),
      h('span', { class: 'sub' }, featured.artist),
      h(
        'div',
        { class: 'actions' },
        h(
          'button',
          {
            class: 'btn-white',
            'data-play': '',
            onclick: () => (playingNow ? togglePlay() : playFrom(recentIds, featured.id)),
          },
          icon(playingNow && S.playing ? 'pause' : 'play', 16),
          h('span', {}, playingNow && S.playing ? 'Pause' : 'Play'),
        ),
        h('button', {
          class: 'btn-glass',
          'aria-label': 'Shuffle',
          title: 'Shuffle',
          'aria-pressed': String(S.shuffle),
          icon: 'shuffle',
          size: 18,
          onclick: toggleShuffle,
        }),
      ),
    );
  } else {
    text = h(
      'div',
      { class: 'hero-text' },
      h('span', { class: 'label' }, 'WELCOME'),
      h('h1', {}, hasMusic ? 'Pick something to play.' : 'Your music, your way.'),
      h('span', { class: 'sub' }, hasMusic ? songs(S.library.tracks.length) + ' ready.' : 'Add a folder with music files to start.'),
      h(
        'div',
        { class: 'actions' },
        hasMusic
          ? h('button', { class: 'btn-white', onclick: () => go({ name: 'library' }) }, icon('bookmark', 16), 'Open library')
          : h('button', { class: 'btn-white', onclick: addFolder }, icon('folder-add', 16), 'Add music folder'),
        h('button', { class: 'btn-glass wide', onclick: importSpotify }, icon('import', 16), 'Import from Spotify'),
      ),
    );
  }

  const cards = [
    h(
      'button',
      { class: 'card', onclick: () => go({ name: 'list', id: 'liked' }) },
      h('span', { class: 'cover liked-cover', icon: 'heart', size: 48 }),
      h('span', { class: 'name' }, 'Liked songs'),
      h('span', { class: 'meta' }, songs(idsOf('liked').length)),
    ),
    ...sortedPlaylists().map((p, i) =>
      h(
        'button',
        { class: 'card', vars: { '--i': String(Math.min(i + 1, 24)) }, onclick: () => go({ name: 'list', id: p.id }) },
        h('span', { class: 'cover' }, coverFor(p.tracks, p.missing)),
        h('span', { class: 'name' }, p.name),
        h('span', { class: 'meta' }, songs(countOf(p.id))),
      ),
    ),
    h(
      'button',
      { class: 'card', onclick: () => newPlaylist() },
      h('span', { class: 'cover add-cover', icon: 'plus', size: 32 }),
      h('span', { class: 'name' }, 'New playlist'),
    ),
  ];

  return h(
    'div',
    { class: 'home' },
    h(
      'section',
      { class: `hero${featured ? ' has-art' : ''}`, 'data-live': '' },
      featured ? backdrop(featured) : null,
      text,
      h('pre', { class: 'ascii', id: 'ascii', 'aria-hidden': 'true' }),
    ),
    h('section', { class: 'section' }, h('h2', {}, 'Your playlists'), h('div', { class: 'cards' }, cards)),
    recentIds.length
      ? h(
          'section',
          { class: 'section' },
          h('h2', {}, 'Recently played'),
          h('div', { class: 'recent' }, recentIds.slice(0, 8).map((id) => songRow(S.byId.get(id), null, recentIds))),
        )
      : null,
  );
}

let shownArtId = null;
function viewList(key) {
  const liked = key === 'liked';
  const playlist = liked ? null : playlistById(key);
  const ids = idsOf(key);
  const missing = liked ? S.collection.likedMissing || [] : playlist.missing || [];
  const name = liked ? 'Liked songs' : playlist.name;
  const spotifyIds = spotifyIdsOf(missing);
  const playing = nowTrack();
  const shown = playing || S.byId.get(ids[0]) || (missing[0]?.cover ? { ...linkedArt(missing[0]), ...missing[0] } : null);
  const likeable = shown && (shown === playing || S.byId.has(shown.id));

  const lyricsOn = look().lyrics && playing;
  const changed = shown && shown.id !== shownArtId;
  shownArtId = shown ? shown.id : null;
  const nowPanel = shown
    ? h(
        'div',
        { class: `now-panel${changed ? ' swap' : ''}`, 'data-live': '' },
        backdrop(shown),
        lyricsOn
          ? h(
              'div',
              { class: 'inner lyrics-inner' },
              h(
                'div',
                { class: 'now-line small' },
                art(shown, 'thumb'),
                h('div', { class: 'titles' }, h('h1', {}, shown.title), h('span', { class: 'sub' }, shown.artist)),
                nowHeart(22),
              ),
              lyricsView(),
            )
          : h(
              'div',
              { class: 'inner' },
              h('div', { class: 'art-wrap', ondblclick: shown === playing ? burstLike : null, title: shown === playing ? 'Double click to like' : null }, art(shown, 'big-art')),
              h(
                'div',
                { class: 'now-line' },
                h('div', { class: 'titles' }, h('h1', {}, shown.title), h('span', { class: 'sub' }, shown.artist)),
                likeable ? (shown === playing ? nowHeart(24) : heartButton(shown.id, 24)) : null,
              ),
              h('canvas', { class: 'spectrum', 'aria-hidden': 'true' }),
            ),
      )
    : null;

  const total = ids.length + missing.length;
  const unplayable = missing.length - spotifyIds.length;
  const counts = unplayable ? `${songs(total)}, ${total - unplayable} playable` : songs(total);
  const head = h(
    'div',
    { class: 'list-head' },
    h('span', { class: `cover${liked ? ' liked-cover' : ''}`, icon: liked ? 'heart' : null, size: 26 }, liked ? null : coverFor(ids, missing)),
    h('div', { class: 'titles' }, h('h2', {}, name), h('span', { class: 't2' }, counts)),
    playlist
      ? h('button', {
          class: 'icon-btn',
          'aria-label': 'Playlist options',
          title: 'Playlist options',
          icon: 'ellipsis-vertical',
          size: 18,
          onclick: (e) =>
            openMenu(e.currentTarget, [
              { icon: 'pencil', label: 'Rename', run: () => renamePlaylist(playlist) },
              {
                icon: playlist.pinned ? 'pin-off' : 'pin',
                label: playlist.pinned ? 'Unpin' : 'Pin to top',
                run: async () => setCollection(await call('set_pinned', { id: playlist.id, pinned: !playlist.pinned })),
              },
              { icon: 'trash-2', label: 'Delete playlist', run: () => deletePlaylist(playlist) },
            ]),
        })
      : null,
    h('button', {
      class: 'btn-play',
      'aria-label': `Play ${name}`,
      title: 'Play',
      icon: 'play',
      size: 18,
      disabled: ids.length || spotifyIds.length ? null : true,
      onclick: () => {
        if (ids.length) playFrom(ids, ids[0]);
        else if (spotifyIds.length) playSpotify(spotifyIds, 0);
      },
    }),
  );

  const rows = ids.map((id, i) => songRow(S.byId.get(id), i + 1, ids, playlist));
  const missingRows = missing.map((song, i) => missingRow(song, ids.length + i + 1, spotifyIds));
  const empty =
    !ids.length && !missing.length
      ? h('p', { class: 'empty' }, liked ? 'Tap the heart on a song to save it here.' : 'Add songs from your library with the ⋮ button.')
      : null;

  return h('div', { class: 'split' }, nowPanel, h('div', { class: 'list-panel' }, head, h('div', { class: 'rows' }, rows, missingRows), empty));
}

function matches(track, words) {
  const text = `${track.title} ${track.artist} ${track.album}`.toLowerCase();
  return words.every((w) => text.includes(w));
}

function viewLibrary() {
  const rows = h('div', { class: 'rows' });
  const count = h('span', { class: 'count' });
  const spot = h('div', { class: 'spot-results' });
  const fill = () => {
    searchSpotify(S.search, spot);
    const words = S.search.toLowerCase().split(/\s+/).filter(Boolean);
    const list = words.length ? S.library.tracks.filter((t) => matches(t, words)) : S.library.tracks;
    const ids = list.map((t) => t.id);
    count.textContent = songs(list.length);
    rows.replaceChildren(...list.slice(0, 500).map((t, i) => songRow(t, i + 1, ids, null)));
    if (list.length > 500) rows.append(h('p', { class: 'empty' }, `Showing 500 of ${list.length}. Search to narrow it down.`));
    if (!S.library.tracks.length && !S.spotify) rows.append(h('p', { class: 'empty' }, 'No music yet. Add a folder to start.'));
  };
  const input = h('input', {
    type: 'search',
    id: 'search',
    placeholder: S.spotify ? 'Your songs and Spotify' : 'Songs, artists, albums',
    'aria-label': 'Search your library',
    value: S.search,
    oninput: (e) => {
      S.search = e.target.value;
      fill();
    },
  });
  fill();
  if (S.view.focus) requestAnimationFrame(() => input.focus());
  return h(
    'div',
    { class: 'library' },
    h(
      'div',
      { class: 'library-head' },
      h('h2', {}, 'Library'),
      count,
      h('label', { class: 'search-box' }, icon('search', 18), input),
      h('button', { class: 'btn ghost', onclick: addFolder }, icon('folder-add', 18), 'Add folder'),
    ),
    rows,
    spot,
  );
}

/* ---------- bottom bar ---------- */

let barArtId = null;
function updateBar() {
  const track = nowTrack();
  $('profile').textContent = S.initial;
  const artId = track ? track.id + (track.cover || track.image || '') : null;
  if (artId !== barArtId) {
    barArtId = artId;
    $('bar-art').replaceChildren(track ? art(track, '') : '');
  }
  $('bar-title').textContent = track ? track.title : 'Nothing playing';
  $('bar-artist').textContent = track ? track.artist : '';
  const heart = $('bar-heart');
  heart.hidden = !track;
  if (!heart.hidden) {
    const on = S.source === 'local' ? isLiked(track.id) : isLikedSpotify(track.id);
    heart.classList.toggle('on', on);
    heart.setAttribute('aria-label', on ? 'Unlike' : 'Like');
    setIcon(heart, on ? 'heart' : 'heart-line', 16);
    if (S.popped === track.id) restart(heart, 'pop');
  }
  $('shuffle').setAttribute('aria-pressed', String(S.shuffle));
  $('repeat').setAttribute('aria-pressed', String(S.repeat));
  updatePlayButtons();
  updateProgress();
  updateColors();
  updateMedia();
  loadLyrics();
  // Spotify songs play in the Spotify app, so the equalizer greys out while one plays.
  const locked = S.source === 'spotify';
  $('eq-btn').classList.toggle('dim', locked);
  $('eq-btn').title = locked ? 'Equalizer (not for Spotify songs)' : 'Equalizer';
  document.querySelector('.eq-panel')?.classList.toggle('locked', locked);
  if (S.queueOpen && nowKey() !== queueShownKey) {
    queueShownKey = nowKey();
    renderQueue();
  }
  const stageKey = track ? track.id + (track.cover || track.image || '') : '';
  if (S.stage && stageKey !== shownStageKey) {
    shownStageKey = stageKey;
    renderStage();
  }
}

let shownStageKey = '';
let queueShownKey = null;

/* Replays a CSS animation on an element that stays in the page. */
function restart(el, cls) {
  el.classList.remove(cls);
  void el.offsetWidth;
  el.classList.add(cls);
}

let shownPlaying = null;
function updatePlayButtons() {
  if (shownPlaying === S.playing && $('play').firstChild) return;
  const changed = shownPlaying !== null;
  shownPlaying = S.playing;
  const play = $('play');
  setIcon(play, S.playing ? 'pause' : 'play', 16);
  play.setAttribute('aria-label', S.playing ? 'Pause' : 'Play');
  play.title = S.playing ? 'Pause' : 'Play';
  if (changed) restart(play, 'flip');
  root.classList.toggle('playing', S.playing);
  for (const btn of document.querySelectorAll('[data-play]')) {
    btn.replaceChildren(icon(S.playing ? 'pause' : 'play', 16), h('span', {}, S.playing ? 'Pause' : 'Play'));
  }
  for (const btn of document.querySelectorAll('[data-play-icon]')) {
    btn.replaceChildren(icon(S.playing ? 'pause' : 'play', 18));
    btn.setAttribute('aria-label', S.playing ? 'Pause' : 'Play');
  }
  updateMedia();
}

function updateProgress() {
  const pct = S.duration > 0 ? Math.min(100, (S.position / S.duration) * 100) : 0;
  $('progress-fill').style.width = `${pct}%`;
  for (const fill of document.querySelectorAll('.stage-progress .fill')) fill.style.width = `${pct}%`;
  $('progress').setAttribute('aria-valuenow', String(Math.round(pct)));
  $('time-now').textContent = fmt(S.position);
  $('time-total').textContent = fmt(S.duration);
}

/* ---------- colors ---------- */

function hexRgb(hex) {
  const n = parseInt(hex.slice(1), 16);
  return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
}

function hslRgb(hDeg, s, l) {
  const k = (n) => (n + hDeg / 30) % 12;
  const a = s * Math.min(l, 1 - l);
  const f = (n) => l - a * Math.max(-1, Math.min(k(n) - 3, 9 - k(n), 1));
  return [f(0), f(8), f(4)].map((v) => Math.round(v * 255));
}

function rgbHsl([r, g, b]) {
  const [R, G, B] = [r / 255, g / 255, b / 255];
  const max = Math.max(R, G, B);
  const min = Math.min(R, G, B);
  const l = (max + min) / 2;
  if (max === min) return [0, 0, l];
  const d = max - min;
  const s = l > 0.5 ? d / (2 - max - min) : d / (max + min);
  let hue;
  if (max === R) hue = (G - B) / d + (G < B ? 6 : 0);
  else if (max === G) hue = (B - R) / d + 2;
  else hue = (R - G) / d + 4;
  return [hue * 60, s, l];
}

function rgbOf(color) {
  if (/^#[0-9a-f]{6}$/i.test(color)) return hexRgb(color);
  const m = /hsl\((\d+)\s+(\d+)%\s+(\d+)%\)/.exec(color);
  return m ? hslRgb(Number(m[1]), Number(m[2]) / 100, Number(m[3]) / 100) : [142, 142, 147];
}

/* Two colors from the cover color: the color made vivid, and a neighbour hue for depth.
   Grey covers get a cool blue so the visuals never turn muddy. */
const palettes = new Map();
function paletteOf(color) {
  if (palettes.has(color)) return palettes.get(color);
  let [hDeg, s, l] = rgbHsl(rgbOf(color));
  if (s < 0.12) {
    hDeg = 220;
    s = 0.35;
  }
  const main = hslRgb(hDeg, Math.max(0.6, s), Math.min(0.62, Math.max(0.5, l)));
  const side = hslRgb((hDeg + 38) % 360, Math.max(0.55, s), 0.5);
  const result = { main, side, css: `rgb(${main.join(' ')})`, side_css: `rgb(${side.join(' ')})` };
  palettes.set(color, result);
  return result;
}

let colorKey = null;
function updateColors() {
  const accent = look().accent;
  const color = accent !== 'auto' ? accent : colorOf(nowTrack());
  const key = `${color}|${S.playing}`;
  if (key === colorKey) return;
  colorKey = key;
  const pal = paletteOf(color);
  S.palette = pal;
  root.style.setProperty('--song', pal.css);
  root.style.setProperty('--song-2', pal.side_css);
  root.style.setProperty('--ascii-ink', S.playing ? pal.css : `color-mix(in srgb, ${pal.css} 50%, transparent)`);
  root.style.setProperty('--ascii-glow', `color-mix(in srgb, ${pal.css} 55%, transparent)`);
  root.style.setProperty('--hero-tint', `color-mix(in srgb, ${pal.css} ${S.playing ? 22 : 10}%, transparent)`);
}

/* ---------- visuals ---------- */

const BANDS = 48;
/* What the visuals show. The app sends a frame 30 times a second; drawing runs at the screen's
   rate and eases toward it, so motion stays smooth. */
const V = {
  target: new Float32Array(BANDS),
  bands: new Float32Array(BANDS),
  peaks: new Float32Array(BANDS),
  level: 0,
  bass: 0,
  mid: 0,
  high: 0,
  beat: 0,
  energy: 0,
};

function onVisual(f) {
  V.target.set(f.bands);
  V.level = f.level;
  V.bass = f.bass;
  V.mid = f.mid;
  V.high = f.high;
  if (f.beat > 0) V.beat = Math.max(V.beat, f.beat);
}

function stepVisuals(dt) {
  const ease = 1 - Math.exp(-dt * 20);
  V.energy += ((S.playing ? 1 : 0) - V.energy) * (1 - Math.exp(-dt * (S.playing ? 4 : 14)));
  if (V.energy < 0.001) V.energy = 0;
  for (let i = 0; i < BANDS; i += 1) {
    V.bands[i] += (V.target[i] - V.bands[i]) * ease;
    V.peaks[i] = Math.max(V.bands[i], V.peaks[i] - dt * 0.6);
  }
  V.beat *= Math.exp(-dt * 5);
}

function fitCanvas(canvas, scale) {
  const w = Math.max(1, Math.round(canvas.clientWidth * scale));
  const ht = Math.max(1, Math.round(canvas.clientHeight * scale));
  if (canvas.width !== w || canvas.height !== ht) {
    canvas.width = w;
    canvas.height = ht;
  }
  return canvas.getContext('2d');
}

/* The light behind the bottom bar: two soft hills of the song's colors, bass in the middle and
   treble toward the edges, with a flash of light on every beat. */
let auraClear = false;
function drawAura(t) {
  const canvas = $('aura');
  if (!canvas) return;
  const ctx = fitCanvas(canvas, 0.5);
  if (!ctx) return;
  const w = canvas.width;
  const ht = canvas.height;
  if (V.energy === 0 || S.stage || !look().visuals) {
    if (!auraClear) ctx.clearRect(0, 0, w, ht);
    auraClear = true;
    return;
  }
  auraClear = false;
  ctx.clearRect(0, 0, w, ht);
  drawHills(ctx, w, ht, t, S.palette || paletteOf('#8e8e93'), 0.9);
}

function drawHills(ctx, w, ht, t, pal, strength) {
  const fill = (rgb, alpha) => {
    const g = ctx.createLinearGradient(0, ht, 0, 0);
    g.addColorStop(0, `rgba(${rgb.join(',')},${alpha})`);
    g.addColorStop(0.55, `rgba(${rgb.join(',')},${alpha * 0.45})`);
    g.addColorStop(1, `rgba(${rgb.join(',')},0)`);
    return g;
  };
  const hill = (height, wobble, speed, style) => {
    const points = [];
    for (let i = 0; i <= BANDS * 2; i += 1) {
      const band = Math.min(BANDS - 1, Math.abs(i - BANDS));
      const v = V.bands[band];
      const sway = 1 + wobble * Math.sin(t * speed + i * 0.35);
      points.push([(i / (BANDS * 2)) * w, ht - ht * height * (0.1 + 0.9 * v) * sway]);
    }
    ctx.beginPath();
    ctx.moveTo(0, ht);
    ctx.lineTo(points[0][0], points[0][1]);
    for (let i = 1; i < points.length; i += 1) {
      const [px, py] = points[i - 1];
      const [x, y] = points[i];
      ctx.quadraticCurveTo(px, py, (px + x) / 2, (py + y) / 2);
    }
    ctx.lineTo(w, points[points.length - 1][1]);
    ctx.lineTo(w, ht);
    ctx.closePath();
    ctx.fillStyle = style;
    ctx.fill();
  };
  const e = V.energy;
  ctx.globalAlpha = e * strength;
  hill(0.85, 0.08, 1.1, fill(pal.side, 0.5 + 0.3 * V.beat));
  hill(0.55 + 0.3 * V.beat, 0.12, 1.9, fill(pal.main, 0.7));
  if (V.beat > 0.02) {
    const r = w * (0.25 + 0.3 * V.beat);
    const flash = ctx.createRadialGradient(w / 2, ht, 0, w / 2, ht, r);
    flash.addColorStop(0, `rgba(255,255,255,${0.55 * V.beat})`);
    flash.addColorStop(0.4, `rgba(${pal.main.join(',')},${0.4 * V.beat})`);
    flash.addColorStop(1, 'rgba(0,0,0,0)');
    ctx.fillStyle = flash;
    ctx.fillRect(0, 0, w, ht);
  }
  ctx.globalAlpha = 1;
}

/* Bars under the big cover, mirrored around the bass, with peaks that drift down. */
function drawSpectrum() {
  const canvas = document.querySelector('.spectrum');
  if (!canvas) return;
  const dpr = window.devicePixelRatio || 1;
  const ctx = fitCanvas(canvas, dpr);
  if (!ctx) return;
  const w = canvas.width;
  const ht = canvas.height;
  ctx.clearRect(0, 0, w, ht);
  const pal = S.palette || paletteOf('#8e8e93');
  const half = 24;
  const step = w / (half * 2);
  const bar = Math.max(2 * dpr, step * 0.5);
  const grad = ctx.createLinearGradient(0, 0, w, 0);
  grad.addColorStop(0, `rgb(${pal.side.join(',')})`);
  grad.addColorStop(0.5, '#ffffff');
  grad.addColorStop(1, `rgb(${pal.side.join(',')})`);
  ctx.fillStyle = grad;
  const e = V.energy;
  for (let i = 0; i < half * 2; i += 1) {
    const k = i < half ? half - 1 - i : i - half;
    const v = (V.bands[k * 2] + V.bands[k * 2 + 1]) / 2;
    const p = (V.peaks[k * 2] + V.peaks[k * 2 + 1]) / 2;
    const x = i * step + (step - bar) / 2;
    const height = Math.max(bar, ht * v * e);
    ctx.globalAlpha = 0.35 + 0.65 * e;
    roundBar(ctx, x, (ht - height) / 2, bar, height);
    if (e > 0.05 && p > v + 0.04) {
      ctx.globalAlpha = 0.5 * e;
      const y = (ht - ht * p * e) / 2;
      roundBar(ctx, x, y, bar, bar);
      roundBar(ctx, x, ht - y - bar, bar, bar);
    }
  }
  ctx.globalAlpha = 1;
}

function roundBar(ctx, x, y, w, ht) {
  const r = Math.min(w, ht) / 2;
  ctx.beginPath();
  ctx.moveTo(x + r, y);
  ctx.arcTo(x + w, y, x + w, y + ht, r);
  ctx.arcTo(x + w, y + ht, x, y + ht, r);
  ctx.arcTo(x, y + ht, x, y, r);
  ctx.arcTo(x, y, x + w, y, r);
  ctx.fill();
}

/* Cover glow, backdrop breathing and the little equalizer in the playing row read these. */
function updateLive() {
  const e = V.energy;
  const vars = {
    '--beat': (V.beat * e).toFixed(3),
    '--bass': (V.bass * e).toFixed(3),
    '--level': (V.level * e).toFixed(3),
  };
  for (let i = 0; i < 4; i += 1) {
    const from = [1, 6, 14, 26][i];
    let sum = 0;
    for (let k = from; k < from + 6; k += 1) sum += V.bands[k];
    vars[`--b${i + 1}`] = ((sum / 6) * e).toFixed(3);
  }
  for (const el of document.querySelectorAll('[data-live]')) {
    for (const [k, v] of Object.entries(vars)) el.style.setProperty(k, v);
  }
}

/* ---------- ASCII banner ---------- */

/* While music plays, the banner moves through scenes (an orb, Saturn, a spinning donut, a
   tunnel, the spectrum, a beating heart and a star warp), switching every few bars or on a
   drop. Big beats send ripples through the picture. Each scene fills a grid of brightness
   values from 0 to 1, which is then drawn with the characters below. */
const RAMP = ' .,:-=+*#%@';
const COLS = 64;
const ROWS = 19;
const CELLS = COLS * ROWS;
/* Characters are about twice as tall as wide, so x is squeezed to keep circles round. */
const ASPECT = 0.5;

function cellX(x) {
  return ((x - (COLS - 1) / 2) * ASPECT) / ((ROWS - 1) / 2);
}
function cellY(y) {
  return (y - (ROWS - 1) / 2) / ((ROWS - 1) / 2);
}

/* How strongly a scene fades toward the edges of its oval, so it sits in the banner softly. */
function vignette(X, Y) {
  const e = Math.hypot(X / (COLS * ASPECT / (ROWS - 1)), Y);
  return Math.pow(Math.max(0, 1 - e * 0.92), 0.5);
}

const SCENES = {
  orb(out, t, lv) {
    for (let y = 0; y < ROWS; y += 1) {
      for (let x = 0; x < COLS; x += 1) {
        const X = cellX(x) * 3.2;
        const Y = cellY(y) * 3.2;
        const d = Math.hypot(X, Y);
        const v =
          Math.sin(X * 1.6 + t * 0.8) +
          Math.sin(Y * 1.7 - t * 0.6) +
          Math.sin((X + Y) * 1.0 + t * 0.4) +
          Math.sin(d * 2.4 - t * 2 - lv.bass * 1.5) +
          lv.high * Math.sin(X * 5 + Y * 4 + t * 6) * 0.8;
        out[y * COLS + x] = ((v + 4) / 8) * vignette(cellX(x), cellY(y)) * (0.85 + 0.6 * lv.level);
      }
    }
  },

  saturn(out, t, lv) {
    const R = 0.66 * (1 + 0.05 * lv.bass);
    const tilt = 0.3;
    const lx = Math.cos(t * 0.25) * 0.75;
    const ly = -0.5;
    const lz = 0.45;
    const ma = t * 0.5;
    const mx = Math.cos(ma) * 1.7;
    const my = Math.sin(ma) * 0.5;
    const moonFront = Math.sin(ma) > 0;
    for (let y = 0; y < ROWS; y += 1) {
      for (let x = 0; x < COLS; x += 1) {
        const X = cellX(x);
        const Y = cellY(y);
        const r2 = X * X + Y * Y;
        const inPlanet = r2 < R * R;
        // The ring lies flat and is seen from a little above, so it shows as a wide oval whose
        // lower half passes in front of the planet and upper half behind it.
        const rr = Math.hypot(X, Y / tilt);
        const inRing = rr > 0.92 && rr < 1.62 && !(rr > 1.22 && rr < 1.28);
        let v = 0;
        if (inPlanet) {
          const z = Math.sqrt(R * R - r2);
          const light = Math.max(0, (X * lx + Y * ly + z * lz) / R);
          const stripes = 0.1 * Math.sin((Y / R) * 8 + Math.sin(X * 2 + t * 0.5) * 0.8);
          v = 0.1 + light * 0.8 + stripes + lv.mid * 0.12;
        }
        if (inRing && (!inPlanet || Y > 0)) {
          const shade = 0.55 + 0.3 * Math.sin(rr * 16 - t) + 0.15 * Math.cos(Math.atan2(Y / tilt, X) * 2 - t * 0.6);
          v = shade * (0.65 + 0.5 * lv.level);
        }
        if (Math.hypot((X - mx) * 0.9, Y - my) < 0.09 && (moonFront || Math.hypot(X, Y) > R)) v = 0.95;
        out[y * COLS + x] = v;
      }
    }
  },

  donut(out, t, lv) {
    out.fill(0);
    const depth = new Float32Array(CELLS);
    const A = t * 0.9 + lv.bass * 0.3;
    const B = t * 0.45;
    const [sA, cA, sB, cB] = [Math.sin(A), Math.cos(A), Math.sin(B), Math.cos(B)];
    const R1 = 1;
    const R2 = 2 + lv.bass * 0.4;
    const K2 = 5;
    const K1 = ((ROWS - 1) * K2 * 0.6) / (R1 + R2) / 2;
    for (let th = 0; th < 6.283; th += 0.09) {
      const [st, ct] = [Math.sin(th), Math.cos(th)];
      for (let ph = 0; ph < 6.283; ph += 0.03) {
        const [sp, cp] = [Math.sin(ph), Math.cos(ph)];
        const cx = R2 + R1 * ct;
        const cy = R1 * st;
        const x3 = cx * (cB * cp + sA * sB * sp) - cy * cA * sB;
        const y3 = cx * (sB * cp - sA * cB * sp) + cy * cA * cB;
        const z3 = K2 + cA * cx * sp + cy * sA;
        const ooz = 1 / z3;
        const px = Math.round((COLS - 1) / 2 + (K1 * ooz * x3) / ASPECT);
        const py = Math.round((ROWS - 1) / 2 - K1 * ooz * y3);
        if (px < 0 || px >= COLS || py < 0 || py >= ROWS) continue;
        const L = cp * ct * sB - cA * ct * sp - sA * st + cB * (cA * st - ct * sA * sp);
        const i = py * COLS + px;
        if (ooz > depth[i]) {
          depth[i] = ooz;
          out[i] = Math.max(0.12, (L + 1.2) / 2.6) * (0.9 + 0.4 * lv.level);
        }
      }
    }
  },

  tunnel(out, t, lv) {
    const speed = t * (1.6 + lv.level * 2.5);
    for (let y = 0; y < ROWS; y += 1) {
      for (let x = 0; x < COLS; x += 1) {
        const X = cellX(x);
        const Y = cellY(y);
        const r = Math.hypot(X, Y) + 0.04;
        const a = Math.atan2(Y, X);
        // Rings rushing toward you, cut into tiles by the angle, twisting slowly.
        const depth = 1.4 / r - speed;
        const tiles = Math.sin(depth * 3) * Math.cos(a * 4 + t * 0.6 + depth * 0.4);
        const v = (tiles * 0.5 + 0.5) * Math.min(1, r * 1.3);
        out[y * COLS + x] = v * vignette(X, Y) * (0.85 + 0.5 * lv.level);
      }
    }
  },

  spectrum(out, t, lv) {
    out.fill(0);
    const e = V.energy;
    for (let x = 0; x < COLS; x += 1) {
      const k = Math.min(BANDS - 1, Math.floor((Math.abs(x - (COLS - 1) / 2) / (COLS / 2)) * BANDS));
      const h = V.bands[k] * e * (ROWS / 2 - 0.5);
      const peak = V.peaks[k] * e * (ROWS / 2 - 0.5);
      for (let y = 0; y < ROWS; y += 1) {
        const d = Math.abs(y - (ROWS - 1) / 2);
        let v = 0;
        if (d <= h) v = 0.45 + 0.55 * (d / Math.max(1, h));
        else if (Math.abs(d - peak) < 0.5) v = 0.55;
        out[y * COLS + x] = v * (0.7 + 0.3 * Math.sin(t * 2 + x * 0.2));
      }
    }
  },

  heart(out, t, lv) {
    const s = 1.25 / (1 + V.beat * 0.25 + lv.bass * 0.08);
    for (let y = 0; y < ROWS; y += 1) {
      for (let x = 0; x < COLS; x += 1) {
        const X = cellX(x) * s * 1.45;
        const Y = -cellY(y) * s * 1.45 + 0.15;
        const f = Math.pow(X * X + Y * Y - 1, 3) - X * X * Y * Y * Y;
        let v = 0;
        if (f <= 0) {
          const inner = Math.min(1, -f * 4);
          v = 0.35 + 0.55 * inner + 0.1 * Math.sin(X * 6 + Y * 6 - t * 4);
        } else if (f < 0.12) {
          v = 0.9 - f * 6;
        }
        const glow = Math.max(0, 0.25 - Math.abs(f) * 0.5) * lv.level;
        out[y * COLS + x] = Math.max(v, glow);
      }
    }
  },

  warp(out, t, lv, dt) {
    out.fill(0);
    if (!stars.length) for (let i = 0; i < 140; i += 1) stars.push(newStar(true));
    const speed = (0.4 + lv.level * 1.6 + V.beat * 2) * dt;
    for (const s of stars) {
      const z0 = s.z;
      s.z -= speed;
      if (s.z <= 0.05) Object.assign(s, newStar(false));
      for (const [z, b] of [[s.z, 1], [Math.min(z0 + speed * 2, 2), 0.45]]) {
        const px = Math.round((COLS - 1) / 2 + (s.x / z) * (ROWS / 2) / ASPECT * 0.5);
        const py = Math.round((ROWS - 1) / 2 + (s.y / z) * (ROWS / 2) * 0.5);
        if (px < 0 || px >= COLS || py < 0 || py >= ROWS) continue;
        const i = py * COLS + px;
        out[i] = Math.max(out[i], b * Math.min(1, 0.3 + (1.2 - z) * 0.9));
      }
    }
  },
};

const stars = [];
function newStar(anywhere) {
  return { x: (Math.random() - 0.5) * 2, y: (Math.random() - 0.5) * 2, z: anywhere ? 0.1 + Math.random() * 1.9 : 2 };
}

const SCENE_ORDER = ['orb', 'saturn', 'donut', 'tunnel', 'spectrum', 'heart', 'warp'];
const ART = {
  scene: 'orb',
  from: null,
  blend: 1,
  sinceSwitch: 0,
  ripples: [],
  sinceRipple: 1,
  a: new Float32Array(CELLS),
  b: new Float32Array(CELLS),
  mix: new Float32Array(CELLS),
};

function switchScene(name) {
  if (name === ART.scene) return;
  ART.from = ART.scene;
  ART.scene = name;
  ART.blend = 0;
  ART.sinceSwitch = 0;
  ART.ripples.push({ age: 0, x: 0, y: 0, power: 0.8 });
  const el = $('ascii');
  if (el) restart(el, 'scene-change');
}

function nextScene() {
  const i = SCENE_ORDER.indexOf(ART.scene);
  switchScene(SCENE_ORDER[(i + 1) % SCENE_ORDER.length]);
}

/* Advances scenes and ripples, then returns the text for the banner. */
function asciiArt(t, dt, lv, playing) {
  ART.sinceSwitch += dt;
  ART.sinceRipple += dt;
  if (playing) {
    // A new scene about every 12 seconds, or sooner on a big drop.
    const drop = lv.beat > 0.8 && lv.level > 0.45 && ART.sinceSwitch > 6;
    if (ART.sinceSwitch > 12 || drop) nextScene();
    if (lv.beat > 0.6 && ART.sinceRipple > 0.45) {
      ART.sinceRipple = 0;
      const big = lv.beat > 0.82;
      ART.ripples.push({
        age: 0,
        x: big ? 0 : (Math.random() - 0.5) * 1.4,
        y: big ? 0 : (Math.random() - 0.5) * 0.8,
        power: lv.beat,
      });
      if (big) shockwave();
    }
  } else if (ART.scene !== 'orb' && ART.sinceSwitch > 1) {
    switchScene('orb');
  }
  ART.blend = Math.min(1, ART.blend + dt / 1.2);

  SCENES[ART.scene](ART.a, t, lv, dt);
  let field = ART.a;
  if (ART.blend < 1 && ART.from) {
    SCENES[ART.from](ART.b, t, lv, dt);
    const k = ART.blend * ART.blend * (3 - 2 * ART.blend);
    for (let i = 0; i < CELLS; i += 1) ART.mix[i] = ART.b[i] * (1 - k) + ART.a[i] * k;
    field = ART.mix;
  }

  for (const r of ART.ripples) r.age += dt;
  ART.ripples = ART.ripples.filter((r) => r.age < 1.6);

  let text = '';
  for (let y = 0; y < ROWS; y += 1) {
    for (let x = 0; x < COLS; x += 1) {
      const X = cellX(x);
      const Y = cellY(y);
      let sx = x;
      let sy = y;
      let add = 0;
      // Each ripple is a ring that spreads out, bends the picture under it and lights it up.
      for (const r of ART.ripples) {
        const dx = X - r.x;
        const dy = Y - r.y;
        const d = Math.hypot(dx, dy) + 1e-6;
        const front = r.age * 2.2;
        const wave = Math.exp(-((d - front) ** 2) / 0.012) * r.power * Math.exp(-r.age * 2.2);
        add += wave * 0.9;
        sx += ((dx / d) * wave * 2) / ASPECT;
        sy += (dy / d) * wave;
      }
      const ix = Math.min(COLS - 1, Math.max(0, Math.round(sx)));
      const iy = Math.min(ROWS - 1, Math.max(0, Math.round(sy)));
      const v = Math.min(0.999, Math.max(0, field[iy * COLS + ix] + add));
      text += RAMP[Math.floor(v * RAMP.length)];
    }
    if (y < ROWS - 1) text += '\n';
  }
  return text;
}

/* A ring of light that spreads through the whole banner on the biggest beats. */
function shockwave() {
  const hero = document.querySelector('.hero');
  const art = $('ascii');
  if (!hero || !art || root.classList.contains('no-motion')) return;
  const h0 = hero.getBoundingClientRect();
  const a = art.getBoundingClientRect();
  const ring = h('span', { class: 'shock' });
  ring.style.left = `${a.left - h0.left + a.width / 2}px`;
  ring.style.top = `${a.top - h0.top + a.height / 2}px`;
  hero.append(ring);
  setTimeout(() => ring.remove(), 1100);
}

let phase = 0;
let lastFrame = performance.now();
let sinceDraw = 1;
let sinceArt = 0;

function frame(now) {
  const dt = Math.min(0.1, (now - lastFrame) / 1000);
  lastFrame = now;
  phase += S.playing ? dt * (1 + V.level * 0.8) : dt * 0.25;
  sinceDraw += dt;
  sinceArt += dt;
  if (S.source === 'spotify' && S.playing && S.duration > 0) {
    S.position = Math.min(S.duration, S.position + dt);
    // Start the next song the moment this one ends, before Spotify picks one of its own.
    if (!advancing && S.position >= S.duration - 0.2 && S.index + 1 < S.queue.length && performance.now() > holdUntil) {
      advancing = true;
      next(true);
    }
  }
  stepVisuals(dt);
  drawAura(phase);
  if (S.stage) drawStage(phase);
  if ((V.energy > 0 || V.peaks[0] > 0) && look().visuals) drawSpectrum();
  stepLyrics(dt);
  if (sinceDraw >= 1 / 30) {
    sinceDraw = 0;
    if (S.source === 'spotify') updateProgress();
    updateLive();
    const el = $('ascii');
    const e = V.energy;
    if (el) el.textContent = asciiArt(phase, sinceArt, { level: V.level * e, bass: V.bass * e, mid: V.mid * e, high: V.high * e, beat: V.beat * e }, S.playing);
    sinceArt = 0;
  }
  requestAnimationFrame(frame);
}

function onTick(p) {
  if (S.source !== 'local' || p.id !== S.currentId) return;
  S.playing = p.playing;
  S.position = p.position;
  if (p.duration > 0) S.duration = p.duration;
  updatePlayButtons();
  updateProgress();
  updateColors();
}

/* ---------- customize ---------- */

const DEFAULT_LOOK = { accent: 'auto', blur: 70, visuals: true, style: 'hills', motion: true, compact: false, lyrics: false, lyricsOffset: 0 };

function look() {
  return { ...DEFAULT_LOOK, ...(S.settings.look || {}) };
}

function applyLook() {
  const l = look();
  root.classList.toggle('no-visuals', !l.visuals);
  root.classList.toggle('no-motion', !l.motion);
  root.classList.toggle('compact', l.compact);
  root.classList.toggle('lyrics-on', l.lyrics);
  root.style.setProperty('--blur', `${Math.round(l.blur * 1.1)}px`);
  const btn = $('lyrics-btn');
  if (btn) btn.setAttribute('aria-pressed', String(l.lyrics));
  colorKey = null;
  updateColors();
}

let lookTimer = null;
function setLook(change) {
  S.settings.look = { ...look(), ...change };
  applyLook();
  clearTimeout(lookTimer);
  lookTimer = setTimeout(() => call('set_look', { look: S.settings.look }), 300);
}

async function setTheme(theme) {
  if (theme === S.settings.theme) return;
  await call('set_theme', { theme });
  S.settings.theme = theme;
  root.dataset.theme = theme;
}

const SWATCHES = ['auto', '#ff375f', '#ff9f0a', '#ffd60a', '#30d158', '#64d2ff', '#0a84ff', '#bf5af2', '#f5f5f7'];

function customize() {
  const l = look();
  const press = (el) => {
    for (const b of el.parentElement.querySelectorAll('[aria-pressed]')) b.setAttribute('aria-pressed', 'false');
    el.setAttribute('aria-pressed', 'true');
  };
  const row = (label, control) => h('div', { class: 'opt' }, h('span', { class: 'opt-label' }, label), control);
  const toggle = (key) =>
    h('button', {
      type: 'button',
      class: 'switch',
      role: 'switch',
      'aria-label': key,
      'aria-checked': String(l[key]),
      onclick: (e) => {
        const on = !look()[key];
        e.currentTarget.setAttribute('aria-checked', String(on));
        setLook({ [key]: on });
      },
    });
  const seg = (options, value, pick) =>
    h(
      'div',
      { class: 'seg' },
      options.map(([v, label]) =>
        h('button', { type: 'button', 'aria-pressed': String(v === value), onclick: (e) => { press(e.currentTarget); pick(v); } }, label),
      ),
    );
  const custom = h('input', {
    type: 'color',
    class: 'swatch picker',
    title: 'Any color',
    'aria-label': 'Any color',
    value: l.accent.startsWith('#') ? l.accent : '#ff375f',
    oninput: (e) => {
      for (const b of e.target.parentElement.querySelectorAll('[aria-pressed]')) b.setAttribute('aria-pressed', 'false');
      setLook({ accent: e.target.value });
    },
  });
  const swatches = h(
    'div',
    { class: 'swatches' },
    SWATCHES.map((c) =>
      h('button', {
        type: 'button',
        class: `swatch${c === 'auto' ? ' auto' : ''}`,
        title: c === 'auto' ? 'From the cover' : c,
        'aria-label': c === 'auto' ? 'Color from the cover' : c,
        'aria-pressed': String(l.accent === c),
        style: c === 'auto' ? null : { background: c },
        onclick: (e) => {
          press(e.currentTarget);
          setLook({ accent: c });
        },
      }),
    ),
    custom,
  );
  const blur = h('input', {
    type: 'range',
    class: 'range',
    min: '0',
    max: '100',
    value: String(l.blur),
    'aria-label': 'Background blur',
    oninput: (e) => setLook({ blur: Number(e.target.value) }),
  });

  const back = h(
    'div',
    { class: 'modal-back', onpointerdown: (e) => { if (e.target === back) back.remove(); } },
    h(
      'div',
      { class: 'modal wide', role: 'dialog', 'aria-label': 'Customize', onkeydown: (e) => { if (e.key === 'Escape') back.remove(); } },
      h('h3', {}, 'Customize'),
      row('Color', swatches),
      row('Theme', seg([['dark', 'Dark'], ['light', 'Light']], S.settings.theme, setTheme)),
      row('Background blur', blur),
      row('Visuals', toggle('visuals')),
      row('Full screen visuals', seg([['hills', 'Glow'], ['bars', 'Bars'], ['rings', 'Rings']], l.style, (v) => setLook({ style: v }))),
      row('Animations', toggle('motion')),
      row('Compact bar', toggle('compact')),
      h('div', { class: 'actions' }, h('button', { type: 'button', class: 'btn solid', onclick: () => back.remove() }, 'Done')),
    ),
  );
  document.body.append(back);
  back.querySelector('.solid').focus();
}

/* ---------- lyrics ---------- */

const lyricCache = new Map();
const LY = { key: '', state: 'idle', data: null, error: '', scroll: 0, index: -1 };

function toggleLyrics() {
  setLook({ lyrics: !look().lyrics });
  render();
  if (S.stage) renderStage();
  loadLyrics();
}

/* Spotify songs get their artist and length from the first poll, so lyrics wait for those. */
async function loadLyrics() {
  const t = nowTrack();
  if (!look().lyrics || !t || !t.title) return;
  const duration = S.duration || t.duration || 0;
  if (S.source === 'spotify' && (!t.artist || !duration)) return;
  const key = `${t.title}|${t.artist}`;
  if (key === LY.key) return;
  LY.key = key;
  LY.scroll = 0;
  LY.index = -1;
  if (lyricCache.has(key)) {
    LY.data = lyricCache.get(key);
    LY.state = LY.data ? 'ready' : 'none';
    fillAllLyrics();
    return;
  }
  LY.state = 'loading';
  LY.data = null;
  fillAllLyrics();
  try {
    const data = await invoke('lyrics', { title: t.title, artist: t.artist || '', duration });
    lyricCache.set(key, data);
    if (LY.key !== key) return;
    LY.data = data;
    LY.state = data && (data.lines.length || data.instrumental) ? 'ready' : 'none';
  } catch (error) {
    if (LY.key !== key) return;
    LY.state = 'error';
    LY.error = String(error);
  }
  fillAllLyrics();
}

function lyricsView() {
  const el = h('div', { class: 'lyrics', 'data-live': '' });
  fillLyrics(el);
  return el;
}

function fillAllLyrics() {
  for (const el of document.querySelectorAll('.lyrics')) fillLyrics(el);
}

function fillLyrics(el) {
  const msg = (...children) => el.replaceChildren(h('div', { class: 'ly-msg' }, ...children));
  el._lines = null;
  if (LY.state === 'loading' || LY.state === 'idle') return msg(h('span', { class: 'ly-dots' }, h('i'), h('i'), h('i')));
  if (LY.state === 'none') return msg(icon('mic-vocal', 28), h('span', {}, 'No lyrics for this song'));
  if (LY.state === 'error') return msg(icon('mic-vocal', 28), h('span', {}, LY.error));
  if (LY.data.instrumental) return msg(icon('music', 28), h('span', {}, 'Instrumental'));
  const synced = LY.data.synced;
  const lines = LY.data.lines.map((line, i) =>
    h(
      'div',
      {
        class: 'ly',
        onclick: () => {
          if (synced) seekTo(line.time);
        },
      },
      line.text
        ? line.text.split(/(\s+)/).map((w) => (!w || /^\s+$/.test(w) ? w : h('span', { class: 'w', 'data-t': w }, w)))
        : h('span', { class: 'ly-gap' }, h('i'), h('i'), h('i')),
    ),
  );
  el.replaceChildren(h('div', { class: `ly-track${synced ? '' : ' plain'}` }, lines), synced ? syncButtons() : null);
  el._lines = lines;
  el._words = lines.map((line) => [...line.querySelectorAll('.w')]);
}

function offsetText() {
  const o = look().lyricsOffset;
  return `${o > 0 ? '+' : ''}${o.toFixed(1)} s`;
}

/* Lyrics files and the Spotify app can disagree by a fraction of a second; these nudge it. */
function syncButtons() {
  const nudge = (by) => {
    const o = Math.round((look().lyricsOffset + by) * 10) / 10;
    setLook({ lyricsOffset: Math.max(-5, Math.min(5, o)) });
    for (const label of document.querySelectorAll('.ly-sync span')) label.textContent = offsetText();
  };
  return h(
    'div',
    { class: 'ly-sync', onclick: (e) => e.stopPropagation() },
    h('button', { type: 'button', 'aria-label': 'Lyrics later', title: 'Lyrics later', onclick: () => nudge(-0.2) }, '−'),
    h('span', { title: 'Lyrics timing' }, offsetText()),
    h('button', { type: 'button', 'aria-label': 'Lyrics earlier', title: 'Lyrics earlier', onclick: () => nudge(0.2) }, '+'),
  );
}

/* Where the song is in the lyrics: the line playing now and how far through it. */
function lyricsPosition() {
  const lines = LY.data.lines;
  if (!LY.data.synced) {
    const x = S.duration > 0 ? (S.position / S.duration) * lines.length : 0;
    return { index: Math.floor(x), frac: x - Math.floor(x), scroll: x - 0.5 };
  }
  const at = S.position + 0.15 + look().lyricsOffset;
  let index = -1;
  while (index + 1 < lines.length && lines[index + 1].time <= at) index += 1;
  if (index < 0) return { index: -1, frac: 0, scroll: -1 };
  const end = index + 1 < lines.length ? lines[index + 1].time : Math.max(lines[index].time + 4, S.duration);
  const length = Math.max(0.3, Math.min(end - lines[index].time, 8));
  return { index, frac: Math.min(1, (at - lines[index].time) / length), scroll: index };
}

/* The 3D roll: lines sit on a drum that turns toward the line playing now. */
function stepLyrics(dt) {
  if (LY.state !== 'ready' || !LY.data || LY.data.instrumental) return;
  const els = document.querySelectorAll('.lyrics');
  if (!els.length) return;
  const pos = lyricsPosition();
  LY.scroll += (pos.scroll - LY.scroll) * (1 - Math.exp(-dt * 6));
  const beat = V.beat * V.energy;
  for (const el of els) {
    const lines = el._lines;
    if (!lines) continue;
    const spacing = Math.max(48, el.clientHeight / 7);
    lines.forEach((line, i) => {
      const d = i - LY.scroll;
      const far = Math.abs(d);
      if (far > 4.5) {
        if (line.style.visibility !== 'hidden') line.style.visibility = 'hidden';
        return;
      }
      line.style.visibility = 'visible';
      const now = i === pos.index;
      const scale = (now ? 1 + beat * 0.05 : 1) * (1 - Math.min(far, 3) * 0.07);
      line.style.transform = `translate3d(-50%, calc(-50% + ${(d * spacing).toFixed(1)}px), ${(-far * 120).toFixed(1)}px) rotateX(${Math.max(-60, Math.min(60, -d * 16)).toFixed(2)}deg) scale(${scale.toFixed(3)})`;
      line.style.opacity = String(Math.max(0, 1 - far * 0.26).toFixed(3));
      line.style.filter = far > 0.6 ? `blur(${Math.min(4, far * 1.1).toFixed(2)}px)` : 'none';
      line.classList.toggle('now', now);
      line.classList.toggle('past', i < pos.index);
    });
    if (pos.index !== LY.index && LY.data.synced) {
      for (const w of el.querySelectorAll('.w.on')) w.classList.remove('on');
      for (const w of el.querySelectorAll('.w')) w.style.setProperty('--f', '0');
    }
    const words = el._words[pos.index];
    if (words && LY.data.synced) {
      // Lines only carry a start time, so words share the line's time by their length.
      const sizes = words.map((w) => w.dataset.t.length + 2);
      const total = sizes.reduce((a, b) => a + b, 0);
      let start = 0;
      words.forEach((w, k) => {
        const f = Math.max(0, Math.min(1, (pos.frac * 1.15 * total - start) / sizes[k]));
        start += sizes[k];
        w.style.setProperty('--f', f.toFixed(3));
        if (f > 0 && !w.classList.contains('on')) w.classList.add('on');
      });
    }
  }
  LY.index = pos.index;
}

/* ---------- full screen ---------- */

let stageIdle = null;
function openStage() {
  S.stage = true;
  renderStage();
  appWindow.setFullscreen(true);
  loadLyrics();
}

function closeStage() {
  S.stage = false;
  $('stage')?.remove();
  appWindow.setFullscreen(false);
}

function wakeStage() {
  const stage = $('stage');
  if (!stage) return;
  stage.classList.remove('idle');
  clearTimeout(stageIdle);
  stageIdle = setTimeout(() => stage.classList.add('idle'), 2500);
}

const STYLES = ['hills', 'bars', 'rings'];
function renderStage() {
  if (!S.stage) return;
  const t = nowTrack();
  const lyricsOn = look().lyrics;
  const btn = (label, iconName, run, extra = {}) =>
    h('button', { class: 'sq', 'aria-label': label, title: label, icon: iconName, size: 18, onclick: run, ...extra });
  const stage = h(
    'div',
    { class: `stage${lyricsOn ? ' with-lyrics' : ''}`, id: 'stage', 'data-live': '', onpointermove: wakeStage },
    backdrop(t),
    h('canvas', { class: 'stage-glow', id: 'stage-glow', 'aria-hidden': 'true' }),
    h('canvas', { class: 'stage-vis', id: 'stage-vis', 'aria-hidden': 'true' }),
    h('div', { class: 'stage-center' }, lyricsOn ? lyricsView() : h('div', { class: 'art-wrap stage-art', ondblclick: burstLike }, t ? art(t, 'big-art') : null)),
    h(
      'div',
      { class: 'stage-info' },
      lyricsOn && t ? art(t, 'stage-thumb') : null,
      h('div', { class: 'titles' }, h('h1', {}, t ? t.title : 'Nothing playing'), h('span', { class: 'sub' }, t ? t.artist : '')),
    ),
    h(
      'div',
      { class: 'stage-controls' },
      btn('Previous', 'back', prev),
      h('button', { class: 'play big', 'aria-label': 'Play', 'data-play-icon': '', onclick: togglePlay }, icon(S.playing ? 'pause' : 'play', 18)),
      btn('Next', 'fwd', () => next()),
      h('div', { class: 'progress stage-progress', onclick: (e) => { const r = e.currentTarget.getBoundingClientRect(); seekTo(((e.clientX - r.left) / r.width) * S.duration); } }, h('div', { class: 'track' }, h('div', { class: 'fill' }))),
      t ? nowHeart(18) : null,
      btn('Lyrics', 'mic-vocal', toggleLyrics, { 'aria-pressed': String(lyricsOn), class: 'sq toggle' }),
      btn('Change visuals', 'sparkles', () => setLook({ style: STYLES[(STYLES.indexOf(look().style) + 1) % STYLES.length] })),
      btn('Leave full screen', 'minimize-2', closeStage),
    ),
  );
  const old = $('stage');
  if (old) old.replaceWith(stage);
  else document.body.append(stage);
  updateProgress();
  wakeStage();
}

function drawStage(t) {
  const glow = $('stage-glow');
  const vis = $('stage-vis');
  if (!glow || !vis) return;
  const style = look().style;
  const g = fitCanvas(glow, 0.5);
  const dpr = window.devicePixelRatio || 1;
  const c = fitCanvas(vis, dpr);
  if (!g || !c) return;
  g.clearRect(0, 0, glow.width, glow.height);
  c.clearRect(0, 0, vis.width, vis.height);
  if (!look().visuals || V.energy === 0) return;
  const pal = S.palette || paletteOf('#8e8e93');
  if (style === 'hills') {
    drawHills(g, glow.width, glow.height, t, pal, 0.75);
  } else if (style === 'bars') {
    drawHills(g, glow.width, glow.height, t, pal, 0.35);
    drawBigBars(c, vis.width, vis.height, pal, dpr);
  } else {
    drawHills(g, glow.width, glow.height, t, pal, 0.25);
    const center = document.querySelector('.stage-center > *');
    const r = center ? center.getBoundingClientRect() : { left: innerWidth / 2, top: innerHeight / 2, width: 300, height: 300 };
    drawRings(c, (r.left + r.width / 2) * dpr, (r.top + r.height / 2) * dpr, (Math.min(r.width, r.height) / 2 + 24) * dpr, t, pal, dpr);
  }
}

function drawBigBars(ctx, w, ht, pal, dpr) {
  const n = 64;
  const step = w / n;
  const bar = step * 0.62;
  const max = ht * 0.26;
  const grad = ctx.createLinearGradient(0, ht, 0, ht - max);
  grad.addColorStop(0, `rgb(${pal.side.join(',')})`);
  grad.addColorStop(1, `rgb(${pal.main.join(',')})`);
  const e = V.energy;
  for (let i = 0; i < n; i += 1) {
    const k = Math.min(BANDS - 1, Math.round(Math.abs(i - n / 2 + 0.5) * (BANDS / (n / 2))));
    const v = V.bands[k] * e;
    const height = Math.max(4 * dpr, max * v * (1 + V.beat * 0.15));
    const x = i * step + (step - bar) / 2;
    ctx.fillStyle = grad;
    ctx.globalAlpha = 0.9;
    roundBar(ctx, x, ht - height - 8 * dpr, bar, height);
    ctx.globalAlpha = 0.18;
    roundBar(ctx, x, ht - 4 * dpr, bar, Math.min(height * 0.3, 40 * dpr));
    const peak = V.peaks[k] * e;
    if (peak > v + 0.03) {
      ctx.globalAlpha = 0.7;
      ctx.fillStyle = '#ffffff';
      roundBar(ctx, x, ht - max * peak - 14 * dpr, bar, 3 * dpr);
    }
  }
  ctx.globalAlpha = 1;
}

function drawRings(ctx, cx, cy, radius, t, pal, dpr) {
  const n = 120;
  const e = V.energy;
  const r0 = radius * (1 + V.beat * 0.04);
  ctx.save();
  ctx.translate(cx, cy);
  ctx.rotate(t * 0.05);
  ctx.lineCap = 'round';
  for (let i = 0; i < n; i += 1) {
    const a = (i / n) * Math.PI * 2;
    const k = Math.min(BANDS - 1, Math.round(Math.abs(((i / n) * 2 - 1)) * (BANDS - 1)));
    const v = V.bands[BANDS - 1 - k] * e;
    const len = 6 * dpr + v * radius * 0.45;
    const mix = i % 2 ? pal.main : pal.side;
    ctx.strokeStyle = `rgba(${mix.join(',')},${0.5 + 0.5 * v})`;
    ctx.lineWidth = Math.max(2 * dpr, ((Math.PI * 2 * r0) / n) * 0.45);
    ctx.beginPath();
    ctx.moveTo(Math.cos(a) * r0, Math.sin(a) * r0);
    ctx.lineTo(Math.cos(a) * (r0 + len), Math.sin(a) * (r0 + len));
    ctx.stroke();
  }
  ctx.strokeStyle = `rgba(255,255,255,${0.15 + 0.5 * V.beat * e})`;
  ctx.lineWidth = 2 * dpr;
  ctx.beginPath();
  ctx.arc(0, 0, r0 - 8 * dpr, 0, Math.PI * 2);
  ctx.stroke();
  ctx.restore();
}

/* ---------- Spotify search and saving ---------- */

const foundSongs = new Map();
let spotSearch = { text: '', results: null, error: '' };
let spotTimer = null;
let spotSeq = 0;

function isLikedSpotify(id) {
  return (S.collection.likedMissing || []).some((m) => m.spotify === id);
}

/* A Spotify song as the app's save command wants it, from search or from a saved song. */
function asFound(id) {
  const f = foundSongs.get(id);
  if (f) return { song: f, cover: null, color: null };
  const known = spotifySong(id);
  const live = S.spot && S.spot.id === id ? S.spot : null;
  return {
    song: { id, title: known?.title || live?.title || '', artist: known?.artist || live?.artist || '', album: '', image: known?.cover ? null : live?.image || null, duration: live?.duration || 0 },
    cover: known?.cover || null,
    color: known?.color || null,
  };
}

async function saveSpotify(id, target) {
  const { song, cover, color } = asFound(id);
  return call('save_spotify_song', { song, target, cover, color });
}

async function likeSpotify(id, liked) {
  const collection = liked ? await saveSpotify(id, 'liked') : await call('remove_spotify_song', { spotify: id, target: 'liked' });
  S.popped = liked ? id : null;
  setCollection(collection);
  S.popped = null;
}

function spotifyHeart(id, size = 18) {
  const on = isLikedSpotify(id);
  return h('button', {
    class: `icon-btn heart${on ? ' on' : ''}${S.popped === id ? ' pop' : ''}`,
    'aria-label': on ? 'Unlike' : 'Like',
    title: on ? 'Unlike' : 'Like',
    icon: on ? 'heart' : 'heart-line',
    size,
    onclick: () => likeSpotify(id, !on),
  });
}

function spotifyMenu(anchor, id, ids) {
  const toPlaylist = () => {
    const items = sortedPlaylists().map((p) => ({
      icon: 'list-plus',
      label: p.name,
      run: async () => {
        setCollection(await saveSpotify(id, p.id));
        toast(`Added to ${p.name}`);
      },
    }));
    if (items.length) items.push('gap');
    items.push({
      icon: 'plus',
      label: 'New playlist',
      run: async () => {
        const name = await dialog({ title: 'New playlist', value: 'New playlist', confirm: 'Create', input: true });
        if (!name) return;
        const collection = await call('create_playlist', { name });
        S.collection = collection;
        const created = collection.playlists[collection.playlists.length - 1];
        setCollection(await saveSpotify(id, created.id));
        toast(`Added to ${created.name}`);
      },
    });
    openMenu(anchor, items);
  };
  openMenu(anchor, [
    { icon: 'play', label: 'Play', run: () => playSpotify(ids, ids.indexOf(id)) },
    { icon: 'list-start', label: 'Play next', run: () => enqueue(spKey(id), true) },
    { icon: 'list-end', label: 'Add to Up next', run: () => enqueue(spKey(id), false) },
    { icon: 'list-plus', label: 'Add to playlist', run: toPlaylist },
  ]);
}

function spotifyRow(f, number, ids) {
  const now = S.source === 'spotify' && S.spot?.id === f.id;
  return h(
    'div',
    { class: `row${now ? ' now' : ''}`, vars: { '--i': String(Math.min(number, 24)) } },
    h(
      'button',
      { class: 'row-main', onclick: () => playSpotify(ids, ids.indexOf(f.id)) },
      h('span', { class: 'num' }, now ? eq() : String(number)),
      art({ id: f.id, image: f.image }, 'art'),
      h('span', { class: 'titles' }, h('span', { class: 't1' }, f.title), h('span', { class: 't2' }, f.artist)),
      h('span', { class: 'dur' }, fmt(f.duration)),
    ),
    spotifyHeart(f.id),
    h('button', { class: 'icon-btn', 'aria-label': 'More', title: 'More', icon: 'ellipsis-vertical', size: 18, onclick: (e) => spotifyMenu(e.currentTarget, f.id, ids) }),
  );
}

function fillSpotifyResults(box) {
  if (!S.spotify || !spotSearch.text) {
    box.replaceChildren();
    return;
  }
  const head = h('h3', { class: 'sub-head' }, 'Spotify');
  if (spotSearch.error) box.replaceChildren(head, h('p', { class: 'empty' }, spotSearch.error));
  else if (!spotSearch.results) box.replaceChildren(head, h('p', { class: 'empty' }, h('span', { class: 'ly-dots small' }, h('i'), h('i'), h('i'))));
  else if (!spotSearch.results.length) box.replaceChildren(head, h('p', { class: 'empty' }, 'Nothing on Spotify for that.'));
  else {
    const ids = spotSearch.results.map((f) => f.id);
    box.replaceChildren(head, h('div', { class: 'rows' }, spotSearch.results.map((f, i) => spotifyRow(f, i + 1, ids))));
  }
}

function searchSpotify(text, box) {
  const clean = text.trim();
  clearTimeout(spotTimer);
  if (!S.spotify || clean.length < 2) {
    spotSearch = { text: '', results: null, error: '' };
    fillSpotifyResults(box);
    return;
  }
  if (clean === spotSearch.text && (spotSearch.results || spotSearch.error)) {
    fillSpotifyResults(box);
    return;
  }
  spotSearch = { text: clean, results: null, error: '' };
  fillSpotifyResults(box);
  const seq = ++spotSeq;
  spotTimer = setTimeout(async () => {
    try {
      const results = await invoke('spotify_search', { text: clean });
      if (seq !== spotSeq) return;
      for (const f of results) foundSongs.set(f.id, f);
      spotSearch.results = results;
    } catch (error) {
      if (seq !== spotSeq) return;
      spotSearch.error = String(error);
    }
    if (box.isConnected) fillSpotifyResults(box);
  }, 350);
}

/* ---------- media keys ---------- */

let mediaKey = '';
let seekCount = 0;
function updateMedia() {
  const t = S.source === 'local' ? S.byId.get(S.currentId) : null;
  const key = t ? `${t.id}|${S.playing}|${seekCount}` : 'none';
  if (key === mediaKey) return;
  mediaKey = key;
  const now = t ? { title: t.title, artist: t.artist, cover: t.cover, duration: S.duration, playing: S.playing, position: S.position } : null;
  invoke('media_update', { now }).catch((error) => console.warn('Media popup not updated:', error));
}

function onMediaKey(k) {
  if (k.action === 'toggle') togglePlay();
  else if (k.action === 'play' && !S.playing) togglePlay();
  else if (k.action === 'pause' && S.playing) togglePlay();
  else if (k.action === 'next') next();
  else if (k.action === 'previous') prev();
  else if (k.action === 'seek' && k.position != null) seekTo(k.position);
}

/* ---------- editing songs ---------- */

function editSong(track) {
  const title = h('input', { value: track.title, 'aria-label': 'Title', placeholder: 'Title', maxlength: '200', spellcheck: 'false' });
  const artist = h('input', { value: track.artist, 'aria-label': 'Artist', placeholder: 'Artist', maxlength: '200', spellcheck: 'false' });
  const picture = h('button', { type: 'button', class: 'edit-art', title: 'Change picture', 'aria-label': 'Change picture' }, art(track, ''), h('span', { class: 'edit-art-hint', icon: 'image', size: 22 }));
  const close = () => back.remove();
  picture.onclick = async () => {
    const library = await call('set_song_cover', { id: track.id });
    if (!library) return;
    setLibrary(library);
    const updated = S.byId.get(track.id);
    picture.replaceChildren(art(updated, ''), h('span', { class: 'edit-art-hint', icon: 'image', size: 22 }));
    picture.classList.remove('changed');
    void picture.offsetWidth;
    picture.classList.add('changed');
    render();
  };
  const back = h(
    'div',
    { class: 'modal-back', onpointerdown: (e) => { if (e.target === back) close(); } },
    h(
      'form',
      {
        class: 'modal edit',
        onsubmit: async (e) => {
          e.preventDefault();
          setLibrary(await call('edit_song', { id: track.id, title: title.value, artist: artist.value }));
          close();
          render();
        },
        onkeydown: (e) => { if (e.key === 'Escape') close(); },
      },
      h('h3', {}, 'Edit song'),
      h('div', { class: 'edit-body' }, picture, h('div', { class: 'edit-fields' }, title, artist)),
      h('p', { class: 'note' }, 'Changes stay in OpenMusic. Your music file isn\'t touched.'),
      h(
        'div',
        { class: 'actions' },
        h('button', {
          type: 'button',
          class: 'btn ghost',
          title: 'Use the title, artist and picture from the file again',
          onclick: async () => {
            setLibrary(await call('reset_song', { id: track.id }));
            close();
            render();
          },
        }, icon('rotate-ccw', 16), 'Reset'),
        h('span', { class: 'grow' }),
        h('button', { type: 'button', class: 'btn ghost', onclick: close }, 'Cancel'),
        h('button', { type: 'submit', class: 'btn solid' }, 'Save'),
      ),
    ),
  );
  document.body.append(back);
  title.focus();
  title.select();
}

async function addFiles() {
  const result = await call('add_files');
  if (!result) return;
  setLibrary(result.library);
  render();
  const failed = result.failed.length ? `, ${result.failed.length} couldn't be read` : '';
  toast(`Added ${songs(result.added)}${failed}`);
}

/* ---------- liking what plays ---------- */

function nowLiked() {
  if (S.source === 'spotify') return S.spot ? isLikedSpotify(S.spot.id) : false;
  return S.currentId ? isLiked(S.currentId) : false;
}

function likeNow(on = !nowLiked()) {
  if (S.source === 'spotify' && S.spot) likeSpotify(S.spot.id, on);
  else if (S.currentId) setLiked(S.currentId, on);
}

function nowHeart(size) {
  const t = nowTrack();
  if (!t) return null;
  return S.source === 'spotify' ? spotifyHeart(t.id, size) : heartButton(t.id, size);
}

/* Double clicking a cover likes the song with a heart that bursts out of it. */
function burstLike(e) {
  const wrap = e.currentTarget;
  const heart = h('span', { class: 'burst', icon: 'heart', size: 96 });
  wrap.append(heart);
  setTimeout(() => heart.remove(), 900);
  if (!nowLiked()) likeNow(true);
}

/* ---------- equalizer ---------- */

const EQ_BANDS = ['32', '64', '125', '250', '500', '1k', '2k', '4k', '8k', '16k'];
const PRESETS = [
  ['flat', 'Flat', { gains: [0, 0, 0, 0, 0, 0, 0, 0, 0, 0], speed: 1, reverb: 0 }],
  ['bass', 'Bass boost', { gains: [7, 6, 4, 2, 0, 0, 0, 0, 0, 0], speed: 1, reverb: 0 }],
  ['vocals', 'Vocals', { gains: [-2, -2, -1, 1, 3, 4, 4, 2, 0, -1], speed: 1, reverb: 0 }],
  ['treble', 'Treble', { gains: [0, 0, 0, 0, 0, 1, 2, 4, 5, 6], speed: 1, reverb: 0 }],
  ['rock', 'Rock', { gains: [5, 4, 2, -1, -2, 0, 2, 3, 4, 4], speed: 1, reverb: 0 }],
  ['chill', 'Chill', { gains: [3, 2, 1, 0, -1, -2, -2, -1, 0, 1], speed: 1, reverb: 0.15 }],
  ['slowed', 'Slowed + reverb', { gains: [3, 2, 1, 0, 0, -1, -1, -2, -2, -3], speed: 0.82, reverb: 0.55 }],
  ['sped', 'Sped up', { gains: [1, 1, 0, 0, 0, 1, 2, 2, 2, 2], speed: 1.22, reverb: 0 }],
];

function effects() {
  return { on: false, gains: Array(10).fill(0), speed: 1, reverb: 0, preset: 'flat', ...(S.settings.effects || {}) };
}

let fxTimer = null;
let fxSaveTimer = null;
function setEffects(change) {
  S.settings.effects = { ...effects(), ...change };
  clearTimeout(fxTimer);
  fxTimer = setTimeout(() => invoke('set_effects', { effects: S.settings.effects, save: false }).catch(toast), 30);
  clearTimeout(fxSaveTimer);
  fxSaveTimer = setTimeout(() => call('set_effects', { effects: S.settings.effects, save: true }), 600);
  $('eq-btn')?.setAttribute('aria-pressed', String(S.settings.effects.on));
}

/* A smooth line through the ten sliders, drawn behind them. */
function eqCurve(gains) {
  const pts = gains.map((g, i) => [((i + 0.5) / gains.length) * 100, 50 - (g / 12) * 42]);
  let d = `M0 ${pts[0][1]} L${pts[0][0]} ${pts[0][1]}`;
  for (let i = 1; i < pts.length; i += 1) {
    const [x0, y0] = pts[i - 1];
    const [x1, y1] = pts[i];
    const mx = (x0 + x1) / 2;
    d += ` C${mx} ${y0} ${mx} ${y1} ${x1} ${y1}`;
  }
  d += ` L100 ${pts[pts.length - 1][1]}`;
  return d;
}

function speedText(v) {
  if (Math.abs(v - 1) < 0.005) return 'Normal';
  return `${v < 1 ? 'Slowed' : 'Sped up'} ${Math.round(v * 100)}%`;
}

function equalizer() {
  const fx = effects();
  const svgNs = 'http://www.w3.org/2000/svg';
  const svg = document.createElementNS(svgNs, 'svg');
  svg.setAttribute('viewBox', '0 0 100 100');
  svg.setAttribute('preserveAspectRatio', 'none');
  svg.setAttribute('class', 'eq-curve');
  const area = document.createElementNS(svgNs, 'path');
  area.setAttribute('class', 'area');
  const line = document.createElementNS(svgNs, 'path');
  line.setAttribute('class', 'line');
  svg.append(area, line);
  const drawCurve = () => {
    const d = eqCurve(effects().gains);
    line.setAttribute('d', d);
    area.setAttribute('d', `${d} L100 100 L0 100 Z`);
  };

  const onSwitch = h('button', {
    type: 'button',
    class: 'switch',
    role: 'switch',
    'aria-label': 'Equalizer on',
    'aria-checked': String(fx.on),
    onclick: (e) => {
      const on = !effects().on;
      e.currentTarget.setAttribute('aria-checked', String(on));
      panel.classList.toggle('off', !on);
      setEffects({ on });
    },
  });
  const turnOn = () => {
    if (!effects().on) {
      onSwitch.setAttribute('aria-checked', 'true');
      panel.classList.remove('off');
      setEffects({ on: true });
    }
  };
  const values = [];
  const sliders = EQ_BANDS.map((label, i) => {
    const value = h('span', { class: 'db' }, `${fx.gains[i] > 0 ? '+' : ''}${fx.gains[i].toFixed(0)}`);
    values.push(value);
    const input = h('input', {
      type: 'range',
      class: 'band',
      min: '-12',
      max: '12',
      step: '0.5',
      value: String(fx.gains[i]),
      'aria-label': `${label} Hz`,
      oninput: (e) => {
        const gains = effects().gains.slice();
        gains[i] = Number(e.target.value);
        value.textContent = `${gains[i] > 0 ? '+' : ''}${gains[i].toFixed(0)}`;
        turnOn();
        setEffects({ gains, preset: 'custom' });
        markPreset('custom');
        drawCurve();
      },
    });
    return h('label', { class: 'band-col' }, value, input, h('span', { class: 'hz' }, label));
  });
  const speedLabel = h('span', { class: 'fx-value' }, speedText(fx.speed));
  const reverbLabel = h('span', { class: 'fx-value' }, `${Math.round(fx.reverb * 100)}%`);
  const speed = h('input', {
    type: 'range',
    class: 'range',
    min: '0.6',
    max: '1.4',
    step: '0.01',
    value: String(fx.speed),
    'aria-label': 'Speed',
    oninput: (e) => {
      const v = Number(e.target.value);
      speedLabel.textContent = speedText(v);
      turnOn();
      setEffects({ speed: v, preset: 'custom' });
      markPreset('custom');
    },
  });
  const reverb = h('input', {
    type: 'range',
    class: 'range',
    min: '0',
    max: '1',
    step: '0.01',
    value: String(fx.reverb),
    'aria-label': 'Reverb',
    oninput: (e) => {
      const v = Number(e.target.value);
      reverbLabel.textContent = `${Math.round(v * 100)}%`;
      turnOn();
      setEffects({ reverb: v, preset: 'custom' });
      markPreset('custom');
    },
  });
  const chips = h(
    'div',
    { class: 'chips' },
    PRESETS.map(([key, label, values]) =>
      h('button', {
        type: 'button',
        class: 'chip',
        'data-preset': key,
        'aria-pressed': String(fx.preset === key),
        onclick: () => {
          turnOn();
          setEffects({ ...values, preset: key });
          markPreset(key);
          // Slide every control to the preset so the change is visible.
          const inputs = panel.querySelectorAll('.band');
          values.gains.forEach((g, i) => {
            inputs[i].value = String(g);
            valuesText(i, g);
          });
          speed.value = String(values.speed);
          speedLabel.textContent = speedText(values.speed);
          reverb.value = String(values.reverb);
          reverbLabel.textContent = `${Math.round(values.reverb * 100)}%`;
          drawCurve();
        },
      }, label),
    ),
  );
  const valuesText = (i, g) => {
    values[i].textContent = `${g > 0 ? '+' : ''}${g.toFixed(0)}`;
  };
  const markPreset = (key) => {
    for (const chip of chips.children) chip.setAttribute('aria-pressed', String(chip.dataset.preset === key));
  };
  const panel = h(
    'div',
    { class: `modal eq-panel${fx.on ? '' : ' off'}${S.source === 'spotify' ? ' locked' : ''}`, role: 'dialog', 'aria-label': 'Equalizer', onkeydown: (e) => { if (e.key === 'Escape') back.remove(); } },
    h('div', { class: 'eq-head' }, h('h3', {}, 'Equalizer'), onSwitch),
    h('p', { class: 'note warn spotify-note' }, 'Spotify songs can\'t use the equalizer, because they play inside the Spotify app. It works on songs from your own files.'),
    h('div', { class: 'eq-controls' },
    chips,
    h('div', { class: 'bands' }, svg, sliders),
    h('div', { class: 'opt' }, h('span', { class: 'opt-label' }, 'Speed'), h('div', { class: 'fx-row' }, speed, speedLabel)),
    h('div', { class: 'opt' }, h('span', { class: 'opt-label' }, 'Reverb'), h('div', { class: 'fx-row' }, reverb, reverbLabel)),
    ),
    h('div', { class: 'actions' }, h('button', { type: 'button', class: 'btn solid', onclick: () => back.remove() }, 'Done')),
  );
  const back = h('div', { class: 'modal-back', onpointerdown: (e) => { if (e.target === back) back.remove(); } }, panel);
  document.body.append(back);
  drawCurve();
  panel.querySelector('.solid').focus();
}

/* ---------- wiring ---------- */

function paintStaticIcons() {
  for (const el of document.querySelectorAll('[data-icon]')) {
    setIcon(el, el.dataset.icon, Number(el.dataset.size) || 20);
  }
}

function setVolumeSlider(volume) {
  const slider = $('volume');
  slider.value = String(Math.round(volume * 100));
  slider.style.setProperty('--vol', `${slider.value}%`);
  setIcon($('mute'), volume === 0 ? 'speaker-low' : 'speaker-high', 16);
}

function wire() {
  $('nav-home').onclick = () => go({ name: 'home' });
  $('nav-search').onclick = () => go({ name: 'library', focus: true });
  $('nav-library').onclick = () => go({ name: 'library' });
  $('nav-add').onclick = (e) => addMenu(e.currentTarget);
  $('nav-liked').onclick = () => go({ name: 'list', id: 'liked' });
  $('go-back').onclick = back;
  $('go-forward').onclick = forward;
  $('win-min').onclick = () => appWindow.minimize();
  $('win-max').onclick = async () => {
    await appWindow.toggleMaximize();
    syncMaximize();
  };
  $('win-close').onclick = () => appWindow.close();
  $('fullscreen').onclick = openStage;
  $('lyrics-btn').onclick = toggleLyrics;

  $('profile').onclick = (e) => profileMenu(e.currentTarget);
  $('bar-heart').onclick = () => likeNow();
  $('eq-btn').onclick = equalizer;
  $('play').onclick = togglePlay;
  $('next').onclick = () => next();
  $('prev').onclick = prev;
  $('shuffle').onclick = toggleShuffle;
  $('repeat').onclick = () => {
    S.repeat = !S.repeat;
    updateBar();
  };
  $('queue').onclick = toggleQueue;

  const progress = $('progress');
  progress.onclick = (e) => {
    const r = progress.getBoundingClientRect();
    seekTo(((e.clientX - r.left) / r.width) * S.duration);
  };
  progress.onkeydown = (e) => {
    if (e.key === 'ArrowRight') seekTo(S.position + 5);
    if (e.key === 'ArrowLeft') seekTo(S.position - 5);
  };

  const slider = $('volume');
  slider.oninput = () => {
    const v = Number(slider.value) / 100;
    setVolumeSlider(v);
    call('set_volume', { volume: v, save: false });
  };
  slider.onchange = () => {
    const v = Number(slider.value) / 100;
    S.settings.volume = v;
    call('set_volume', { volume: v, save: true });
    if (S.source === 'spotify') call('spotify_volume', { volume: v });
  };
  $('mute').onclick = () => {
    const current = Number(slider.value) / 100;
    const target = current > 0 ? 0 : S.mutedFrom || 0.8;
    S.mutedFrom = current > 0 ? current : null;
    setVolumeSlider(target);
    S.settings.volume = target;
    call('set_volume', { volume: target, save: true });
    if (S.source === 'spotify') call('spotify_volume', { volume: target });
  };

  document.addEventListener('keydown', (e) => {
    const typing = e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement;
    if (e.key === 'Escape') {
      if (S.stage && !menuEl && !document.querySelector('.modal-back')) closeStage();
      closeMenu();
    }
    if (typing) return;
    if (e.code === 'Space' && !(e.target instanceof HTMLButtonElement)) {
      e.preventDefault();
      togglePlay();
    }
  });
}

async function syncMaximize() {
  const max = await appWindow.isMaximized();
  const btn = $('win-max');
  setIcon(btn, max ? 'restore' : 'square', 22);
  btn.setAttribute('aria-label', max ? 'Restore' : 'Maximize');
  btn.title = max ? 'Restore' : 'Maximize';
}

async function start() {
  paintStaticIcons();
  wire();
  const state = await call('get_state');
  setLibrary(state.library);
  S.collection = state.collection;
  S.settings = state.settings;
  S.initial = state.initial;
  S.spotify = await call('spotify_status');
  root.dataset.theme = state.settings.theme;
  applyLook();
  $('eq-btn').setAttribute('aria-pressed', String(effects().on));
  setVolumeSlider(state.settings.volume);
  await tauri.event.listen('tick', (e) => onTick(e.payload));
  await tauri.event.listen('visual', (e) => onVisual(e.payload));
  await tauri.event.listen('visual-error', (e) => toast(e.payload));
  await tauri.event.listen('media-key', (e) => onMediaKey(e.payload));
  await appWindow.onResized(() => syncMaximize());
  syncMaximize();
  await tauri.event.listen('track-ended', (e) => {
    if (S.source === 'local' && e.payload === S.currentId) next(true);
  });
  await tauri.event.listen('player-error', (e) => {
    S.playing = false;
    updateBar();
    toast(e.payload);
  });
  render();
  requestAnimationFrame(frame);
}

start().catch((error) => console.error('OpenMusic failed to start', error));
