'use strict';
/* LiteClip library window. Talks to LiteClip.exe through chrome.webview (see BRIDGE.md);
   opened in a normal browser it runs against an in-file mock backend instead. */

/* ---------- helpers ---------- */
const $ = (s, r = document) => r.querySelector(s);
const $$ = (s, r = document) => [...r.querySelectorAll(s)];
const E = Object.fromEntries($$('[id]').map(el => [el.id, el]));
const esc = s => String(s ?? '').replace(/[&<>"']/g, c => `&#${c.charCodeAt(0)};`);
const h = html => { const t = document.createElement('template'); t.innerHTML = html.trim(); return t.content.firstElementChild; };
const clamp = (v, lo, hi) => Math.min(hi, Math.max(lo, v));
const plural = (n, w) => `${(+n || 0).toLocaleString()} ${w}${+n === 1 ? '' : 's'}`;
const store = {
  get: k => { try { return localStorage.getItem('lc.' + k); } catch { return null; } },
  set: (k, v) => { try { localStorage.setItem('lc.' + k, v); } catch { /* storage unavailable */ } },
};

const ICONS = {
  grid: '<rect x="3.5" y="3.5" width="7" height="7" rx="1.5"/><rect x="13.5" y="3.5" width="7" height="7" rx="1.5"/><rect x="3.5" y="13.5" width="7" height="7" rx="1.5"/><rect x="13.5" y="13.5" width="7" height="7" rx="1.5"/>',
  star: '<path d="M12 3.6l2.6 5.3 5.8.8-4.2 4.1 1 5.8L12 16.9l-5.2 2.7 1-5.8-4.2-4.1 5.8-.8z"/>',
  sliders: '<path d="M4 6h9M17 6h3M4 12h3M11 12h9M4 18h11M19 18h1"/><circle cx="15" cy="6" r="2"/><circle cx="9" cy="12" r="2"/><circle cx="17" cy="18" r="2"/>',
  search: '<circle cx="11" cy="11" r="6.5"/><path d="m20 20-4.2-4.2"/>',
  sort: '<path d="M4 7h16M7 12h10M10 17h4"/>',
  chevron: '<path d="m6 9 6 6 6-6"/>',
  plus: '<path d="M12 5v14M5 12h14"/>',
  back: '<path d="M19 12H5M11 18l-6-6 6-6"/>',
  play: '<path d="M7 4.8v14.4a1 1 0 0 0 1.5.86l12-7.2a1 1 0 0 0 0-1.72l-12-7.2A1 1 0 0 0 7 4.8z" fill="currentColor" stroke="none"/>',
  open: '<path d="M7.5 5.5v13l10.5-6.5z"/>',
  pause: '<rect x="6" y="4.5" width="4" height="15" rx="1.2" fill="currentColor" stroke="none"/><rect x="14" y="4.5" width="4" height="15" rx="1.2" fill="currentColor" stroke="none"/>',
  vol: '<path d="M11 5 6.5 9H3.5v6h3L11 19z" fill="currentColor"/><path d="M15.5 9a4.5 4.5 0 0 1 0 6M18.5 6a8.5 8.5 0 0 1 0 12"/>',
  volLow: '<path d="M11 5 6.5 9H3.5v6h3L11 19z" fill="currentColor"/><path d="M15.5 9a4.5 4.5 0 0 1 0 6"/>',
  mute: '<path d="M11 5 6.5 9H3.5v6h3L11 19z" fill="currentColor"/><path d="m16 9.5 5 5M21 9.5l-5 5"/>',
  mic: '<rect x="9" y="3.5" width="6" height="11" rx="3"/><path d="M5.5 11.5a6.5 6.5 0 0 0 13 0M12 18v2.5"/>',
  micOff: '<rect x="9" y="3.5" width="6" height="11" rx="3"/><path d="M5.5 11.5a6.5 6.5 0 0 0 10.6 5M12 18v2.5M3.5 3.5 20.5 20.5"/>',
  deafenOff: '<path d="M4 14v-2a8 8 0 0 1 13.7-5.6M20 12v2"/><rect x="3" y="13.5" width="3.8" height="6" rx="1.6"/><rect x="17.2" y="13.5" width="3.8" height="6" rx="1.6"/><path d="M3.5 3.5 20.5 20.5"/>',
  wifi: '<path d="M4.5 11.5a11 11 0 0 1 15 0M7.8 14.8a6.2 6.2 0 0 1 8.4 0"/><circle cx="12" cy="18.2" r="1.4" fill="currentColor" stroke="none"/>',
  bars: '<path d="M5 18v-3M9.7 18v-6M14.3 18V9M19 18V6"/>',
  camera: '<path d="M4 8.5A2 2 0 0 1 6 6.5h2.2l1.3-2h5l1.3 2H18a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2z"/><circle cx="12" cy="13" r="3.2"/>',
  gear: '<circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09a1.65 1.65 0 0 0-1-1.51 1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09a1.65 1.65 0 0 0 1.51-1 1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33h.09a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82v.09a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"/>',
  game: '<path d="M7.5 7h9a4.5 4.5 0 0 1 4.4 5.5l-.8 3.7a2.3 2.3 0 0 1-3.9 1.1L14.5 15h-5l-1.7 2.3a2.3 2.3 0 0 1-3.9-1.1l-.8-3.7A4.5 4.5 0 0 1 7.5 7z"/><path d="M8.5 9.8v3.4M6.8 11.5h3.4M15.5 10.5h.01M17 12.5h.01"/>',
  discord: '<path d="M4.5 13.5v-1.5a7.5 7.5 0 0 1 15 0v1.5"/><rect x="3.5" y="13" width="3.5" height="6" rx="1.5"/><rect x="17" y="13" width="3.5" height="6" rx="1.5"/>',
  user: '<circle cx="12" cy="8.5" r="3.5"/><path d="M5.5 19.5a6.5 6.5 0 0 1 13 0"/>',
  eye: '<path d="M2.5 12s3.5-6 9.5-6 9.5 6 9.5 6-3.5 6-9.5 6-9.5-6-9.5-6z"/><circle cx="12" cy="12" r="2.5"/>',
  expand: '<path d="M4 9V5.5A1.5 1.5 0 0 1 5.5 4H9M15 4h3.5A1.5 1.5 0 0 1 20 5.5V9M20 15v3.5a1.5 1.5 0 0 1-1.5 1.5H15M9 20H5.5A1.5 1.5 0 0 1 4 18.5V15"/>',
  shrink: '<path d="M9 4v3.5A1.5 1.5 0 0 1 7.5 9H4M20 9h-3.5A1.5 1.5 0 0 1 15 7.5V4M15 20v-3.5a1.5 1.5 0 0 1 1.5-1.5H20M4 15h3.5A1.5 1.5 0 0 1 9 16.5V20"/>',
  scissors: '<circle cx="6" cy="6" r="2.8"/><circle cx="6" cy="18" r="2.8"/><path d="M20 4 8.1 15.9M14.5 14.5 20 20M8.1 8.1 12 12"/>',
  chat: '<path d="M20 14.5a2 2 0 0 1-2 2H8l-4 3.5V6a2 2 0 0 1 2-2h12a2 2 0 0 1 2 2z"/>',
  link: '<path d="M10 13.5a4.5 4.5 0 0 0 6.8.5l2.7-2.7a4.5 4.5 0 0 0-6.4-6.4l-1.5 1.5"/><path d="M14 10.5a4.5 4.5 0 0 0-6.8-.5l-2.7 2.7a4.5 4.5 0 0 0 6.4 6.4l1.5-1.5"/>',
  folder: '<path d="M3.5 7.5a2 2 0 0 1 2-2H9l2 2h7.5a2 2 0 0 1 2 2v7a2 2 0 0 1-2 2h-13a2 2 0 0 1-2-2z"/>',
  trash: '<path d="M4 7h16M10 11v6M14 11v6M5.5 7l1 12a2 2 0 0 0 2 1.8h7a2 2 0 0 0 2-1.8l1-12M9 7V4.5h6V7"/>',
  pencil: '<path d="M16.5 4.5a2.1 2.1 0 0 1 3 3L8 19l-4 1 1-4z"/>',
  copy: '<rect x="8.5" y="8.5" width="11.5" height="11.5" rx="2"/><path d="M15.5 8.5V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v7.5a2 2 0 0 0 2 2h2.5"/>',
  external: '<path d="M14 4h6v6M20 4l-9 9M18 14v4a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h4"/>',
  check: '<path d="m5 12.5 4.5 4.5L19 7.5"/>',
  x: '<path d="M6 6l12 12M18 6 6 18"/>',
  info: '<circle cx="12" cy="12" r="8.5"/><path d="M12 11v5M12 8h.01"/>',
  alert: '<circle cx="12" cy="12" r="8.5"/><path d="M12 7.5v5M12 16h.01"/>',
  success: '<circle cx="12" cy="12" r="8.5"/><path d="m8.5 12.2 2.4 2.4 4.6-4.8"/>',
  upload: '<path d="M12 15V4M7.5 8.5 12 4l4.5 4.5M4 15v3a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-3"/>',
  film: '<rect x="3.5" y="4.5" width="17" height="15" rx="2"/><path d="M7.5 4.5v15M16.5 4.5v15M3.5 9.5h4M3.5 14.5h4M16.5 9.5h4M16.5 14.5h4"/>',
  award: '<circle cx="12" cy="9" r="5.5"/><path d="m8.5 13.3-1.3 7.2L12 18l4.8 2.5-1.3-7.2"/>',
  refresh: '<path d="M20 12a8 8 0 1 1-2.35-5.65L20 8.5M20 4v4.5h-4.5"/>',
  users: '<circle cx="9" cy="8.5" r="3.2"/><path d="M3.5 19a5.5 5.5 0 0 1 11 0"/><circle cx="16.5" cy="9.5" r="2.5"/><path d="M16.5 14a4.5 4.5 0 0 1 4 4.5"/>',
  userPlus: '<circle cx="9.5" cy="8.5" r="3.5"/><path d="M3.5 19.5a6 6 0 0 1 12 0"/><path d="M19 8v6M16 11h6"/>',
  hash: '<path d="M10 4 8 20M16 4l-2 16M4.5 9.5h16M3.5 14.5h16"/>',
  headphones: '<path d="M4 14v-2a8 8 0 0 1 16 0v2"/><rect x="3" y="13.5" width="3.8" height="6" rx="1.6"/><rect x="17.2" y="13.5" width="3.8" height="6" rx="1.6"/>',
  phone: '<path d="M6.5 4.5h3l1.4 3.6-1.9 1.4a11 11 0 0 0 5.5 5.5l1.4-1.9 3.6 1.4v3a2 2 0 0 1-2.2 2A15.5 15.5 0 0 1 4.5 6.7a2 2 0 0 1 2-2.2z"/>',
  phoneOff: '<path d="M6.5 4.5h3l1.4 3.6-1.9 1.4a11 11 0 0 0 5.5 5.5l1.4-1.9 3.6 1.4v3a2 2 0 0 1-2.2 2A15.5 15.5 0 0 1 4.5 6.7a2 2 0 0 1 2-2.2z"/><path d="M3.5 3.5 20.5 20.5"/>',
  send: '<path d="M21 3 10 14M21 3l-6.5 18-3.5-7-7-3.5z"/>',
  paperclip: '<path d="m20 11.5-8.2 8.2a5 5 0 0 1-7.1-7.1l9.2-9.2a3.3 3.3 0 0 1 4.7 4.7l-9.2 9.2a1.7 1.7 0 0 1-2.4-2.4l8.2-8.2"/>',
  download: '<path d="M12 4v11M7.5 11.5 12 16l4.5-4.5M4.5 19.5h15"/>',
  logout: '<path d="M15 4h3.5A1.5 1.5 0 0 1 20 5.5v13a1.5 1.5 0 0 1-1.5 1.5H15M10 16l4-4-4-4M14 12H4"/>',
  home: '<path d="M3.5 10.5 12 3.5l8.5 7M5.5 9.5V19a1.5 1.5 0 0 0 1.5 1.5h3.5v-5h3v5H17a1.5 1.5 0 0 0 1.5-1.5V9.5"/>',
  reply: '<path d="M9 14 4 9l5-5"/><path d="M20 19v-5a5 5 0 0 0-5-5H4"/>',
  smile: '<circle cx="12" cy="12" r="8.5"/><path d="M8.5 14.5a4.2 4.2 0 0 0 7 0"/><circle cx="9.2" cy="10" r=".8" fill="currentColor" stroke="none"/><circle cx="14.8" cy="10" r=".8" fill="currentColor" stroke="none"/>',
  more: '<circle cx="6" cy="12" r="1.4" fill="currentColor" stroke="none"/><circle cx="12" cy="12" r="1.4" fill="currentColor" stroke="none"/><circle cx="18" cy="12" r="1.4" fill="currentColor" stroke="none"/>',
  crown: '<path d="M3.5 17.5 5 8.5l4.5 3.5L12 6.5l2.5 5.5L19 8.5l1.5 9z"/>',
  pin: '<path d="M15 4.5 19.5 9l-2 2-3.5-1-3.5 3.5 1 3.5-1.5 1.5-4.5-4.5L7 12.5l3.5 1L14 10l-1-3.5zM5 19l4.5-4.5"/>',
  ban: '<circle cx="12" cy="12" r="8.5"/><path d="M6.2 6.2 17.8 17.8"/>',
  bellOff: '<path d="M18 15.5V11a6 6 0 0 0-9.3-5M6 10.5V15l-2 2h11M9.5 19a2.5 2.5 0 0 0 5 0M3.5 3.5 20.5 20.5"/>',
};
const icon = (n, cls = '') => `<svg viewBox="0 0 24 24" class="${cls}" aria-hidden="true">${ICONS[n]}</svg>`;
const LOGO = '<svg class="logo" viewBox="0 0 32 32" aria-hidden="true"><circle cx="16" cy="16" r="13.5"/><circle cx="16" cy="16" r="7"/></svg>';

/* ---------- formatting ---------- */
const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' });
const dfShort = new Intl.DateTimeFormat(undefined, { month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit' });
const dfYear = new Intl.DateTimeFormat(undefined, { year: 'numeric', month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit' });
const dfLong = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' });
const fmtDate = ms => (new Date(ms).getFullYear() === new Date().getFullYear() ? dfShort : dfYear).format(ms);
function fmtTime(sec, round = Math.floor) {
  sec = round(Math.max(0, sec || 0));
  const hr = Math.floor(sec / 3600), m = Math.floor(sec / 60) % 60, s = String(sec % 60).padStart(2, '0');
  return hr ? `${hr}:${String(m).padStart(2, '0')}:${s}` : `${m}:${s}`;
}
const fmtDur = s => fmtTime(s, Math.round);
function fmtPrecise(sec) {
  sec = Math.round(Math.max(0, sec) * 10) / 10;
  const m = Math.floor(sec / 60);
  return `${m}:${(sec - m * 60).toFixed(1).padStart(4, '0')}`;
}
function fmtSize(bytes) {
  const mb = bytes / 1048576;
  if (mb < 1000) return `${mb < 10 ? mb.toFixed(1) : Math.round(mb)} MB`;
  return `${(mb / 1024).toFixed(1).replace(/\.0$/, '')} GB`;
}

/* .NET Keys names <-> KeyboardEvent.code, and friendly labels for display */
const KEY_CODES = {
  Insert: 'Insert', Delete: 'Delete', Home: 'Home', End: 'End', PageUp: 'PageUp', PageDown: 'PageDown',
  Pause: 'Pause', ScrollLock: 'Scroll', PrintScreen: 'PrintScreen', Space: 'Space',
  ArrowUp: 'Up', ArrowDown: 'Down', ArrowLeft: 'Left', ArrowRight: 'Right',
  Backquote: 'Oemtilde', Minus: 'OemMinus', Equal: 'Oemplus', BracketLeft: 'OemOpenBrackets', BracketRight: 'OemCloseBrackets',
  Backslash: 'OemPipe', IntlBackslash: 'OemBackslash', Semicolon: 'OemSemicolon', Quote: 'OemQuotes', Comma: 'Oemcomma', Period: 'OemPeriod', Slash: 'OemQuestion',
  NumpadMultiply: 'Multiply', NumpadAdd: 'Add', NumpadSubtract: 'Subtract', NumpadDecimal: 'Decimal', NumpadDivide: 'Divide', NumpadEnter: 'Return',
};
const KEY_LABELS = {
  Oemtilde: '`', OemMinus: '-', Oemplus: '=', OemOpenBrackets: '[', OemCloseBrackets: ']', OemPipe: '\\', OemBackslash: '\\', OemSemicolon: ';',
  OemQuotes: "'", Oemcomma: ',', OemPeriod: '.', OemQuestion: '/', Scroll: 'Scroll Lock', PageUp: 'Page Up', PageDown: 'Page Down',
  PrintScreen: 'Print Screen', Multiply: 'Num *', Add: 'Num +', Subtract: 'Num -', Decimal: 'Num .', Divide: 'Num /', Return: 'Enter',
};
function keyName(code) {
  let m;
  if ((m = /^Key([A-Z])$/.exec(code))) return m[1];
  if ((m = /^Digit(\d)$/.exec(code))) return 'D' + m[1];
  if ((m = /^Numpad(\d)$/.exec(code))) return 'NumPad' + m[1];
  if (/^F([1-9]|1\d|2[0-4])$/.test(code)) return code;
  return KEY_CODES[code];
}
const keyLabel = k => /^D\d$/.test(k) ? k[1] : /^NumPad\d$/.test(k) ? 'Num ' + k.slice(6) : KEY_LABELS[k] ?? k;
const hotkeyHtml = combo => String(combo || '').split('+').map(k => `<kbd>${esc(keyLabel(k))}</kbd>`).join('<span class="plus">+</span>');
const hotkeyText = combo => String(combo || '').split('+').map(keyLabel).join('+');
const comboId = combo => String(combo || '').toLowerCase().split('+').sort().join('+'); // same keys = same hotkey
// a hotkey's quality ("720p" | "full") as a resolution: "full" is the recorded screen's own height
const resText = q => (q === 'full' ? (S.state?.display?.height ? `${S.state.display.height}p` : 'full quality') : q);

/* ---------- bridge ---------- */
const isNative = typeof window.ipc?.postMessage === 'function';
const host = isNative ? createWryHost() : (window.chrome?.webview ?? createMock());
function createWryHost() {
  const listeners = [];
  const dispatch = data => listeners.forEach(fn => fn({ data }));
  window.__lcOnHostMessage = dispatch;
  if (Array.isArray(window.__lcQueue) && window.__lcQueue.length) {
    const q = window.__lcQueue.splice(0);
    setTimeout(() => q.forEach(dispatch), 0);
  }
  return {
    addEventListener(type, fn) { if (type === 'message') listeners.push(fn); },
    postMessage(msg) { window.ipc.postMessage(JSON.stringify(msg)); },
  };
}
const pending = new Map();
let seq = 0;
host.addEventListener('message', e => {
  const m = e.data;
  if (!m) return;
  if (m.event) return onEvent(m.event, m.data);
  const p = pending.get(m.id);
  if (!p) return;
  pending.delete(m.id);
  m.ok ? p.resolve(m.result) : p.reject(new Error(m.error || 'Something went wrong'));
});
function call(cmd, args = {}, files) {
  const id = ++seq;
  return new Promise((resolve, reject) => {
    pending.set(id, { resolve, reject });
    try { files && host.postMessageWithAdditionalObjects ? host.postMessageWithAdditionalObjects({ id, cmd, args }, files) : host.postMessage({ id, cmd, args }); }
    catch (err) { pending.delete(id); reject(err); }
  });
}
function onEvent(event, data) {
  if (event === 'clipsChanged') loadClips();
  else if (event === 'clipUpdated') upsert(data);
  else if (event === 'state') applyState(data);
  else if (event === 'progress') onProgress(data);
  else if (event === 'toast') toast(data.text, data.kind);
  else if (event === 'navigate' && data?.view) show(data.view);
  else if (event === 'medalDone') onMedalDone(data ?? {});
  else window.__socialOnEvent?.(event, data);
}

/* ---------- app state ---------- */
const SORTS = {
  newest: ['Newest', (a, b) => b.created - a.created],
  oldest: ['Oldest', (a, b) => a.created - b.created],
  name: ['Name A–Z', (a, b) => collator.compare(a.title, b.title)],
  largest: ['Largest', (a, b) => b.size - a.size],
  longest: ['Longest', (a, b) => b.duration - a.duration],
};
const EXPIRY = [['24h', '24 hours'], ['72h', '3 days'], ['never', 'Forever']];
const S = {
  state: null, clips: [], loaded: false,
  view: 'library', listView: 'library', scroll: {},
  query: '', sort: SORTS[store.get('sort')] ? store.get('sort') : 'newest',
  current: null, jobs: new Map(),
};
const byId = id => S.clips.find(c => c.id === id);
const activeLink = c => (c?.link && (!c.link.expires || c.link.expires > Date.now()) ? c.link : null);

let listSeq = 0;
async function loadClips() {
  const n = ++listSeq;
  try {
    const list = await call('listClips');
    if (n !== listSeq) return;
    S.clips = list || [];
    S.loaded = true;
  } catch (e) { return toast(e.message, 'error'); }
  if (S.view === 'clip' && !byId(S.current)) { back(); toast('That clip is no longer in your library'); }
  refresh();
}
function upsert(clip, oldId = clip.id) {
  const i = S.clips.findIndex(c => c.id === oldId);
  if (i >= 0) S.clips[i] = clip; else S.clips.push(clip);
  if (oldId !== clip.id) {
    cardCache.delete(oldId);
    if (S.current === oldId) S.current = clip.id;
    if (AUDIO.dirtySave?.id === oldId) AUDIO.dirtySave.id = clip.id;
  }
  refresh();
}
function removeClip(id) {
  S.clips = S.clips.filter(c => c.id !== id);
  if (S.current === id && S.view === 'clip') back();
  refresh();
}
function refresh() {
  renderLibrary();
  if (S.view === 'clip') renderClip();
}
function applyState(st) {
  if (!st) return;
  S.state = st;
  renderSidebar();
  syncSettings();
  // A Medal import running in the background. A state sent just before it ended can arrive after medalDone, so null clears it.
  if (st.medal || MEDAL.job) { MEDAL.job = st.medal ? { ...st.medal } : null; renderMedalJob(); }
  if (S.loaded && !S.clips.length) renderLibrary(); // empty state mentions the hotkeys
  window.__socialOnState?.(st);
}

/* ---------- jobs: long commands + progress events ---------- */
const JOB_TEXT = { trim: 'Trimming…', discord: 'Preparing for Discord…', link: 'Uploading…', squadUpload: 'Posting to Squad…' };
const jobKey = (task, id) => `${task}:${id ?? ''}`;
const jobFor = (task, id) => S.jobs.get(jobKey(task, id));
const busyClip = id => [...S.jobs.values()].some(j => j.id === id);

async function runJob(task, id, cmd, args, { files, text = JOB_TEXT[task] } = {}) {
  const key = jobKey(task, id);
  S.jobs.set(key, { task, id, percent: -1, text });
  renderJobs();
  try { return await call(cmd, args, files); }
  finally { S.jobs.delete(key); renderJobs(); }
}
function onProgress(d) {
  if (d.task === 'medal') return onMedalProgress(d);
  const exact = jobKey(d.task, d.id);
  const key = S.jobs.has(exact) ? exact : [...S.jobs.keys()].find(k => k.startsWith(d.task + ':'));
  const j = key && S.jobs.get(key);
  if (!j) return;
  j.percent = d.percent;
  j.text = d.text || j.text || JOB_TEXT[d.task];
  renderJobs();
}
function setProgress(root, j) {
  const bar = $('.progress', root), indet = !(j.percent >= 0);
  bar.classList.toggle('indet', indet);
  bar.firstElementChild.style.width = indet ? '' : `${j.percent}%`;
  $('.job-text', root).textContent = j.text ?? '';
}
function renderJobs() {
  for (const el of E.grid.children) renderCardJob(el);
  if (S.view === 'clip') renderClipJobs();
  renderImportJob();
  renderTrimJob();
}
function renderCardJob(el) {
  const j = [...S.jobs.values()].find(j => j.id != null && j.id === el.dataset.id);
  let ov = $('.card-job', el);
  if (!j) return ov?.remove();
  if (!ov) $('.thumb', el).append(ov = h('<div class="card-job"><span class="job-text"></span><div class="progress"><i></i></div></div>'));
  setProgress(ov, j);
}
let importToast = null;
function renderImportJob() {
  const j = jobFor('import', null);
  E.importBtn.disabled = !!j;
  if (!j?.text) { if (importToast) { dismiss(importToast); importToast = null; } return; }
  if (!importToast) {
    importToast = h(`<div class="toast jobtoast"><div><span class="spinner"></span><span class="job-text"></span></div><div class="progress"><i></i></div></div>`);
    E.toasts.append(importToast);
  }
  setProgress(importToast, j);
}
let trimToast = null;
function renderTrimJob() {
  const j = [...S.jobs.values()].find(x => x.task === 'trim' && (S.view !== 'clip' || S.current !== x.id));
  if (!j?.text) { if (trimToast) { dismiss(trimToast); trimToast = null; } return; }
  if (!trimToast) {
    trimToast = h(`<div class="toast jobtoast"><div><span class="spinner"></span><span class="job-text"></span></div><div class="progress"><i></i></div></div>`);
    E.toasts.append(trimToast);
  }
  setProgress(trimToast, j);
}

/* ---------- sidebar ---------- */
function renderSidebar() {
  const st = S.state, rec = st.recording;
  E.recPill.dataset.state = rec.state;
  E.recText.textContent = rec.text;
  E.recPill.title = rec.state === 'paused' ? 'Click to resume recording' : rec.state === 'recording' ? 'Click to pause recording' : rec.text;
  const { usedBytes, capBytes } = st.storage;
  E.storageText.textContent = `${fmtSize(usedBytes)} of ${fmtSize(capBytes)}`;
  meter(E.storageMeter, capBytes ? usedBytes / capBytes : 0);
  E.hotkeyHint.innerHTML = (st.settings.hotkeys ?? [])
    .map(k => `<div><span>${hotkeyHtml(k.key)}</span><span>${k.seconds} s · ${esc(resText(k.quality))}</span></div>`).join('');
}
function meter(el, ratio) {
  el.firstElementChild.style.width = `${clamp(ratio, 0, 1) * 100}%`;
  el.classList.toggle('warn', ratio > 0.9);
}
E.recPill.addEventListener('click', async () => {
  if (!S.state) return;
  const paused = ['recording', 'starting'].includes(S.state.recording.state);
  E.recPill.disabled = true;
  try { applyState(await call('setPaused', { paused })); }
  catch (e) { toast(e.message, 'error'); }
  finally { E.recPill.disabled = false; }
});

/* ---------- views ---------- */
function show(view) {
  if (view === 'friends') {
    window.__socialOpenHome?.('friends');
    view = 'squads';
  }
  closeMenu();
  stopHover();
  const prev = S.view;
  if (prev === 'library' || prev === 'favorites') S.scroll[prev] = E.libScroller.scrollTop;
  if (prev === 'clip' && view !== 'clip') leaveClip();
  if (prev === 'settings') { stopCapture(); applyAccent(SET.base?.accent); }
  S.view = view;
  const list = view === 'library' || view === 'favorites';
  if (list) S.listView = view;
  E.viewLibrary.hidden = !list;
  E.viewClip.hidden = view !== 'clip';
  E.viewSquads.hidden = view !== 'squads';
  E.viewSettings.hidden = view !== 'settings';
  for (const b of $$('.nav-item')) b.classList.toggle('active', b.dataset.nav === (view === 'clip' ? S.listView : view));
  if (list) {
    E.libTitle.textContent = view === 'favorites' ? 'Favorites' : 'Clips';
    renderLibrary();
    E.libScroller.scrollTop = S.scroll[view] || 0;
  }
  if (view === 'settings') renderSettings();
  window.__socialOnView?.(view);
}
function back() {
  const id = S.current;
  show(S.listView);
  cardCache.get(id)?.el.focus({ preventScroll: true });
}
for (const b of $$('.nav-item')) b.addEventListener('click', () => {
  if (b.dataset.nav === 'squads') window.__socialOpenHome?.();
  navigateTo(b.dataset.nav);
});
function navigateTo(view) {
  if (S.view === 'settings' && view !== 'settings' && dirty()) {
    const dup = dupKeys(SET.draft?.hotkeys ?? []).size > 0;
    const m = openModal({
      title: 'Unsaved settings',
      body: `<p>${dup ? 'Two hotkeys use the same keys. Fix them or discard your changes before leaving.' : 'Save your settings changes before leaving?'}</p>`,
      actions: dup
        ? [{ label: 'Discard changes', danger: true, run: () => { SET.draft = structuredClone(SET.base); SET.errors = []; m.close(); show(view); } },
           { label: 'Keep editing', kind: 'primary' }]
        : [{ label: 'Discard', run: () => { SET.draft = structuredClone(SET.base); SET.errors = []; m.close(); show(view); } },
           { label: 'Save changes', kind: 'primary', run: async () => { m.close(); if (await saveSettings()) show(view); } }],
    });
    return;
  }
  show(view);
}

/* ---------- library ---------- */
const cardCache = new Map(); // id -> { sig, el }
const hover = { card: null, timer: 0, video: null };

function visibleClips() {
  const q = S.query.trim().toLowerCase();
  let list = S.clips;
  if (S.listView === 'favorites') list = list.filter(c => c.favorite);
  if (q) list = list.filter(c => c.title.toLowerCase().includes(q) || c.game?.toLowerCase().includes(q));
  return list.slice().sort(SORTS[S.sort][1]);
}
function renderLibrary() {
  E.countAll.textContent = S.loaded ? S.clips.length || '' : '';
  E.countFav.textContent = S.loaded ? S.clips.filter(c => c.favorite).length || '' : '';
  if (!S.loaded) return;
  const list = visibleClips(), ids = new Set(S.clips.map(c => c.id));
  for (const id of cardCache.keys()) if (!ids.has(id)) cardCache.delete(id);
  syncChildren(E.grid, list.map(cardFor));
  if (hover.card && !hover.card.isConnected) stopHover();
  if (S.jobs.size) for (const el of E.grid.children) renderCardJob(el);
  E.libCount.textContent = list.length || '';
  renderEmpty(list);
}
/* Reorders/replaces children without touching unchanged nodes (keeps focus, loaded images, playing preview). */
function syncChildren(parent, els) {
  const keep = new Set(els);
  for (const ch of [...parent.children]) if (!keep.has(ch)) ch.remove();
  els.forEach((el, i) => { if (parent.children[i] !== el) parent.insertBefore(el, parent.children[i] ?? null); });
}
function cardFor(c) {
  const sig = JSON.stringify(c);
  let entry = cardCache.get(c.id);
  if (!entry || entry.sig !== sig) cardCache.set(c.id, entry = { sig, el: buildCard(c) });
  return entry.el;
}
const SOURCE = { recorded: 'Recorded', imported: 'Imported', medal: 'Medal' };
function buildCard(c) {
  const meta = [c.game, fmtDate(c.created), c.duration ? fmtDur(c.duration) : '', fmtSize(c.size)].filter(Boolean).join(' · ');
  const el = h(`<article class="card" tabindex="0" data-id="${esc(c.id)}">
    <div class="thumb">
      ${c.thumb ? `<img src="${esc(c.thumb)}" alt="" loading="lazy" decoding="async" draggable="false">` : `<div class="ph">${icon('film')}</div>`}
      ${c.height ? `<span class="badge res">${c.height}p</span>` : ''}
      <button class="star${c.favorite ? ' on' : ''}" aria-label="${c.favorite ? 'Unfavorite' : 'Favorite'}" title="${c.favorite ? 'Unfavorite' : 'Favorite'}">${icon('star')}</button>
      ${c.duration ? `<span class="badge dur">${fmtDur(c.duration)}</span>` : ''}
    </div>
    <div class="card-body">
      <div class="card-title"><span title="${esc(c.title)}">${esc(c.title)}</span>${c.source !== 'recorded' ? `<span class="chip">${SOURCE[c.source] ?? 'Imported'}</span>` : ''}</div>
      <div class="card-meta">${esc(meta)}</div>
    </div>
  </article>`);
  const img = $('img', el);
  if (img) {
    img.addEventListener('load', () => img.classList.add('ok'), { once: true });
    img.addEventListener('error', () => img.replaceWith(h(`<div class="ph">${icon('film')}</div>`)), { once: true });
  }
  return el;
}
function renderEmpty(list) {
  let html = '';
  if (!S.clips.length) {
    const hk = S.state?.settings.hotkeys?.length ? S.state.settings.hotkeys : [{ key: 'F8', seconds: 30, quality: '720p' }], [a, b] = hk;
    html = `<div class="empty-mark">${LOGO}</div><h2>No clips yet</h2>
      <p>LiteClip keeps your recent gameplay in memory. Press ${hotkeyHtml(a.key)} to save the last ${a.seconds} seconds in ${esc(resText(a.quality))}${b
        ? `, or ${hotkeyHtml(b.key)} for ${b.seconds !== a.seconds ? `${b.seconds} seconds in ` : ''}${esc(resText(b.quality))}` : ''}.${hk.length > 2 ? ` See all ${hk.length} hotkeys in Settings.` : ''}</p>
      <div class="empty-actions"><button class="btn btn-primary" data-act="add">${icon('plus')}Add videos…</button><button class="btn" data-act="medal">${icon('award')}Import from Medal…</button></div>`;
  } else if (!list.length && S.query.trim()) {
    html = `<div class="empty-mark">${icon('search')}</div><h2>No matches</h2><p>No clips match “${esc(S.query.trim())}”.</p>
      <div class="empty-actions"><button class="btn" data-act="clear">Clear search</button></div>`;
  } else if (!list.length) {
    html = `<div class="empty-mark">${icon('star')}</div><h2>No favorites yet</h2><p>Star a clip to keep it here. Favorites are never deleted to free up space.</p>`;
  }
  E.empty.hidden = !html;
  E.grid.hidden = !!html;
  if (html) E.empty.innerHTML = html;
}
E.empty.addEventListener('click', e => {
  const act = e.target.closest('[data-act]')?.dataset.act;
  if (act === 'add') addVideos();
  else if (act === 'medal') medalDialog();
  else if (act === 'clear') setQuery('');
});

/* hover preview: one muted looping <video> at a time */
function startHover(card) {
  stopHover();
  const c0 = byId(card.dataset.id);
  if (c0 && busyClip(c0.id)) return;
  hover.card = card;
  hover.timer = setTimeout(() => {
    const c = byId(card.dataset.id);
    if (!c?.url || !card.isConnected || busyClip(c.id)) return;
    const v = document.createElement('video');
    Object.assign(v, { muted: true, loop: true, playsInline: true, preload: 'auto', src: c.url });
    v.addEventListener('playing', () => v.classList.add('on'), { once: true });
    $('.thumb', card).firstElementChild.after(v);
    v.play().catch(() => {});
    hover.video = v;
  }, 350);
}
function stopHover() {
  clearTimeout(hover.timer);
  const v = hover.video;
  if (v) { v.pause(); v.removeAttribute('src'); v.load(); v.remove(); }
  hover.card = hover.video = null;
}
E.grid.addEventListener('pointerover', e => {
  const card = e.target.closest('.card');
  if (!card) stopHover();
  else if (card !== hover.card) startHover(card);
});
E.grid.addEventListener('pointerleave', stopHover);
E.grid.addEventListener('click', e => {
  const c = byId(e.target.closest('.card')?.dataset.id);
  if (!c) return;
  if (e.target.closest('.star')) setFavorite(c, !c.favorite);
  else openClip(c.id);
});
E.grid.addEventListener('contextmenu', e => {
  const c = byId(e.target.closest('.card')?.dataset.id);
  if (!c) return;
  e.preventDefault();
  clipMenu(c, { x: e.clientX, y: e.clientY });
});
E.grid.addEventListener('keydown', e => {
  const card = e.target.closest('.card');
  const c = card === e.target && byId(card.dataset.id);
  if (!c) return;
  if (e.key === 'Enter') openClip(c.id);
  else if (e.key === 'F2') renameDialog(c);
  else if (e.key === 'Delete') deleteClip(c);
  else if (e.key === 'ContextMenu' || (e.shiftKey && e.key === 'F10')) {
    const r = card.getBoundingClientRect();
    clipMenu(c, { x: r.left + 24, y: r.top + 24 });
  } else return;
  e.preventDefault();
});
E.libScroller.addEventListener('scroll', () => closeMenu(), { passive: true });

function clipMenu(c, at) {
  const busy = busyClip(c.id);
  openMenu([
    { label: 'Open', icon: 'open', run: () => openClip(c.id) },
    { label: 'Rename', icon: 'pencil', hint: 'F2', disabled: busy, run: () => renameDialog(c) },
    { label: c.favorite ? 'Unfavorite' : 'Favorite', icon: 'star', run: () => setFavorite(c, !c.favorite) },
    '-',
    { label: 'Share to Chat / Server', icon: 'users', disabled: !!jobFor('squadUpload', c.id), run: () => window.__socialPostClip?.(c) },
    { label: 'Copy for Discord', icon: 'chat', disabled: !!jobFor('discord', c.id), run: () => copyForDiscord(c) },
    { label: 'Get link', icon: 'link', disabled: !!jobFor('link', c.id), run: () => quickLink(c) },
    { label: 'Show in folder', icon: 'folder', run: () => showInFolder(c) },
    '-',
    { label: 'Delete', icon: 'trash', hint: 'Del', danger: true, disabled: busy, run: () => deleteClip(c) },
  ], { at });
}

/* search, sort, import */
function setQuery(q) {
  E.search.value = S.query = q;
  renderLibrary();
  E.libScroller.scrollTop = 0;
}
E.search.addEventListener('input', () => setQuery(E.search.value));
E.searchClear.addEventListener('click', e => { e.preventDefault(); setQuery(''); E.search.focus(); });
dropdown(E.sortBtn, Object.entries(SORTS).map(([k, [label]]) => [k, label]), () => S.sort, k => {
  S.sort = k;
  store.set('sort', k);
  renderSortLabel();
  renderLibrary();
}, 'right');
const renderSortLabel = () => { $('span', E.sortBtn).textContent = SORTS[S.sort][0]; };
E.importBtn.addEventListener('click', () => {
  if (menu?.anchor === E.importBtn) return closeMenu();
  openMenu([
    { label: 'Add videos…', icon: 'plus', run: addVideos },
    { label: 'Import from Medal…', icon: 'award', run: medalDialog },
  ], { anchor: E.importBtn, align: 'right' });
});

/* ---------- clip actions (shared by cards, menu and clip view) ---------- */
async function setFavorite(c, favorite) {
  upsert({ ...c, favorite });
  try { upsert(await call('setFavorite', { id: c.id, favorite })); }
  catch (e) { upsert({ ...(byId(c.id) ?? c), favorite: !favorite }); toast(e.message, 'error'); }
}
async function copyForDiscord(c) {
  try {
    await flushAudioMix();
    const args = { id: c.id };
    if (S.view === 'clip' && S.current === c.id && !isWhole()) {
      args.start = r3(CV.trim.start);
      args.end = r3(CV.trim.end);
    }
    const r = await runJob('discord', c.id, 'copyForDiscord', args);
    if (S.view === 'clip' && S.current === c.id) {
      CV.discord = r?.sizeMB;
      clearTimeout(CV.discordTimer);
      CV.discordTimer = setTimeout(() => { CV.discord = null; if (S.view === 'clip') renderClip(); }, 12000);
      renderClip();
    } else toast('Copied! Paste it in Discord with Ctrl+V', 'success');
  } catch (e) { toast(e.message, 'error'); }
}
async function getLink(c, expiry) {
  try {
    await flushAudioMix();
    const args = { id: c.id, expiry };
    const trimmed = S.view === 'clip' && S.current === c.id && !isWhole();
    if (trimmed) {
      args.start = r3(CV.trim.start);
      args.end = r3(CV.trim.end);
    }
    const r = await runJob('link', c.id, 'getLink', args);
    const cur = byId(c.id) ?? c, hours = { '24h': 24, '72h': 72 }[expiry];
    const exp = r?.expires !== undefined ? r.expires : (hours ? Date.now() + hours * 3600e3 : null);
    if (!trimmed && cur.link?.url !== r.url) upsert({ ...cur, link: { url: r.url, expires: exp } });
    toast('Link copied to clipboard', 'success');
  } catch (e) { toast(e.message, 'error'); }
}
function quickLink(c) {
  const link = activeLink(c);
  if (link) copyText(link.url, 'Link copied to clipboard');
  else getLink(c, S.state?.settings.linkExpiry ?? '24h');
}
async function copyText(text, done) {
  try { await call('copyText', { text }); toast(done, 'success'); }
  catch (e) { toast(e.message, 'error'); }
}
const showInFolder = c => call('showInFolder', { id: c.id }).catch(e => toast(e.message, 'error'));
async function deleteClip(c) {
  const ok = await confirmDialog({ title: 'Delete this clip?', text: `“${c.title}” will be moved to the Recycle Bin.`, confirm: 'Delete', danger: true });
  if (!ok) return;
  try {
    await call('deleteClip', { id: c.id });
    if (S.current === c.id) CV.skipAutoTrim = true;
    removeClip(c.id);
    toast('Moved to the Recycle Bin', 'success');
  }
  catch (e) { toast(e.message, 'error'); }
}
function renameDialog(c) {
  const m = openModal({
    title: 'Rename clip',
    body: `<input class="field" value="${esc(c.title)}" spellcheck="false" autocomplete="off" autofocus><p class="field-error" hidden></p>`,
    actions: [{ label: 'Cancel' }, { label: 'Save', kind: 'primary', run: save }],
  });
  const input = $('input', m.el), err = $('.field-error', m.el);
  input.select();
  input.addEventListener('keydown', e => { if (e.key === 'Enter') save(); });
  input.addEventListener('input', () => { err.hidden = true; });
  async function save() {
    const title = input.value.trim();
    if (title === c.title) return m.close();
    if (!title) { err.textContent = "The name can't be empty"; err.hidden = false; return; }
    m.busy = true;
    try { upsert(await call('rename', { id: c.id, title }), c.id); m.close(); }
    catch (e) { err.textContent = e.message; err.hidden = false; input.focus(); }
    finally { m.busy = false; }
  }
}
async function addVideos() {
  if (jobFor('import', null)) return;
  try {
    // text stays empty until progress arrives, so nothing shows while the file picker is open
    const r = await runJob('import', null, 'addVideos', {}, { text: '' });
    if (r?.added) { toast(`Added ${plural(r.added, 'video')}`, 'success'); loadClips(); }
  } catch (e) { toast(e.message, 'error'); }
}
const VIDEO_RE = /\.(mp4|m4v|mkv|mov|webm|avi|wmv|flv|ts|mts|m2ts)$/i;
async function importDropped(files) {
  const n = [...files].filter(f => VIDEO_RE.test(f.name)).length;
  if (!n) return toast('Only video files can be added', 'error');
  if (jobFor('import', null)) return toast('Wait for the current import to finish', 'error');
  try {
    const r = await runJob('import', null, 'importDropped', {}, { files, text: `Adding ${plural(n, 'video')}…` });
    if (r?.added) { toast(`Added ${plural(r.added, 'video')}`, 'success'); loadClips(); }
    else toast('No videos were added');
  } catch (e) { toast(e.message, 'error'); }
}

/* ---------- clip view ---------- */
const video = E.video;
const r3 = v => Math.round(v * 1000) / 1000;
const CV = {
  url: null, trim: null, trimD: 0, drag: null, editing: false, titleBusy: false, titleErr: false, discord: null, discordTimer: 0,
  expiry: '24h', idleTimer: 0, raf: 0, wasPlaying: false, skipAutoTrim: false, copyingId: null, reopenAfterTrim: null,
  vol: 1, muted: false,
  tl: null, tlSeq: 0, strip: null, tlSig: '', audioDomSig: '',
  discordCollapsed: false, discordPreMute: null,
  mix: new Map(), // trackIndex -> { muted, volume }
};
const AUDIO = {
  ctx: null, noWebAudio: false, videoSrc: null, videoGain: null,
  stems: [], // [{ index, el, src, gain, ready }]
  active: false, saveTimer: 0, dirtySave: null,
};

function releaseClipMedia() {
  stopHover();
  destroyStems();
  video.pause();
  video.removeAttribute('src');
  video.load();
  CV.url = null;
}

function openClip(id) {
  const c = byId(id);
  if (!c) return;
  if (jobFor('trim', id)) {
    CV.reopenAfterTrim = id;
    toast('Saving trim… opening as soon as it finishes', 'info');
    return;
  }
  CV.reopenAfterTrim = null;
  if (S.view === 'clip' && S.current && S.current !== id) {
    leaveClip(false);
  } else if (S.view === 'clip') {
    endTitleEdit();
    flushAudioMix();
    destroyStems();
  } else {
    show('clip');
  }
  S.current = id;
  CV.url = undefined;
  CV.discord = null;
  CV.skipAutoTrim = false;
  CV.expiry = S.state?.settings.linkExpiry ?? '24h';
  resetEditor();
  loadTimeline(c);
  renderClip();
  E.clipScroll.scrollTop = 0;
  E.player.focus({ preventScroll: true });
}
function leaveClip(fromWindowClose = false) {
  endTitleEdit();
  const mixSnapshot = serializeMix();
  const flushP = flushAudioMix();
  const c = current(), tr = CV.trim;
  const shouldTrim = !!(c && tr && !isWhole() && !CV.skipAutoTrim && !jobFor('trim', c.id));
  const trimArgs = shouldTrim ? { id: c.id, start: r3(tr.start), end: r3(tr.end), mix: mixSnapshot } : null;
  CV.skipAutoTrim = false;

  resetEditor();
  if (document.fullscreenElement) document.exitFullscreen();
  releaseClipMedia();
  cancelAnimationFrame(CV.raf);
  document.title = 'LiteClip';

  if (trimArgs) {
    if (fromWindowClose) call('trim', { ...trimArgs, mode: 'replace' }).catch(() => {});
    else autoTrimClip(trimArgs.id, trimArgs.start, trimArgs.end, trimArgs.mix, flushP);
  }
}
window.__onWindowClosing = () => {
  if (S.view === 'clip') leaveClip(true);
  else if (S.view === 'settings' && dirty() && !SET.saving && !dupKeys(SET.draft?.hotkeys ?? []).size) {
    // Auto-save non-destructive settings changes (like clip length) if the user closes the window directly.
    const used = S.state?.storage?.usedBytes ?? 0, newCap = Number(SET.draft.maxStorageGB) * 1073741824;
    if (!(Number(SET.draft.maxStorageGB) < Number(SET.base.maxStorageGB) && used > newCap)) {
      call('saveSettings', { settings: SET.draft }).catch(() => {});
    }
  }
  setTimeout(() => { call('windowClosingAck').catch(() => {}); }, 30);
};

async function autoTrimClip(id, start, end, mix, flushP) {
  try {
    await flushP;
    // Brief settle so Edge WebView2 releases the Windows .mp4 file handle before FFmpeg replaces it.
    await new Promise(r => setTimeout(r, 80));
    const res = await runJob('trim', id, 'trim', { id, start, end, mix, mode: 'replace' }, { text: 'Saving trim…' });
    upsert(res, id);
    toast('Trim saved', 'success');
    if (CV.reopenAfterTrim === id || (S.view === 'clip' && S.current === res.id)) {
      CV.reopenAfterTrim = null;
      openClip(res.id);
    }
  } catch (e) {
    if (CV.reopenAfterTrim === id) CV.reopenAfterTrim = null;
    toast('Trim failed: ' + e.message, 'error');
  }
}

function renderClip() {
  const c = byId(S.current);
  if (!c) return;
  if (!CV.editing) E.clipTitle.textContent = c.title;
  document.title = `${c.title} – LiteClip`;
  if (c.url !== CV.url) loadPlayer(c, CV.url !== undefined);
  video.poster = c.thumb || '';
  E.player.style.setProperty('--poster', c.thumb ? `url("${c.thumb}")` : 'none');
  renderTimeline();
  renderAudioLanes();
  applyAudio();

  E.actFav.classList.toggle('on', c.favorite);
  E.actFavText.textContent = c.favorite ? 'Favorited' : 'Favorite';
  E.discordNote.hidden = CV.discord === null;
  if (CV.discord !== null) {
    E.discordNote.innerHTML = `${icon('check')}<span>Copied! Paste it in Discord with Ctrl+V${CV.discord ? `<small>${esc(CV.discord)} MB file on your clipboard</small>` : ''}</span>`;
  }

  const link = activeLink(c);
  E.linkBox.hidden = !link;
  if (link) {
    E.linkInput.value = link.url;
    E.linkExp.textContent = link.expires ? `Expires ${dfLong.format(link.expires)}` : 'Never expires';
  }
  E.getLinkText.textContent = link ? 'New link' : 'Get link';
  setDropLabel(E.expiryBtn, EXPIRY, CV.expiry);

  E.details.innerHTML = [
    ['Date', dfLong.format(c.created)],
    ['Length', c.duration ? fmtDur(c.duration) : 'Unknown'],
    ['Resolution', c.height ? `${c.width} × ${c.height}` : 'Unknown'],
    ['Size', fmtSize(c.size)],
    ['Source', (SOURCE[c.source] ?? c.source) + (c.game ? ` · ${c.game}` : '')],
  ].map(([k, v]) => `<div><dt>${k}</dt><dd>${esc(v)}</dd></div>`).join('');
  renderClipJobs();
}
function renderClipJobs() {
  const id = S.current, d = jobFor('discord', id), l = jobFor('link', id), t = jobFor('trim', id), u = jobFor('squadUpload', id), busy = busyClip(id);
  const copying = !!t && CV.copyingId === id;
  E.actPostSquad.disabled = !!u;
  E.squadUploadJob.hidden = !u;
  if (u) setProgress(E.squadUploadJob, u);
  E.actDiscord.disabled = !!d;
  E.discordJob.hidden = !d;
  if (d) setProgress(E.discordJob, d);
  E.getLinkBtn.disabled = E.expiryBtn.disabled = !!l;
  E.linkJob.hidden = !l;
  if (l) setProgress(E.linkJob, l);
  E.saveCopyJob.hidden = !copying;
  if (copying) setProgress(E.saveCopyJob, t);
  E.trimStatus.hidden = !t || copying;
  if (t && !copying) setProgress(E.trimStatus, t);
  E.actDelete.disabled = E.renameBtn.disabled = busy;
  renderTrim();
}

/* player */
const dur = () => (Number.isFinite(video.duration) && video.duration > 0 ? video.duration : byId(S.current)?.duration || 0);
const playable = () => !!video.getAttribute('src') && !E.player.classList.contains('failed');
function loadPlayer(c, resume) {
  const at = resume ? video.currentTime : 0, play = resume ? !video.paused : true;
  CV.url = c.url;
  E.player.classList.remove('playing', 'failed', 'novideo', 'idle');
  if (c.url) {
    video.src = c.url;
    video.currentTime = at;
    if (play) video.play().catch(() => {});
  } else {
    video.removeAttribute('src');
    video.load();
    E.player.classList.add('novideo');
    setPlayerMsg('No video in preview mode', 'Clips play when this window is opened from LiteClip.');
  }
  updateBars();
}
function setPlayerMsg(title, text) {
  E.playerMsgTitle.textContent = title;
  E.playerMsgText.textContent = text;
  E.playerMsgText.onclick = null;
  E.playerMsgText.style.cursor = '';
}
function togglePlay() {
  if (!playable()) return;
  if (!video.paused) return video.pause();
  const tr = activeSel();
  if (tr && (video.currentTime < tr.start || video.currentTime >= tr.end - 0.05)) video.currentTime = tr.start;
  resumeAudioCtx();
  video.play().catch(() => {});
}
function seek(t) {
  if (!playable()) return;
  video.currentTime = clamp(t, 0, dur());
  syncStems(true);
  updateBars();
}
const seekBy = d => seek(video.currentTime + d);
function setMasterVolume(vol, muted) {
  CV.vol = clamp(vol, 0, 1);
  CV.muted = !!muted;
  store.set('vol', CV.vol);
  store.set('muted', CV.muted ? 1 : 0);
  setVolumeUi();
  applyAudio();
}
function toggleMute() {
  if (CV.muted || !CV.vol) setMasterVolume(CV.vol || 0.6, false);
  else setMasterVolume(CV.vol, true);
}
const toggleFs = () => (document.fullscreenElement ? document.exitFullscreen() : E.player.requestFullscreen().catch(() => {}));
function tick() {
  const tr = activeSel();
  if (tr && !CV.drag && (video.currentTime >= tr.end || video.currentTime < tr.start - 0.25)) {
    video.currentTime = tr.start;
    syncStems(true);
  } else if (AUDIO.active) {
    syncStems(false);
  }
  updateBars();
  if (!video.paused) CV.raf = requestAnimationFrame(tick);
}
function updateBars() {
  const d = dur(), t = video.currentTime, p = d ? clamp(t / d, 0, 1) * 100 : 0;
  E.scrubFill.style.width = E.scrubKnob.style.left = `${p}%`;
  let buffered = 0;
  for (let i = 0; i < video.buffered.length; i++) if (video.buffered.start(i) <= t + 0.5) buffered = video.buffered.end(i);
  E.scrubBuf.style.width = `${d ? clamp(buffered / d, 0, 1) * 100 : 0}%`;
  E.time.textContent = `${fmtTime(t)} / ${fmtDur(d)}`;
  E.tlHead.style.left = `${p}%`;
}
function setPlayIcon() {
  E.playBtn.innerHTML = icon(video.paused ? 'play' : 'pause');
  E.playBtn.setAttribute('aria-label', video.paused ? 'Play (Space)' : 'Pause (Space)');
}
function setVolumeUi() {
  const v = CV.muted ? 0 : CV.vol;
  E.muteBtn.innerHTML = icon(v === 0 ? 'mute' : v < 0.5 ? 'volLow' : 'vol');
  E.volume.value = v;
  E.volume.style.setProperty('--p', `${v * 100}%`);
}
function poke() {
  E.player.classList.remove('idle');
  clearTimeout(CV.idleTimer);
  CV.idleTimer = setTimeout(() => { if (!video.paused) E.player.classList.add('idle'); }, 2200);
}
video.addEventListener('play', () => {
  E.player.classList.add('playing');
  setPlayIcon();
  resumeAudioCtx();
  syncStems(true);
  cancelAnimationFrame(CV.raf);
  CV.raf = requestAnimationFrame(tick);
  poke();
});
video.addEventListener('pause', () => { E.player.classList.remove('playing', 'idle'); setPlayIcon(); syncStems(false); updateBars(); });
video.addEventListener('waiting', () => { for (const s of AUDIO.stems) s.el.pause(); });
video.addEventListener('playing', () => syncStems(true));
video.addEventListener('seeked', () => syncStems(true));
video.addEventListener('ended', () => {
  const tr = activeSel();
  if (tr) { video.currentTime = tr.start; syncStems(true); video.play().catch(() => {}); }
  else { for (const s of AUDIO.stems) s.el.pause(); }
});
video.addEventListener('loadedmetadata', applyAudio);
video.addEventListener('durationchange', () => { if (S.view === 'clip') renderTimeline(); });
// LiteClip records HEVC; some PCs need Microsoft's free HEVC codec from the Store to play it.
const hevcOk = !!video.canPlayType('video/mp4; codecs="hvc1.1.6.L120.90"');
const HEVC_STORE = 'ms-windows-store://pdp/?ProductId=9N4WGH0Z6VHQ';
video.addEventListener('error', () => {
  if (!video.getAttribute('src')) return;
  E.player.classList.add('failed');
  if (video.error?.code === 4 && !hevcOk) {
    setPlayerMsg("Windows can't play this video yet", 'Click here to get the free HEVC Video Extensions from the Microsoft Store, then open the clip again.');
    E.playerMsgText.onclick = () => call('openUrl', { url: HEVC_STORE }).catch(() => {});
    E.playerMsgText.style.cursor = 'pointer';
  } else setPlayerMsg("This clip can't be played", 'The file may have been moved, renamed or deleted.');
});
for (const ev of ['timeupdate', 'progress', 'durationchange', 'seeked', 'loadedmetadata']) video.addEventListener(ev, updateBars);
video.addEventListener('click', togglePlay);
video.addEventListener('dblclick', toggleFs);
E.bigPlay.addEventListener('click', togglePlay);
E.playBtn.addEventListener('click', togglePlay);
E.muteBtn.addEventListener('click', toggleMute);
E.fsBtn.addEventListener('click', toggleFs);
E.volume.addEventListener('input', () => setMasterVolume(+E.volume.value, !+E.volume.value));
E.player.addEventListener('pointermove', poke);
E.player.addEventListener('pointerleave', () => { if (!video.paused) E.player.classList.add('idle'); });
document.addEventListener('fullscreenchange', () => {
  E.fsBtn.innerHTML = icon(document.fullscreenElement ? 'shrink' : 'expand');
});

const timeAt = (el, x) => { const r = el.getBoundingClientRect(); return clamp((x - r.left) / r.width, 0, 1) * dur(); };
E.scrub.addEventListener('pointerdown', e => {
  if (!playable() || !dur()) return;
  E.scrub.setPointerCapture(e.pointerId);
  E.scrub.classList.add('drag');
  CV.wasPlaying = !video.paused;
  video.pause();
  seek(timeAt(E.scrub, e.clientX));
});
E.scrub.addEventListener('pointermove', e => {
  const r = E.scrub.getBoundingClientRect(), t = timeAt(E.scrub, e.clientX);
  E.scrubTip.textContent = fmtTime(t);
  E.scrubTip.style.left = `${clamp(e.clientX - r.left, 22, r.width - 22)}px`;
  if (E.scrub.classList.contains('drag')) seek(t);
});
E.scrub.addEventListener('lostpointercapture', () => {
  E.scrub.classList.remove('drag');
  if (CV.wasPlaying) video.play().catch(() => {});
});

/* inline title editing */
function startTitleEdit() {
  const c = byId(S.current);
  if (!c || CV.editing || busyClip(c.id)) return;
  CV.editing = true;
  E.clipTitleInput.value = c.title;
  E.clipTitle.hidden = E.renameBtn.hidden = true;
  E.clipTitleInput.hidden = false;
  E.clipTitleInput.focus();
  E.clipTitleInput.select();
}
function endTitleEdit() {
  if (!CV.editing) return;
  CV.editing = CV.titleErr = false;
  E.clipTitle.hidden = E.renameBtn.hidden = false;
  E.clipTitleInput.hidden = E.titleError.hidden = true;
  const c = byId(S.current);
  if (c) E.clipTitle.textContent = c.title;
}
function titleError(msg) {
  CV.titleErr = true;
  E.titleError.textContent = msg;
  E.titleError.hidden = false;
}
async function commitTitle() {
  if (CV.titleBusy || !CV.editing) return;
  const c = byId(S.current), title = E.clipTitleInput.value.trim();
  if (!c || title === c.title) return endTitleEdit();
  if (!title) return titleError("The name can't be empty");
  CV.titleBusy = E.clipTitleInput.readOnly = true;
  // Release the <video> file handle briefly so Windows allows renaming the open clip cleanly.
  const at = video.currentTime, wasPlaying = !video.paused;
  video.pause();
  video.removeAttribute('src');
  video.load();
  CV.url = null;
  try {
    const r = await call('rename', { id: c.id, title });
    endTitleEdit();
    upsert(r, c.id);
    if (S.view === 'clip' && S.current === r.id) {
      video.currentTime = at;
      if (wasPlaying) video.play().catch(() => {});
    }
  } catch (e) {
    titleError(e.message);
    if (S.view === 'clip' && S.current === c.id) {
      loadPlayer(c, true);
      video.currentTime = at;
      if (wasPlaying) video.play().catch(() => {});
    }
  }
  finally { CV.titleBusy = E.clipTitleInput.readOnly = false; }
}
E.clipTitle.addEventListener('click', startTitleEdit);
E.renameBtn.addEventListener('click', startTitleEdit);
E.clipTitleInput.addEventListener('keydown', e => {
  if (e.key === 'Enter') commitTitle();
  else if (e.key === 'Escape') { e.stopPropagation(); endTitleEdit(); E.player.focus({ preventScroll: true }); }
});
E.clipTitleInput.addEventListener('input', () => { CV.titleErr = false; E.titleError.hidden = true; });
E.clipTitleInput.addEventListener('blur', () => {
  if (CV.titleBusy || !CV.editing) return;
  CV.titleErr ? endTitleEdit() : commitTitle();
});

/* editor: multi-track timeline (ruler, filmstrip, stacked audio tracks, trim handles, playhead) */
const RULER_STEPS = [[1, 5], [2, 4], [5, 5], [10, 5], [15, 3], [30, 3], [60, 4], [120, 4], [300, 5], [600, 5], [900, 3], [1800, 3], [3600, 4]];
const LANE_META = {
  game: ['Game', 'game'],
  discord: ['Discord', 'discord'],
  'discord-user': [null, 'user'],
  mic: ['Mic', 'mic'],
};
const DISCORD_USER_COLORS = ['#7c86ff', '#a78bfa', '#60b8fa', '#e879f9', '#38bdf8', '#c084fc'];
const discordUserName = t => (t.user || String(t.name || '').replace(/^discord:\s*/i, '').trim() || `User ${t.index}`);
const laneLabel = (t, i, total) => (t.kind === 'discord-user' ? discordUserName(t)
  : LANE_META[t.kind]?.[0] ?? (total === 1 && (!t.name || t.name === 'Track 1') ? 'Audio' : (t.name || `Track ${i + 1}`)));
const laneIcon = t => LANE_META[t.kind]?.[1] ?? 'vol';
const isWhole = () => !CV.trim || (CV.trim.start < 0.05 && CV.trim.end > dur() - 0.05);
const activeSel = () => (isWhole() ? null : CV.trim); // playback loops inside a selection narrower than the clip
const fmtLen = s => (s < 60 ? `${s.toFixed(1)} s` : fmtPrecise(s));

function editableLanes() {
  const tracks = CV.tl?.tracks;
  if (!tracks?.length) return { lanes: [], mixIdx: -1 };
  const norm = tracks.map((t, i) => ({ ...t, index: t.index ?? i }));
  const mixIdx = norm.findIndex(t => t.kind === 'mix');
  const nonMix = norm.filter((_, i) => i !== mixIdx);
  if (mixIdx >= 0 && nonMix.length >= 2) return { lanes: nonMix, mixIdx: norm[mixIdx].index };
  return { lanes: norm, mixIdx: -1 };
}
function mixOf(idx) {
  return CV.mix.get(idx) ?? { muted: false, volume: 1 };
}
function isDefaultMix() {
  const { lanes } = editableLanes();
  return lanes.every(t => { const m = mixOf(t.index); return !m.muted && Math.abs(m.volume - 1) < 0.005; });
}
function initMix(c) {
  CV.mix.clear();
  const { lanes } = editableLanes();
  const saved = Array.isArray(c?.mix) && c.mix.length ? c.mix : null;
  const legacy = !saved && c?.audio > 0 && lanes.some(t => t.index === c.audio) ? c.audio : -1;
  for (const t of lanes) {
    if (saved) {
      const s = saved.find(x => x.track === t.index);
      CV.mix.set(t.index, s ? { muted: !!s.muted, volume: clamp(+s.volume || 0, 0, 2) } : { muted: false, volume: 1 });
    } else if (legacy >= 0) {
      CV.mix.set(t.index, { muted: t.index !== legacy, volume: 1 });
    } else {
      CV.mix.set(t.index, { muted: false, volume: 1 });
    }
  }
}

function resetEditor() {
  destroyStems();
  CV.trim = CV.drag = CV.tl = CV.strip = null;
  CV.trimD = 0;
  CV.tlSig = CV.audioDomSig = '';
  CV.discordCollapsed = false;
  CV.discordPreMute = null;
  CV.mix.clear();
  CV.tlSeq++;
}
async function loadTimeline(c) {
  const n = CV.tlSeq;
  let tl;
  try { tl = await call('getTimeline', { id: c.id }); }
  catch { tl = null; }
  if (n !== CV.tlSeq) return;
  CV.tl = { strip: tl?.strip || null, frames: tl?.frames | 0, tracks: tl?.tracks ?? [] };
  CV.strip = CV.tl.strip && CV.tl.frames ? null : '';
  if (CV.strip === null) {
    const img = new Image();
    img.onload = () => { if (n === CV.tlSeq) { CV.strip = CV.tl.strip; renderTimeline(); } };
    img.onerror = () => { if (n === CV.tlSeq) { CV.strip = ''; renderTimeline(); } };
    img.src = CV.tl.strip;
  }
  initMix(byId(c.id) ?? c);
  loadStems();
  renderTimeline();
  renderAudioLanes();
  applyAudio();
}
function renderTimeline() {
  const c = current(), w = E.tlIn.clientWidth, d = dur();
  if (!c || !w) return;
  syncTrim(d);
  const sig = [w, d, CV.tlSeq, !!CV.tl, CV.strip === null ? 'loading' : CV.strip ? 'strip' : c.thumb].join('|');
  if (sig !== CV.tlSig) {
    CV.tlSig = sig;
    renderRuler(w, d);
    renderStrip(w, c);
  }
  renderTrim();
}
function renderRuler(w, d) {
  if (!d) return E.tlRuler.replaceChildren();
  const [step, sub] = RULER_STEPS.find(([s]) => s / d * w >= 64) ?? RULER_STEPS.at(-1);
  const showMinor = step / sub / d * w >= 6, x = t => Math.round(t / d * w) + 0.5;
  let ticks = '', labels = '';
  for (let i = 0; i / sub * step <= d + 1e-6; i++) {
    const t = i / sub * step;
    if (i % sub === 0) {
      ticks += `M${x(t)} 0V7`;
      labels += `<span style="left:${(t / d * 100).toFixed(3)}%">${fmtTime(t)}</span>`;
    } else if (showMinor) ticks += `M${x(t)} 3.5V7`;
  }
  E.tlRuler.innerHTML = `${labels}<svg class="tl-ticks" viewBox="0 0 ${w} 7" aria-hidden="true"><path d="${ticks}"/></svg>`;
}
/* frames tiled at their own 16:9 shape (not stretched), each tile showing the frame nearest its time */
function renderStrip(w, c) {
  const el = E.tlStrip, frames = CV.strip && CV.tl ? CV.tl.frames : 0, src = CV.strip || (CV.strip === '' ? c.thumb : null);
  el.classList.toggle('loading', CV.strip === null);
  if (!src) return el.replaceChildren();
  const ht = el.clientHeight, tw = ht * 16 / 9, n = Math.ceil(w / tw);
  el.style.setProperty('--img', `url("${src}")`);
  el.style.setProperty('--tw', `${tw}px`);
  el.style.setProperty('--bs', frames ? `${frames * tw}px ${ht}px` : 'cover');
  let html = '';
  for (let i = 0; i < n; i++) {
    const k = clamp(Math.floor((i + 0.5) * tw / w * frames), 0, frames - 1);
    html += `<i style="left:${(i * tw).toFixed(1)}px${frames ? `;background-position:${(-k * tw).toFixed(1)}px 0` : ''}"></i>`;
  }
  el.innerHTML = html;
}

/* stacked audio lanes under the filmstrip (with expandable Discord parent + per-user sub-tracks) */
function wavePaths(wave, scale, mid = 22, maxAmp = 19) {
  if (!wave?.length) return { area: '', line: '' };
  const n = wave.length, amp = maxAmp * scale, cap = mid - 1.5;
  let top = '', bot = '';
  for (let i = 0; i < n; i++) {
    const x = (n > 1 ? i / (n - 1) * 300 : 150).toFixed(1);
    const v = clamp((+wave[i] || 0) * amp, 0.5, cap);
    const y1 = (mid - v).toFixed(1), y2 = (mid + v).toFixed(1);
    top += `${i ? 'L' : 'M'}${x} ${y1}`;
    bot = `L${x} ${y2}` + bot;
  }
  return { area: `${top}${bot}Z`, line: top };
}
function discordUserLanes() {
  return editableLanes().lanes.filter(t => t.kind === 'discord-user');
}
function toggleDiscordCollapse() {
  CV.discordCollapsed = !CV.discordCollapsed;
  const grp = $('.tl-a-head[data-group="discord"]', E.tlAudioHeads);
  if (grp) {
    grp.classList.toggle('collapsed', CV.discordCollapsed);
    $('.tl-a-exp', grp)?.setAttribute('aria-expanded', CV.discordCollapsed ? 'false' : 'true');
  }
  for (const el of $$('.is-sub[data-parent="discord"]', E.tlAudioHeads)) el.hidden = CV.discordCollapsed;
  for (const el of $$('.is-sub[data-parent="discord"]', E.tlAudioWaves)) el.hidden = CV.discordCollapsed;
}
function renderAudioLanes() {
  const { lanes } = editableLanes();
  const dUsers = lanes.filter(t => t.kind === 'discord-user');
  const sig = CV.tl === null ? `loading:${CV.tlSeq}` : `${CV.tlSeq}:${lanes.map(t => `${t.index}:${t.kind}:${t.name}`).join('|')}`;
  if (sig !== CV.audioDomSig) {
    CV.audioDomSig = sig;
    if (CV.tl === null) {
      E.tlAudioHeads.innerHTML = '<div class="tl-a-placeholder"><span class="spinner"></span>Loading audio…</div>';
      E.tlAudioWaves.innerHTML = '<div class="tl-a-shimmer"></div>';
    } else if (!lanes.length) {
      E.tlAudioHeads.innerHTML = `<div class="tl-a-placeholder">${icon('mute')}No audio</div>`;
      E.tlAudioWaves.innerHTML = '<div class="tl-a-placeholder">This clip has no audio tracks</div>';
    } else {
      E.tlAudioHeads.replaceChildren();
      E.tlAudioWaves.replaceChildren();
      let renderedDiscordGroup = false;
      const appendTrack = (t, i, isSub, colorHex) => {
        const label = laneLabel(t, i, lanes.length);
        const head = h(`<div class="tl-a-head${isSub ? ' is-sub' : ''}" data-track="${t.index}" data-kind="${esc(t.kind)}"${isSub ? ' data-parent="discord"' : ''}${colorHex ? ` style="--tc:${colorHex}"` : ''}>
          <div class="tl-a-top">
            <button class="tl-a-mute" type="button" title="Mute / unmute ${esc(label)}" aria-label="Mute ${esc(label)}"></button>
            <span class="tl-a-name" title="${esc(label)}">${esc(label)}</span>
            <span class="tl-a-val" title="Click to reset to 100%">100%</span>
          </div>
          <div class="tl-a-vol"><input type="range" min="0" max="2" step="0.05" value="1" aria-label="${esc(label)} volume" title="Drag to adjust volume (double-click to reset)"></div>
        </div>`);
        const muteBtn = $('.tl-a-mute', head), valEl = $('.tl-a-val', head), slider = $('input', head);
        muteBtn.addEventListener('click', () => {
          const m = mixOf(t.index);
          setTrackMix(t.index, !m.muted, m.volume, true);
        });
        const resetOne = () => setTrackMix(t.index, false, 1, true);
        valEl.addEventListener('click', resetOne);
        slider.addEventListener('dblclick', resetOne);
        slider.addEventListener('input', () => {
          const v = clamp(+slider.value, 0, 2);
          setTrackMix(t.index, v === 0, v === 0 ? mixOf(t.index).volume || 1 : v, false);
        });
        slider.addEventListener('change', () => { slider.blur(); flushAudioMix(); });
        if (isSub && CV.discordCollapsed) head.hidden = true;
        E.tlAudioHeads.append(head);

        const hPx = isSub ? 40 : 44;
        const lane = h(`<div class="tl-a-lane${isSub ? ' is-sub' : ''}" data-track="${t.index}" data-kind="${esc(t.kind)}"${isSub ? ' data-parent="discord"' : ''}${colorHex ? ` style="--tc:${colorHex}"` : ''}>
          <svg class="tl-a-wave" viewBox="0 0 300 ${hPx}" preserveAspectRatio="none" aria-hidden="true"><path class="wa"/><path class="wl"/></svg>
        </div>`);
        if (isSub && CV.discordCollapsed) lane.hidden = true;
        E.tlAudioWaves.append(lane);
      };

      lanes.forEach((t, i) => {
        if (t.kind === 'discord-user') {
          if (renderedDiscordGroup) return;
          renderedDiscordGroup = true;
          const grpHead = h(`<div class="tl-a-head is-group${CV.discordCollapsed ? ' collapsed' : ''}" data-group="discord" data-kind="discord">
            <div class="tl-a-top">
              <button class="tl-a-mute" type="button" title="Mute / unmute all Discord users" aria-label="Mute Discord"></button>
              <span class="tl-a-name" title="Click to show or hide people in Discord">Discord</span>
              <span class="tl-a-cnt">${dUsers.length}</span>
              <button class="tl-a-exp" type="button" title="Show / hide Discord users" aria-label="Expand Discord users" aria-expanded="${CV.discordCollapsed ? 'false' : 'true'}">${icon('chevron')}</button>
              <span class="tl-a-val" title="Click to reset all Discord users to 100%">100%</span>
            </div>
            <div class="tl-a-vol"><input type="range" min="0" max="2" step="0.05" value="1" aria-label="Discord master volume" title="Adjust all Discord users (double-click to reset)"></div>
          </div>`);
          $('.tl-a-exp', grpHead).addEventListener('click', toggleDiscordCollapse);
          $('.tl-a-name', grpHead).addEventListener('click', toggleDiscordCollapse);
          $('.tl-a-mute', grpHead).addEventListener('click', toggleDiscordGroupMute);
          const resetDiscord = () => setDiscordGroupMix(false, 1, true, true);
          $('.tl-a-val', grpHead).addEventListener('click', resetDiscord);
          const grpSlider = $('input', grpHead);
          grpSlider.addEventListener('dblclick', resetDiscord);
          grpSlider.addEventListener('input', () => {
            const v = clamp(+grpSlider.value, 0, 2);
            setDiscordGroupMix(v === 0, v === 0 ? 1 : v, false, false);
          });
          grpSlider.addEventListener('change', () => { grpSlider.blur(); flushAudioMix(); });
          E.tlAudioHeads.append(grpHead);

          const grpLane = h(`<div class="tl-a-lane is-group" data-group="discord" data-kind="discord">
            <svg class="tl-a-wave" viewBox="0 0 300 44" preserveAspectRatio="none" aria-hidden="true"><path class="wa"/><path class="wl"/></svg>
          </div>`);
          E.tlAudioWaves.append(grpLane);

          dUsers.forEach((u, ui) => appendTrack(u, i, true, DISCORD_USER_COLORS[ui % DISCORD_USER_COLORS.length]));
        } else {
          appendTrack(t, i, false, null);
        }
      });
    }
  }
  for (const t of lanes) updateLaneVisual(t);
  if (dUsers.length) updateDiscordGroupVisual(dUsers);
  E.audioReset.hidden = !lanes.length || isDefaultMix();
}
function updateLaneVisual(t) {
  const m = mixOf(t.index);
  const head = $(`.tl-a-head[data-track="${t.index}"]`, E.tlAudioHeads);
  const lane = $(`.tl-a-lane[data-track="${t.index}"]`, E.tlAudioWaves);
  if (!head || !lane) return;
  const muted = m.muted || m.volume <= 0.005;
  head.classList.toggle('muted', muted);
  lane.classList.toggle('muted', muted);
  const muteBtn = $('.tl-a-mute', head);
  muteBtn.innerHTML = icon(muted ? 'mute' : laneIcon(t));
  muteBtn.setAttribute('aria-pressed', muted ? 'true' : 'false');
  $('.tl-a-val', head).textContent = muted ? 'Muted' : `${Math.round(m.volume * 100)}%`;
  const slider = $('input', head);
  const displayVol = muted ? 0 : m.volume;
  if (document.activeElement !== slider) slider.value = displayVol;
  slider.style.setProperty('--p', `${clamp(displayVol / 2, 0, 1) * 100}%`);

  const isSub = t.kind === 'discord-user';
  const p = wavePaths(t.wave, muted ? 0.35 : clamp(m.volume, 0.15, 1.4), isSub ? 20 : 22, isSub ? 17 : 19);
  $('.wa', lane).setAttribute('d', p.area);
  $('.wl', lane).setAttribute('d', p.line);
}
function updateDiscordGroupVisual(dUsers) {
  const head = $('.tl-a-head[data-group="discord"]', E.tlAudioHeads);
  const lane = $('.tl-a-lane[data-group="discord"]', E.tlAudioWaves);
  if (!head || !lane || !dUsers.length) return;
  const states = dUsers.map(u => mixOf(u.index));
  const active = states.filter(m => !m.muted && m.volume > 0.005);
  const allMuted = active.length === 0;
  const avgVol = allMuted ? 0 : active.reduce((a, m) => a + m.volume, 0) / active.length;
  head.classList.toggle('muted', allMuted);
  lane.classList.toggle('muted', allMuted);
  const muteBtn = $('.tl-a-mute', head);
  muteBtn.innerHTML = icon(allMuted ? 'mute' : 'discord');
  muteBtn.setAttribute('aria-pressed', allMuted ? 'true' : 'false');
  $('.tl-a-val', head).textContent = allMuted ? 'Muted' : `${Math.round(avgVol * 100)}%`;
  const slider = $('input', head);
  if (document.activeElement !== slider) slider.value = avgVol;
  slider.style.setProperty('--p', `${clamp(avgVol / 2, 0, 1) * 100}%`);

  // Build composite envelope of active Discord users (so muting one person reflects live in the parent bar).
  const len = Math.max(...dUsers.map(u => u.wave?.length || 0));
  const combined = new Array(len).fill(0);
  for (let ui = 0; ui < dUsers.length; ui++) {
    const w = dUsers[ui].wave, m = states[ui];
    if (!w?.length) continue;
    const mult = allMuted ? 0.35 : (m.muted || m.volume <= 0.005) ? 0 : clamp(m.volume, 0.15, 1.4);
    if (!mult) continue;
    for (let i = 0; i < w.length; i++) combined[i] = Math.max(combined[i], (+w[i] || 0) * mult);
  }
  const p = wavePaths(combined, 1, 22, 19);
  $('.wa', lane).setAttribute('d', p.area);
  $('.wl', lane).setAttribute('d', p.line);
}
function toggleDiscordGroupMute() {
  const c = current(), dUsers = discordUserLanes();
  if (!c || !dUsers.length) return;
  const anyUnmuted = dUsers.some(u => { const m = mixOf(u.index); return !m.muted && m.volume > 0.005; });
  if (anyUnmuted) {
    CV.discordPreMute = new Set(dUsers.filter(u => !mixOf(u.index).muted).map(u => u.index));
    for (const u of dUsers) CV.mix.set(u.index, { muted: true, volume: mixOf(u.index).volume || 1 });
  } else {
    for (const u of dUsers) {
      const restore = !CV.discordPreMute || CV.discordPreMute.has(u.index);
      const prev = mixOf(u.index);
      CV.mix.set(u.index, { muted: !restore, volume: prev.volume > 0.005 ? prev.volume : 1 });
    }
    CV.discordPreMute = null;
  }
  for (const u of dUsers) updateLaneVisual(u);
  updateDiscordGroupVisual(dUsers);
  E.audioReset.hidden = isDefaultMix();
  applyAudio();
  queueSaveAudioMix(c.id, true);
}
function setDiscordGroupMix(muted, volume, forceAll, immediate) {
  const c = current(), dUsers = discordUserLanes();
  if (!c || !dUsers.length) return;
  const allMuted = dUsers.every(u => { const m = mixOf(u.index); return m.muted || m.volume <= 0.005; });
  for (const u of dUsers) {
    const prev = mixOf(u.index);
    if (forceAll || allMuted || !prev.muted) {
      CV.mix.set(u.index, { muted: !!muted, volume: clamp(volume, 0, 2) });
    }
  }
  for (const u of dUsers) updateLaneVisual(u);
  updateDiscordGroupVisual(dUsers);
  E.audioReset.hidden = isDefaultMix();
  applyAudio();
  queueSaveAudioMix(c.id, immediate);
}
function setTrackMix(trackIdx, muted, volume, immediate) {
  const c = current();
  if (!c) return;
  CV.mix.set(trackIdx, { muted: !!muted, volume: clamp(volume, 0, 2) });
  const { lanes } = editableLanes();
  const t = lanes.find(x => x.index === trackIdx);
  if (t) updateLaneVisual(t);
  if (t?.kind === 'discord-user') updateDiscordGroupVisual(discordUserLanes());
  E.audioReset.hidden = !lanes.length || isDefaultMix();
  applyAudio();
  queueSaveAudioMix(c.id, immediate);
}
function serializeMix() {
  const { lanes } = editableLanes();
  if (isDefaultMix()) return null;
  return lanes.map(t => {
    const m = mixOf(t.index);
    return { track: t.index, muted: !!m.muted, volume: r3(m.volume) };
  });
}
function queueSaveAudioMix(id, immediate) {
  const mix = serializeMix();
  const c = byId(id);
  if (c) c.mix = mix; // keep local state in sync right away
  AUDIO.dirtySave = { id, mix };
  clearTimeout(AUDIO.saveTimer);
  if (immediate) flushAudioMix();
  else AUDIO.saveTimer = setTimeout(flushAudioMix, 220);
}
function flushAudioMix() {
  clearTimeout(AUDIO.saveTimer);
  const dirty = AUDIO.dirtySave;
  if (!dirty) return Promise.resolve();
  AUDIO.dirtySave = null;
  return call('setAudioMix', { id: dirty.id, mix: dirty.mix })
    .then(res => { if (res && byId(res.id)) Object.assign(byId(res.id), res); })
    .catch(e => toast(e.message, 'error'));
}

/* multi-stem synced audio engine (0 ms switching, 0%-200% GainNode boost, auto-drift correction) */
function ensureAudioCtx(forVideo) {
  if (AUDIO.noWebAudio) return false;
  try {
    if (!AUDIO.ctx) AUDIO.ctx = new (window.AudioContext || window.webkitAudioContext)();
    if (forVideo && !AUDIO.videoSrc) {
      AUDIO.videoSrc = AUDIO.ctx.createMediaElementSource(video);
      AUDIO.videoGain = AUDIO.ctx.createGain();
      AUDIO.videoSrc.connect(AUDIO.videoGain).connect(AUDIO.ctx.destination);
    }
    return true;
  } catch {
    AUDIO.noWebAudio = true;
    return false;
  }
}
function resumeAudioCtx() {
  if (AUDIO.ctx && AUDIO.ctx.state === 'suspended') AUDIO.ctx.resume().catch(() => {});
}
function destroyStems() {
  for (const s of AUDIO.stems) {
    s.el.pause();
    s.el.removeAttribute('src');
    s.el.load();
    try { s.src?.disconnect(); s.gain?.disconnect(); } catch {}
  }
  AUDIO.stems = [];
  AUDIO.active = false;
}
function loadStems() {
  destroyStems();
  const { lanes } = editableLanes();
  if (lanes.length < 2) return;
  const withUrls = lanes.filter(t => t.url);
  if (withUrls.length !== lanes.length) return;
  const seq = CV.tlSeq;
  for (const t of lanes) {
    const el = document.createElement('audio');
    el.preload = 'auto';
    el.crossOrigin = 'anonymous';
    el.src = t.url;
    const stem = { index: t.index, el, src: null, gain: null, ready: false };
    if (ensureAudioCtx(false)) {
      try {
        stem.src = AUDIO.ctx.createMediaElementSource(el);
        stem.gain = AUDIO.ctx.createGain();
        stem.src.connect(stem.gain).connect(AUDIO.ctx.destination);
      } catch {}
    }
    const onReady = () => {
      if (seq !== CV.tlSeq || stem.ready) return;
      stem.ready = true;
      applyAudio();
    };
    el.addEventListener('loadedmetadata', onReady, { once: true });
    el.addEventListener('canplay', onReady, { once: true });
    AUDIO.stems.push(stem);
  }
}
function setVideoGain(g) {
  if (g > 1.001) ensureAudioCtx(true);
  if (AUDIO.videoGain) {
    video.muted = false;
    video.volume = 1;
    AUDIO.videoGain.gain.value = g;
  } else {
    video.muted = g <= 0;
    video.volume = clamp(g, 0, 1);
  }
}
function applyAudio() {
  if (S.view !== 'clip') return;
  const master = CV.muted ? 0 : CV.vol;
  const { lanes, mixIdx } = editableLanes();
  const hasStems = lanes.length >= 2 && AUDIO.stems.length === lanes.length;
  const needStems = hasStems && (!isDefaultMix() || mixIdx < 0);

  if (needStems) {
    setVideoGain(0);
    const wasActive = AUDIO.active;
    AUDIO.active = true;
    for (const s of AUDIO.stems) {
      const m = mixOf(s.index);
      const g = master * (m.muted ? 0 : m.volume);
      if (s.gain) {
        s.el.muted = false;
        s.el.volume = 1;
        s.gain.gain.value = g;
      } else {
        s.el.muted = g <= 0;
        s.el.volume = clamp(g, 0, 1);
      }
    }
    if (!wasActive) resumeAudioCtx();
    syncStems(!wasActive);
    return;
  }

  // Stop stems if switching back to native <video> audio.
  if (AUDIO.active) {
    AUDIO.active = false;
    for (const s of AUDIO.stems) s.el.pause();
  }
  if (lanes.length >= 2 && !isDefaultMix() && CV.tl !== null) {
    // Custom mix on a multi-track clip whose stems are unavailable/still loading: silence video to avoid bleed.
    setVideoGain(0);
  } else if (lanes.length === 1) {
    const m = mixOf(lanes[0].index);
    setVideoGain(master * (m.muted ? 0 : m.volume));
  } else {
    setVideoGain(master);
  }
}
function syncStems(forceSeek) {
  if (!AUDIO.active || !AUDIO.stems.length) return;
  const t = video.currentTime, playing = !video.paused && !video.ended && video.readyState >= 2;
  if (playing) resumeAudioCtx();
  for (const s of AUDIO.stems) {
    if (!s.ready && s.el.readyState < 1) continue;
    const d = Number.isFinite(s.el.duration) ? s.el.duration : t;
    const target = clamp(t, 0, d);
    if (forceSeek || Math.abs(s.el.currentTime - target) > 0.08) {
      try { s.el.currentTime = target; } catch {}
    }
    if (playing && target < d - 0.02) {
      if (s.el.paused) s.el.play().catch(() => {});
    } else if (!s.el.paused) {
      s.el.pause();
    }
  }
}

/* trim handles & timeline scrubbing */
function syncTrim(d) {
  if (!d) return;
  const tr = CV.trim;
  if (!tr || (tr.start < 0.05 && tr.end > CV.trimD - 0.05)) CV.trim = { start: 0, end: d };
  else if (tr.end > d) { tr.end = d; tr.start = Math.min(tr.start, Math.max(0, d - 0.5)); }
  CV.trimD = d;
}
function renderTrim() {
  const tr = CV.trim, d = dur(), whole = isWhole(), busy = !!jobFor('trim', S.current);
  E.editor.classList.toggle('nosel', !tr);
  E.editor.classList.toggle('whole', whole);
  E.trimReset.hidden = whole;
  E.trimReset.disabled = busy;
  E.trimSaveNow.hidden = whole || busy;
  E.trimSaveNow.disabled = busy;
  E.trimHint.hidden = whole || busy;
  E.actSaveCopy.disabled = whole || busy;
  E.actSaveCopy.title = whole ? 'Drag the trim handles to save a trimmed copy' : 'Save trimmed range as a new clip (keeps original)';
  if (!tr) return void (E.trimReadout.textContent = '');
  const a = tr.start / d * 100, b = tr.end / d * 100;
  E.tlDimL.style.width = `${a}%`;
  E.tlDimR.style.width = `${100 - b}%`;
  E.tlSel.style.left = `${a}%`;
  E.tlSel.style.width = `${b - a}%`;
  E.trimReadout.innerHTML = `${fmtPrecise(tr.start)} – ${fmtPrecise(tr.end)} <span>· ${fmtLen(tr.end - tr.start)}</span>`;
  for (const hd of $$('.tl-h', E.tlSel)) hd.setAttribute('aria-valuetext', fmtPrecise(tr[hd.dataset.h]));
}
function setTrimEdge(which, t) {
  const tr = CV.trim, d = dur(), gap = Math.min(d, Math.max(0.5, d * 12 / (E.tlIn.clientWidth || 1)));
  if (which === 'start') tr.start = clamp(t, 0, Math.max(0, tr.end - gap));
  else tr.end = clamp(t, Math.min(d, tr.start + gap), d);
  seek(tr[which]);
  renderTrim();
}
E.tlIn.addEventListener('pointerdown', e => {
  const d = dur(), handle = e.target.closest('.tl-h');
  if (e.button !== 0 || !d || !CV.trim) return;
  if (handle) {
    if (jobFor('trim', S.current)) return;
    const r = E.tlIn.getBoundingClientRect(), which = handle.dataset.h;
    CV.drag = { which, offset: e.clientX - (r.left + CV.trim[which] / d * r.width) };
    video.pause();
    handle.focus({ preventScroll: true });
  } else {
    if (!playable()) return;
    if (document.activeElement?.closest('.tl-h')) E.player.focus({ preventScroll: true });
    CV.drag = { which: 'head', wasPlaying: !video.paused };
    video.pause();
    seek(timeAt(E.tlIn, e.clientX));
  }
  e.preventDefault();
  E.tlIn.setPointerCapture(e.pointerId);
});
E.tlIn.addEventListener('pointermove', e => {
  const dr = CV.drag;
  if (!dr) return;
  if (dr.which === 'head') return seek(timeAt(E.tlIn, e.clientX));
  const r = E.tlIn.getBoundingClientRect();
  setTrimEdge(dr.which, clamp((e.clientX - dr.offset - r.left) / r.width, 0, 1) * dur());
});
E.tlIn.addEventListener('lostpointercapture', () => {
  const dr = CV.drag;
  if (!dr) return;
  CV.drag = null;
  if (dr.which === 'head') { if (dr.wasPlaying) video.play().catch(() => {}); }
  else if (CV.trim && video.currentTime >= CV.trim.end - 0.05) seek(CV.trim.start);
});
E.tlIn.addEventListener('keydown', e => {
  const which = e.target.dataset?.h;
  if (!which || !CV.trim || (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight')) return;
  e.preventDefault();
  e.stopPropagation();
  if (!jobFor('trim', S.current)) setTrimEdge(which, CV.trim[which] + (e.key === 'ArrowLeft' ? -1 : 1) * (e.shiftKey ? 1 : 0.1));
});
new ResizeObserver(() => { if (S.view === 'clip') renderTimeline(); }).observe(E.tlIn);

async function runSaveCopy() {
  const c = byId(S.current), tr = CV.trim;
  if (!c || !tr || isWhole() || jobFor('trim', c.id)) return;
  video.pause();
  await flushAudioMix();
  CV.copyingId = c.id;
  try {
    const res = await runJob('trim', c.id, 'trim', { id: c.id, start: r3(tr.start), end: r3(tr.end), mode: 'copy' }, { text: 'Saving new clip…' });
    upsert(res, res.id);
    toast('Saved as a new clip', 'success');
    if (S.view === 'clip' && S.current === c.id) {
      CV.skipAutoTrim = true;
      openClip(res.id);
    }
  } catch (e) { toast(e.message, 'error'); }
  finally { CV.copyingId = null; renderClipJobs(); }
}
async function runSaveTrimNow() {
  const c = byId(S.current), tr = CV.trim;
  if (!c || !tr || isWhole() || jobFor('trim', c.id)) return;
  const start = r3(tr.start), end = r3(tr.end);
  const mixSnapshot = serializeMix();
  await flushAudioMix();
  releaseClipMedia();
  await new Promise(r => setTimeout(r, 80));
  try {
    const res = await runJob('trim', c.id, 'trim', { id: c.id, start, end, mix: mixSnapshot, mode: 'replace' }, { text: 'Saving trim…' });
    upsert(res, c.id);
    toast('Trim saved', 'success');
    if (S.view === 'clip' && S.current === res.id) {
      CV.skipAutoTrim = true;
      openClip(res.id);
    }
  } catch (e) {
    toast('Trim failed: ' + e.message, 'error');
    if (S.view === 'clip' && S.current === c.id) loadPlayer(c, false);
  }
}
E.trimSaveNow.addEventListener('click', runSaveTrimNow);
E.trimReset.addEventListener('click', () => { const d = dur(); if (d) { CV.trim = { start: 0, end: d }; renderTrim(); } });
E.audioReset.addEventListener('click', () => {
  const c = current();
  if (!c) return;
  for (const t of editableLanes().lanes) CV.mix.set(t.index, { muted: false, volume: 1 });
  renderAudioLanes();
  applyAudio();
  queueSaveAudioMix(c.id, true);
});

/* side panel */
const current = () => byId(S.current);
E.backBtn.addEventListener('click', back);
E.actFav.addEventListener('click', () => { const c = current(); if (c) setFavorite(c, !c.favorite); });
E.actPostSquad.addEventListener('click', () => {
  const c = current();
  if (!c) return;
  const trim = !isWhole() && CV.trim ? { start: r3(CV.trim.start), end: r3(CV.trim.end) } : null;
  window.__socialPostClip?.(c, trim);
});
E.actDiscord.addEventListener('click', () => { const c = current(); if (c) copyForDiscord(c); });
E.actFolder.addEventListener('click', () => { const c = current(); if (c) showInFolder(c); });
E.actSaveCopy.addEventListener('click', runSaveCopy);
E.actDelete.addEventListener('click', () => { const c = current(); if (c) deleteClip(c); });
E.getLinkBtn.addEventListener('click', () => { const c = current(); if (c) getLink(c, CV.expiry); });
E.copyLink.addEventListener('click', () => copyText(E.linkInput.value, 'Link copied to clipboard'));
E.openLink.addEventListener('click', () => call('openUrl', { url: E.linkInput.value }).catch(e => toast(e.message, 'error')));
E.linkInput.addEventListener('focus', () => E.linkInput.select());
dropdown(E.expiryBtn, EXPIRY, () => CV.expiry, v => { CV.expiry = v; setDropLabel(E.expiryBtn, EXPIRY, v); });

/* ---------- settings ---------- */
const OPTIONS = {
  quality: [['standard', 'Standard (smaller files)'], ['high', 'High'], ['max', 'Max']],
  linkExpiry: EXPIRY,
};
const SET = { base: null, draft: null, errors: [], capture: null, saving: false };
const same = (a, b) => a === b || (!!a && !!b && typeof a === 'object' && typeof b === 'object'
  && Object.keys({ ...a, ...b }).every(k => same(a[k], b[k]))); // by value: settings hold the hotkeys array
const dirty = () => !!SET.draft && !same(SET.base, SET.draft);

/* frame rate: 60, 120 or 0 = match the monitor; an odd value from an older settings file shows as itself */
function fpsOptions() {
  const disp = S.state?.display, hz = disp?.refreshHz;
  const odd = [...new Set([SET.base?.fps, SET.draft?.fps])].filter(v => v > 0 && v !== 60 && v !== 120).map(v => [v, `${v} fps`]);
  return [[60, '60 fps', 'Recommended'], [120, '120 fps', 'About 1.7× bigger clips'], ...odd].sort((x, y) => x[0] - y[0])
    .concat([[0, disp?.matchFps ? `Match monitor · ${disp.matchFps} fps` : 'Match monitor', hz ? `Fits your ${hz} Hz screen evenly` : '']]);
}
dropdown(E.fpsBtn, fpsOptions, () => SET.draft?.fps, v => { SET.draft.fps = v; renderSettings(); });

/* clip hotkeys: 1 to 6 rows, each with its own key, clip length and resolution */
const MAX_HOTKEYS = 6;
const HK_SECONDS = [10, 15, 20, 30, 45, 60, 90, 120].map(s => [s, `${s} s`]);
const HK_NEW_KEYS = ['', 'Shift+', 'Ctrl+', 'Alt+'].flatMap(m => ['F9', 'F10', 'F7', 'F6'].map(k => m + k));
const hkQuality = () => {
  const ht = S.state?.display?.height;
  return [['720p', '720p', 'Smaller, quick to share'], ['full', ht ? `Full quality · ${ht}p` : 'Full quality', 'Sharper, bigger files']];
};
const hotkeyRows = () => $$('.hk-row', E.hotkeyCard);
function dupKeys(list) {
  const seen = new Set(), dup = new Set();
  for (const k of list) { const id = comboId(k.key); (seen.has(id) ? dup : seen).add(id); }
  return dup;
}
function buildHotkeyRow() {
  const row = h(`<div class="set-row hk-row">
    <button class="hotkey"></button>
    <button class="btn select" aria-haspopup="menu" title="Clip length"><span></span>${icon('chevron', 'chev')}</button>
    <button class="btn select" aria-haspopup="menu" title="Resolution"><span></span>${icon('chevron', 'chev')}</button>
    <button class="icon-btn" aria-label="Remove hotkey" title="Remove hotkey">${icon('x')}</button>
  </div>`);
  const [keyBtn, secBtn, resBtn, rmBtn] = row.children, hk = () => SET.draft?.hotkeys?.[hotkeyRows().indexOf(row)];
  keyBtn.addEventListener('click', () => (SET.capture?.el === keyBtn ? stopCapture() : startCapture(keyBtn)));
  keyBtn.addEventListener('blur', stopCapture);
  dropdown(secBtn, HK_SECONDS, () => hk()?.seconds, v => { hk().seconds = v; renderSettings(); });
  dropdown(resBtn, hkQuality, () => hk()?.quality, v => { hk().quality = v; renderSettings(); });
  rmBtn.addEventListener('click', () => {
    if (SET.draft.hotkeys.length < 2) return;
    SET.draft.hotkeys.splice(hotkeyRows().indexOf(row), 1);
    renderSettings();
    if (!E.hotkeyCard.contains(document.activeElement)) E.addHotkey.focus({ preventScroll: true }); // its row was the one removed
  });
  return row;
}
/* rows are reused by position (keeps focus and the key being captured); returns true when two rows share a key */
function renderHotkeys(list) {
  for (let i = hotkeyRows().length; i < list.length; i++) E.hotkeyAddRow.before(buildHotkeyRow());
  for (const row of hotkeyRows().slice(list.length)) row.remove();
  const dup = dupKeys(list), res = hkQuality();
  hotkeyRows().forEach((row, i) => {
    const k = list[i], [keyBtn, secBtn, resBtn, rmBtn] = row.children;
    if (SET.capture?.el !== keyBtn) keyBtn.innerHTML = hotkeyHtml(k.key);
    keyBtn.classList.toggle('dup', dup.has(comboId(k.key)));
    setDropLabel(secBtn, HK_SECONDS, k.seconds, `${k.seconds} s`);
    setDropLabel(resBtn, res, k.quality);
    rmBtn.disabled = list.length < 2;
  });
  E.hotkeyAddRow.hidden = list.length >= MAX_HOTKEYS;
  E.hotkeyWarn.hidden = !dup.size;
  return dup.size > 0;
}
E.addHotkey.addEventListener('click', () => {
  const list = SET.draft?.hotkeys;
  if (!list || list.length >= MAX_HOTKEYS) return;
  const used = new Set(list.map(k => comboId(k.key)));
  list.push({ key: HK_NEW_KEYS.find(k => !used.has(comboId(k))), seconds: 30, quality: '720p' });
  renderSettings();
  if (E.hotkeyAddRow.hidden) hotkeyRows().at(-1).firstElementChild.focus({ preventScroll: true });
});

/* accent color: --accent drives every highlight in app.css; --on-accent is the text color on top of it */
const ACCENTS = [['#e5484d', 'Red'], ['#f76b15', 'Orange'], ['#ffc53d', 'Amber'], ['#30a46c', 'Green'], ['#12a594', 'Teal'], ['#0090ff', 'Blue'], ['#8e4ec6', 'Violet'], ['#d6409f', 'Pink']];
const accentOf = v => (/^#[0-9a-f]{6}$/i.test(v ?? '') ? v.toLowerCase() : ACCENTS[0][0]);
function applyAccent(v) {
  const hex = accentOf(v), root = document.documentElement.style;
  if (root.getPropertyValue('--accent') === hex) return;
  const lin = i => { const c = parseInt(hex.slice(i, i + 2), 16) / 255; return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4; };
  const lum = 0.2126 * lin(1) + 0.7152 * lin(3) + 0.0722 * lin(5);
  root.setProperty('--accent', hex);
  root.setProperty('--on-accent', lum > 0.36 ? '#111214' : '#fff'); // white stays on mid colors like the default red
}
E.swatches.prepend(...ACCENTS.map(([hex, name]) => {
  const b = h(`<button class="swatch" role="radio" style="--c:${hex}" data-color="${hex}" aria-label="${name}" title="${name}">${icon('check')}</button>`);
  b.addEventListener('click', () => { SET.draft.accent = hex; renderSettings(); });
  return b;
}));
E.accentPick.addEventListener('input', () => { SET.draft.accent = E.accentPick.value; renderSettings(); });
function renderAccent(v) {
  const hex = accentOf(v), preset = ACCENTS.some(a => a[0] === hex);
  for (const b of $$('.swatch[data-color]', E.swatches)) {
    const on = b.dataset.color === hex;
    b.classList.toggle('on', on);
    b.setAttribute('aria-checked', on);
  }
  E.accentCustom.classList.toggle('on', !preset);
  E.accentCustom.style.setProperty('--c', preset ? '' : hex);
  if (document.activeElement !== E.accentPick) E.accentPick.value = hex;
  applyAccent(S.view === 'settings' ? hex : SET.base?.accent); // an unsaved color only previews on the Settings page
}

function syncSettings() {
  const s = S.state.settings;
  if (!dirty()) SET.draft = structuredClone(s);
  SET.base = structuredClone(s);
  renderSettings();
}
function renderSettings() {
  const d = SET.draft, st = S.state;
  if (!d) return;
  for (const b of $$('[data-select]')) setDropLabel(b, OPTIONS[b.dataset.select], d[b.dataset.select]);
  for (const t of $$('input[data-setting]')) t.checked = !!d[t.dataset.setting];
  setDropLabel(E.fpsBtn, fpsOptions(), d.fps);
  E.fpsNote.textContent = `Smoother clips, but about 1.7× bigger at 120 fps.${st.display?.refreshHz ? ` Your monitor runs at ${st.display.refreshHz} Hz.` : ''}`;
  const dup = renderHotkeys(d.hotkeys ?? []);
  E.squadBox.hidden = !d.discord;
  E.squadFields.hidden = !d.squadSync;
  if (document.activeElement !== E.squadName) E.squadName.value = d.squadName ?? '';
  if (document.activeElement !== E.squadCode) E.squadCode.value = d.squadCode ?? '';
  E.squadCopyBtn.disabled = !(d.squadCode || '').trim();
  const sq = st.squad ?? { state: 'needs_code', text: 'Enter or generate a shared Squad code so friends running LiteClip can sync', peers: [] };
  const unsavedCode = (d.squadCode || '') !== (SET.base?.squadCode || '');
  E.squadStatus.dataset.state = !d.squadSync ? 'off' : unsavedCode ? 'connecting' : (sq.state || 'needs_code');
  E.squadStatusText.textContent = !d.squadSync ? 'Single Discord track active'
    : unsavedCode ? 'Save changes to connect to this squad'
    : (sq.text || '');
  E.squadRefreshBtn.hidden = !(d.squadSync && !unsavedCode && sq.state === 'connected');
  E.folderPath.textContent = E.folderPath.title = d.clipsFolder;
  renderAccent(d.accent); // live preview of the draft; Discard/Save brings it back in line
  if (document.activeElement !== E.maxGB) E.maxGB.value = d.maxStorageGB;
  const used = st.storage.usedBytes;
  meter(E.setMeter, used / (d.maxStorageGB * 1073741824));
  E.setMeterText.textContent = `${fmtSize(used)} used of ${d.maxStorageGB} GB`;
  E.aboutVersion.textContent = `LiteClip ${st.version}`;
  E.aboutEncoder.textContent = st.encoder ? `Recording with your ${st.encoder} GPU` : 'No GPU encoder detected';
  E.setErrors.hidden = !SET.errors.length;
  E.setErrors.innerHTML = `${icon('alert')}<div>${SET.errors.map(e => `<div>${esc(e)}</div>`).join('')}</div>`;
  E.saveBar.hidden = !dirty();
  E.saveBtn.disabled = SET.saving || dup; // the app rejects two hotkeys with the same keys
  E.saveText.textContent = dup ? 'Two hotkeys use the same keys' : 'You have unsaved changes';
  E.saveText.classList.toggle('warn', dup);
  window.__socialRenderSettings?.(d, st);
}
for (const b of $$('[data-select]')) {
  const key = b.dataset.select;
  dropdown(b, OPTIONS[key], () => SET.draft?.[key], v => { SET.draft[key] = v; renderSettings(); });
}
for (const t of $$('input[data-setting]')) t.addEventListener('change', () => { SET.draft[t.dataset.setting] = t.checked; renderSettings(); });
E.squadName.addEventListener('input', () => { if (SET.draft) { SET.draft.squadName = E.squadName.value; renderSettings(); } });
E.squadCode.addEventListener('input', () => {
  if (!SET.draft) return;
  SET.draft.squadCode = E.squadCode.value.trim().toLowerCase().replace(/[^a-z0-9_-]/g, '');
  renderSettings();
});
E.squadGenBtn.addEventListener('click', async () => {
  if (!SET.draft) return;
  try {
    const r = await call('generateSquadCode');
    if (r?.code) {
      SET.draft.squadCode = r.code;
      E.squadCode.value = r.code;
      renderSettings();
      copyText(r.code, 'Generated & copied Squad code · save changes and share in your group chat');
    }
  } catch (e) { toast(e.message, 'error'); }
});
E.squadCopyBtn.addEventListener('click', () => {
  const code = (SET.draft?.squadCode || E.squadCode.value || '').trim();
  if (code) copyText(code, 'Squad code copied · paste it in your Discord group chat');
});
E.squadRefreshBtn.addEventListener('click', async () => {
  try { applyState(await call('refreshSquad')); toast('Checked online squadmates', 'info'); }
  catch (e) { toast(e.message, 'error'); }
});
E.maxGB.addEventListener('input', () => {
  const v = Math.round(+E.maxGB.value);
  if (v >= 1 && v <= 10000) { SET.draft.maxStorageGB = v; renderSettings(); }
});
E.maxGB.addEventListener('blur', () => { if (SET.draft) E.maxGB.value = SET.draft.maxStorageGB; });
E.pickFolder.addEventListener('click', async () => {
  try {
    const r = await call('pickFolder');
    if (r?.path) { SET.draft.clipsFolder = r.path; renderSettings(); }
  } catch (e) { toast(e.message, 'error'); }
});
E.discardBtn.addEventListener('click', () => { SET.draft = structuredClone(SET.base); SET.errors = []; renderSettings(); });
async function saveSettings() {
  // A lower storage limit deletes old recorded clips right away: say so first.
  const used = S.state?.storage?.usedBytes ?? 0, newCap = Number(SET.draft.maxStorageGB) * 1073741824;
  if (Number(SET.draft.maxStorageGB) < Number(SET.base.maxStorageGB) && used > newCap) {
    const ok = await confirmDialog({
      title: 'Lower the storage limit?',
      text: `About ${fmtSize(used - newCap)} of your oldest recorded clips will be deleted for good. Starred clips and imports are kept.`,
      confirm: 'Delete and save', danger: true,
    });
    if (!ok) return false;
  }
  SET.saving = E.saveBtn.disabled = true;
  let ok = false;
  try {
    const r = await call('saveSettings', { settings: SET.draft });
    SET.errors = r.errors ?? [];
    S.state.settings = r.settings;
    SET.base = structuredClone(r.settings);
    SET.draft = structuredClone(r.settings);
    renderSidebar();
    if (SET.errors.length) toast('Some settings could not be saved', 'error');
    else { toast('Settings saved', 'success'); ok = true; }
  } catch (e) { toast(e.message, 'error'); }
  finally { SET.saving = false; renderSettings(); }
  return ok;
}
E.saveBtn.addEventListener('click', saveSettings);

/* hotkey capture */
function startCapture(el) {
  stopCapture();
  SET.capture = { el };
  call('setHotkeyCapture', { active: true }).catch(() => {}); // let F8 etc. reach the page instead of saving a clip
  el.classList.add('capturing');
  el.innerHTML = '<span class="muted">Press a key combination…</span>';
}
function stopCapture() {
  const c = SET.capture;
  if (!c) return;
  SET.capture = null;
  call('setHotkeyCapture', { active: false }).catch(() => {});
  c.el.classList.remove('capturing');
  renderSettings();
}
document.addEventListener('keydown', e => {
  const c = SET.capture;
  if (!c) return;
  e.preventDefault();
  e.stopImmediatePropagation();
  if (e.key === 'Escape') return stopCapture();
  const mods = [e.ctrlKey && 'Ctrl', e.altKey && 'Alt', e.shiftKey && 'Shift', e.metaKey && 'Win'].filter(Boolean);
  const key = keyName(e.code);
  if (!key) {
    c.el.innerHTML = mods.length ? hotkeyHtml([...mods, '…'].join('+')) : '<span class="muted">Press a key combination…</span>';
    return;
  }
  const hk = SET.draft?.hotkeys?.[hotkeyRows().indexOf(c.el.parentElement)];
  if (hk) hk.key = [...mods, key].join('+');
  stopCapture();
}, true);

/* ---------- Medal import: runs in the background in the app (progress events + medalDone) ---------- */
const MEDAL = { job: null, stopping: false, ended: false, dlg: null, toast: null, doneTimer: 0 };
const medalOpen = () => (MEDAL.dlg?.open ? MEDAL.dlg : null);

async function medalDialog() {
  if (medalOpen()) return;
  const m = MEDAL.dlg = openModal({
    title: 'Import from Medal', cls: 'wide',
    body: '<div class="modal-loading"><span class="spinner"></span>Looking for Medal clips…</div>',
    actions: [{ label: 'Cancel' }],
    onClose: () => renderMedalJob(),
  });
  renderMedalJob();
  if (MEDAL.job) return medalRunning(m);
  let scan;
  try { scan = await call('medalScan'); }
  catch (e) {
    if (!m.open) return;
    m.setBody(`<p class="field-error">${esc(e.message)}</p>`);
    return m.setActions([{ label: 'Close' }]);
  }
  if (!m.open) return;
  if (scan?.job) { MEDAL.job = { ...scan.job }; return medalRunning(m); } // started from another window
  if (MEDAL.job) return medalRunning(m);
  if (!scan?.found) {
    m.setBody(`<div class="result none">${icon('search')}<div><b>No Medal clips found</b>LiteClip couldn't find Medal's clips folder on this PC. If your clips are somewhere else, add the video files yourself.</div></div>`);
    return m.setActions([{ label: 'Close' }, { label: 'Add videos…', kind: 'primary', run: () => { m.close(); addVideos(); } }]);
  }
  medalChoose(m, scan);
}
function medalChoose(m, scan) {
  const named = scan.named ?? scan.count, unnamed = scan.unnamed ?? 0;
  m.setBody(`<p class="medal-found">Found <b>${plural(scan.count, 'Medal clip')}</b> (${fmtSize(scan.bytes)}) in<span class="path" title="${esc(scan.folder)}">${esc(scan.folder)}</span></p>
    ${unnamed ? `<div class="medal-split">
      <div>${icon('star')}<span><b>${plural(named, 'clip')} you named</b> – kept in full quality <span class="muted">(${fmtSize(scan.namedBytes ?? 0)})</span></span></div>
      <div>${icon('film')}<span><b>${unnamed.toLocaleString()} unnamed</b> – <span id="medalUnnamed"></span> <span class="muted">(${fmtSize(scan.unnamedBytes ?? 0)})</span></span></div>
    </div>
    <label class="check-row"><input type="checkbox" class="toggle" id="medalCompress" checked><span><b>Compress unnamed clips</b><span id="medalCompressNote"></span></span></label>` : ''}
    <div class="choices">
      <label class="choice"><input type="radio" name="medalMode" value="move" checked><span><b>Move</b><span>Uses no extra space – Medal won't show them anymore</span></span></label>
      <label class="choice"><input type="radio" name="medalMode" value="copy"><span><b>Copy</b><span>Keeps them in Medal too – needs up to ${fmtSize(scan.bytes)} free</span></span></label>
    </div>
    ${scan.medalRunning ? `<div class="callout warn">${icon('alert')}<span>Quit Medal first so LiteClip can use ${esc(hotkeyText(S.state?.settings.hotkeys?.[0]?.key ?? 'F8'))}.</span></div>` : ''}
    <p class="fine">This can take a while. LiteClip keeps recording, and you can close this window – the import keeps going.</p>`);
  const compress = () => !!$('#medalCompress', m.el)?.checked, mode = () => $('input[name=medalMode]:checked', m.el).value;
  const update = () => {
    if (!unnamed) return;
    $('#medalUnnamed', m.el).textContent = compress() ? 'compressed to 720p' : 'kept in full quality';
    $('#medalCompressNote', m.el).textContent = "Clips that still have Medal's automatic title. " + (!compress() ? 'Off: they keep their full quality too.'
      : mode() === 'move' ? 'Saves a lot of space – their full-quality originals are not kept.' : 'Saves a lot of space – Medal keeps the full-quality originals.');
  };
  m.el.addEventListener('change', update);
  update();
  m.setActions([{ label: 'Cancel' }, { label: `Import ${plural(scan.count, 'clip')}`, kind: 'primary', run: () => medalStart(m, mode(), compress()) }]);
}
async function medalStart(m, mode, compress) {
  m.busy = true;
  m.setBody('<div class="modal-loading"><span class="spinner"></span>Starting…</div>');
  m.setActions([]);
  MEDAL.ended = MEDAL.stopping = false;
  try {
    await call('medalImport', { mode, compress });
    if (MEDAL.ended) return; // already done (nothing to import): the summary is showing
    MEDAL.job ??= { percent: -1, text: 'Starting…' };
    if (m.open) medalRunning(m);
  } catch (e) {
    if (!m.open) return toast(e.message, 'error');
    m.setBody(`<p class="field-error">${esc(e.message)}</p>`);
    m.setActions([{ label: 'Close' }]);
  } finally { m.busy = false; }
}
function medalRunning(m) {
  m.setBody(`<div class="medal-progress"><b>Importing your Medal clips…</b><span class="job-text"></span><div class="progress indet"><i></i></div>
    <p class="fine">You can close this window – the import keeps going in the background. Finished clips show up in your library.</p></div>`);
  m.setActions([
    { label: MEDAL.stopping ? 'Stopping…' : 'Stop import', run: medalStop },
    { label: 'Close', kind: 'primary' },
  ]);
  $('.modal-actions .btn', m.el).disabled = MEDAL.stopping;
  renderMedalJob();
}
async function medalStop() {
  if (MEDAL.stopping) return;
  MEDAL.stopping = true;
  const m = medalOpen();
  if (m) medalRunning(m);
  try { await call('medalCancel'); }
  catch (e) { MEDAL.stopping = false; toast(e.message, 'error'); if (medalOpen()) medalRunning(medalOpen()); }
}
function onMedalProgress(d) {
  MEDAL.job = { percent: d.percent, text: d.text };
  renderMedalJob();
}
function onMedalDone(r) {
  MEDAL.job = null;
  MEDAL.stopping = false;
  MEDAL.ended = true;
  loadClips();
  const m = medalOpen();
  if (m) medalSummary(m, r);
  renderMedalJob(m ? null : r);
}
function medalSummary(m, r) {
  const n = +r.imported || 0;
  const stats = [[n, 'imported'], [+r.compressed || 0, 'compressed'], [+r.savedBytes > 0 && fmtSize(+r.savedBytes), 'space saved'], [+r.skipped || 0, 'skipped']]
    .filter(([v], i) => !i || v);
  m.setBody(`<div class="result${n ? '' : ' none'}">${icon(n ? 'success' : 'info')}<div>
      <b>${r.cancelled ? 'Stopped early' : n ? `Imported ${plural(n, 'clip')}` : 'Nothing was imported'}</b>
      ${r.error ? esc(r.error) : r.cancelled ? `${plural(n, 'clip')} made it in before you stopped – they're in your library. Import again to bring in the rest.` : n ? "They're in your library now." : ''}
    </div></div>
    <div class="stats">${stats.map(([v, k]) => `<div><b>${typeof v === 'number' ? v.toLocaleString() : v}</b><span>${k}</span></div>`).join('')}</div>`);
  m.setActions([{ label: 'Done', kind: 'primary' }]);
  $('.modal-actions .btn', m.el)?.focus();
}
/* the dialog's progress, or a small toast while the dialog is closed (click it to reopen) */
function renderMedalJob(done) {
  const j = MEDAL.job, m = medalOpen();
  if (j && m && $('.medal-progress', m.el)) setProgress($('.medal-progress', m.el), { ...j, text: MEDAL.stopping ? 'Stopping after the current clip…' : j.text });
  let t = MEDAL.toast;
  if ((!j || m) && !done) { if (t && !t.classList.contains('done')) { dismiss(t); MEDAL.toast = null; } return; }
  if (!t || t.classList.contains('done')) {
    if (t) dismiss(t);
    clearTimeout(MEDAL.doneTimer);
    t = MEDAL.toast = h('<div class="toast jobtoast medal-toast" role="button" tabindex="0"></div>');
    t.addEventListener('click', () => {
      if (!t.summary) return medalDialog();
      clearTimeout(MEDAL.doneTimer);
      dismiss(t);
      MEDAL.toast = null;
      medalSummary(MEDAL.dlg = openModal({ title: 'Import from Medal', cls: 'wide', onClose: () => renderMedalJob() }), t.summary);
    });
    t.addEventListener('keydown', e => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); t.click(); } });
    E.toasts.append(t);
  }
  if (done) {
    t.classList.add('done');
    t.summary = done;
    t.title = 'Show the summary';
    t.innerHTML = `<div>${icon('success')}<span><b>Medal import ${done.cancelled ? 'stopped' : 'finished'}</b> · ${esc(plural(+done.imported || 0, 'clip'))} imported</span><span class="toast-link">Details</span></div>`;
    MEDAL.doneTimer = setTimeout(() => { if (MEDAL.toast === t) { dismiss(t); MEDAL.toast = null; } }, 15000);
    return;
  }
  if (!$('.progress', t)) {
    t.title = 'Show the Medal import';
    t.innerHTML = '<div><span class="spinner"></span><span><b>Importing from Medal</b> · <span class="job-text"></span></span></div><div class="progress"><i></i></div>';
  }
  setProgress(t, { ...j, text: MEDAL.stopping ? 'Stopping…' : j.text });
}

/* ---------- menus & dropdowns ---------- */
let menu = null;
function openMenu(items, { at, anchor, align = 'left' }) {
  closeMenu();
  const el = h('<div class="menu" role="menu"></div>');
  for (const it of items) {
    if (it === '-') { el.append(h('<div class="menu-sep"></div>')); continue; }
    if (it.el) { el.append(it.el); continue; }
    const b = h(`<button class="menu-item${it.danger ? ' danger' : ''}${it.sub ? ' two' : ''}" role="menuitem">${it.icon ? icon(it.icon) : ''}<span></span>${it.checked ? icon('check', 'check') : it.hint ? `<kbd>${it.hint}</kbd>` : ''}</button>`);
    $('span', b).textContent = it.label;
    if (it.sub) $('span', b).append(Object.assign(document.createElement('small'), { textContent: it.sub }));
    b.disabled = !!it.disabled;
    b.addEventListener('click', () => { if (!it.keepOpen) closeMenu(true); it.run(b); });
    el.append(b);
  }
  document.body.append(el);
  const r = el.getBoundingClientRect();
  let x, y;
  if (anchor) {
    const a = anchor.getBoundingClientRect();
    if (a.width > r.width) el.style.minWidth = `${a.width}px`;
    x = align === 'right' ? a.right - Math.max(r.width, a.width) : a.left;
    y = a.bottom + 6 + r.height > innerHeight - 8 ? a.top - r.height - 6 : a.bottom + 6;
    anchor.classList.add('open');
  } else {
    x = at.x + r.width > innerWidth - 8 ? at.x - r.width : at.x;
    y = at.y + r.height > innerHeight - 8 ? innerHeight - r.height - 8 : at.y;
  }
  el.style.left = `${clamp(x, 8, innerWidth - r.width - 8)}px`;
  el.style.top = `${Math.max(8, y)}px`;
  menu = { el, anchor, restore: document.activeElement };
  ($('.menu-item:has(.check)', el) ?? $('.menu-item:not(:disabled)', el))?.focus({ preventScroll: true });
  el.addEventListener('keydown', e => {
    const items = $$('.menu-item:not(:disabled)', el), i = items.indexOf(document.activeElement);
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      items[(i + (e.key === 'ArrowDown' ? 1 : -1) + items.length) % items.length]?.focus();
    } else if (e.key === 'Home' || e.key === 'End') { e.preventDefault(); items.at(e.key === 'Home' ? 0 : -1)?.focus(); }
    else if (e.key === 'Tab') { e.preventDefault(); closeMenu(true); }
  });
}
function closeMenu(restoreFocus) {
  if (!menu) return;
  const { el, anchor, restore } = menu;
  menu = null;
  el.remove();
  anchor?.classList.remove('open');
  if (restoreFocus) restore?.focus?.({ preventScroll: true });
}
document.addEventListener('pointerdown', e => {
  if (menu && !menu.el.contains(e.target) && !menu.anchor?.contains(e.target)) closeMenu();
}, true);
addEventListener('resize', () => closeMenu());
addEventListener('blur', () => closeMenu());

/* options: [[value, label, sub-text?]], or a function returning them when they depend on the current state */
function dropdown(btn, options, get, set, align) {
  btn.addEventListener('click', () => {
    if (menu?.anchor === btn) return closeMenu();
    const list = typeof options === 'function' ? options() : options;
    openMenu(list.map(([v, label, sub]) => ({ label, sub, checked: v === get(), run: () => set(v) })), { anchor: btn, align });
  });
}
function setDropLabel(btn, options, v, fallback) {
  $('span', btn).textContent = options.find(o => o[0] === v)?.[1] ?? fallback ?? String(v ?? '');
}

/* ---------- modals ---------- */
let modal = null;
function openModal({ title, body = '', actions = [], cls = '', onClose }) {
  modal?.close();
  const el = h(`<div class="modal-back"><div class="modal ${cls}" role="dialog" aria-modal="true"><h2 class="modal-title"></h2><div class="modal-body"></div><div class="modal-actions"></div></div></div>`);
  const restore = document.activeElement;
  const m = {
    el, open: true, busy: false,
    setBody(html) { $('.modal-body', el).innerHTML = html; },
    setActions(list) {
      const bar = $('.modal-actions', el);
      bar.hidden = !list.length;
      bar.replaceChildren(...list.map(a => {
        const b = h(`<button class="btn${a.kind ? ' btn-' + a.kind : ''}"></button>`);
        b.textContent = a.label;
        b.addEventListener('click', () => (a.run ? a.run() : m.close()));
        return b;
      }));
    },
    close(value) {
      if (!m.open) return;
      m.open = false;
      if (modal === m) modal = null;
      el.classList.add('out');
      setTimeout(() => el.remove(), 120);
      restore?.focus?.({ preventScroll: true });
      onClose?.(value);
    },
  };
  $('.modal-title', el).textContent = title;
  m.setBody(body);
  m.setActions(actions);
  el.addEventListener('pointerdown', e => { if (e.target === el && !m.busy) m.close(); });
  el.addEventListener('keydown', e => {
    if (e.key !== 'Tab') return;
    const f = $$('button:not(:disabled), input:not(:disabled)', el).filter(x => x.offsetParent);
    const i = f.indexOf(document.activeElement);
    if (e.shiftKey && i <= 0) { e.preventDefault(); f.at(-1)?.focus(); }
    else if (!e.shiftKey && i === f.length - 1) { e.preventDefault(); f[0]?.focus(); }
  });
  document.body.append(el);
  modal = m;
  ($('[autofocus]', el) ?? $('.modal-actions .btn:last-child', el))?.focus();
  return m;
}
function confirmDialog({ title, text, confirm = 'OK', danger }) {
  return new Promise(resolve => {
    const m = openModal({
      title, body: `<p>${esc(text)}</p>`, onClose: v => resolve(!!v),
      actions: [{ label: 'Cancel' }, { label: confirm, kind: danger ? 'danger' : 'primary', run: () => m.close(true) }],
    });
  });
}

/* ---------- toasts ---------- */
const TOAST_ICON = { success: 'success', error: 'alert', info: 'info' };
function toast(text, kind = 'info') {
  kind = TOAST_ICON[kind] ? kind : 'info';
  const el = h(`<div class="toast ${kind}" role="status">${icon(TOAST_ICON[kind])}<span></span></div>`);
  $('span', el).textContent = text;
  E.toasts.append(el);
  const plain = $$('.toast:not(.jobtoast)', E.toasts);
  if (plain.length > 3) plain[0].remove();
  setTimeout(() => dismiss(el), kind === 'error' ? 5000 : 3000);
}
function dismiss(el) {
  el.classList.add('out');
  setTimeout(() => el.remove(), 160);
}

/* ---------- drag & drop ---------- */
const hasFiles = e => e.dataTransfer?.types.includes('Files');
addEventListener('dragenter', e => {
  if (!hasFiles(e) || modal) return;
  e.preventDefault();
  E.drop.hidden = false;
});
addEventListener('dragover', e => {
  if (!hasFiles(e)) return;
  e.preventDefault();
  e.dataTransfer.dropEffect = modal ? 'none' : 'copy';
});
E.drop.addEventListener('dragleave', e => { if (e.target === E.drop) E.drop.hidden = true; });
addEventListener('drop', e => {
  if (!hasFiles(e)) return;
  e.preventDefault();
  E.drop.hidden = true;
  if (!isNative && !modal && e.dataTransfer.files.length) importDropped(e.dataTransfer.files);
});

/* ---------- keyboard ---------- */
document.addEventListener('keydown', e => {
  if (e.key === 'Escape') return onEscape(e);
  if (modal || menu) return;
  const t = e.target, typing = t.closest?.('input:not([type=range]):not([type=checkbox]):not([type=radio]), textarea');
  if (typing) return;
  if (S.view === 'clip' && !e.ctrlKey && !e.altKey && !e.metaKey) {
    const k = e.key.toLowerCase();
    if (k === ' ' && t.closest('button') && !t.closest('.player')) return;
    if (t.matches?.('input[type=range]') && (k === 'arrowleft' || k === 'arrowright')) return;
    const act = { ' ': togglePlay, k: togglePlay, arrowleft: () => seekBy(-5), arrowright: () => seekBy(5), f: toggleFs, m: toggleMute }[k];
    if (act) { e.preventDefault(); act(); poke(); }
  } else if (!E.viewLibrary.hidden && (e.key === '/' || (e.ctrlKey && e.key.toLowerCase() === 'f'))) {
    e.preventDefault();
    E.search.focus();
    E.search.select();
  }
});
function onEscape(e) {
  if (menu) return closeMenu(true);
  if (modal) { if (!modal.busy) modal.close(); return; }
  if (document.fullscreenElement) return;
  if (e.target === E.search) { if (E.search.value) setQuery(''); else E.search.blur(); return; }
  if (S.view !== 'clip') return;
  back();
}
document.addEventListener('contextmenu', e => { if (!e.target.closest('input')) e.preventDefault(); });

/* ---------- start ---------- */
for (const s of $$('svg[data-i]')) {
  s.setAttribute('viewBox', '0 0 24 24');
  s.setAttribute('aria-hidden', 'true');
  s.innerHTML = ICONS[s.dataset.i];
}
E.grid.innerHTML = '<div class="card sk"><div class="thumb"><div class="ph"></div></div><div class="card-body"><i></i><i></i></div></div>'.repeat(8);
CV.vol = clamp(+(store.get('vol') ?? 1) || 0, 0, 1);
CV.muted = store.get('muted') === '1';
setVolumeUi();
setPlayIcon();
E.fsBtn.innerHTML = icon('expand');
renderSortLabel();
window.LC = {
  $, $$, E, S, SET, CV, isNative, store,
  call, runJob, icon, LOGO, esc, h, clamp, plural,
  fmtDate, fmtDur, fmtTime, fmtSize,
  openModal, confirmDialog, openMenu, closeMenu, dropdown, setDropLabel,
  toast, navigateTo, show, renderSettings, flushAudioMix,
};
call('getState').then(applyState, e => toast(e.message, 'error'));
loadClips();
if (location.hash === '#settings') show('settings'); // opened from the tray's Settings item
else if (location.hash === '#squads') show('squads');
else if (location.hash === '#friends') show('friends');

/* ---------- mock backend: only used when opened in a normal browser ---------- */
function createMock() {
  const MB = 1048576, GB = 1024 * MB, HOUR = 3600e3, now = Date.now();
  const listeners = [];
  const emit = data => setTimeout(() => listeners.forEach(fn => fn({ data })), 0);
  const sleep = ms => new Promise(r => setTimeout(r, ms));
  const copy = v => (v === undefined ? null : structuredClone(v));
  const fail = msg => { throw new Error(msg); };
  const pad = n => String(n).padStart(2, '0');
  const stamp = t => { const d = new Date(t); return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}-${pad(d.getMinutes())}-${pad(d.getSeconds())}`; };
  const thumb = (hue, i) => {
    const y = k => 62 + ((i * 37 + k * 53) % 48);
    return 'data:image/svg+xml,' + encodeURIComponent(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 320 180">
      <defs><linearGradient id="g" x2="0" y2="1"><stop offset="0" stop-color="hsl(${hue},58%,62%)"/><stop offset="1" stop-color="hsl(${hue + 35},45%,24%)"/></linearGradient></defs>
      <rect width="320" height="180" fill="url(#g)"/>
      <circle cx="${60 + (i * 47) % 200}" cy="${38 + (i * 13) % 30}" r="${14 + (i % 3) * 6}" fill="hsl(${hue + 50},90%,88%)" opacity=".8"/>
      <path d="M0 ${y(1)} L70 ${y(2) - 20} L130 ${y(3)} L200 ${y(4) - 30} L260 ${y(5)} L320 ${y(6) - 15} V180 H0Z" fill="hsl(${hue + 190},30%,20%)" opacity=".85"/>
      <path d="M0 ${y(7) + 40} L90 ${y(8) + 22} L170 ${y(9) + 45} L250 ${y(10) + 25} L320 ${y(11) + 40} V180 H0Z" fill="hsl(${hue + 200},35%,10%)"/></svg>`);
  };
  // [title (null = default name), hours ago, height, seconds, source, game, favorite, hue, extra]
  const seeds = [
    ['Ace on Haven', 2, 1080, 30.02, 'recorded', null, true, 205],
    [null, 0.3, 1080, 30.01, 'recorded', null, false, 15, 'lateThumb'],
    [null, 3.5, 720, 30, 'recorded', null, false, 160],
    ['1v4 clutch on Ascent', 20, 1080, 45.2, 'medal', 'Valorant', true, 340],
    [null, 26, 720, 30, 'recorded', null, false, 260, 'noThumb'],
    ['Ceiling shot double tap', 30, 1080, 22.4, 'medal', 'Rocket League', false, 190, 'link'],
    ['No-scope across mid', 50, 1080, 18.6, 'imported', null, false, 30],
    ['Squad wipe at Fragment', 52, 1080, 61, 'medal', 'Apex Legends', false, 5],
    [null, 72, 1080, 30, 'recorded', null, true, 120],
    ['Ragdoll physics moment', 96, 720, 12.3, 'imported', null, false, 290],
    [null, 120, 720, 15, 'recorded', null, false, 230],
    ['Victory royale', 160, 1080, 90, 'medal', 'Fortnite', false, 45],
    ['Boss fight – no damage', 400, 1440, 120.5, 'imported', null, true, 275],
    [null, 9000, 1080, 30, 'recorded', null, false, 100],
  ];
  const mk = ([title, hoursAgo, height, duration, source, game, favorite, hue, extra], i) => {
    const created = now - hoursAgo * HOUR;
    title ??= `Clip ${stamp(created)} ${height}p`;
    return {
      id: title + '.mp4', title, url: '', thumb: extra === 'lateThumb' || extra === 'noThumb' ? null : thumb(hue, i),
      created, size: Math.round(duration * (height / 1080) ** 2 * (1.35 + (i % 5) * 0.08) * MB), duration,
      width: Math.round(height * 16 / 9), height, favorite, source, game,
      link: extra === 'link' ? { url: 'https://files.catbox.moe/k3v9qa.mp4', expires: now + 48 * HOUR } : null, audio: 0,
    };
  };
  // #empty -> start with no clips, #nomedal -> Medal scan finds nothing, #fps144 -> an old settings file with an odd frame rate
  let clips = location.hash.includes('empty') ? [] : seeds.map(mk);
  const settings = {
    hotkeys: [{ key: 'F8', seconds: 30, quality: '720p' }, { key: 'Shift+F8', seconds: 30, quality: 'full' }], fps: +(/fps(\d+)/.exec(location.hash)?.[1] ?? 60),
    mic: true, discord: true, squadSync: true, squadCode: 'k4m9-x2p7-q8wr', squadName: 'filip', maxStorageGB: 20, quality: 'high', startWithWindows: true, clipsFolder: 'C:\\Users\\me\\Videos\\LiteClip', linkExpiry: '24h', accent: '#e5484d',
    serverUrl: 'https://liteclip.labeltranslator.com', voiceNoiseSuppression: true, voiceEchoCancellation: true, voiceAutoGain: true, voiceInputGain: 1, voiceVadThresholdDb: -50, voicePushToTalk: false, voicePttKey: 'V', voiceInputDevice: '', voiceOutputDevice: '', voiceOutputVolume: 1,
  };
  const recText = () => `Recording – last ${Math.max(...settings.hotkeys.map(k => k.seconds))} s`; // the buffer keeps the longest
  const squadPeers = ['fendo', 'bajciboss', '2muff'];
  const buildSquadState = () => {
    if (!settings.discord) return { state: 'off', text: 'Turn on Separate Discord audio first', peers: [] };
    if (!settings.squadSync) return { state: 'off', text: 'Single Discord track active', peers: [] };
    if (!settings.squadCode) return { state: 'needs_code', text: 'Enter or generate a shared Squad code so friends running LiteClip can sync', peers: [] };
    return { state: 'connected', text: `Connected · ${squadPeers.length} friends online: ${squadPeers.join(', ')}`, peers: [...squadPeers] };
  };
  const state = {
    version: '2.6.0', recording: { state: 'recording', text: recText() }, encoder: 'NVIDIA', storage: { usedBytes: 0, capBytes: 0 }, settings, medal: null,
    squad: buildSquadState(),
    display: { refreshHz: 270, matchFps: 135 },
  };
  const usage = () => {
    state.storage.usedBytes = clips.reduce((a, c) => a + c.size, 0) + Math.round(11.4 * GB);
    state.storage.capBytes = settings.maxStorageGB * GB;
    return state;
  };
  const find = id => clips.find(c => c.id === id) ?? fail('That clip no longer exists');
  const unique = base => { let t = base, n = 2; while (clips.some(c => c.title === t)) t = `${base} ${n++}`; return t; };
  async function progress(task, id, label, ms) {
    for (let p = 0; p <= 100; p += 5) {
      emit({ event: 'progress', data: { task, id, percent: p, text: `${label} ${p}%` } });
      await sleep(ms / 20);
    }
  }
  function addFake(n, source, game = null) {
    for (let i = 0; i < n; i++) {
      const title = unique(game ? `${game} highlight` : 'Imported video');
      clips.push({
        id: title + '.mp4', title, url: '', thumb: thumb(Math.floor(Math.random() * 360), clips.length + i),
        created: Date.now() - i * 60e3, size: Math.round((20 + Math.random() * 60) * MB),
        duration: 10 + Math.round(Math.random() * 400) / 10, width: 1920, height: 1080, favorite: false, source, game, link: null, audio: 0,
      });
    }
    emit({ event: 'clipsChanged', data: {} });
    return n;
  }
  const api = {
    getState: () => usage(),
    listClips: () => clips,
    rename({ id, title }) {
      const c = find(id);
      title = title.trim();
      if (/[\\/:*?"<>|]/.test(title)) fail('A name can’t contain any of these characters: \\ / : * ? " < > |');
      if (clips.some(x => x !== c && x.title.toLowerCase() === title.toLowerCase())) fail('A clip with that name already exists');
      return Object.assign(c, { id: title + '.mp4', title });
    },
    setFavorite({ id, favorite }) { return Object.assign(find(id), { favorite }); },
    deleteClip({ id }) { find(id); clips = clips.filter(c => c.id !== id); emit({ event: 'state', data: copy(usage()) }); return null; },
    async trim({ id, start, end, mode }) {
      const c = find(id);
      await progress('trim', id, 'Trimming…', 1600);
      const duration = end - start, size = Math.round(c.size * duration / c.duration);
      if (mode === 'replace') return Object.assign(c, { duration, size });
      const title = unique(`${c.title} (trimmed)`);
      const n = { ...c, id: title + '.mp4', title, created: Date.now(), duration, size, favorite: false, link: null };
      clips.push(n);
      return n;
    },
    async copyForDiscord({ id }) {
      const c = find(id);
      await progress('discord', id, 'Compressing for Discord…', 2000);
      return { sizeMB: Math.min(9.6, Math.round(c.size / MB * 3) / 10) };
    },
    async getLink({ id, expiry }) {
      const c = find(id);
      await progress('link', id, 'Uploading…', 2400);
      const url = `https://files.catbox.moe/${Math.random().toString(36).slice(2, 8)}.mp4`;
      c.link = { url, expires: expiry === 'never' ? null : Date.now() + (expiry === '72h' ? 72 : 24) * HOUR };
      emit({ event: 'clipUpdated', data: copy(c) });
      return { url };
    },
    copyText({ text }) { navigator.clipboard?.writeText(text).catch(() => {}); return null; },
    showInFolder() { emit({ event: 'toast', data: { text: 'Preview mode: Explorer would open here', kind: 'info' } }); return null; },
    openUrl() { emit({ event: 'toast', data: { text: 'Preview mode: the link would open in your browser', kind: 'info' } }); return null; },
    async addVideos() {
      await sleep(700); // pretend the file picker is open
      await progress('import', null, 'Adding videos…', 1200);
      return { added: addFake(2, 'imported') };
    },
    async importDropped(_, files) {
      const n = [...files].filter(f => VIDEO_RE.test(f.name)).length;
      await progress('import', null, `Adding ${n} video${n === 1 ? '' : 's'}…`, 1200);
      return { added: addFake(n, 'imported') };
    },
    async getTimeline({ id }) {
      const c = find(id);
      if (!timelines.has(c)) { await sleep(900); timelines.set(c, fakeTimeline(c)); } // generating takes a moment the first time
      return timelines.get(c);
    },
    setAudio({ id, audio }) { return Object.assign(find(id), { audio }); },
    setAudioMix({ id, mix }) { return Object.assign(find(id), { audio: 0, mix: mix?.length ? mix : null }); },
    generateSquadCode() {
      const ch = 'abcdefghjkmnpqrstuvwxyz23456789';
      const part = () => Array.from({ length: 4 }, () => ch[Math.floor(Math.random() * ch.length)]).join('');
      return { code: `${part()}-${part()}-${part()}` };
    },
    refreshSquad() { state.squad = buildSquadState(); return usage(); },
    async previewUrl({ id }) { await sleep(600); return { url: find(id).url }; },
    medalScan: () => (location.hash.includes('nomedal')
      ? { found: false, folder: null, count: 0, bytes: 0, named: 0, namedBytes: 0, unnamed: 0, unnamedBytes: 0, medalRunning: false, job: null }
      : {
        found: true, folder: 'C:\\Users\\me\\Videos\\Medal\\Clips', count: 2084, bytes: Math.round(114.6 * GB), named: 630, namedBytes: Math.round(40.1 * GB),
        unnamed: 1454, unnamedBytes: Math.round(74.5 * GB), medalRunning: true, job: state.medal,
      }),
    medalImport({ compress }) {
      if (state.medal) fail('A Medal import is already running');
      runMedal(compress !== false);
      return { started: true };
    },
    medalCancel() { medalStop = true; return null; },
    saveSettings({ settings: s }) {
      s = copy(s); // the real bridge serializes messages: don't keep the page's draft objects
      const errors = [], keys = s.hotkeys.map(k => k.key.toLowerCase());
      if (!s.hotkeys.length || s.hotkeys.length > 6) fail('Pick 1 to 6 hotkeys');
      if (new Set(keys).size < keys.length) errors.push("Two hotkeys can't use the same keys – kept the previous ones");
      else if (keys.includes('f12')) errors.push('F12 is already used by another app – kept the previous hotkeys'); // try F12 to see a save error
      if (errors.length) s.hotkeys = settings.hotkeys;
      Object.assign(settings, s);
      state.squad = buildSquadState();
      if (state.recording.state === 'recording') state.recording.text = recText();
      emit({ event: 'state', data: copy(usage()) });
      return { settings, errors };
    },
    pickFolder: () => ({ path: 'D:\\Clips\\LiteClip' }),
    setPaused({ paused }) {
      state.recording = paused ? { state: 'paused', text: 'Paused' } : { state: 'recording', text: recText() };
      return usage();
    },
    windowClosingAck: () => null,
  };
  // timeline: a sprite of fake frames + made-up audio peaks (a few clips have no strip, one track or no audio)
  const timelines = new Map();
  function fakeTimeline(c) {
    const i = clips.indexOf(c), frames = 20, cv = document.createElement('canvas'), g = cv.getContext('2d');
    let seed = i * 7919 + 13;
    const rnd = () => (seed = seed * 16807 % 2147483647) / 2147483647;
    cv.width = 160 * frames;
    cv.height = 90;
    const hue = (i * 47 + 200) % 360;
    for (let k = 0; k < frames; k++) {
      const x = k * 160, hh = hue + k * 4, sky = g.createLinearGradient(0, 0, 0, 90);
      sky.addColorStop(0, `hsl(${hh},55%,60%)`);
      sky.addColorStop(1, `hsl(${hh + 35},45%,22%)`);
      g.fillStyle = sky;
      g.fillRect(x, 0, 160, 90);
      g.fillStyle = `hsl(${hh + 50},90%,86%)`;
      g.beginPath(); g.arc(x + 20 + (k * 37) % 120, 18 + (k * 13) % 22, 7 + (k % 3) * 2, 0, 7); g.fill();
      g.fillStyle = `hsl(${hh + 190},30%,18%)`;
      g.beginPath(); g.moveTo(x, 90);
      for (let s = 0; s <= 4; s++) g.lineTo(x + s * 40, 52 + ((k * 11 + s * 29 + i * 5) % 26));
      g.lineTo(x + 160, 90); g.fill();
      g.strokeStyle = 'rgba(255,255,255,.85)';
      g.lineWidth = 1.5;
      g.beginPath(); g.moveTo(x + 74, 45); g.lineTo(x + 86, 45); g.moveTo(x + 80, 39); g.lineTo(x + 80, 51); g.stroke();
    }
    const noise = base => Array.from({ length: 300 }, () => base * (0.5 + rnd()));
    const game = noise(0.16), u1 = noise(0.015), u2 = noise(0.015), u3 = noise(0.015), mic = noise(0.03);
    for (let b = 0; b < 9; b++) { // gunshots
      const at = Math.floor(rnd() * 290);
      for (let k = 0; k < 10; k++) game[at + k] = Math.max(game[at + k], (0.95 - k * 0.07) * (0.7 + rnd() * 0.3));
    }
    const talk = (arr, bursts) => {
      for (let b = 0; b < bursts; b++) {
        const at = Math.floor(rnd() * 265), len = 14 + Math.floor(rnd() * 24);
        for (let k = 0; k < len && at + k < 300; k++) arr[at + k] = 0.28 + rnd() * 0.5;
      }
    };
    talk(u1, 4); talk(u2, 3); talk(u3, 4); talk(mic, 5);
    const r2 = a => a.map(v => Math.round(Math.min(1, v) * 100) / 100);
    const mix = game.map((v, k) => v * 0.8 + Math.max(u1[k], u2[k], u3[k]) * 0.7 + mic[k] * 0.7);
    const t = c.title;
    return {
      strip: t.startsWith('No-scope') || !c.thumb ? null : cv.toDataURL('image/jpeg', 0.8), frames,
      tracks: t.startsWith('Ragdoll') ? []
        : c.source !== 'recorded' ? [{ index: 0, name: '', kind: 'other', wave: r2(mix) }]
        : i === 2 ? [{ index: 0, name: 'Game', kind: 'game', wave: r2(game) }] // recorded with the mic off
        : i === 1 ? [ // DM call fallback: single Discord track
          { index: 0, name: 'All audio', kind: 'mix', wave: r2(mix) },
          { index: 1, name: 'Game', kind: 'game', wave: r2(game) },
          { index: 2, name: 'Discord', kind: 'discord', wave: r2(u1) },
          { index: 3, name: 'Mic', kind: 'mic', wave: r2(mic) },
        ]
        : [ // Server voice call: separate sub-tracks for each Discord user
          { index: 0, name: 'All audio', kind: 'mix', wave: r2(mix) },
          { index: 1, name: 'Game', kind: 'game', wave: r2(game) },
          { index: 2, name: 'Discord: fendo', kind: 'discord-user', user: 'fendo', wave: r2(u1) },
          { index: 3, name: 'Discord: bajciboss', kind: 'discord-user', user: 'bajciboss', wave: r2(u2) },
          { index: 4, name: 'Discord: 2muff', kind: 'discord-user', user: '2muff', wave: r2(u3) },
          { index: 5, name: 'Mic', kind: 'mic', wave: r2(mic) },
        ],
    };
  }
  // Medal import in the background: progress events + state.medal, then medalDone
  let medalStop = false;
  async function runMedal(compress) {
    medalStop = false;
    const named = 630, unnamed = 1454, steps = 48;
    let done = 0, compressed = 0;
    for (let s = 1; s <= steps && !medalStop; s++) {
      const first = s <= 12, n = first ? Math.round(s / 12 * named) : Math.round((s - 12) / (steps - 12) * unnamed);
      done = first ? n : named + n;
      compressed = first || !compress ? 0 : n;
      const text = compressed ? `Compressing ${n.toLocaleString()} of ${unnamed.toLocaleString()}…` : `Moving ${done.toLocaleString()} of ${(named + unnamed).toLocaleString()}…`;
      state.medal = { percent: Math.round(s / steps * 100), text };
      emit({ event: 'progress', data: { task: 'medal', id: null, ...state.medal } });
      await sleep(first ? 120 : 260);
    }
    state.medal = null;
    addFake(3, 'medal', 'Valorant');
    emit({ event: 'state', data: copy(usage()) });
    emit({ event: 'medalDone', data: { imported: done - 2, compressed, skipped: 2, savedBytes: Math.round(compressed / unnamed * 52.3 * GB), cancelled: medalStop } });
  }
  if (location.hash.includes('medaljob')) runMedal(true); // #medaljob: an import is already running when the window opens

  async function handle({ id, cmd, args }, files) {
    try {
      await sleep(60);
      const fn = api[cmd] || window.__mockSocialApi?.[cmd];
      if (!fn) fail(`Unknown command: ${cmd}`);
      emit({ id, ok: true, result: copy(await fn(args ?? {}, files, { state, emit, usage, thumb })) });
    } catch (e) { emit({ id, ok: false, error: e.message }); }
  }
  // a freshly saved clip gets its thumbnail a moment later, like the real app
  if (clips[1]) setTimeout(() => { clips[1].thumb = thumb(15, 1); emit({ event: 'clipUpdated', data: copy(clips[1]) }); }, 2500);
  return {
    addEventListener: (_, fn) => listeners.push(fn),
    postMessage: msg => handle(msg),
    postMessageWithAdditionalObjects: (msg, files) => handle(msg, files),
  };
}
