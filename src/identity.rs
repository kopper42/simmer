//! Recipe identity (stable recipe ids): the pure rules.
//!
//! * A file that carries a valid `id` in its metadata ([`crate::metadata_edit::get_recipe_id`]:
//!   YAML front matter wins, a `>> id:` line is read only when front matter has none) is
//!   identified by that **persistent** id.
//! * Any other file is **un-normalised** and is addressed by its **path-derived** id: the
//!   UUID v5 of the raw repo-relative path (forward slashes, `.cook` included, case
//!   preserved, no Unicode normalisation) in the namespace [`UUID_NAMESPACE`]
//!   (`72656369-7065-2d73-6572-7665722d7631`, the ASCII bytes `recipe-server-v1`). This is
//!   exactly the id every recipe had before persistent ids existed.
//! * Persistent ids take precedence: an un-normalised file whose path-derived id equals
//!   some file's persistent id is *shadowed* (addressable by path only). This is the
//!   "rename, then a new file appears at the old path" case.
//! * Two or more files carrying the same persistent id are a *conflict*. At most one of
//!   them keeps the id for id-addressed reads: the one that carried it first in history
//!   ([`pick_winner`]; the history lookup itself is in `service::ids`). Writes addressed by
//!   a conflicting id are always refused.
//!
//! New recipes get a random UUID v4 (never path-derived); normalisation writes the current
//! path-derived id unless another file already holds it ([`plan_normalisation`]).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

use uuid::Uuid;

use crate::metadata_edit::{self as me, MetaError};

/// Namespace of path-derived ids (`recipe-server-v1` in ASCII).
pub const UUID_NAMESPACE: Uuid = Uuid::from_u128(0x7265_6369_7065_2d73_6572_7665_722d_7631);

/// The path-derived id of `path`: UUID v5 over the raw path bytes.
pub fn path_id(path: &str) -> Uuid {
    Uuid::new_v5(&UUID_NAMESPACE, path.as_bytes())
}

/// Where a file's id comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IdSource {
    /// A valid `id` in the file's metadata.
    Persistent,
    /// No valid `id`: the UUID v5 of the path.
    Path,
}

impl IdSource {
    pub fn as_str(self) -> &'static str {
        match self {
            IdSource::Persistent => "persistent",
            IdSource::Path => "path",
        }
    }
}

/// What the metadata says about the id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeclaredId {
    Valid(Uuid),
    Absent,
    /// An `id` key is present but cannot be read as an id (not a UUID, duplicated, a list,
    /// unreadable front matter, ...). The file is treated as un-normalised.
    Invalid(String),
}

/// Read the declared id of a file.
pub fn declared_id(src: &str) -> DeclaredId {
    match me::get_recipe_id(src) {
        Ok(Some(u)) => DeclaredId::Valid(u),
        Ok(None) => DeclaredId::Absent,
        Err(e) => {
            if me::entry_line_spans(src, &[me::ID_KEY]).is_empty() {
                DeclaredId::Absent
            } else {
                DeclaredId::Invalid(e.to_string())
            }
        }
    }
}

/// The id a file claims and where it comes from.
pub fn effective_id(path: &str, src: &str) -> (Uuid, IdSource) {
    match declared_id(src) {
        DeclaredId::Valid(u) => (u, IdSource::Persistent),
        _ => (path_id(path), IdSource::Path),
    }
}

/// How a file relates to the id it claims, after looking at every file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IdState {
    /// The only claimant: the id resolves to this file.
    Unique,
    /// One of several claimants; it carried the id first and keeps it for reads.
    Winner,
    /// One of several claimants; another file won. Path only.
    Loser,
    /// One of several claimants; history cannot decide. Path only.
    Ambiguous,
    /// Un-normalised file whose path-derived id is another file's persistent id. Path only.
    Shadowed,
}

impl IdState {
    pub fn as_str(self) -> &'static str {
        match self {
            IdState::Unique => "unique",
            IdState::Winner => "winner",
            IdState::Loser => "loser",
            IdState::Ambiguous => "ambiguous",
            IdState::Shadowed => "shadowed",
        }
    }

    /// Whether an id-addressed READ resolves to the file.
    pub fn resolves(self) -> bool {
        matches!(self, IdState::Unique | IdState::Winner)
    }
}

/// One indexed file as the identity rules see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdClaim {
    pub path: String,
    pub id: Uuid,
    pub source: IdSource,
    pub blob_sha: String,
}

/// Persistent ids claimed by more than one file: id -> paths (sorted, byte order).
pub fn conflicts(claims: &[IdClaim]) -> BTreeMap<Uuid, Vec<String>> {
    let mut by_id: BTreeMap<Uuid, Vec<String>> = BTreeMap::new();
    for c in claims.iter().filter(|c| c.source == IdSource::Persistent) {
        by_id.entry(c.id).or_default().push(c.path.clone());
    }
    by_id.retain(|_, v| v.len() > 1);
    for v in by_id.values_mut() {
        v.sort();
    }
    by_id
}

/// The state of every file, given the winner of each conflict (`winners[id]`, `None` when
/// history cannot decide). Depends only on the claims and the winners, never on earlier
/// states, so an incremental index and a rebuild agree.
pub fn resolve_states(claims: &[IdClaim], winners: &HashMap<Uuid, Option<String>>) -> HashMap<String, IdState> {
    let persistent: HashMap<Uuid, usize> = claims.iter().filter(|c| c.source == IdSource::Persistent).fold(HashMap::new(), |mut m, c| {
        *m.entry(c.id).or_default() += 1;
        m
    });
    claims
        .iter()
        .map(|c| {
            let n = persistent.get(&c.id).copied().unwrap_or(0);
            let state = match c.source {
                IdSource::Path if n > 0 => IdState::Shadowed,
                IdSource::Path => IdState::Unique,
                IdSource::Persistent if n <= 1 => IdState::Unique,
                IdSource::Persistent => match winners.get(&c.id).cloned().flatten() {
                    Some(w) if w == c.path => IdState::Winner,
                    Some(_) => IdState::Loser,
                    None => IdState::Ambiguous,
                },
            };
            (c.path.clone(), state)
        })
        .collect()
}

/// The winner of a conflict from each path's position in history: `Some(n)` is the
/// first-parent generation number of the earliest commit at which the file at that path
/// carried the id; `None` means history could not tell for that path. The smallest
/// generation wins; equal generations are broken by byte-wise path order. If any path is
/// undecided, nobody wins.
pub fn pick_winner(candidates: &[(String, Option<u64>)]) -> Option<String> {
    if candidates.is_empty() || candidates.iter().any(|(_, g)| g.is_none()) {
        return None;
    }
    candidates.iter().min_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0))).map(|(p, _)| p.clone())
}

/// Moves to apply to the index for one incremental step. `old` are the indexed files among
/// the changed paths (deleted or modified) with their persistent id (`None` when
/// un-normalised); `new` are the changed paths that exist after the step with the persistent
/// id their new content declares. An id that exactly one old file and exactly one new file
/// carry, at different paths, is a move `old_path -> new_path` (this covers renames and
/// swaps). An id seen on more than one old or new file is not a move (a copy, for example).
/// Sorted by old path.
pub fn match_moves(old: &[(String, Option<Uuid>)], new: &[(String, Option<Uuid>)]) -> Vec<(String, String)> {
    let mut olds: HashMap<Uuid, Vec<&String>> = HashMap::new();
    for (p, id) in old {
        if let Some(id) = id {
            olds.entry(*id).or_default().push(p);
        }
    }
    let mut news: HashMap<Uuid, Vec<&String>> = HashMap::new();
    for (p, id) in new {
        if let Some(id) = id {
            news.entry(*id).or_default().push(p);
        }
    }
    let mut out: Vec<(String, String)> = olds
        .iter()
        .filter_map(|(id, o)| match (o.as_slice(), news.get(id).map(|v| v.as_slice())) {
            ([from], Some([to])) if from != to => Some(((*from).clone(), (*to).clone())),
            _ => None,
        })
        .collect();
    out.sort();
    out
}

/// What normalising one file does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NormaliseAction {
    /// The file already carries a valid id; nothing to do.
    AlreadyPersistent(Uuid),
    /// Write `id` (the current path-derived id, or a random one when `random`).
    Assign { id: Uuid, random: bool, text: String, converted_meta_lines: bool },
    /// The file cannot be changed safely; `reason` says why.
    Skip { reason: String },
}

/// Plan the normalisation of the file at `path` with content `src`. `taken` is every
/// persistent id carried by any file (in Git). The id written is the current path-derived
/// id, so existing links keep working, unless another file already holds it, in which case
/// a random UUID v4 is used. `convert_meta_lines`: a file that keeps its metadata only in
/// `>>` lines is skipped unless set, in which case its `>>` lines are first moved into YAML
/// front matter (which changes more than the id line).
pub fn plan_normalisation(path: &str, src: &str, taken: &HashSet<Uuid>, convert_meta_lines: bool) -> NormaliseAction {
    match declared_id(src) {
        DeclaredId::Valid(u) => return NormaliseAction::AlreadyPersistent(u),
        DeclaredId::Invalid(why) => {
            return NormaliseAction::Skip {
                reason: format!("the file has an `id` key that is not a usable id ({why}); fix or remove it by hand, or assign a new id with the repair operation"),
            };
        }
        DeclaredId::Absent => {}
    }
    let derived = path_id(path);
    let (id, random) = if taken.contains(&derived) { (fresh_id(taken), true) } else { (derived, false) };
    assign_text(src, &id, convert_meta_lines, false).map_or_else(
        |reason| NormaliseAction::Skip { reason },
        |(text, converted)| NormaliseAction::Assign { id, random, text, converted_meta_lines: converted },
    )
}

/// A random UUID v4 not in `taken`.
pub fn fresh_id(taken: &HashSet<Uuid>) -> Uuid {
    loop {
        let u = Uuid::new_v4();
        if !taken.contains(&u) {
            return u;
        }
    }
}

/// `src` with `id` written into its front matter (see [`me::set_recipe_id`]). With
/// `convert_meta_lines`, a `>>`-only file is converted first. `force` replaces an existing
/// id (repair). Returns the text and whether a conversion happened, or a reason to skip.
pub fn assign_text(src: &str, id: &Uuid, convert_meta_lines: bool, force: bool) -> Result<(String, bool), String> {
    match me::set_recipe_id(src, id, force) {
        Ok(t) => Ok((t, false)),
        Err(MetaError::MetaLinesOnly) if convert_meta_lines => {
            let moved = me::move_meta_lines_to_front_matter(src)
                .map_err(|e| format!("its `>>` metadata lines cannot be moved into front matter: {e}"))?;
            me::set_recipe_id(&moved, id, force).map(|t| (t, true)).map_err(|e| format!("cannot write the id: {e}"))
        }
        Err(MetaError::MetaLinesOnly) => Err(
            "the file keeps its metadata only in `>>` lines; the id must go into YAML front matter, which would turn \
             those lines into step text for cookcli. Convert it explicitly (convert_meta_lines / --convert-meta-lines \
             moves every `>>` line into front matter) or edit it by hand"
                .into(),
        ),
        Err(e) => Err(format!("its metadata cannot be edited safely: {e}")),
    }
}

// ----- resolving an id ---------------------------------------------------------------------

/// What a recipe id addresses among a set of files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    /// Exactly one file: the only file carrying it as its persistent id, or the
    /// un-normalised file whose path-derived id it is.
    Found(String),
    /// Several files carry it as their persistent id (sorted); id-addressed writes are refused.
    Conflict(Vec<String>),
    NotFound,
}

/// The one rule for resolving a recipe id from file contents (Git, a snapshot, an import
/// batch): a persistent id takes precedence; several persistent claimants are a conflict;
/// failing any claimant, the un-normalised file whose path-derived id it is (a file that
/// has its own valid persistent id is never addressed by its path-derived id, so a
/// shadowed path-derived id does not resolve). `files` yields (path, declared id).
pub fn resolve_among<'a, I>(files: I, id: &Uuid) -> Resolution
where
    I: IntoIterator<Item = (&'a str, &'a DeclaredId)>,
{
    let mut claimants: Vec<String> = vec![];
    let mut by_path: Option<String> = None;
    for (path, declared) in files {
        match declared {
            DeclaredId::Valid(u) if u == id => claimants.push(path.to_string()),
            DeclaredId::Valid(_) => {}
            _ if path_id(path) == *id => by_path = Some(path.to_string()),
            _ => {}
        }
    }
    claimants.sort();
    claimants.dedup();
    match claimants.len() {
        1 => Resolution::Found(claimants.remove(0)),
        0 => by_path.map_or(Resolution::NotFound, Resolution::Found),
        _ => Resolution::Conflict(claimants),
    }
}

/// The text of a file without its `id` entries (front matter or `>>` lines), and without
/// the front matter block when the id was its only entry. Two files that differ only in
/// the id the server wrote into them have the same key: used to recognise an imported file
/// that is already in the repository with an id added.
pub fn without_id(src: &str) -> String {
    let spans = me::entry_line_spans(src, &[me::ID_KEY]);
    if spans.is_empty() {
        return src.to_string();
    }
    let mut out = String::with_capacity(src.len());
    for (i, line) in src.split_inclusive('\n').enumerate() {
        if !spans.iter().any(|(a, b)| (*a..=*b).contains(&i)) {
            out.push_str(line);
        }
    }
    for empty in ["---\n---\n", "---\r\n---\r\n"] {
        if let Some(rest) = out.strip_prefix(empty) {
            return rest.to_string();
        }
    }
    out
}

// ----- winner cache --------------------------------------------------------------------

/// Bound on cached conflict decisions.
const WINNER_CACHE_MAX: usize = 4096;

fn winner_cache() -> &'static Mutex<HashMap<String, Option<String>>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<String>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Cache key of a conflict decision: repository, id, and every (path, blob sha) involved.
/// The decision depends only on these (and on history, which only grows while the indexed
/// commit is an ancestor of the new head; the cache is cleared on every full reindex, which
/// is what a history rewrite triggers).
pub fn winner_cache_key(repo: &str, id: &Uuid, files: &[(String, String)]) -> String {
    let mut files = files.to_vec();
    files.sort();
    let mut k = format!("{repo}\u{1}{id}");
    for (p, b) in files {
        k.push('\u{1}');
        k.push_str(&p);
        k.push('\u{2}');
        k.push_str(&b);
    }
    k
}

pub fn winner_cache_get(key: &str) -> Option<Option<String>> {
    winner_cache().lock().ok()?.get(key).cloned()
}

pub fn winner_cache_put(key: String, winner: Option<String>) {
    if let Ok(mut m) = winner_cache().lock() {
        if m.len() >= WINNER_CACHE_MAX {
            m.clear();
        }
        m.insert(key, winner);
    }
}

/// Forget every cached conflict decision (full reindex; tests).
pub fn clear_winner_cache() {
    if let Ok(mut m) = winner_cache().lock() {
        m.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const U1: &str = "0b7c2f9e-3a51-4d8c-9e2f-6a1b2c3d4e5f";

    #[test]
    fn effective_id_prefers_a_valid_declared_id() {
        let u = Uuid::parse_str(U1).unwrap();
        assert_eq!(effective_id("a.cook", &format!("---\nid: {U1}\n---\nS.\n")), (u, IdSource::Persistent));
        assert_eq!(effective_id("a.cook", &format!(">> id: {U1}\n\nS.\n")), (u, IdSource::Persistent));
        assert_eq!(effective_id("a.cook", "---\ntitle: x\n---\nS.\n"), (path_id("a.cook"), IdSource::Path));
        assert_eq!(effective_id("a.cook", "---\nid: nope\n---\nS.\n"), (path_id("a.cook"), IdSource::Path));
        assert!(matches!(declared_id("---\nid: nope\n---\nS.\n"), DeclaredId::Invalid(_)));
    }

    #[test]
    fn resolve_among_follows_the_precedence_rules() {
        let u = Uuid::parse_str(U1).unwrap();
        let v = Uuid::new_v4();
        let files = vec![
            ("a.cook".to_string(), DeclaredId::Valid(u)),
            ("b.cook".to_string(), DeclaredId::Absent),
            ("c.cook".to_string(), DeclaredId::Valid(v)),
            ("d.cook".to_string(), DeclaredId::Valid(v)),
            ("e.cook".to_string(), DeclaredId::Valid(path_id("f.cook"))),
            ("f.cook".to_string(), DeclaredId::Absent),
            ("g.cook".to_string(), DeclaredId::Valid(Uuid::new_v4())),
        ];
        let it = || files.iter().map(|(p, d)| (p.as_str(), d));
        assert_eq!(resolve_among(it(), &u), Resolution::Found("a.cook".into()));
        assert_eq!(resolve_among(it(), &path_id("b.cook")), Resolution::Found("b.cook".into()));
        assert_eq!(resolve_among(it(), &v), Resolution::Conflict(vec!["c.cook".into(), "d.cook".into()]));
        // a persistent id wins over the path-derived id it shadows
        assert_eq!(resolve_among(it(), &path_id("f.cook")), Resolution::Found("e.cook".into()));
        // a file with its own persistent id is not addressed by its path-derived id
        assert_eq!(resolve_among(it(), &path_id("g.cook")), Resolution::NotFound);
        assert_eq!(resolve_among(it(), &Uuid::new_v4()), Resolution::NotFound);
    }

    #[test]
    fn without_id_undoes_what_set_recipe_id_adds() {
        let u = Uuid::parse_str(U1).unwrap();
        for src in ["---\ntitle: T\n---\nS.\n", "Just a step.\n", "---\ntitle: T\ntags: [a]\n---\n\nS.\n"] {
            let with = me::set_recipe_id(src, &u, false).unwrap();
            assert_ne!(with, src);
            assert_eq!(without_id(&with), src, "{with:?}");
            assert_eq!(without_id(src), src);
        }
    }

    fn claim(p: &str, id: Uuid, s: IdSource) -> IdClaim {
        IdClaim { path: p.into(), id, source: s, blob_sha: "b".into() }
    }

    #[test]
    fn states() {
        let x = Uuid::new_v4();
        let claims = vec![
            claim("a.cook", x, IdSource::Persistent),
            claim("c.cook", x, IdSource::Persistent),
            claim("old.cook", path_id("old.cook"), IdSource::Path),
            claim("new.cook", path_id("old.cook"), IdSource::Persistent),
            claim("z.cook", path_id("z.cook"), IdSource::Path),
        ];
        let mut w = HashMap::new();
        w.insert(x, Some("a.cook".to_string()));
        let s = resolve_states(&claims, &w);
        assert_eq!(s["a.cook"], IdState::Winner);
        assert_eq!(s["c.cook"], IdState::Loser);
        assert_eq!(s["old.cook"], IdState::Shadowed);
        assert_eq!(s["new.cook"], IdState::Unique);
        assert_eq!(s["z.cook"], IdState::Unique);
        w.insert(x, None);
        let s = resolve_states(&claims, &w);
        assert_eq!((s["a.cook"], s["c.cook"]), (IdState::Ambiguous, IdState::Ambiguous));
        assert_eq!(conflicts(&claims).into_iter().collect::<Vec<_>>(), vec![(x, vec!["a.cook".to_string(), "c.cook".to_string()])]);
    }

    #[test]
    fn winner_rule() {
        let c = |v: &[(&str, Option<u64>)]| v.iter().map(|(p, g)| (p.to_string(), *g)).collect::<Vec<_>>();
        assert_eq!(pick_winner(&c(&[("b.cook", Some(1)), ("a.cook", Some(2))])).as_deref(), Some("b.cook"));
        assert_eq!(pick_winner(&c(&[("b.cook", Some(2)), ("a.cook", Some(2))])).as_deref(), Some("a.cook"));
        assert_eq!(pick_winner(&c(&[("b.cook", Some(1)), ("a.cook", None)])), None);
    }

    #[test]
    fn moves() {
        let (x, y) = (Uuid::new_v4(), Uuid::new_v4());
        let s = |p: &str, id: Option<Uuid>| (p.to_string(), id);
        // rename
        assert_eq!(match_moves(&[s("a.cook", Some(x))], &[s("b.cook", Some(x))]), vec![("a.cook".into(), "b.cook".into())]);
        // swap
        let m = match_moves(&[s("a.cook", Some(x)), s("b.cook", Some(y))], &[s("a.cook", Some(y)), s("b.cook", Some(x))]);
        assert_eq!(m, vec![("a.cook".into(), "b.cook".into()), ("b.cook".into(), "a.cook".into())]);
        // copy plus edit of the original: two new carriers, no move
        assert!(match_moves(&[s("a.cook", Some(x))], &[s("a.cook", Some(x)), s("c.cook", Some(x))]).is_empty());
        // unchanged id at the same path: no move
        assert!(match_moves(&[s("a.cook", Some(x))], &[s("a.cook", Some(x))]).is_empty());
        // un-normalised files never move
        assert!(match_moves(&[s("a.cook", None)], &[s("b.cook", None)]).is_empty());
    }

    #[test]
    fn normalisation_plans() {
        let none = HashSet::new();
        match plan_normalisation("a.cook", "---\ntitle: A\n---\nS.\n", &none, false) {
            NormaliseAction::Assign { id, random, text, .. } => {
                assert_eq!((id, random), (path_id("a.cook"), false));
                assert_eq!(text, format!("---\ntitle: A\nid: {}\n---\nS.\n", path_id("a.cook")));
            }
            o => panic!("{o:?}"),
        }
        let taken: HashSet<Uuid> = [path_id("a.cook")].into_iter().collect();
        assert!(matches!(plan_normalisation("a.cook", "---\ntitle: A\n---\nS.\n", &taken, false), NormaliseAction::Assign { random: true, .. }));
        assert!(matches!(plan_normalisation("a.cook", ">> title: A\n\nS.\n", &none, false), NormaliseAction::Skip { .. }));
        assert!(matches!(
            plan_normalisation("a.cook", ">> title: A\n\nS.\n", &none, true),
            NormaliseAction::Assign { converted_meta_lines: true, .. }
        ));
        assert!(matches!(plan_normalisation("a.cook", "---\ntitle: A\ntitle: B\n---\nS.\n", &none, false), NormaliseAction::Skip { .. }));
        assert!(matches!(plan_normalisation("a.cook", "---\nid: nope\n---\nS.\n", &none, false), NormaliseAction::Skip { .. }));
        assert!(matches!(plan_normalisation("a.cook", &format!("---\nid: {U1}\n---\nS.\n"), &none, false), NormaliseAction::AlreadyPersistent(_)));
        // no metadata at all: front matter is created
        match plan_normalisation("a.cook", "Boil @water{}.\n", &none, false) {
            NormaliseAction::Assign { text, .. } => assert_eq!(text, format!("---\nid: {}\n---\nBoil @water{{}}.\n", path_id("a.cook"))),
            o => panic!("{o:?}"),
        }
    }
}
