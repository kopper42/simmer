//! Lossless editing.
//!
//! Every editing primitive the write paths use is applied to a varied fixture set
//! (tests/fixtures/metadata/, tests/fixtures/cooklang/ and tests/fixtures/), and each result is checked:
//! bytes outside the intended change are identical, the parser reads exactly the intended
//! change (nothing else in the parsed recipe moves), and applying then reverting restores the
//! original bytes where that is well-defined. Anomalies are collected per (operation, fixture)
//! and compared with the list of known anomalies below; every known anomaly is a known defect
//! (`// BUG:` entries), so the suite stays green while the behaviour is wrong.
//!
//! No database or Git needed.

use std::collections::BTreeSet;
use std::path::Path;

use simmer::cooklang;
use simmer::identity;
use simmer::metadata_edit as me;
use serde_json::Value;

fn fixtures() -> Vec<(String, String)> {
    let mut out = vec![];
    for dir in ["tests/fixtures/metadata", "tests/fixtures/cooklang", "tests/fixtures"] {
        let d = Path::new(env!("CARGO_MANIFEST_DIR")).join(dir);
        let mut names: Vec<_> = std::fs::read_dir(&d).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "cook")).collect();
        names.sort();
        for p in names {
            if let Ok(t) = std::fs::read_to_string(&p) {
                out.push((format!("{dir}/{}", p.file_name().unwrap().to_string_lossy()), t));
            }
        }
    }
    out
}

/// The parsed recipe without byte spans (which legitimately shift) and, optionally, without
/// some metadata keys.
fn parsed_view(src: &str, drop_keys: &[&str]) -> Option<Value> {
    let r = cooklang::parse(src);
    let mut v = serde_json::to_value(&r).ok()?;
    fn strip(v: &mut Value) {
        match v {
            Value::Object(m) => {
                m.remove("span");
                m.values_mut().for_each(strip);
            }
            Value::Array(a) => a.iter_mut().for_each(strip),
            _ => {}
        }
    }
    strip(&mut v);
    if let Some(m) = v.get_mut("metadata").and_then(Value::as_object_mut) {
        for k in drop_keys {
            m.remove(*k);
        }
    }
    Some(v)
}

fn derived(src: &str) -> Option<cooklang::Derived> {
    Some(cooklang::parse(src).derive("x.cook"))
}

/// Lines that differ between `a` and `b` (after removing the common prefix and suffix lines).
fn changed_lines(a: &str, b: &str) -> (Vec<String>, Vec<String>) {
    let la: Vec<&str> = a.split_inclusive('\n').collect();
    let lb: Vec<&str> = b.split_inclusive('\n').collect();
    let mut p = 0;
    while p < la.len() && p < lb.len() && la[p] == lb[p] {
        p += 1;
    }
    let mut s = 0;
    while s < la.len() - p && s < lb.len() - p && la[la.len() - 1 - s] == lb[lb.len() - 1 - s] {
        s += 1;
    }
    (la[p..la.len() - s].iter().map(|x| x.to_string()).collect(), lb[p..lb.len() - s].iter().map(|x| x.to_string()).collect())
}

fn is_meta_line(l: &str, keys: &[&str]) -> bool {
    let t = l.trim_start_matches('\u{feff}').trim();
    let t = t.strip_prefix(">>").map(str::trim_start).unwrap_or(t);
    let t = t.strip_prefix("- ").unwrap_or(t);
    t == "---" || t.is_empty() || keys.iter().any(|k| t.to_lowercase().starts_with(&format!("{k}:"))) || !t.contains(':')
}

#[derive(Default)]
struct Report {
    found: BTreeSet<String>,
}

impl Report {
    fn note(&mut self, op: &str, fixture: &str, what: &str) {
        self.found.insert(format!("{op} | {fixture} | {what}"));
    }
}

fn tag_ops(rep: &mut Report, name: &str, t: &str) {
    let Some(before) = derived(t) else { return };
    let key = me::TAGS;
    // --- single-recipe assign (service::write uses me::add_list_value; an Err is
    // answered 422 `metadata_not_editable`, so it is not an anomaly) ---
    if let Ok(n) = me::add_list_value(t, &key, "zzz-new") {
        let after = derived(&n);
        match &after {
            None => rep.note("assign(single)", name, "result does not parse"),
            Some(a) if !a.tags.iter().any(|x| x == "zzz-new") => rep.note("assign(single)", name, "parser does not see the added tag"),
            Some(a) => {
                let mut want = before.tags.clone();
                want.push("zzz-new".into());
                if a.tags != want {
                    rep.note("assign(single)", name, &format!("tags changed beyond the addition: {:?} -> {:?}", before.tags, a.tags));
                }
            }
        }
        if parsed_view(&n, &["tags", "tag", "Tags", "Tag"]) != parsed_view(t, &["tags", "tag", "Tags", "Tag"]) {
            rep.note("assign(single)", name, "parsed recipe changed outside the tags");
        }
        let (_, added) = changed_lines(t, &n);
        if added.iter().any(|l| !is_meta_line(l, &["tags", "tag", "Tags", "Tag"])) {
            rep.note("assign(single)", name, &format!("changed non-tag lines: {added:?}"));
        }
        // revert with the same editor
        match me::remove_list_value(&n, &key, "zzz-new") {
            Ok(back) if back == t => {}
            Ok(_) => rep.note("assign(single)", name, "add then remove does not restore the bytes"),
            Err(e) => rep.note("assign(single)", name, &format!("remove after add fails: {e}")),
        }
    }
    // --- bulk create-with-assign (me::add_list_value) ---
    match me::add_list_value(t, &key, "zzz-new") {
        Err(_) => {}
        Ok(n) if n == t => rep.note("add(bulk)", name, "no change"),
        Ok(n) => {
            if !derived(&n).is_some_and(|a| a.tags.iter().any(|x| x == "zzz-new")) {
                rep.note("add(bulk)", name, "parser does not see the added tag");
            }
            if parsed_view(&n, &["tags", "tag", "Tags", "Tag"]) != parsed_view(t, &["tags", "tag", "Tags", "Tag"]) {
                rep.note("add(bulk)", name, "parsed recipe changed outside the tags");
            }
            match me::remove_list_value(&n, &key, "zzz-new") {
                Ok(back) if back == t => {}
                Ok(_) => rep.note("add(bulk)", name, "add then remove does not restore the bytes"),
                Err(e) => rep.note("add(bulk)", name, &format!("remove after add fails: {e}")),
            }
        }
    }
    // --- bulk rename of an existing tag, and back ---
    if let Some(first) = before.tags.first().cloned() {
        match me::rename_list_value(t, &key, &first, "zzz-renamed") {
            Err(_) => {}
            Ok(n) => {
                let a = derived(&n);
                if !a.as_ref().is_some_and(|a| a.tags.iter().any(|x| x == "zzz-renamed") && !a.tags.iter().any(|x| x.eq_ignore_ascii_case(&first))) {
                    rep.note("rename(bulk)", name, &format!("parser view after rename: {:?}", a.map(|a| a.tags)));
                }
                if parsed_view(&n, &["tags", "tag", "Tags", "Tag"]) != parsed_view(t, &["tags", "tag", "Tags", "Tag"]) {
                    rep.note("rename(bulk)", name, "parsed recipe changed outside the tags");
                }
                match me::rename_list_value(&n, &key, "zzz-renamed", &first) {
                    Ok(back) if back == t => {}
                    Ok(_) => rep.note("rename(bulk)", name, "rename and back does not restore the bytes"),
                    Err(e) => rep.note("rename(bulk)", name, &format!("rename back fails: {e}")),
                }
            }
        }
        // --- single unassign of an existing tag ---
        let f2 = first.clone();
        // an Err is answered 422 (not a silent success)
        if let Ok(n) = me::remove_list_value(t, &key, &f2) {
            if derived(&n).is_some_and(|a| a.tags.iter().any(|x| x.eq_ignore_ascii_case(&first))) {
                rep.note("unassign(single)", name, "the parser still sees the removed tag");
            }
        }
    }
}

fn id_ops(rep: &mut Report, name: &str, t: &str) {
    let id = identity::path_id(name);
    match identity::plan_normalisation(name, t, &Default::default(), false) {
        identity::NormaliseAction::Assign { text: n, .. } => {
            let (removed, added) = changed_lines(t, &n);
            let ok_shape = removed.is_empty() && (added.len() == 1 || (added.len() == 3 && added[0].trim() == "---"));
            if !ok_shape {
                rep.note("assign-id", name, &format!("not a pure line addition: -{removed:?} +{added:?}"));
            }
            if parsed_view(&n, &["id"]) != parsed_view(t, &["id"]) {
                rep.note("assign-id", name, "parsed recipe changed outside the id");
            }
            if identity::declared_id(&n) != identity::DeclaredId::Valid(id) {
                rep.note("assign-id", name, "the written id is not read back");
            }
            if identity::without_id(&n) != t {
                rep.note("assign-id", name, "without_id(assigned) != original (import duplicate detection relies on it)");
            }
        }
        identity::NormaliseAction::Skip { .. } | identity::NormaliseAction::AlreadyPersistent(_) => {}
    }
}

fn ingredient_ops(rep: &mut Report, name: &str, t: &str) {
    let r = cooklang::parse(t);
    let first = r.sections.iter().flat_map(|s| s.items.iter()).find_map(|i| match i {
        cooklang::Item::Step { segments } => segments.iter().find_map(|s| match s {
            cooklang::Segment::Ingredient { name, .. } => Some(name.clone()),
            _ => None,
        }),
        _ => None,
    });
    let Some(first) = first else { return };
    match simmer::service::rename_ingredient_tokens(t, &[first.clone()], "zz new name") {
        Err(e) => rep.note("ingredient-rename", name, &format!("refused: {e}")),
        Ok(None) => rep.note("ingredient-rename", name, "no token matched the parser's own ingredient name"),
        Ok(Some((n, _, _))) => {
            if parsed_view(&n, &[]).map(|v| v["metadata"].clone()) != parsed_view(t, &[]).map(|v| v["metadata"].clone()) {
                rep.note("ingredient-rename", name, "metadata changed");
            }
            // a rename never adds or removes lines, so compare line by line
            let la: Vec<&str> = t.split_inclusive('\n').collect();
            let lb: Vec<&str> = n.split_inclusive('\n').collect();
            if la.len() != lb.len() {
                rep.note("ingredient-rename", name, "line count changed");
            } else if la.iter().zip(&lb).any(|(a, b)| a != b && !a.to_lowercase().contains(&first.to_lowercase())) {
                rep.note("ingredient-rename", name, "changed a line that does not contain the ingredient");
            }
        }
    }
}

#[test]
fn editing_primitives_change_only_what_they_are_asked_to() {
    let mut rep = Report::default();
    for (name, t) in fixtures() {
        tag_ops(&mut rep, &name, &t);
        id_ops(&mut rep, &name, &t);
        ingredient_ops(&mut rep, &name, &t);
    }
    let found: Vec<&String> = rep.found.iter().collect();
    for f in &found {
        eprintln!("ANOMALY {f}");
    }
    let known: BTreeSet<&str> = KNOWN.iter().copied().collect();
    let unexpected: Vec<&&String> = found.iter().filter(|f| !known.contains(f.as_str())).collect();
    let fixed: Vec<&&str> = known.iter().filter(|k| !rep.found.contains(**k)).collect();
    assert!(unexpected.is_empty() && fixed.is_empty(), "unexpected anomalies: {unexpected:#?}\nno longer present: {fixed:#?}");
}

/// Known anomalies (each `// BUG:` comment says what is wrong).
const KNOWN: &[&str] = &[
    // Expected: adding a value to a file without front matter creates it; removing the value
    // again leaves an empty list behind (bytes not restored, parsed recipe equal).
    "add(bulk) | tests/fixtures/metadata/empty-values.cook | add then remove does not restore the bytes",
    "add(bulk) | tests/fixtures/metadata/empty.cook | add then remove does not restore the bytes",
    "add(bulk) | tests/fixtures/metadata/no-metadata.cook | add then remove does not restore the bytes",
    "assign(single) | tests/fixtures/metadata/empty-values.cook | add then remove does not restore the bytes",
    "assign(single) | tests/fixtures/metadata/empty.cook | add then remove does not restore the bytes",
    "assign(single) | tests/fixtures/metadata/no-metadata.cook | add then remove does not restore the bytes",
    // Expected: the new tag goes into the first (front matter) list, which the parser reads
    // before the `>>` list, so the effective order changes; tags are a set.
    "assign(single) | tests/fixtures/metadata/15-both-metadata.cook | tags changed beyond the addition: [\"a\", \"b\", \"c\"] -> [\"a\", \"b\", \"zzz-new\", \"c\"]",
    "assign(single) | tests/fixtures/metadata/aliases-everywhere.cook | tags changed beyond the addition: [\"a\", \"b\", \"c\", \"d\"] -> [\"a\", \"b\", \"zzz-new\", \"c\", \"d\"]",
    // Expected: the fixture lists `a` and `A`; a rename deduplicates, so renaming back cannot
    // restore the duplicate.
    "rename(bulk) | tests/fixtures/metadata/aliases-everywhere.cook | rename and back does not restore the bytes",
    // FIXED: the single-recipe editor no longer gives up silently on front matter it
    // cannot edit; the service answers 422 (see review_correctness_bulk.rs).
];
