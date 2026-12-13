//! Fixture-driven and property-style tests for `metadata_edit`.
//!
//! For every edit on every fixture (tests/fixtures/metadata) they check that:
//! 1. only the lines of the edited key changed (an LCS line diff; inserted lines must be
//!    lines of the edited key, a front-matter fence or a blank line), and the BOM, the
//!    line-ending convention and the presence of a final newline are unchanged;
//! 2. reading the result back gives the intended value, and other keys read the same;
//! 3. `cooklang::parse` agrees with the module (tags, categories, scalar values) and
//!    still reads the same steps;
//! 4. where an inverse is well defined, edit + inverse restores the original bytes.

use simmer::cooklang;
use simmer::metadata_edit::{self as me, ListKey, MetaError, CATEGORIES, TAGS};
use uuid::Uuid;

const U1: &str = "0b7c2f9e-3a51-4d8c-9e2f-6a1b2c3d4e5f";
const U2: &str = "11111111-2222-4333-8444-555555555555";

/// Fixtures whose metadata must be refused as a whole.
const MALFORMED: &[&str] = &["20-malformed-unclosed-front-matter", "21-malformed-bad-yaml", "duplicate-keys"];

fn fixtures() -> Vec<(String, String)> {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/metadata");
    let mut out = vec![];
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.extension().and_then(|x| x.to_str()) == Some("cook") {
            let name = p.file_stem().unwrap().to_str().unwrap().to_string();
            out.push((name, std::fs::read_to_string(&p).unwrap()));
        }
    }
    out.sort();
    assert!(out.len() >= 25, "fixtures missing: {}", out.len());
    out
}

#[derive(Debug, Clone)]
enum Op {
    Set(&'static str, String),
    Remove(&'static str),
    Add(ListKey<'static>, String),
    RemoveItem(ListKey<'static>, String),
    Rename(ListKey<'static>, String, String),
    SetId(&'static str, bool),
}

fn run(op: &Op, src: &str) -> Result<String, MetaError> {
    match op {
        Op::Set(k, v) => me::set(src, k, v),
        Op::Remove(k) => me::remove(src, k),
        Op::Add(l, v) => me::add_list_value(src, l, v),
        Op::RemoveItem(l, v) => me::remove_list_value(src, l, v),
        Op::Rename(l, a, b) => me::rename_list_value(src, l, a, b),
        Op::SetId(id, force) => me::set_recipe_id(src, &Uuid::parse_str(id).unwrap(), *force),
    }
}

fn op_keys(op: &Op) -> Vec<&'static str> {
    match op {
        Op::Set(k, _) | Op::Remove(k) => vec![k],
        Op::Add(l, _) | Op::RemoveItem(l, _) | Op::Rename(l, _, _) => l.aliases.to_vec(),
        Op::SetId(..) => vec!["id"],
    }
}

fn lines(s: &str) -> Vec<&str> {
    let s = s.strip_prefix('\u{feff}').unwrap_or(s);
    if s.is_empty() {
        return vec![];
    }
    s.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect()
}

/// Indices of old lines and new lines not part of a longest common subsequence.
fn line_diff(a: &[&str], b: &[&str]) -> (Vec<usize>, Vec<usize>) {
    let (n, m) = (a.len(), b.len());
    let mut t = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            t[i][j] = if a[i] == b[j] { t[i + 1][j + 1] + 1 } else { t[i + 1][j].max(t[i][j + 1]) };
        }
    }
    let (mut i, mut j, mut da, mut db) = (0, 0, vec![], vec![]);
    while i < n && j < m {
        if a[i] == b[j] {
            i += 1;
            j += 1;
        } else if t[i + 1][j] >= t[i][j + 1] {
            da.push(i);
            i += 1;
        } else {
            db.push(j);
            j += 1;
        }
    }
    da.extend(i..n);
    db.extend(j..m);
    (da, db)
}

fn span_lines(src: &str, keys: &[&str]) -> Vec<usize> {
    me::entry_line_spans(src, keys).into_iter().flat_map(|(a, b)| a..=b).collect()
}

fn lc_set(v: &[String]) -> Vec<String> {
    let mut s: Vec<String> = v.iter().map(|x| x.trim().to_lowercase()).collect();
    s.sort();
    s.dedup();
    s
}

fn eol_style(s: &str) -> (bool, bool) {
    (s.contains("\r\n"), s.replace("\r\n", "").contains('\n'))
}

const PROBES: &[&str] = &["title", "servings", "source", "cuisine", "id", "prep time"];

fn check_edit(ctx: &str, before: &str, op: &Op, after: &str) {
    let keys = op_keys(op);
    // 1. bytes outside the edited lines
    assert_eq!(before.starts_with('\u{feff}'), after.starts_with('\u{feff}'), "{ctx}: BOM changed");
    if !before.is_empty() {
        assert_eq!(before.ends_with('\n'), after.ends_with('\n'), "{ctx}: final newline changed\n{after}");
        let (crlf, lf) = eol_style(before);
        let (crlf2, lf2) = eol_style(after);
        if crlf && !lf {
            assert!(!lf2, "{ctx}: bare LF written into a CRLF file:\n{after:?}");
        }
        if lf && !crlf {
            assert!(!crlf2, "{ctx}: CRLF written into an LF file");
        }
    }
    let (a, b) = (lines(before), lines(after));
    let (da, db) = line_diff(&a, &b);
    let allowed_old = span_lines(before, &keys);
    // blank lines directly before a removed final `>>` line may go with it
    let separator = |i: usize| a[i].trim().is_empty() && (i..a.len()).find(|&k| !a[k].trim().is_empty()).map(|k| allowed_old.contains(&k) && k == a.len() - 1).unwrap_or(false);
    for &i in &da {
        assert!(allowed_old.contains(&i) || separator(i), "{ctx}: unrelated line {i} {:?} changed\nbefore:\n{before}\nafter:\n{after}", a[i]);
    }
    let allowed_new = span_lines(after, &keys);
    for &j in &db {
        assert!(
            allowed_new.contains(&j) || b[j].trim_end() == "---" || b[j].trim().is_empty(),
            "{ctx}: unexpected new line {j} {:?}\nbefore:\n{before}\nafter:\n{after}",
            b[j]
        );
    }
    // 2. intended values, and other keys unchanged
    match op {
        Op::Set(k, v) => assert_eq!(me::get(after, k).unwrap().as_deref(), Some(v.as_str()), "{ctx}"),
        Op::Remove(k) => assert_eq!(me::get(after, k).unwrap(), None, "{ctx}"),
        Op::SetId(id, _) => assert_eq!(me::get_recipe_id(after).unwrap(), Some(Uuid::parse_str(id).unwrap()), "{ctx}"),
        Op::Add(l, v) => {
            let mut want = me::list(before, l).unwrap();
            want.push(v.clone());
            assert_eq!(lc_set(&me::list(after, l).unwrap()), lc_set(&want), "{ctx}\n{after}");
        }
        Op::RemoveItem(l, v) => {
            let want: Vec<String> = me::list(before, l).unwrap().into_iter().filter(|x| x.to_lowercase() != v.to_lowercase()).collect();
            assert_eq!(lc_set(&me::list(after, l).unwrap()), lc_set(&want), "{ctx}\n{after}");
        }
        Op::Rename(l, from, to) => {
            let old = me::list(before, l).unwrap();
            let mut want: Vec<String> = old.iter().filter(|x| x.to_lowercase() != from.to_lowercase()).cloned().collect();
            if old.iter().any(|x| x.to_lowercase() == from.to_lowercase()) {
                want.push(to.clone());
            }
            let got = me::list(after, l).unwrap();
            assert_eq!(lc_set(&got), lc_set(&want), "{ctx}\n{after}");
            if want.iter().any(|w| w == to) && !old.iter().any(|x| x.to_lowercase() == to.to_lowercase() && x != from) {
                assert!(got.contains(to), "{ctx}: renamed spelling missing: {got:?}");
            }
        }
    }
    for p in PROBES {
        if !keys.iter().any(|k| me::norm_key(k) == me::norm_key(p)) {
            let read = |s: &str| me::get(s, p).map_err(|e| std::mem::discriminant(&e));
            assert_eq!(read(before), read(after), "{ctx}: {p} changed");
        }
    }
    for l in [TAGS, CATEGORIES] {
        if !keys.contains(&l.aliases[0]) {
            assert_eq!(me::list(before, &l).unwrap(), me::list(after, &l).unwrap(), "{ctx}: {} changed", l.canonical);
        }
    }
    // 3. the index parser agrees
    check_parser_agrees(ctx, after);
    let s1 = serde_json::to_value(&cooklang::parse(before).sections).unwrap();
    let s2 = serde_json::to_value(&cooklang::parse(after).sections).unwrap();
    assert_eq!(s1, s2, "{ctx}: steps changed\n{after}");
}

fn check_parser_agrees(ctx: &str, src: &str) {
    let r = cooklang::parse(src);
    let d = r.derive("x.cook");
    assert_eq!(d.tags, me::list(src, &TAGS).unwrap(), "{ctx}: parser tags differ\n{src}");
    assert_eq!(d.categories, me::list(src, &CATEGORIES).unwrap(), "{ctx}: parser categories differ\n{src}");
    for p in PROBES {
        if let Ok(Some(v)) = me::get(src, p) {
            if !v.trim().is_empty() {
                assert_eq!(cooklang::meta_value(&r.metadata, &[&me::norm_key(p)]).as_deref(), Some(v.trim()), "{ctx}: parser reads {p} differently\n{src}");
            }
        }
    }
}

/// Does the first occurrence of the list have at least one value? (Then add + remove
/// of a new, safe value is an exact inverse.)
fn first_occurrence_nonempty(src: &str, l: &ListKey) -> bool {
    let Some(&(a, b)) = me::entry_line_spans(src, l.aliases).first() else { return false };
    let ls = lines(src);
    let text = ls[a..=b].join("\n");
    let probe = if text.trim_start().starts_with(">>") { format!("{text}\n") } else { format!("---\n{text}\n---\n") };
    !me::list(&probe, l).unwrap_or_default().is_empty()
}

fn edit_and_check(name: &str, src: &str, op: &Op) -> Option<String> {
    let ctx = format!("{name}: {op:?}");
    match run(op, src) {
        Ok(out) => {
            check_edit(&ctx, src, op, &out);
            Some(out)
        }
        Err(_) => None,
    }
}

#[test]
fn every_fixture_every_edit() {
    let mut done = 0;
    let mut inverses = 0;
    for (name, src) in fixtures() {
        if MALFORMED.contains(&name.as_str()) {
            assert!(matches!(me::check(&src), Err(MetaError::MalformedFrontMatter { .. })), "{name}");
            for op in base_ops(&src) {
                match run(&op, &src) {
                    Err(MetaError::MalformedFrontMatter { .. }) => {}
                    other => panic!("{name}: {op:?} not refused: {other:?}"),
                }
            }
            continue;
        }
        me::check(&src).unwrap_or_else(|e| panic!("{name}: {e}"));
        check_parser_agrees(&name, &src);
        for op in base_ops(&src) {
            let Some(out) = edit_and_check(&name, &src, &op) else { continue };
            done += 1;
            // 4. inverses, where well defined
            let ctx = format!("{name}: inverse of {op:?}");
            match &op {
                Op::Set(k, _) => match me::get(&src, k) {
                    Ok(None) if !src.is_empty() && cooklang::split_front_matter(&src).1.is_some() => {
                        assert_eq!(me::remove(&out, k).unwrap(), src, "{ctx}");
                        inverses += 1;
                    }
                    Ok(Some(old)) if me::yaml_scalar(&old) == old && src.contains(&format!(": {old}")) => {
                        assert_eq!(me::set(&out, k, &old).unwrap(), src, "{ctx}");
                        inverses += 1;
                    }
                    _ => {}
                },
                Op::Add(l, v) if me::yaml_flow_item(v) == *v && first_occurrence_nonempty(&src, l) => {
                    if !me::list(&src, l).unwrap().iter().any(|x| x.to_lowercase() == v.to_lowercase()) {
                        assert_eq!(me::remove_list_value(&out, l, v).unwrap(), src, "{ctx}");
                        inverses += 1;
                    }
                }
                Op::Rename(l, from, to) if me::yaml_flow_item(to) == *to => {
                    let vals = me::list(&src, l).unwrap();
                    let occurrences: usize = me::entry_line_spans(&src, l.aliases).len();
                    let once = vals.iter().filter(|x| x.to_lowercase() == from.to_lowercase()).count() == 1;
                    let raw_count = src.to_lowercase().matches(&from.to_lowercase()).count();
                    if once && raw_count == 1 && occurrences > 0 && !vals.iter().any(|x| x.to_lowercase() == to.to_lowercase()) {
                        assert_eq!(me::rename_list_value(&out, l, to, from).unwrap(), src, "{ctx}");
                        inverses += 1;
                    }
                }
                _ => {}
            }
        }
    }
    assert!(done > 300, "only {done} edits succeeded");
    assert!(inverses > 60, "only {inverses} inverse checks ran");
    eprintln!("{done} edits checked, {inverses} inverses");
}

fn base_ops(src: &str) -> Vec<Op> {
    let mut ops = vec![
        Op::Set("title", "Neuer Titel".into()),
        Op::Set("servings", "6".into()),
        Op::Set("cuisine", "#fusion: x".into()),
        Op::Set("source", "Gran's".into()),
        Op::Set("prep time", "1h 5m".into()),
        Op::Remove("servings"),
        Op::Remove("cuisine"),
        Op::Remove("title"),
        Op::Add(TAGS, "neu-ü".into()),
        Op::Add(TAGS, "#x".into()),
        Op::Add(TAGS, "a, b".into()),
        Op::Add(CATEGORIES, "Dessert".into()),
        Op::SetId(U1, false),
        Op::SetId(U2, true),
    ];
    for l in [TAGS, CATEGORIES] {
        for v in me::list(src, &l).unwrap_or_default() {
            ops.push(Op::RemoveItem(l, v.clone()));
            ops.push(Op::RemoveItem(l, v.to_uppercase()));
            ops.push(Op::Rename(l, v.clone(), "renamed".into()));
            ops.push(Op::Rename(l, v.clone(), v.to_uppercase()));
            ops.push(Op::Rename(l, v.clone(), "#hash tag".into()));
            if let Some(other) = me::list(src, &l).unwrap().into_iter().find(|o| o != &v) {
                ops.push(Op::Rename(l, v.clone(), other));
            }
        }
    }
    ops
}

/// Ops that must succeed on the valid fixtures (refusals are only for documented cases).
#[test]
fn expected_successes_and_refusals() {
    for (name, src) in fixtures() {
        if MALFORMED.contains(&name.as_str()) {
            continue;
        }
        let meta_only = cooklang::split_front_matter(&src).1.is_none() && src.lines().any(|l| l.trim_start().starts_with(">>"));
        for op in [Op::Set("servings", "6".into()), Op::Add(TAGS, "neu-ü".into()), Op::Set("title", "T".into())] {
            let r = run(&op, &src);
            let refused_ok = matches!(r, Err(MetaError::KeyInBothStyles { .. })) && name == "15-both-metadata";
            assert!(r.is_ok() || refused_ok, "{name}: {op:?}: {r:?}");
        }
        let id = run(&Op::SetId(U1, false), &src);
        match &id {
            Err(MetaError::MetaLinesOnly) => assert!(meta_only, "{name}"),
            Err(MetaError::IdAlreadySet { .. }) => assert!(name.starts_with("13") || name == "id-with-comment", "{name}"),
            Ok(out) => {
                assert!(!meta_only, "{name}");
                assert_eq!(me::get_recipe_id(out).unwrap(), Some(Uuid::parse_str(U1).unwrap()));
                // the id is in front matter
                assert!(me::entry_line_spans(out, &["id"]).iter().all(|&(a, _)| !lines(out)[a].starts_with(">>")), "{name}");
            }
            Err(e) => panic!("{name}: {e}"),
        }
        if meta_only {
            let moved = me::move_meta_lines_to_front_matter(&src).unwrap();
            assert_eq!(me::list(&moved, &TAGS).unwrap(), me::list(&src, &TAGS).unwrap(), "{name}");
            assert_eq!(me::list(&moved, &CATEGORIES).unwrap(), me::list(&src, &CATEGORIES).unwrap(), "{name}");
            check_parser_agrees(&name, &moved);
            let id = me::get_recipe_id(&moved).unwrap().unwrap_or(Uuid::parse_str(U1).unwrap());
            let out = me::set_recipe_id(&moved, &id, false).unwrap();
            check_parser_agrees(&name, &out);
            let s1 = serde_json::to_value(&cooklang::parse(&src).sections).unwrap();
            let s2 = serde_json::to_value(&cooklang::parse(&out).sections).unwrap();
            assert_eq!(s1, s2, "{name}: moving metadata changed the steps\n{out}");
        }
    }
    // keys that are nested or multi-line are refused, but the rest of the file is editable
    let fx: std::collections::HashMap<_, _> = fixtures().into_iter().collect();
    let nested = &fx["nested-mapping"];
    assert!(matches!(me::set(nested, "source", "x"), Err(MetaError::NestedMapping { .. })));
    assert!(matches!(me::remove(nested, "nutrition"), Err(MetaError::NestedMapping { .. })));
    assert!(matches!(me::get(nested, "source"), Err(MetaError::NestedMapping { .. })));
    let multi = &fx["multiline-values"];
    assert!(matches!(me::set(multi, "description", "x"), Err(MetaError::MultilineValue { .. })));
    assert!(matches!(me::set(multi, "note", "x"), Err(MetaError::MultilineValue { .. })));
    let y13 = &fx["13-yaml-front-matter"];
    assert!(matches!(me::get(y13, "source"), Err(MetaError::NestedMapping { .. })));
    assert!(matches!(me::get(y13, "description"), Err(MetaError::MultilineValue { .. })));
    assert!(matches!(me::set(&fx["15-both-metadata"], "servings", "2"), Ok(_)));
    // reserved key through the client paths
    for (_, src) in fixtures().iter().filter(|(n, _)| !MALFORMED.contains(&n.as_str())) {
        assert!(matches!(me::set(src, "id", U1), Err(MetaError::ReservedKey { .. })));
        assert!(matches!(me::remove(src, "Id"), Err(MetaError::ReservedKey { .. })));
    }
}

#[test]
fn specific_results() {
    let fx: std::collections::HashMap<_, _> = fixtures().into_iter().collect();
    // comments around front matter survive, block list stays a block list
    let b = &fx["block-list-comments"];
    assert_eq!(me::list(b, &TAGS).unwrap(), ["italian", "quick & easy", "it's fine"]);
    let out = me::add_list_value(b, &TAGS, "#x").unwrap();
    assert!(out.contains("  - 'it''s fine'\n  - \"#x\"\ncategory:"), "{out}");
    let out = me::remove_list_value(b, &TAGS, "ITALIAN").unwrap();
    assert!(out.contains("tags:\n  # first the cuisine\n  - \"quick & easy\""), "{out}");
    assert_eq!(me::get(b, "title").unwrap().as_deref(), Some("Block list"));
    assert_eq!(me::set(b, "title", "New").unwrap().lines().nth(2), Some("title: 'New'   # single quoted"));
    assert_eq!(cooklang::parse(b).derive("x.cook").servings_text.as_deref(), Some("4-6 people"));
    // removing a category stored under `course` (the other key)
    let out = me::remove_list_value(b, &CATEGORIES, "main").unwrap();
    assert!(!out.contains("course"), "{out}");
    assert_eq!(cooklang::parse(&out).derive("x.cook").categories, ["Dinner"]);
    // aliases in every style: remove and rename everywhere
    let a = &fx["aliases-everywhere"];
    // grouped by exact key in order of first appearance (`Tags`, `tag`, then `>> tags`), as the index does
    assert_eq!(me::list(a, &TAGS).unwrap(), ["a", "b", "c", "d"]);
    let out = me::remove_list_value(a, &TAGS, "a").unwrap();
    assert_eq!(out, "---\nTags: [b]\ntag:\n  - c\ncategory: Main\n---\n\n>> course: Dessert\n>> tags: d\n\nStep @x{}.\n");
    let out = me::rename_list_value(a, &CATEGORIES, "dessert", "Sweet").unwrap();
    assert!(out.contains(">> course: Sweet\n"), "{out}");
    // CRLF and BOM
    let c = &fx["bom-crlf"];
    let out = me::add_list_value(c, &TAGS, "c").unwrap();
    assert_eq!(out, "\u{feff}---\r\ntitle: BOM\r\ntags: [a, b, c]\r\n---\r\n\r\nStep @x{}.\r\n");
    assert_eq!(cooklang::parse(c).derive("x.cook").title.as_deref(), Some("BOM"));
    let c = &fx["crlf-block-list"];
    let out = me::add_list_value(c, &TAGS, "c").unwrap();
    assert!(out.contains("  - b\r\n  - c\r\n---"), "{out:?}");
    let out = me::set(c, "servings", "2").unwrap();
    assert!(out.contains("  - b\r\nservings: 2\r\n---\r\n"), "{out:?}");
    // no trailing newline
    let n = &fx["no-trailing-newline"];
    assert_eq!(me::set(n, "servings", "2").unwrap(), "---\ntitle: No newline\ntags: [a]\nservings: 2\n---\nStep.");
    let m = &fx["meta-lines-mid-file"];
    let out = me::remove_list_value(m, &CATEGORIES, "Dessert").unwrap();
    assert_eq!(out, "Mix @a{}.\n>> tags: x, y\nBake @b{}.");
    let out = me::remove_list_value(m, &TAGS, "x").unwrap();
    assert_eq!(out, "Mix @a{}.\n>> tags: y\nBake @b{}.\n\n>> course: Dessert");
    let out = me::remove_list_value(&out, &TAGS, "y").unwrap();
    assert_eq!(out, "Mix @a{}.\n\nBake @b{}.\n\n>> course: Dessert");
    assert_eq!(cooklang::parse(&out).steps().len(), 2);
    // `---` later in the body is not front matter
    let d = &fx["25-dashes-in-body"];
    assert_eq!(me::set(d, "servings", "2").unwrap(), d.replacen(">> title: Dashes in body\n", ">> title: Dashes in body\n>> servings: 2\n", 1));
    let d = &fx["dashes-after-front-matter"];
    assert!(me::set(d, "servings", "2").unwrap().starts_with("---\ntitle: Dashes\nservings: 2\n---\n\nStep one.\n\n---\n"));
    // `>>` inside a block comment is not metadata
    let bc = &fx["block-comment-meta"];
    assert_eq!(me::list(bc, &TAGS).unwrap(), ["real"]);
    assert_eq!(me::remove_list_value(bc, &TAGS, "real").unwrap(), "[- old metadata\n>> tags: hidden\n-]\n\nStep @x{}.\n");
    // quoted values
    let q = &fx["quoted-values"];
    assert_eq!(me::get(q, "title").unwrap().as_deref(), Some("Pasta: the \"best\""));
    assert_eq!(me::get(q, "source").unwrap().as_deref(), Some("Gran's book"));
    assert_eq!(me::get(q, "description").unwrap().as_deref(), Some("line\nbreak"));
    assert_eq!(me::get(q, "cuisine").unwrap().as_deref(), Some("#fusion"));
    assert_eq!(me::list(q, &TAGS).unwrap(), ["a, b", "c", "#hash"]);
    let out = me::rename_list_value(q, &TAGS, "c", "d").unwrap();
    assert!(out.contains("tags: [\"a, b\", 'd', \"#hash\"]"), "{out}");
    // empty values
    let e = &fx["empty-values"];
    let out = me::add_list_value(e, &TAGS, "a").unwrap();
    assert!(out.contains("\ntags: [a]\ncategory: []\n"), "{out}");
    let out = me::add_list_value(e, &CATEGORIES, "Main").unwrap();
    assert!(out.contains("\ncategory: [Main]\n"), "{out}");
    let out = me::set(e, "servings", "4").unwrap();
    assert!(out.contains("\nservings: 4 # unknown\n") || out.contains("\nservings:   4 # unknown\n"), "{out}");
    // empty file
    assert_eq!(me::set("", "title", "T").unwrap(), "---\ntitle: T\n---\n");
    // id with a trailing comment is read without it, by both readers
    let i = &fx["id-with-comment"];
    assert_eq!(me::get_recipe_id(i).unwrap(), Some(Uuid::parse_str(U1).unwrap()));
    assert_eq!(cooklang::parse(i).metadata["id"], U1);
}

/// A small deterministic PRNG (xorshift64*), so the test needs no extra crate.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn pick<T: Clone>(&mut self, v: &[T]) -> T {
        v[(self.next() % v.len() as u64) as usize].clone()
    }
}

fn random_op(rng: &mut Rng, src: &str) -> Op {
    let values = ["neu-ü", "#x", "a", "B", "renamed", "quick & easy", "x: y", "[br]", "it's", "Dessert", "a, b", "ünï code"];
    let l = rng.pick(&[TAGS, CATEGORIES]);
    let existing = me::list(src, &l).unwrap_or_default();
    let some_value = |rng: &mut Rng| -> String {
        if !existing.is_empty() && rng.next() % 2 == 0 { rng.pick(&existing) } else { rng.pick(&values).to_string() }
    };
    match rng.next() % 9 {
        0 => Op::Set(rng.pick(&["title", "servings", "cuisine", "source", "prep time"]), rng.pick(&values).to_string()),
        1 => Op::Remove(rng.pick(&["title", "servings", "cuisine", "source", "prep time"])),
        2 | 3 => Op::Add(l, rng.pick(&values).to_string()),
        4 | 5 => Op::RemoveItem(l, some_value(rng)),
        6 | 7 => Op::Rename(l, some_value(rng), some_value(rng)),
        _ => Op::SetId(rng.pick(&[U1, U2]), rng.next() % 2 == 0),
    }
}

#[test]
fn random_edit_sequences_keep_the_invariants() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut applied = 0;
    for (name, src) in fixtures() {
        if MALFORMED.contains(&name.as_str()) {
            continue;
        }
        for seq in 0..60 {
            let mut cur = src.clone();
            let len = 1 + rng.next() % 8;
            for step in 0..len {
                let op = random_op(&mut rng, &cur);
                let ctx = format!("{name} seq {seq} step {step}: {op:?}");
                match run(&op, &cur) {
                    Ok(out) => {
                        check_edit(&ctx, &cur, &op, &out);
                        me::check(&out).unwrap_or_else(|e| panic!("{ctx}: result is not editable: {e}\n{out}"));
                        cur = out;
                        applied += 1;
                    }
                    Err(
                        MetaError::InvalidValue { .. }
                        | MetaError::KeyInBothStyles { .. }
                        | MetaError::MetaLinesOnly
                        | MetaError::IdAlreadySet { .. }
                        | MetaError::NestedMapping { .. }
                        | MetaError::MultilineValue { .. },
                    ) => {}
                    Err(e) => panic!("{ctx}: unexpected refusal {e}\n{cur}"),
                }
            }
        }
    }
    assert!(applied > 2000, "only {applied} edits applied");
}

// ----- the web editor's update path (keys the form does not know are kept) ------------------------

use simmer::models::RecipeInput;
use simmer::service::{assemble_from_body_with_existing, build_source, build_source_with_existing};

/// What the web UI sends on "Save changes": the form fields derived from the stored file
/// and the body as `splitCook` produces it.
fn form_from(existing: &str, body: &str) -> RecipeInput {
    let d = cooklang::parse(existing).derive("soup.cook");
    RecipeInput {
        title: d.title,
        servings: d.servings,
        prep_minutes: d.prep_minutes,
        cook_minutes: d.cook_minutes,
        source: d.source,
        tags: d.tags,
        categories: d.categories,
        body: Some(body.into()),
        ..Default::default()
    }
}

const SOUP: &str = "---\n# kept comment\ntitle: Soup\ndescription: A warming soup\nid: 0d7c9a4e-0000-4000-8000-000000000000\nservings: 4-6 people\nauthor: Gran\nprep time: 1h 5m\ntags:\n  - winter\n  - soup\ncuisine: '#nordic'\n---\n\nBoil @water{1%l}.\n";

#[test]
fn unchanged_form_save_keeps_the_file_byte_for_byte() {
    let input = form_from(SOUP, "\nBoil @water{1%l}.\n");
    assert_eq!(build_source_with_existing(&input, Some(SOUP)).unwrap(), SOUP);
    let (out, prefix) = assemble_from_body_with_existing(&input, Some(SOUP)).unwrap();
    assert_eq!(out, SOUP);
    assert_eq!(prefix, 14);
}

#[test]
fn form_save_changes_only_the_changed_fields() {
    let mut input = form_from(SOUP, "Boil @water{2%l}.\n");
    input.title = Some("Hearty soup".into());
    input.tags = vec!["winter".into(), "hearty".into()];
    input.cook_minutes = Some(20);
    let out = build_source_with_existing(&input, Some(SOUP)).unwrap();
    assert_eq!(
        out,
        "---\n# kept comment\ntitle: Hearty soup\ndescription: A warming soup\nid: 0d7c9a4e-0000-4000-8000-000000000000\nservings: 4-6 people\nauthor: Gran\nprep time: 1h 5m\ntags:\n  - winter\n  - hearty\ncuisine: '#nordic'\ncook time: 20 minutes\n---\n\nBoil @water{2%l}.\n"
    );
    // servings text changes only when the servings field changes
    input.servings = Some(8);
    let out = build_source_with_existing(&input, Some(SOUP)).unwrap();
    assert!(out.contains("\nservings: 8\n"), "{out}");
    // a cleared field the form showed is removed; description (not on the form) stays
    input.source = None;
    input.prep_minutes = None;
    let out = build_source_with_existing(&input, Some(SOUP)).unwrap();
    assert!(!out.contains("prep time") && out.contains("description: A warming soup"), "{out}");
    // `author` is its own form field. The Source field
    // only showed the author as a fallback, so clearing it no longer deletes `author:` (it was
    // asserted removed here before); clearing the Author field (`author: ""`) does.
    assert!(out.contains("\nauthor: Gran\n"), "{out}");
    input.author = Some(String::new());
    let out = build_source_with_existing(&input, Some(SOUP)).unwrap();
    assert!(!out.contains("author") && !out.contains("prep time") && out.contains("description: A warming soup"), "{out}");
    // without `existing` the old behaviour is unchanged
    let fresh = build_source(&input).unwrap();
    assert!(!fresh.contains("description") && !fresh.contains("id:"), "{fresh}");
}

#[test]
fn form_save_keeps_meta_line_files_and_crlf() {
    let existing = ">> title: Old style\r\n>> servings: 4\r\n>> tags: soup, winter\r\n\r\nSimmer @stock{1%l}.\r\n";
    let mut input = form_from(existing, "Simmer @stock{2%l}.\n");
    input.tags.push("quick".into());
    let out = build_source_with_existing(&input, Some(existing)).unwrap();
    assert_eq!(out, ">> title: Old style\r\n>> servings: 4\r\n>> tags: soup, winter, quick\r\n\r\nSimmer @stock{2%l}.\r\n");
}

#[test]
fn reserved_id_is_guarded_on_every_input_path() {
    let id_text = "---\ntitle: X\nid: 0d7c9a4e-0000-4000-8000-000000000000\n---\nStep.\n";
    // structured metadata cannot set or remove it, and keys cannot inject lines
    for key in ["id", "ID", "a\nid", "---", "x: y"] {
        let mut input = form_from(SOUP, "Boil.\n");
        input.metadata.insert(key.into(), serde_json::json!("0d7c9a4e-0000-4000-8000-000000000001"));
        assert!(build_source_with_existing(&input, Some(SOUP)).is_err(), "{key:?}");
        assert!(build_source(&input).is_err(), "{key:?}");
    }
    // whole-text saves: cannot add or change it; dropping it writes it back
    let cook = |t: &str| RecipeInput { cook: Some(t.into()), ..Default::default() };
    assert!(build_source(&cook(id_text)).is_err());
    assert!(build_source_with_existing(&cook(id_text), Some("---\ntitle: X\n---\nStep.\n")).is_err());
    let changed = id_text.replace("000000000000\n", "000000000009\n");
    assert_ne!(changed, id_text);
    assert!(build_source_with_existing(&cook(&changed), Some(id_text)).is_err());
    assert_eq!(build_source_with_existing(&cook("---\ntitle: X\n---\nStep.\n"), Some(id_text)).unwrap(), id_text);
    assert_eq!(build_source_with_existing(&cook(id_text), Some(id_text)).unwrap(), id_text);
    // a body cannot smuggle it in with a `>>` line
    let mut input = form_from("---\ntitle: X\n---\nStep.\n", "Step.\n>> id: 0d7c9a4e-0000-4000-8000-000000000000\n");
    input.title = Some("X".into());
    assert!(build_source_with_existing(&input, Some("---\ntitle: X\n---\nStep.\n")).is_err());
    // values are quoted, so they cannot inject lines either
    let mut input = form_from(SOUP, "Boil.\n");
    input.metadata.insert("note".into(), serde_json::json!("x\n---\nid: 1"));
    let out = build_source_with_existing(&input, Some(SOUP)).unwrap();
    assert!(out.contains("\nnote: \"x\\n---\\nid: 1\"\n"), "{out}");
    assert_eq!(me::get(&out, "note").unwrap().as_deref(), Some("x\n---\nid: 1"));
}

#[test]
fn form_save_refuses_unsafe_existing_metadata() {
    let bad = "---\ntitle: X\ntags: [a, b\n---\nStep.\n";
    let input = form_from(bad, "Step.\n");
    assert!(build_source_with_existing(&input, Some(bad)).is_err());
    let mut input = form_from(SOUP, "---\ntitle: Y\n---\nStep.\n");
    input.title = Some("Soup".into());
    assert!(build_source_with_existing(&input, Some(SOUP)).is_err());
}
