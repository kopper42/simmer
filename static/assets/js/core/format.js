// Formatting helpers: minutes, quantities, byte sizes, clock times, dates, counts.

/**
 * Minutes as text: 45 -> "45 min", 60 -> "1 h", 75 -> "1 h 15 min"; null/undefined -> null.
 * @param {number|null|undefined} m
 * @returns {string|null}
 */
export function mins(m) {
  if (m == null) return null;
  if (m < 60) return `${m} min`;
  return `${Math.floor(m / 60)} h` + (m % 60 ? ` ${m % 60} min` : '');
}

/**
 * A quantity with its unit: ("200", "g") -> "200 g". A leading "=" (fixed quantity marker) is
 * dropped; missing parts are left out; both missing -> "".
 * @param {string|number|null|undefined} q
 * @param {string|null|undefined} u
 * @returns {string}
 */
export function qtyText(q, u) {
  return [q ? String(q).replace(/^=\s*/, '') : null, u].filter(Boolean).join(' ');
}

/**
 * A byte size: 5000 -> "5 KB", 3500000 -> "3.3 MB" (never "0 KB").
 * @param {number} n
 * @returns {string}
 */
export function fmtBytes(n) {
  return n >= 1048576 ? (n / 1048576).toFixed(1) + ' MB' : Math.max(1, Math.round(n / 1024)) + ' KB';
}

/**
 * Seconds as a countdown clock: 59 -> "0:59", 600 -> "10:00", 3725 -> "1:02:05".
 * @param {number} s
 * @returns {string}
 */
export function fmtClock(s) {
  s = Math.max(0, Math.round(s));
  const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60), x = s % 60;
  return (h ? h + ':' + String(m).padStart(2, '0') : m) + ':' + String(x).padStart(2, '0');
}

/**
 * Seconds as words for screen readers and labels: 90 -> "1 minute 30 seconds", 600 -> "10 minutes".
 * @param {number} s
 * @returns {string}
 */
export function durationWords(s) {
  s = Math.max(0, Math.round(s));
  const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60), x = s % 60;
  const part = (n, w) => (n ? `${n} ${w}${n === 1 ? '' : 's'}` : null);
  return [part(h, 'hour'), part(m, 'minute'), part(x, 'second')].filter(Boolean).join(' ') || '0 seconds';
}

/**
 * A date-time in the browser's locale ("5.12.2026, 19:46" style); '' for a missing or bad value.
 * @param {string|number|Date|null|undefined} v
 * @returns {string}
 */
export function fmtDateTime(v) {
  if (v == null || v === '') return '';
  const d = new Date(v);
  return Number.isNaN(d.getTime()) ? '' : d.toLocaleString();
}

/**
 * "1 recipe" / "3 recipes". Pass `many` for irregular plurals.
 * @param {number} n
 * @param {string} one
 * @param {string} [many]
 * @returns {string}
 */
export function plural(n, one, many) {
  return `${n} ${n === 1 ? one : (many || one + 's')}`;
}

/**
 * The first 8 characters of a Git object id ('' for none).
 * @param {string|null|undefined} sha
 * @returns {string}
 */
export const shortSha = (sha) => (sha || '').slice(0, 8);

/**
 * A time relative to now, in a few words: "just now", "4 min ago", "2 h ago", "3 days ago", and
 * for a time ahead "in 30 s", "in 5 min", "in 2 h". Older than a week (or further ahead than a
 * day): the date and time as fmtDateTime() gives them. '' for a missing or bad value.
 * @param {string|number|Date|null|undefined} v
 * @param {number} [now] the time to count from (ms), for tests
 * @returns {string}
 */
export function relTime(v, now = Date.now()) {
  if (v == null || v === '') return '';
  const t = new Date(v).getTime();
  if (Number.isNaN(t)) return '';
  const s = Math.round((t - now) / 1000);
  const a = Math.abs(s);
  if (s > 0) {
    if (a < 60) return `in ${a} s`;
    if (a < 3600) return `in ${Math.round(a / 60)} min`;
    if (a < 86400) return `in ${Math.round(a / 3600)} h`;
    return fmtDateTime(v);
  }
  if (a < 45) return 'just now';
  if (a < 3600) return `${Math.max(1, Math.round(a / 60))} min ago`;
  if (a < 86400) return `${Math.round(a / 3600)} h ago`;
  if (a < 7 * 86400) return plural(Math.round(a / 86400), 'day') + ' ago';
  return fmtDateTime(v);
}

/**
 * A message of the server as a sentence: a capital first letter (unless it starts with the name
 * of a setting, a file or an address, which keep their spelling) and a full stop.
 * @param {string} message
 * @returns {string}
 */
export function say(message) {
  const m = String(message || '').trim();
  if (!m) return 'The server gave no reason.';
  const first = m.split(/\s/, 1)[0];
  const name = /[._/\\{}=:@]/.test(first.replace(/[:.,;]$/, ''));
  return (name ? m : m[0].toUpperCase() + m.slice(1)) + (/[.!?]$/.test(m) ? '' : '.');
}
