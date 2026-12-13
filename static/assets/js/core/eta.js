// How long an AI request usually takes, learned by the server from recent successful calls
// (GET /api/ai/status, src/ai_timing.rs). Used by the waiting states of Ask, smart scaling,
// drafts and pictures made by AI: they start the real request first, ask for the estimate in
// parallel and swap the sentence in when it arrives. Without an estimate they keep their
// generic wording.

import { api } from './api.js';

/**
 * The server's estimate for one task, or null on any problem (never throws).
 * @param {'draft_text'|'draft_picture'|'ask'|'scale'|'picture_gen'} task
 * @returns {Promise<{ task: string, model: string|null, state: 'cold'|'warm'|'unknown', busy: boolean, samples: number, typical_secs: number|null, upper_secs: number|null, idle_cold_secs: number }|null>}
 */
export async function fetchEta(task) {
  try {
    const v = await api('/api/ai/status?task=' + encodeURIComponent(task));
    return v && typeof v === 'object' ? v : null;
  } catch {
    return null;
  }
}

/**
 * A duration in plain words: under a minute to the nearest 5 seconds ("about 20 seconds"),
 * from a minute on to half minutes ("about 1½ minutes", "about 3 minutes").
 * @param {number} secs
 * @returns {string}
 */
export function aboutText(secs) {
  if (secs < 57.5) {
    const s = Math.max(5, Math.round(secs / 5) * 5);
    return `about ${s} seconds`;
  }
  const halves = Math.max(2, Math.round(secs / 30));
  const whole = Math.floor(halves / 2);
  const n = halves % 2 ? `${whole}½` : String(whole);
  return `about ${n} ${halves === 2 ? 'minute' : 'minutes'}`;
}

/**
 * One plain sentence from an estimate, or null when there is none (the caller keeps its own
 * wording). Example: "Usually about 20 seconds, sometimes up to 1½ minutes."
 * @param {{ state?: string, busy?: boolean, typical_secs?: number|null, upper_secs?: number|null }|null} eta
 * @returns {string|null}
 */
export function etaText(eta) {
  if (!eta || typeof eta.typical_secs !== 'number' || !Number.isFinite(eta.typical_secs)) return null;
  const typical = eta.typical_secs;
  let line = `Usually ${aboutText(typical)}`;
  const upper = eta.upper_secs;
  if (typeof upper === 'number' && upper >= typical * 1.5) {
    const up = aboutText(upper).replace(/^about /, '');
    if (up !== aboutText(typical).replace(/^about /, '')) line += `, sometimes up to ${up}`;
  }
  line += '.';
  if (eta.state === 'cold') line = 'The model has been idle, so the first answer is slower: ' + line.charAt(0).toLowerCase() + line.slice(1);
  if (eta.busy) line = 'Another request is running first. ' + line;
  return line;
}

/**
 * Ask for the estimate of `task` and hand its sentence to `apply` if it arrives while `node`
 * is still on the page. Nothing happens without an estimate.
 * @param {string} task
 * @param {Node} node
 * @param {(sentence: string) => void} apply
 */
export function whenEta(task, node, apply) {
  fetchEta(task).then((eta) => {
    const s = etaText(eta);
    if (s && node.isConnected) apply(s);
  });
}
