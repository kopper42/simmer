//! What a change made in the other app means for a line (docs/SHOPPING_LISTS.md section 6.3),
//! and how an item is written there. Pure code: the dispatcher reads the state and the service
//! (`crate::service::shopping::destination`) applies what [`decide`] answers in one
//! transaction.
//!
//! # Telling changes apart
//!
//! A link (`shopping_sync_link`) keeps what Simmer last sent or last took from there
//! (`pushed_title`, `pushed_checked`, `pushed_note`). A remote item is compared with that, field
//! by field: a remote value equal to it is no change, so Simmer's own pushes never come back as
//! edits. Titles are compared trimmed, with runs of spaces made one and case folded
//! ([`same_title`]), and without an aisle prefix Simmer put in front ([`strip_aisle`]), so a
//! remote that tidies the text does not look like an edit. Whether the line changed in Simmer
//! since is the same comparison of the title it would send now with `pushed_title`.
//!
//! # The table ([`decide`])
//!
//! | Remote | Simmer does |
//! |---|---|
//! | ticked or unticked | the same to the line (taken in `two_way` and `send_and_ticks`); a tick never competes with a change of the text |
//! | title changed, the line unchanged since the last push | the text is read as free text; same food: it becomes the line's `override_text`; another food or no amount: the same, and the line is marked `changed_remote` (two-way only) |
//! | title changed, the line changed too | Simmer's line wins and is sent again; the remote text goes to the history (`remote_title`) |
//! | deleted | two-way: the line is removed (`removed_at`); `send_and_ticks`: the link is dropped and the line is made there again at the next push |
//! | new item, not ticked | two-way: a line of its own with a source of kind `remote`, linked as adopted ([`adopt`]) |
//! | description changed | nothing: Simmer's description is sent again when the line's own changes |
//!
//! After the change is applied the link holds the remote state, so the next comparison finds
//! nothing to send. A line removed in Simmer, or one deleted for good, takes nothing from there.
//!
//! # Decided here where the design is silent
//!
//! * A new remote item always becomes a line of its own, even when its food has a line: one
//!   line has one remote item, and a merge would leave a remote item without a line.
//! * A new remote item that is already ticked is not adopted (it would only land in "In the
//!   cart"); unticked there, it is adopted at the next pull.
//! * Adopted items are updated like Simmer's own (title, tick) but never deleted by Simmer:
//!   removing the line in Simmer, clearing the cart, the day of `keep_ticked_for_a_day` and
//!   unmapping all leave the remote item. Their link stays as a marker, so the item is not
//!   adopted again; it goes when the remote item goes.

use chrono::{DateTime, Utc};

use super::{Direction, RemoteItem};
use crate::db::shopping_sync::LinkRow;

/// A title for comparing: trimmed, spaces made one, case folded.
pub fn norm_title(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// Two titles say the same ([`norm_title`]).
pub fn same_title(a: &str, b: &str) -> bool {
    norm_title(a) == norm_title(b)
}

/// The separator of the aisle prefix (`aisle_in_title`): "Produce: 2 lemons".
pub const AISLE_SEPARATOR: &str = ": ";

/// The title sent: the item's title, with its aisle in front when `on`.
pub fn title_with_aisle(title: &str, aisle: Option<&str>, on: bool) -> String {
    match aisle.map(str::trim).filter(|a| on && !a.is_empty()) {
        Some(a) => format!("{a}{AISLE_SEPARATOR}{title}"),
        None => title.to_string(),
    }
}

/// A title without an aisle prefix Simmer may have put in front (any of `aisles`, case
/// ignored).
pub fn strip_aisle<'a>(title: &'a str, aisles: &[String]) -> &'a str {
    let t = title.trim();
    for a in aisles {
        let a = a.trim();
        if a.is_empty() || t.len() <= a.len() {
            continue;
        }
        if t.is_char_boundary(a.len()) && t[..a.len()].eq_ignore_ascii_case(a) {
            let rest = &t[a.len()..];
            if let Some(r) = rest.strip_prefix(AISLE_SEPARATOR.trim_end()) {
                return r.trim_start();
            }
        }
    }
    t
}

/// The description sent: the line's note, the notes of its sources, and the recipes it is
/// for, one per line. None when `on` is off or there is nothing to say.
pub fn description(note: Option<&str>, source_notes: &[String], recipes: &[String], on: bool) -> Option<String> {
    if !on {
        return None;
    }
    let mut lines: Vec<String> = vec![];
    if let Some(n) = note.map(str::trim).filter(|n| !n.is_empty()) {
        lines.push(n.to_string());
    }
    let mut notes: Vec<&str> = vec![];
    for n in source_notes.iter().map(|n| n.trim()).filter(|n| !n.is_empty()) {
        if !notes.iter().any(|x| x.eq_ignore_ascii_case(n)) {
            notes.push(n);
        }
    }
    if !notes.is_empty() {
        lines.push(notes.join(", "));
    }
    let mut rs: Vec<&str> = vec![];
    for r in recipes.iter().map(|r| r.trim()).filter(|r| !r.is_empty()) {
        if !rs.contains(&r) {
            rs.push(r);
        }
    }
    if !rs.is_empty() {
        lines.push(format!("For: {}", rs.join(", ")));
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// A line as the rules see it.
#[derive(Debug, Clone, PartialEq)]
pub struct Local {
    /// Removed in Simmer (`removed_at`).
    pub removed: bool,
    pub checked: bool,
    /// The title Simmer would send now.
    pub title: String,
    pub food_key: String,
}

/// One change to a line, from the other app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// Tick (true) or untick (false) the line.
    Tick(bool),
    /// Remove the line (`removed_at`).
    Remove,
    /// The text typed there becomes the line's `override_text`; `same_food` false marks the
    /// line `changed_remote`.
    Retitle { text: String, same_food: bool },
    /// The line changed in Simmer too: Simmer's wins; the remote text is only recorded.
    TitleRejected { remote: String },
}

/// What becomes of the link.
#[derive(Debug, Clone, PartialEq)]
pub enum LinkAfter {
    /// Store it as given (the remote state taken).
    Keep(LinkRow),
    /// Drop it (the remote item is gone).
    Drop,
}

/// The answer of [`decide`].
#[derive(Debug, Clone, PartialEq)]
pub struct Decision {
    pub changes: Vec<Change>,
    pub link: LinkAfter,
}

/// What a remote item (`None`: deleted there) means for its linked line (`None`: deleted for
/// good in Simmer), by the table of the module documentation. `aisles` are the aisle names an
/// aisle prefix may use; `now` is when the remote tick was seen.
pub fn decide(link: &LinkRow, remote: Option<&RemoteItem>, local: Option<&Local>, dir: Direction, aisles: &[String], now: DateTime<Utc>) -> Decision {
    let Some(r) = remote else {
        let changes = match (local, dir) {
            (Some(l), Direction::TwoWay) if !l.removed => vec![Change::Remove],
            _ => vec![],
        };
        return Decision { changes, link: LinkAfter::Drop };
    };
    let mut new = link.clone();
    new.remote_etag = r.etag.clone().or(new.remote_etag);
    let Some(l) = local.filter(|l| !l.removed) else {
        // the line is removed or gone: nothing comes back to it
        return Decision { changes: vec![], link: LinkAfter::Keep(new) };
    };
    let mut changes = vec![];
    if r.checked != link.pushed_checked {
        if dir.pulls() {
            if l.checked != r.checked {
                changes.push(Change::Tick(r.checked));
            }
            new.remote_checked_at = if r.checked { Some(now) } else { None };
        }
        // send only: the link takes the remote state, so the next comparison puts Simmer's back
        new.pushed_checked = r.checked;
    }
    if dir != Direction::TwoWay {
        // a title changed there is not taken: the link takes it, so the next comparison sends
        // Simmer's text again
        if !same_title(strip_aisle(&r.title, aisles), strip_aisle(&link.pushed_title, aisles)) {
            new.pushed_title = r.title.trim().to_string();
        }
    } else {
        let remote_text = strip_aisle(&r.title, aisles);
        let pushed_text = strip_aisle(&link.pushed_title, aisles);
        if !remote_text.is_empty() && !same_title(remote_text, pushed_text) {
            let local_text = strip_aisle(&l.title, aisles);
            if same_title(local_text, pushed_text) {
                let read = crate::shopping::parse_free_text(remote_text);
                let same_food = read.amount.is_some() && read.food_key == l.food_key;
                changes.push(Change::Retitle { text: read.text, same_food });
                new.pushed_title = r.title.trim().to_string();
            } else {
                changes.push(Change::TitleRejected { remote: r.title.trim().to_string() });
            }
        }
    }
    Decision { changes, link: LinkAfter::Keep(new) }
}

/// Whether a remote item without a link becomes a line: two-way only, and not when it is
/// ticked there already.
pub fn adopt(r: &RemoteItem, dir: Direction) -> bool {
    dir == Direction::TwoWay && !r.checked && !r.title.trim().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn link(title: &str, checked: bool) -> LinkRow {
        LinkRow {
            item_id: Uuid::nil(),
            remote_list: "l".into(),
            remote_id: "r1".into(),
            remote_etag: None,
            pushed_title: title.into(),
            pushed_checked: checked,
            pushed_note: None,
            pushed_category: None,
            remote_checked_at: None,
            owned: true,
        }
    }

    fn remote(title: &str, checked: bool) -> RemoteItem {
        RemoteItem { id: "r1".into(), title: title.into(), checked, description: None, etag: Some("e2".into()) }
    }

    fn local(title: &str, checked: bool) -> Local {
        Local { removed: false, checked, title: title.into(), food_key: "lemon".into() }
    }

    #[test]
    fn own_pushes_and_tidied_titles_are_no_change() {
        let now = Utc::now();
        let d = decide(&link("2 Lemons", false), Some(&remote("  2   lemons ", false)), Some(&local("2 Lemons", false)), Direction::TwoWay, &[], now);
        assert!(d.changes.is_empty(), "{d:?}");
        let aisles = vec!["Produce".to_string()];
        let d = decide(&link("Produce: 2 lemons", false), Some(&remote("2 lemons", false)), Some(&local("Produce: 2 lemons", false)), Direction::TwoWay, &aisles, now);
        assert!(d.changes.is_empty(), "an aisle prefix the remote dropped is no change: {d:?}");
    }

    #[test]
    fn the_table() {
        let now = Utc::now();
        let l = link("2 lemons", false);
        // ticked there
        let d = decide(&l, Some(&remote("2 lemons", true)), Some(&local("2 lemons", false)), Direction::SendAndTicks, &[], now);
        assert_eq!(d.changes, vec![Change::Tick(true)]);
        let LinkAfter::Keep(k) = &d.link else { panic!() };
        assert!(k.pushed_checked && k.remote_checked_at == Some(now) && k.remote_etag.as_deref() == Some("e2"));
        // already ticked here too: no change, link follows
        let d = decide(&l, Some(&remote("2 lemons", true)), Some(&local("2 lemons", true)), Direction::TwoWay, &[], now);
        assert!(d.changes.is_empty());
        // send_only takes nothing; the link takes the remote state, so Simmer's goes back there
        let d = decide(&l, Some(&remote("3 lemons", true)), Some(&local("2 lemons", false)), Direction::SendOnly, &[], now);
        assert!(d.changes.is_empty());
        let LinkAfter::Keep(k) = &d.link else { panic!() };
        assert!(k.pushed_checked && k.pushed_title == "3 lemons" && k.remote_checked_at.is_none(), "{k:?}");
        // title: same food, other food, unreadable; send_and_ticks takes no titles
        let d = decide(&l, Some(&remote("3 lemons", false)), Some(&local("2 lemons", false)), Direction::TwoWay, &[], now);
        assert_eq!(d.changes, vec![Change::Retitle { text: "3 lemons".into(), same_food: true }]);
        let d = decide(&l, Some(&remote("2 limes", false)), Some(&local("2 lemons", false)), Direction::TwoWay, &[], now);
        assert_eq!(d.changes, vec![Change::Retitle { text: "2 limes".into(), same_food: false }]);
        let d = decide(&l, Some(&remote("the big ones", false)), Some(&local("2 lemons", false)), Direction::TwoWay, &[], now);
        assert_eq!(d.changes, vec![Change::Retitle { text: "the big ones".into(), same_food: false }]);
        let d = decide(&l, Some(&remote("3 lemons", false)), Some(&local("2 lemons", false)), Direction::SendAndTicks, &[], now);
        assert!(d.changes.is_empty());
        // both changed: Simmer wins, the link keeps what was pushed
        let d = decide(&l, Some(&remote("3 lemons", false)), Some(&local("5 lemons", false)), Direction::TwoWay, &[], now);
        assert_eq!(d.changes, vec![Change::TitleRejected { remote: "3 lemons".into() }]);
        let LinkAfter::Keep(k) = &d.link else { panic!() };
        assert_eq!(k.pushed_title, "2 lemons");
        // deleted there
        assert_eq!(decide(&l, None, Some(&local("2 lemons", false)), Direction::TwoWay, &[], now), Decision { changes: vec![Change::Remove], link: LinkAfter::Drop });
        assert_eq!(decide(&l, None, Some(&local("2 lemons", false)), Direction::SendAndTicks, &[], now).changes, vec![]);
        // a removed line takes nothing
        let removed = Local { removed: true, ..local("2 lemons", false) };
        assert!(decide(&l, Some(&remote("3 lemons", true)), Some(&removed), Direction::TwoWay, &[], now).changes.is_empty());
        assert!(adopt(&remote("milk", false), Direction::TwoWay) && !adopt(&remote("milk", true), Direction::TwoWay) && !adopt(&remote("milk", false), Direction::SendAndTicks));
    }

    #[test]
    fn titles_and_descriptions() {
        assert_eq!(title_with_aisle("2 lemons", Some("Produce"), true), "Produce: 2 lemons");
        assert_eq!(title_with_aisle("2 lemons", Some("Produce"), false), "2 lemons");
        assert_eq!(strip_aisle("produce: 3 lemons", &["Produce".into()]), "3 lemons");
        assert_eq!(strip_aisle("Produce stand", &["Produce".into()]), "Produce stand");
        assert_eq!(description(Some("ripe"), &["chopped".into(), "Chopped".into()], &["Soup".into(), "Soup".into(), "Pasta".into()], true).as_deref(), Some("ripe\nchopped\nFor: Soup, Pasta"));
        assert_eq!(description(Some("ripe"), &[], &[], false), None);
        assert_eq!(description(None, &[], &[], true), None);
    }
}
