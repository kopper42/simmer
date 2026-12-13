// The safe Markdown subset for AI answers. This module holds the app's ONLY
// HTML sink (setMarkdown); tests/ui/security.test.cjs enforces that.

/**
 * Escape &, <, >, " and ' for HTML.
 * @param {any} s
 * @returns {string}
 */
export function escapeHtml(s) {
  return String(s).replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
}

/**
 * Markdown subset -> HTML string. Escapes EVERYTHING first, then adds a fixed set of
 * attribute-free tags: `code`, **strong**, *em*, "### heading" (as strong), "- item" (as "• item"),
 * newlines as <br>. Links are not supported (they stay literal text).
 * @param {string} s
 * @returns {string}
 */
export function renderMd(s) {
  let t = escapeHtml(s);
  t = t.replace(/`([^`]+)`/g, '<code>$1</code>');
  t = t.replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>');
  t = t.replace(/\*([^*]+)\*/g, '<em>$1</em>');
  t = t.replace(/^### (.+)$/gm, '<strong>$1</strong>');
  t = t.replace(/^- (.+)$/gm, '• $1');
  return t.replace(/\n/g, '<br>');
}

/**
 * Render an AI answer into `node` with renderMd (the one sanctioned innerHTML use).
 * @param {Element} node
 * @param {string} text untrusted model output
 * @returns {Element} the node
 */
export function setMarkdown(node, text) {
  node.innerHTML = renderMd(String(text ?? ''));
  return node;
}
