// The Screen Wake Lock (the screen does not dim or lock while a recipe is being read or cooked):
// one helper for cook mode, which always asks for it, and for the recipe page's "Keep screen on".
// Stores nothing; the recipe page keeps its own choice (views/recipe.js).

/** Whether this browser has the Screen Wake Lock API (it needs a secure context). */
export function wakeLockSupported() {
  return !!(navigator.wakeLock && typeof navigator.wakeLock.request === 'function');
}

/**
 * Ask for the Screen Wake Lock now and again whenever the page becomes visible (the browser drops
 * it when the tab is hidden), until `release()`. Silent where unsupported. `onChange(held)` drives
 * an indicator such as "Screen stays on"; `onRefused()` is called when the browser says no (battery
 * saver, a permission policy), which is otherwise silent too.
 * @param {(held: boolean) => void} onChange
 * @param {{ onRefused?: () => void }} [opts]
 * @returns {{ release: () => void }}
 */
export function wakeLock(onChange, { onRefused } = {}) {
  let sentinel = null, wanted = true;
  const held = () => !!sentinel && !sentinel.released;
  const acquire = async () => {
    if (!wanted || !wakeLockSupported() || document.visibilityState !== 'visible' || held()) return;
    let s;
    try { s = await navigator.wakeLock.request('screen'); } catch {
      if (wanted && onRefused) onRefused();
      return;
    }
    if (!s) return;
    if (!wanted) { try { await s.release(); } catch { /* gone already */ } return; }
    sentinel = s;
    try {
      s.addEventListener('release', () => { if (sentinel === s) sentinel = null; onChange(held()); });
    } catch { /* no events */ }
    onChange(held());
  };
  const onVis = () => { if (document.visibilityState === 'visible') acquire(); };
  document.addEventListener('visibilitychange', onVis);
  acquire();
  return {
    release() {
      wanted = false;
      document.removeEventListener('visibilitychange', onVis);
      const s = sentinel;
      sentinel = null;
      if (s && !s.released) { try { Promise.resolve(s.release()).catch(() => {}); } catch { /* gone already */ } }
      onChange(false);
    },
  };
}
