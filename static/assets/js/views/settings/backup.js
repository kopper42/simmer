// Settings, Backup: Export backup (with the administrator's option to include accounts and
// preferences) and the way to Import. The controls are views/backup-actions.js, the same ones the
// Library shows to everyone who may read.

import { el, setKids } from '../../core/dom.js';
import { backupActions } from '../backup-actions.js';

/**
 * Fill the Backup section.
 * @param {HTMLElement} body
 */
export function mount(body) {
  setKids(body,
    el('p', { class: 'set-lead' }, 'Restoring after a lost disk, moving to another machine and changing the database are the same steps: install, set up, import a backup.'),
    el('div', { class: 'backup-blocks' }, backupActions()));
}
