// The entry points of Export backup and Import (docs/BACKUP.md), shared by the Library (where
// everyone who may read finds them) and Settings, Backup (where an administrator looks for them).
//
// - "Export backup" is a plain link to GET /api/backup/export: the browser streams the archive to
//   a file, so a large collection is never held in the page's memory. Everyone who may read.
//   The archive also holds the shopping lists for a visitor who may see them (`shopping_read`, or
//   the administrator role; the server decides, this only says so).
// - "Export with accounts" (GET /api/backup/export/full) is shown to administrators only (the
//   role, also where `access.admin = "user"` gives every user the admin group; and not while
//   that group is off), with what that file holds and that it should be kept private.
// - "Import" leads to #/import, for everyone who may add.

import { el } from '../core/dom.js';
import * as state from '../core/state.js';
import { link } from '../core/router.js';
import { button } from '../core/ui.js';

/**
 * The export and import controls for this visitor, as a list of blocks (empty when the visitor
 * may neither read nor add).
 * @returns {HTMLElement[]}
 */
export function backupActions() {
  const out = [];
  if (state.can('read')) {
    const lists = state.can('shopping_read') || state.isAdmin() ? ' It also holds the shopping lists, with their staples and aisles.' : '';
    out.push(el('div', { class: 'backup-block backup-export' },
      el('h3', {}, 'Export backup'),
      el('p', { class: 'muted' }, 'One .zip file with every recipe, the pictures they use, and the tag and category definitions. Unpacked, it is a plain folder of Cooklang files.' + lists + ' It does not hold the change history or the server’s settings.'),
      el('div', { class: 'btn-row' }, button({ label: 'Export backup', icon: 'download', variant: 'primary', href: '/api/backup/export', attrs: { download: '' } }))));
    if (state.isAdmin() && state.can('admin')) {
      out.push(el('div', { class: 'backup-block backup-export-full' },
        el('h3', {}, 'Export with accounts'),
        el('p', { class: 'muted', id: 'backup-full-note' }, 'The same backup, and also every account’s name, role and password hash, and people’s colour themes. Keep this file as private as a password file.'),
        el('div', { class: 'btn-row' }, button({ label: 'Export with accounts', icon: 'download', href: '/api/backup/export/full', attrs: { download: '', 'aria-describedby': 'backup-full-note' } }))));
    }
  }
  if (state.can('add')) {
    out.push(el('div', { class: 'backup-block backup-import' },
      el('h3', {}, 'Import'),
      el('p', { class: 'muted' }, 'Bring in a backup, a zip of recipe files, or single .cook files. You see what would happen first, and choose what to do with recipes that are already here.'),
      el('div', { class: 'btn-row' }, button({ label: 'Import recipes or a backup', icon: 'upload', href: link.import() }))));
  }
  return out;
}
