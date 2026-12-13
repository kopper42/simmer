// Applies the stored colour theme before the first paint (docs/UI_HANDBOOK.md).
// A classic script loaded synchronously in <head> before the stylesheets: it reads
// localStorage["simmer-theme"] and sets data-palette / data-theme on <html>, so the page never
// flashes the wrong colours. Anything missing or invalid means the defaults (Paprika, match the
// device). core/themes.js takes over once the app has started; keep the ids in step with it.
(function () {
  var palettes = ['paprika', 'sage', 'saffron', 'blueberry', 'plum', 'charcoal'];
  var modes = ['auto', 'light', 'dark'];
  var palette = 'paprika';
  var mode = 'auto';
  try {
    var v = JSON.parse(window.localStorage.getItem('simmer-theme'));
    if (v && typeof v === 'object') {
      if (palettes.indexOf(v.palette) >= 0) palette = v.palette;
      if (modes.indexOf(v.mode) >= 0) mode = v.mode;
    }
  } catch (e) { /* defaults */ }
  var root = document.documentElement;
  root.setAttribute('data-palette', palette);
  if (mode === 'auto') root.removeAttribute('data-theme');
  else root.setAttribute('data-theme', mode);
})();
