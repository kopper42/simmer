//! Cooklang parser, writer and source-preserving editors.
//!
//! This is a deliberately small, self-contained implementation of the Cooklang
//! language (https://cooklang.org/docs/spec/): YAML front matter, `>> key: value`
//! metadata, sections, `> notes`, `-- line` and `[- block -]` comments, and the
//! inline `@ingredient`, `#cookware` and `~timer` tokens.
//!
//! Unlike a general purpose parser it keeps every step as an ordered list of
//! [`Segment`]s (text / ingredient / cookware / timer / comment) and remembers the
//! byte span of every token, so the original `.cook` file can be edited in place
//! (rename an ingredient, change tags) without rewriting the whole file.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::metadata_edit::{self, ReadValue};

/// Counters of work done on recipe text. The tests read them to prove that the paths a
/// visitor can reach with a recipe of the largest allowed size stay linear (or n log n):
/// they count steps, never wall-clock time. In a normal build every counter is a no-op.
#[doc(hidden)]
pub mod work {
    #[cfg(any(test, feature = "testing"))]
    pub struct Counter {
        id: usize,
        total: std::sync::atomic::AtomicU64,
    }
    #[cfg(not(any(test, feature = "testing")))]
    pub struct Counter;

    #[cfg(any(test, feature = "testing"))]
    thread_local! {
        static LOCAL: [std::cell::Cell<u64>; 5] = const { [const { std::cell::Cell::new(0) }; 5] };
    }

    #[cfg(any(test, feature = "testing"))]
    impl Counter {
        const fn new(id: usize) -> Self {
            Counter { id, total: std::sync::atomic::AtomicU64::new(0) }
        }
        #[inline(always)]
        pub fn add(&self, n: u64) {
            self.total.fetch_add(n, std::sync::atomic::Ordering::Relaxed);
            LOCAL.with(|l| l[self.id].set(l[self.id].get() + n));
        }
        /// The count over all threads so far.
        pub fn get(&self) -> u64 {
            self.total.load(std::sync::atomic::Ordering::Relaxed)
        }
        /// The count of the calling thread so far.
        pub fn local(&self) -> u64 {
            LOCAL.with(|l| l[self.id].get())
        }
    }

    #[cfg(not(any(test, feature = "testing")))]
    impl Counter {
        const fn new(_id: usize) -> Self {
            Counter
        }
        #[inline(always)]
        pub fn add(&self, _n: u64) {}
        pub fn get(&self) -> u64 {
            0
        }
        pub fn local(&self) -> u64 {
            0
        }
    }

    /// Documents the metadata editor parsed (one per `Doc::new`).
    pub static META_PARSES: Counter = Counter::new(0);
    /// Words looked at by the weight lookup (window words joined and outside words checked).
    pub static WEIGHT_LOOKUP: Counter = Counter::new(1);
    /// Rows matched against parsed ingredients by the weight conversion.
    pub static WEIGHT_ROWS: Counter = Counter::new(2);
    /// Comparisons made while de-duplicating picture values.
    pub static PICTURE_DEDUP: Counter = Counter::new(3);
    /// Bytes scanned to place lint issues on a line and column, or to find picture values.
    pub static LINT_SCAN: Counter = Counter::new(4);
}

// ----------------------------------------------------------------------------
// Model
// ----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, Default, JsonSchema)]
pub struct Recipe {
    /// All metadata, in file order. List-like keys (tags, category) are arrays.
    #[serde(default)]
    pub metadata: Map<String, Value>,
    #[serde(default)]
    pub sections: Vec<Section>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, JsonSchema)]
pub struct Section {
    /// Section heading (`== Dough ==`); `None` for the implicit first section.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Item {
    /// A step (paragraph) made of ordered inline segments.
    Step { segments: Vec<Segment> },
    /// A `> note` line.
    Note { text: String },
    /// A paragraph that only contains comments.
    Comment { text: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Segment {
    Text {
        text: String,
    },
    Ingredient {
        /// Index into the recipe-wide ingredient list (filled in by `finalize`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
        name: String,
        #[serde(default)]
        quantity: Option<String>,
        #[serde(default)]
        quantity_value: Option<f64>,
        #[serde(default)]
        unit: Option<String>,
        #[serde(default)]
        note: Option<String>,
        /// Cooklang modifiers: `&` reference, `?` optional, `-` hidden, `+` new.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        modifiers: String,
        #[serde(skip)]
        #[schemars(skip)]
        span: Option<(usize, usize)>,
        #[serde(skip)]
        #[schemars(skip)]
        braced: bool,
    },
    Cookware {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
        name: String,
        #[serde(default)]
        quantity: Option<String>,
        #[serde(skip)]
        #[schemars(skip)]
        span: Option<(usize, usize)>,
        #[serde(skip)]
        #[schemars(skip)]
        braced: bool,
    },
    Timer {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        index: Option<usize>,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        quantity: Option<String>,
        #[serde(default)]
        unit: Option<String>,
        /// Duration in seconds when the quantity and unit are understood.
        #[serde(default)]
        seconds: Option<u64>,
        #[serde(skip)]
        #[schemars(skip)]
        span: Option<(usize, usize)>,
    },
    Comment {
        text: String,
        #[serde(default)]
        block: bool,
    },
}

/// Flat views derived from a parsed recipe (what the DB and the API expose).
#[derive(Debug, Clone, Serialize)]
pub struct IngredientRef {
    pub index: usize,
    pub step: Option<usize>,
    pub name: String,
    pub quantity: Option<String>,
    pub quantity_value: Option<f64>,
    pub unit: Option<String>,
    pub note: Option<String>,
    pub modifiers: String,
    /// True when the quantity was written with Cooklang `=` (`@salt{=1%tsp}`) and must not scale.
    #[serde(default)]
    pub fixed: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct CookwareRef {
    pub index: usize,
    pub step: Option<usize>,
    pub name: String,
    pub quantity: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TimerRef {
    pub index: usize,
    pub step: Option<usize>,
    pub name: Option<String>,
    pub quantity: Option<String>,
    pub unit: Option<String>,
    pub seconds: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StepView {
    /// 0-based position among steps of the whole recipe.
    pub position: usize,
    pub section: Option<String>,
    /// Plain text rendering ("Boil 200 g pasta for 10 minutes").
    pub text: String,
    pub segments: Vec<Segment>,
    /// Sum of all timers in the step, if any.
    pub timer_seconds: Option<u64>,
    /// Pictures of the step (`[- image: … -]` tokens, docs/IMAGES.md). `Recipe::steps` fills
    /// the paths; the width, height and thumbnail are added where the files are known.
    pub images: Vec<crate::images::ImageRef>,
}

#[derive(Debug, Clone, Default)]
pub struct Derived {
    pub title: Option<String>,
    pub description: Option<String>,
    pub servings: Option<i32>,
    pub servings_text: Option<String>,
    pub prep_minutes: Option<i32>,
    pub cook_minutes: Option<i32>,
    pub total_minutes: Option<i32>,
    pub source: Option<String>,
    /// Front matter `author` only (`source` falls back to it when there is no source).
    pub author: Option<String>,
    pub tags: Vec<String>,
    pub categories: Vec<String>,
}

pub const TAG_KEYS: &[&str] = &["tags", "tag"];
pub const CATEGORY_KEYS: &[&str] = &["category", "categories", "course"];

fn norm_key(k: &str) -> String {
    metadata_edit::norm_key(k)
}

fn is_list_key(k: &str) -> bool {
    let n = norm_key(k);
    TAG_KEYS.contains(&n.as_str()) || CATEGORY_KEYS.contains(&n.as_str())
}

// ----------------------------------------------------------------------------
// Parsing
// ----------------------------------------------------------------------------

/// What one line of a recipe's body (after the front matter) is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LineKind {
    /// Inside a block comment opened on an earlier line.
    InBlock,
    Blank,
    /// A `>>` metadata line.
    Meta,
    /// A `>` note.
    Note,
    /// A `=` section heading.
    Section,
    /// Step text.
    Text,
}

/// Classifies body lines in order. The only state is whether a block comment opened by a
/// text line is still open. [`parse`], the metadata editor and the note check all read
/// lines through this, so they agree on which lines are metadata, notes and steps.
#[derive(Default)]
pub(crate) struct LineClassifier {
    in_block: bool,
}

impl LineClassifier {
    /// `content` is one line without its line ending.
    pub(crate) fn classify(&mut self, content: &str) -> LineKind {
        if self.in_block {
            if content.contains("-]") {
                self.in_block = false;
            }
            return LineKind::InBlock;
        }
        let trimmed = content.trim_start();
        if trimmed.trim_end().is_empty() {
            return LineKind::Blank;
        }
        if trimmed.starts_with(">>") {
            return LineKind::Meta;
        }
        if trimmed.starts_with('>') {
            return LineKind::Note;
        }
        if trimmed.starts_with('=') {
            return LineKind::Section;
        }
        // does this line open a block comment that is not closed on the same line?
        if let Some(o) = content.rfind("[-")
            && content.rfind("-]").map(|c| c < o || c < o + 2).unwrap_or(true)
        {
            self.in_block = true;
        }
        LineKind::Text
    }
}

pub fn parse(src: &str) -> Recipe {
    let mut recipe = Recipe::default();
    // Front matter (after an optional BOM, which is never step text). Keys set there win
    // over a `>>` line with the same key; list keys are merged.
    let (body_start, fm_keys) = match metadata_edit::read_front_matter(src) {
        Some((body, entries)) => {
            // a set: one lookup per `>>` line (a Vec made front matter keys x `>>` lines quadratic)
            let keys: std::collections::HashSet<String> = entries.iter().map(|(k, _)| k.clone()).collect();
            recipe.metadata = front_matter_map(entries);
            (body, keys)
        }
        None => (metadata_edit::bom_len(src), Default::default()),
    };

    let mut sections: Vec<Section> = vec![Section::default()];
    let mut para: Option<(usize, usize)> = None;
    let mut lines = LineClassifier::default();
    let mut pos = body_start;

    macro_rules! flush {
        () => {
            if let Some((s, e)) = para.take() {
                push_paragraph(&mut sections, &src[s..e], s);
            }
        };
    }

    for line in src[body_start..].split_inclusive('\n') {
        let line_start = pos;
        pos += line.len();
        let content = line.trim_end_matches(['\n', '\r']);
        let line_end = line_start + content.len();
        let trimmed = content.trim();

        match lines.classify(content) {
            LineKind::InBlock => {
                if let Some(p) = para.as_mut() {
                    p.1 = line_end;
                }
            }
            LineKind::Blank => flush!(),
            LineKind::Meta => {
                flush!();
                if let Some((k, v)) = trimmed[2..].split_once(':') {
                    let k = k.trim();
                    if is_list_key(k) || !fm_keys.contains(k) {
                        insert_meta(&mut recipe.metadata, k, v.trim());
                    }
                }
            }
            LineKind::Note => {
                flush!();
                current(&mut sections).items.push(Item::Note { text: trimmed[1..].trim().to_string() });
            }
            LineKind::Section => {
                flush!();
                let name = trimmed.trim_matches('=').trim().to_string();
                let name = if name.is_empty() { None } else { Some(name) };
                let cur = current(&mut sections);
                if cur.items.is_empty() && cur.name.is_none() {
                    cur.name = name;
                } else {
                    sections.push(Section { name, items: vec![] });
                }
            }
            LineKind::Text => match para.as_mut() {
                Some(p) => p.1 = line_end,
                None => para = Some((line_start, line_end)),
            },
        }
    }
    flush!();

    sections.retain(|s| !(s.name.is_none() && s.items.is_empty()));
    recipe.sections = sections;
    recipe.finalize();
    recipe
}

fn current(sections: &mut Vec<Section>) -> &mut Section {
    sections.last_mut().expect("at least one section")
}

fn push_paragraph(sections: &mut Vec<Section>, text: &str, base: usize) {
    let segs = parse_inline(text, base);
    if segs.is_empty() {
        return;
    }
    let only_comments = segs.iter().all(|s| matches!(s, Segment::Comment { .. }));
    let item = if only_comments {
        let text = segs
            .iter()
            .filter_map(|s| if let Segment::Comment { text, .. } = s { Some(text.as_str()) } else { None })
            .collect::<Vec<_>>()
            .join("\n");
        Item::Comment { text }
    } else {
        Item::Step { segments: segs }
    };
    current(sections).items.push(item);
}

fn insert_meta(map: &mut Map<String, Value>, key: &str, value: &str) {
    if key.is_empty() {
        return;
    }
    if is_list_key(key) {
        // extend in place: cloning the list for every `>> tags:` line was quadratic
        let items = parse_list_value(value).into_iter().map(Value::String);
        match map.get_mut(key) {
            Some(Value::Array(a)) => a.extend(items),
            _ => {
                map.insert(key.to_string(), Value::Array(items.collect()));
            }
        }
    } else {
        map.insert(key.to_string(), Value::String(value.to_string()));
    }
}

/// `"a, b"` or `"[a, b]"` -> `["a","b"]`
pub fn parse_list_value(v: &str) -> Vec<String> {
    metadata_edit::split_list_value(v)
}

fn unquote(s: &str) -> String {
    let b = s.as_bytes();
    if b.len() >= 2 && b[0] == b'"' && b[b.len() - 1] == b'"' {
        let inner = &s[1..s.len() - 1];
        let mut out = String::new();
        let mut it = inner.chars();
        while let Some(c) = it.next() {
            if c == '\\' {
                match it.next() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some(o) => out.push(o),
                    None => {}
                }
            } else {
                out.push(c);
            }
        }
        out
    } else if b.len() >= 2 && b[0] == b'\'' && b[b.len() - 1] == b'\'' {
        s[1..s.len() - 1].replace("''", "'")
    } else {
        s.to_string()
    }
}

/// Returns (byte offset where the body starts, front matter text). A UTF-8 BOM before
/// the opening `---` is allowed; without front matter the body starts after the BOM.
pub fn split_front_matter(src: &str) -> (usize, Option<&str>) {
    let bom = metadata_edit::bom_len(src);
    let mut lines = src[bom..].split_inclusive('\n');
    let first = match lines.next() {
        Some(l) => l,
        None => return (bom, None),
    };
    if first.trim_end() != "---" {
        return (bom, None);
    }
    let mut pos = bom + first.len();
    let start = pos;
    for l in lines {
        if l.trim_end() == "---" {
            return (pos + l.len(), Some(&src[start..pos]));
        }
        pos += l.len();
    }
    (bom, None)
}

/// Map front matter entries (see [`metadata_edit::read_front_matter`]) to metadata values.
/// Trailing `# comments` are not part of values, quoted scalars are decoded as YAML,
/// list keys hold arrays, nested mappings read as empty, block scalars keep the
/// historical line joining. Lines the YAML subset does not understand are read the way
/// this reader always read them.
fn front_matter_map(entries: Vec<(String, ReadValue)>) -> Map<String, Value> {
    let mut map = Map::new();
    for (key, v) in entries {
        let list = is_list_key(&key);
        let value = match v {
            ReadValue::Empty | ReadValue::Mapping if list => Value::Array(vec![]),
            ReadValue::Empty | ReadValue::Mapping => Value::String(String::new()),
            ReadValue::Scalar(s) if list => Value::Array(parse_list_value(&s).into_iter().map(Value::String).collect()),
            ReadValue::Scalar(s) | ReadValue::Text(s) => Value::String(s),
            ReadValue::List(items) => Value::Array(items.into_iter().filter(|i| !i.is_empty()).map(Value::String).collect()),
            ReadValue::Raw(v) => {
                if (v.starts_with('[') && v.ends_with(']')) || list {
                    Value::Array(parse_list_value(&v).into_iter().map(Value::String).collect())
                } else {
                    Value::String(unquote(&v))
                }
            }
        };
        map.insert(key, value);
    }
    map
}

// ----- inline tokens ---------------------------------------------------------

fn name_char_allowed(c: char, ref_path: bool) -> bool {
    c.is_alphanumeric()
        || matches!(c, ' ' | '\t' | '\'' | '-' | '_')
        || (ref_path && matches!(c, '/' | '.'))
}

/// Byte offsets, in increasing order, of everything the inline scanner looks ahead for in
/// one paragraph: `}`, `)`, newlines and `-]`. Each "next one at or after `p`" question is
/// then a binary search. (Searching the rest of the paragraph for every token, as this
/// parser used to, made it quadratic in the input, which an anonymous preview could use to keep the server busy.) All four are
/// ASCII, so byte offsets are char boundaries and match what `str::find` returns.
struct Marks {
    close_brace: Vec<usize>,
    close_paren: Vec<usize>,
    newline: Vec<usize>,
    block_close: Vec<usize>,
}

impl Marks {
    fn new(s: &str) -> Self {
        let b = s.as_bytes();
        let mut m = Marks { close_brace: vec![], close_paren: vec![], newline: vec![], block_close: vec![] };
        for (i, &c) in b.iter().enumerate() {
            match c {
                b'}' => m.close_brace.push(i),
                b')' => m.close_paren.push(i),
                b'\n' => m.newline.push(i),
                b'-' if b.get(i + 1) == Some(&b']') => m.block_close.push(i),
                _ => {}
            }
        }
        m
    }

    fn next_in(v: &[usize], from: usize) -> Option<usize> {
        v.get(v.partition_point(|&x| x < from)).copied()
    }

    /// First `close` at or after `from`, provided no newline comes before it.
    fn on_same_line(&self, v: &[usize], from: usize) -> Option<usize> {
        let close = Self::next_in(v, from)?;
        match Self::next_in(&self.newline, from) {
            Some(nl) if nl < close => None,
            _ => Some(close),
        }
    }
}

/// Scan an item name starting at `j`. Returns (name, position after name, braced?).
/// `{` terminates a (possibly multi word) name; otherwise `single_word` decides
/// whether a bare word is acceptable.
///
/// Cost: the characters scanned from `j` are name characters, and no token starts with one,
/// so the regions scanned for different tokens do not overlap (linear in the paragraph).
fn scan_name(s: &str, j: usize, single_word: bool, marks: &Marks) -> Option<(String, usize, bool)> {
    let rest = &s[j..];
    let ref_path = rest.starts_with("./") || rest.starts_with("../");
    let mut end = None;
    for (off, c) in rest.char_indices() {
        if c == '{' {
            end = Some(off);
            break;
        }
        if !name_char_allowed(c, ref_path) {
            break;
        }
    }
    if let Some(off) = end {
        // must have a closing brace on the same line
        if marks.on_same_line(&marks.close_brace, j + off + 1).is_some() {
            return Some((rest[..off].trim().to_string(), j + off, true));
        }
    }
    if !single_word {
        return None;
    }
    // a bare word: letters, digits and `_`, with single `-` or `'` joining two parts
    let mut it = rest.char_indices().peekable();
    let mut byte_end = 0;
    while let Some((off, c)) = it.next() {
        if c.is_alphanumeric() || c == '_' {
            byte_end = off + c.len_utf8();
        } else if (c == '-' || c == '\'') && it.peek().is_some_and(|(_, n)| n.is_alphanumeric()) {
            // joined to the next part
        } else {
            break;
        }
    }
    if byte_end == 0 {
        return None;
    }
    Some((rest[..byte_end].to_string(), j + byte_end, false))
}

/// Parse `{...}` at position `pos` (which holds the `{`). Returns (inner, end after `}`).
fn scan_braces(s: &str, pos: usize, marks: &Marks) -> Option<(String, usize)> {
    let close = marks.on_same_line(&marks.close_brace, pos + 1)?;
    Some((s[pos + 1..close].to_string(), close + 1))
}

fn qty_unit(inner: &str) -> (Option<String>, Option<String>) {
    let (q, u) = match inner.split_once('%') {
        Some((q, u)) => (q.trim(), u.trim()),
        None => (inner.trim(), ""),
    };
    (
        if q.is_empty() { None } else { Some(q.to_string()) },
        if u.is_empty() { None } else { Some(u.to_string()) },
    )
}

fn scan_note(s: &str, pos: usize, marks: &Marks) -> Option<(String, usize)> {
    if !s[pos..].starts_with('(') {
        return None;
    }
    let close = marks.on_same_line(&marks.close_paren, pos + 1)?;
    Some((s[pos + 1..close].trim().to_string(), close + 1))
}

fn parse_ingredient(s: &str, i: usize, base: usize, marks: &Marks) -> Option<(Segment, usize)> {
    let mut j = i + 1;
    let mut modifiers = String::new();
    while let Some(c) = s[j..].chars().next() {
        if matches!(c, '&' | '?' | '-' | '+') {
            modifiers.push(c);
            j += 1;
        } else {
            break;
        }
    }
    let first = s[j..].chars().next()?;
    if !(first.is_alphanumeric() || s[j..].starts_with("./") || s[j..].starts_with("../")) {
        return None;
    }
    let (name, mut end, braced) = scan_name(s, j, true, marks)?;
    if name.is_empty() {
        return None;
    }
    let (mut quantity, mut unit, mut note) = (None, None, None);
    if braced {
        let (inner, e) = scan_braces(s, end, marks)?;
        let (q, u) = qty_unit(&inner);
        quantity = q;
        unit = u;
        end = e;
        if let Some((n, e)) = scan_note(s, end, marks) {
            note = Some(n);
            end = e;
        }
    }
    let quantity_value = quantity.as_deref().and_then(parse_quantity);
    Some((
        Segment::Ingredient {
            index: None,
            name,
            quantity,
            quantity_value,
            unit,
            note,
            modifiers,
            span: Some((base + i, base + end)),
            braced,
        },
        end,
    ))
}

fn parse_cookware(s: &str, i: usize, base: usize, marks: &Marks) -> Option<(Segment, usize)> {
    let j = i + 1;
    let first = s[j..].chars().next()?;
    // A name led by a letter may be a bare word. One led by a digit (`#9-inch pan{}`) counts
    // only when braces close it on the same line, so `#1` in prose ("my #1 tip") stays text.
    let digit_led = first.is_ascii_digit();
    if !(first.is_alphabetic() || digit_led) {
        return None;
    }
    let (name, mut end, braced) = scan_name(s, j, !digit_led, marks)?;
    if name.is_empty() {
        return None;
    }
    let mut quantity = None;
    if braced {
        let (inner, e) = scan_braces(s, end, marks)?;
        let inner = inner.trim();
        if !inner.is_empty() {
            quantity = Some(inner.to_string());
        }
        end = e;
    }
    Some((
        Segment::Cookware { index: None, name, quantity, span: Some((base + i, base + end)), braced },
        end,
    ))
}

fn parse_timer(s: &str, i: usize, base: usize, marks: &Marks) -> Option<(Segment, usize)> {
    let j = i + 1;
    let (name, end, braced) = scan_name(s, j, false, marks)
        .or_else(|| if s[j..].starts_with('{') { Some((String::new(), j, true)) } else { None })?;
    if !braced {
        return None;
    }
    let (inner, end) = scan_braces(s, end, marks)?;
    let (quantity, unit) = qty_unit(&inner);
    let seconds = timer_seconds(quantity.as_deref(), unit.as_deref());
    Some((
        Segment::Timer {
            index: None,
            name: if name.is_empty() { None } else { Some(name) },
            quantity,
            unit,
            seconds,
            span: Some((base + i, base + end)),
        },
        end,
    ))
}

/// Parse the inline markup of one paragraph. `base` is the byte offset of `s`
/// in the original file (used for token spans). Linear in the length of `s` (up to a
/// logarithmic factor for the look-ahead searches, see [`Marks`]).
pub fn parse_inline(s: &str, base: usize) -> Vec<Segment> {
    let mut out: Vec<Segment> = Vec::new();
    let mut text = String::new();
    let mut i = 0;
    let marks = Marks::new(s);

    fn flush(out: &mut Vec<Segment>, text: &mut String) {
        if !text.is_empty() {
            out.push(Segment::Text { text: std::mem::take(text) });
        }
    }

    while i < s.len() {
        let rest = &s[i..];
        let c = rest.chars().next().unwrap();
        if rest.starts_with("--") {
            let end = Marks::next_in(&marks.newline, i).unwrap_or(s.len());
            flush(&mut out, &mut text);
            out.push(Segment::Comment { text: s[i + 2..end].trim().to_string(), block: false });
            i = end;
            continue;
        }
        if rest.starts_with("[-") {
            if let Some(p) = Marks::next_in(&marks.block_close, i + 2) {
                flush(&mut out, &mut text);
                out.push(Segment::Comment { text: s[i + 2..p].trim().to_string(), block: true });
                i = p + 2;
                continue;
            }
        }
        let tok = match c {
            '@' => parse_ingredient(s, i, base, &marks),
            '#' => parse_cookware(s, i, base, &marks),
            '~' => parse_timer(s, i, base, &marks),
            _ => None,
        };
        if let Some((seg, end)) = tok {
            flush(&mut out, &mut text);
            out.push(seg);
            i = end;
            continue;
        }
        if c != '\r' {
            text.push(c);
        }
        i += c.len_utf8();
    }
    flush(&mut out, &mut text);

    // trim the paragraph edges
    if let Some(Segment::Text { text }) = out.first_mut() {
        *text = text.trim_start().to_string();
    }
    if let Some(Segment::Text { text }) = out.last_mut() {
        *text = text.trim_end().to_string();
    }
    out.retain(|s| !matches!(s, Segment::Text { text } if text.is_empty()));
    out
}

// ----------------------------------------------------------------------------
// Quantities, durations
// ----------------------------------------------------------------------------

/// `"2"`, `"1.5"`, `"1/2"`, `"1 1/2"` -> number. Ranges and words give `None`.
pub fn is_fixed_quantity(q: Option<&str>) -> bool {
    q.is_some_and(|s| s.trim().starts_with('='))
}

pub fn parse_quantity(q: &str) -> Option<f64> {
    let q = q.trim().trim_start_matches('=');
    if q.is_empty() {
        return None;
    }
    fn frac(s: &str) -> Option<f64> {
        if let Some((a, b)) = s.split_once('/') {
            let a: f64 = a.trim().parse().ok().filter(|v: &f64| v.is_finite())?;
            let b: f64 = b.trim().parse().ok().filter(|v: &f64| v.is_finite())?;
            if b == 0.0 {
                return None;
            }
            Some(a / b)
        } else {
            let s = s.trim();
            // a decimal comma ("1,5") only costs a copy when there is one
            let v: f64 = if s.contains(',') { s.replace(',', ".").parse().ok()? } else { s.parse().ok()? };
            v.is_finite().then_some(v)
        }
    }
    let mut parts = q.split_whitespace();
    let (first, second) = (parts.next()?, parts.next());
    if parts.next().is_some() {
        return None;
    }
    let v = match second {
        None => frac(first)?,
        Some(second) => frac(first)? + frac(second)?,
    };
    // `inf`, `NaN`, `1e999` and subnormals (`1e-320`) are not amounts: the text reads as a
    // quantity that is not a number, like any other word
    (v == 0.0 || v.is_normal()).then_some(v)
}

fn first_number(q: &str) -> Option<f64> {
    let q = q.trim();
    let head = q.split(['-', '–']).next().unwrap_or(q);
    parse_quantity(head)
}

pub fn timer_seconds(quantity: Option<&str>, unit: Option<&str>) -> Option<u64> {
    let v = first_number(quantity?)?;
    let mult = match unit?.trim().to_lowercase().as_str() {
        "s" | "sec" | "secs" | "second" | "seconds" => 1.0,
        "m" | "min" | "mins" | "minute" | "minutes" => 60.0,
        "h" | "hr" | "hrs" | "hour" | "hours" => 3600.0,
        "d" | "day" | "days" => 86400.0,
        _ => return None,
    };
    if v < 0.0 {
        return None;
    }
    Some((v * mult).round() as u64)
}

/// "45", "45 min", "1h30m", "1 hour 30 minutes", "1:30" -> minutes
pub fn parse_duration_minutes(s: &str) -> Option<i32> {
    let s = s.trim().to_lowercase();
    if s.is_empty() {
        return None;
    }
    if let Some((h, m)) = s.split_once(':') {
        if let (Ok(h), Ok(m)) = (h.trim().parse::<i64>(), m.trim().parse::<i64>()) {
            // saturate instead of overflowing (a debug build used to panic on a huge H)
            let total = h.saturating_mul(60).saturating_add(m);
            return Some(total.clamp(i32::MIN as i64, i32::MAX as i64) as i32);
        }
    }
    let mut total = 0f64;
    let mut found = false;
    let mut num = String::new();
    let mut word = String::new();
    let chars: Vec<char> = s.chars().chain(std::iter::once(' ')).collect();
    let apply = |num: &mut String, word: &mut String, total: &mut f64, found: &mut bool| {
        if num.is_empty() {
            word.clear();
            return;
        }
        if let Some(v) = parse_quantity(num) {
            let unit = word.trim();
            let mult = if unit.starts_with('h') {
                60.0
            } else if unit.starts_with('d') {
                1440.0
            } else if unit.is_empty() || unit.starts_with('m') {
                1.0
            } else if unit.starts_with('s') {
                1.0 / 60.0
            } else {
                1.0
            };
            *total += v * mult;
            *found = true;
        }
        num.clear();
        word.clear();
    };
    for c in chars {
        if c.is_ascii_digit() || c == '.' || c == '/' {
            if !word.is_empty() {
                apply(&mut num, &mut word, &mut total, &mut found);
            }
            num.push(c);
        } else if c.is_alphabetic() {
            word.push(c);
        } else {
            // separator
            if !num.is_empty() && !word.is_empty() {
                apply(&mut num, &mut word, &mut total, &mut found);
            }
        }
    }
    apply(&mut num, &mut word, &mut total, &mut found);
    if found { Some(total.round() as i32) } else { None }
}

// ----------------------------------------------------------------------------
// Derived views
// ----------------------------------------------------------------------------

fn meta_lookup<'a>(map: &'a Map<String, Value>, names: &[&str]) -> Option<&'a Value> {
    for want in names {
        for (k, v) in map {
            if norm_key(k) == *want {
                return Some(v);
            }
        }
    }
    None
}

/// The value the index derives for the first of `names` that is set (keys compared
/// after normalisation), as a trimmed string.
/// `s` without a leading yield word and its colon ("Serves 2-3" -> "2-3", "Makes 15 rolls" ->
/// "15 rolls", "Yield: 4 cups" -> "4 cups"), trimmed; `s` trimmed when it has none. The word
/// must be followed by a space or colon and then a digit, so "Serving suggestion" stays.
pub fn strip_yield_word(s: &str) -> &str {
    const WORDS: &[&str] = &["servings", "serving", "serves", "serve", "makes", "make", "yields", "yield", "portions", "portion"];
    let t = s.trim();
    let lower = t.to_ascii_lowercase();
    for w in WORDS {
        if lower.starts_with(w) && t.is_char_boundary(w.len()) {
            let rest = &t[w.len()..];
            let after = rest.trim_start_matches(|c: char| c == ':' || c.is_whitespace());
            if after.len() < rest.len() && after.starts_with(|c: char| c.is_ascii_digit()) {
                return after;
            }
        }
    }
    t
}

pub fn meta_value(map: &Map<String, Value>, names: &[&str]) -> Option<String> {
    meta_string(map, names)
}

fn meta_string(map: &Map<String, Value>, names: &[&str]) -> Option<String> {
    value_string(meta_lookup(map, names)?)
}

/// Metadata keys normalised once, for the many lookups of [`Recipe::derive`] (normalising
/// every key again for each looked-up name made derive slow on files with huge front matter).
struct NormMeta<'a>(Vec<(String, &'a Value)>);

impl<'a> NormMeta<'a> {
    fn new(map: &'a Map<String, Value>) -> Self {
        NormMeta(map.iter().map(|(k, v)| (norm_key(k), v)).collect())
    }

    fn string(&self, names: &[&str]) -> Option<String> {
        let v = names.iter().find_map(|want| self.0.iter().find(|(k, _)| k == want).map(|(_, v)| *v))?;
        value_string(v)
    }
}

fn value_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Value::Array(a) => {
            let v: Vec<String> = a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect();
            if v.is_empty() { None } else { Some(v.join(", ")) }
        }
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn meta_list(map: &Map<String, Value>, keys: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for (k, v) in map {
        if keys.contains(&norm_key(k).as_str()) {
            match v {
                Value::Array(a) => out.extend(a.iter().filter_map(|x| x.as_str().map(|s| s.trim().to_string()))),
                Value::String(s) => out.extend(parse_list_value(s)),
                _ => {}
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    out.retain(|s| !s.is_empty() && seen.insert(s.to_lowercase()));
    out
}

pub fn humanize_slug(stem: &str) -> String {
    let words: Vec<String> = stem
        .split(['-', '_', ' '])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        })
        .collect();
    words.join(" ")
}

impl Recipe {
    /// Recompute indexes, numeric quantities and timer durations.
    pub fn finalize(&mut self) {
        let (mut ing, mut cw, mut tm) = (0usize, 0usize, 0usize);
        for section in &mut self.sections {
            for item in &mut section.items {
                if let Item::Step { segments } = item {
                    for seg in segments {
                        match seg {
                            Segment::Ingredient { index, quantity, quantity_value, .. } => {
                                *index = Some(ing);
                                ing += 1;
                                if quantity_value.is_none() {
                                    *quantity_value = quantity.as_deref().and_then(parse_quantity);
                                }
                            }
                            Segment::Cookware { index, .. } => {
                                *index = Some(cw);
                                cw += 1;
                            }
                            Segment::Timer { index, quantity, unit, seconds, .. } => {
                                *index = Some(tm);
                                tm += 1;
                                if seconds.is_none() {
                                    *seconds = timer_seconds(quantity.as_deref(), unit.as_deref());
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }

    pub fn derive(&self, path: &str) -> Derived {
        let m = &self.metadata;
        let n = NormMeta::new(m);
        let stem = path.rsplit('/').next().unwrap_or(path);
        let stem = stem.strip_suffix(".cook").unwrap_or(stem);
        let servings_text = n.string(&["servings", "serves", "yield", "portions"]);
        // leading digits, also after a yield word ("Serves 2-3" -> 2, "Makes 15 rolls" -> 15)
        let servings = servings_text.as_deref().and_then(|s| {
            let digits: String = strip_yield_word(s).chars().take_while(|c| c.is_ascii_digit()).collect();
            digits.parse().ok()
        });
        let prep = n.string(&["prep_time", "prep", "preparation_time"]).and_then(|s| parse_duration_minutes(&s));
        let cook = n.string(&["cook_time", "cook", "cooking_time"]).and_then(|s| parse_duration_minutes(&s));
        let total = n.string(&["time", "total_time", "time_required", "duration"])
            .and_then(|s| parse_duration_minutes(&s))
            .or_else(|| match (prep, cook) {
                (Some(a), Some(b)) => Some(a.saturating_add(b)),
                _ => None,
            });
        Derived {
            title: n.string(&["title", "name"]).or_else(|| Some(humanize_slug(stem))),
            description: n.string(&["description", "introduction", "summary"]),
            servings,
            servings_text,
            prep_minutes: prep,
            cook_minutes: cook,
            total_minutes: total,
            source: n.string(&["source", "source_url", "source_name", "url", "author"]),
            author: n.string(&["author"]),
            tags: meta_list(m, TAG_KEYS),
            categories: meta_list(m, CATEGORY_KEYS),
        }
    }

    pub fn steps(&self) -> Vec<StepView> {
        self.steps_with_pictures(&crate::images::pictures_of(self))
    }

    /// As [`Self::steps`], with the recipe's pictures already worked out by
    /// [`crate::images::pictures_of`] (a caller that needs them anyway reads the metadata once).
    pub fn steps_with_pictures(&self, pics: &crate::images::RecipePictures) -> Vec<StepView> {
        let mut out = vec![];
        for section in &self.sections {
            for item in &section.items {
                if let Item::Step { segments } = item {
                    let position = out.len();
                    let timers: Vec<u64> = segments
                        .iter()
                        .filter_map(|s| if let Segment::Timer { seconds, .. } = s { *seconds } else { None })
                        .collect();
                    out.push(StepView {
                        position,
                        section: section.name.clone(),
                        text: plain_text(segments),
                        segments: segments.clone(),
                        timer_seconds: if timers.is_empty() { None } else { Some(timers.iter().fold(0u64, |a, b| a.saturating_add(*b))) },
                        images: pics.steps.get(position).map(|v| v.iter().map(|p| crate::images::ImageRef::bare(p)).collect()).unwrap_or_default(),
                    });
                }
            }
        }
        out
    }

    pub fn ingredients(&self) -> Vec<IngredientRef> {
        let mut out = vec![];
        let mut step = 0usize;
        for section in &self.sections {
            for item in &section.items {
                if let Item::Step { segments } = item {
                    for seg in segments {
                        if let Segment::Ingredient { name, quantity, quantity_value, unit, note, modifiers, .. } = seg {
                            out.push(IngredientRef {
                                index: out.len(),
                                step: Some(step),
                                name: name.clone(),
                                quantity: quantity.clone(),
                                quantity_value: *quantity_value,
                                unit: unit.clone(),
                                note: note.clone(),
                                modifiers: modifiers.clone(),
                                fixed: is_fixed_quantity(quantity.as_deref()),
                            });
                        }
                    }
                    step += 1;
                }
            }
        }
        out
    }

    pub fn cookware(&self) -> Vec<CookwareRef> {
        let mut out = vec![];
        let mut step = 0usize;
        for section in &self.sections {
            for item in &section.items {
                if let Item::Step { segments } = item {
                    for seg in segments {
                        if let Segment::Cookware { name, quantity, .. } = seg {
                            out.push(CookwareRef { index: out.len(), step: Some(step), name: name.clone(), quantity: quantity.clone() });
                        }
                    }
                    step += 1;
                }
            }
        }
        out
    }

    pub fn timers(&self) -> Vec<TimerRef> {
        let mut out = vec![];
        let mut step = 0usize;
        for section in &self.sections {
            for item in &section.items {
                if let Item::Step { segments } = item {
                    for seg in segments {
                        if let Segment::Timer { name, quantity, unit, seconds, .. } = seg {
                            out.push(TimerRef {
                                index: out.len(),
                                step: Some(step),
                                name: name.clone(),
                                quantity: quantity.clone(),
                                unit: unit.clone(),
                                seconds: *seconds,
                            });
                        }
                    }
                    step += 1;
                }
            }
        }
        out
    }

    /// Semantic equality: ignores byte spans and formatting only details.
    pub fn equivalent(&self, other: &Recipe) -> bool {
        self.to_comparable() == other.to_comparable()
    }

    fn to_comparable(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

pub fn plain_text(segments: &[Segment]) -> String {
    let mut s = String::new();
    for seg in segments {
        match seg {
            Segment::Text { text } => s.push_str(text),
            Segment::Ingredient { name, quantity, unit, .. } => {
                if let Some(q) = quantity {
                    s.push_str(q);
                    s.push(' ');
                    if let Some(u) = unit {
                        s.push_str(u);
                        s.push(' ');
                    }
                }
                s.push_str(name);
            }
            Segment::Cookware { name, .. } => s.push_str(name),
            Segment::Timer { quantity, unit, name, .. } => match (quantity, unit) {
                (Some(q), Some(u)) => {
                    s.push_str(q);
                    s.push(' ');
                    s.push_str(u);
                }
                (Some(q), None) => s.push_str(q),
                _ => s.push_str(name.as_deref().unwrap_or("timer")),
            },
            Segment::Comment { .. } => {}
        }
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

// ----------------------------------------------------------------------------
// Writer
// ----------------------------------------------------------------------------

fn yaml_scalar(v: &str) -> String {
    metadata_edit::yaml_scalar(v)
}

fn is_simple_word(s: &str) -> bool {
    !s.is_empty()
        && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

fn token_ingredient(seg: &Segment, next: Option<char>) -> String {
    let Segment::Ingredient { name, quantity, unit, note, modifiers, braced, .. } = seg else { return String::new() };
    let has_qty = quantity.is_some() || unit.is_some();
    let next_wordy = next.map(|c| c.is_alphanumeric() || c == '_' || c == '-' || c == '\'').unwrap_or(false);
    let braces = has_qty || !is_simple_word(name) || next_wordy || (*braced && note.is_some());
    let mut s = format!("@{}{}", modifiers, name);
    if braces {
        s.push('{');
        if let Some(q) = quantity {
            s.push_str(q);
        }
        if let Some(u) = unit {
            s.push('%');
            s.push_str(u);
        }
        s.push('}');
        if let Some(n) = note {
            s.push('(');
            s.push_str(n);
            s.push(')');
        }
    }
    s
}

fn token_cookware(seg: &Segment, next: Option<char>) -> String {
    let Segment::Cookware { name, quantity, .. } = seg else { return String::new() };
    let next_wordy = next.map(|c| c.is_alphanumeric() || c == '_' || c == '-' || c == '\'').unwrap_or(false);
    // a name led by a digit is cookware only in the braced form (see `parse_cookware`)
    let digit_led = name.starts_with(|c: char| c.is_ascii_digit());
    if quantity.is_some() || !is_simple_word(name) || next_wordy || digit_led {
        format!("#{}{{{}}}", name, quantity.clone().unwrap_or_default())
    } else {
        format!("#{}", name)
    }
}

fn token_timer(seg: &Segment) -> String {
    let Segment::Timer { name, quantity, unit, .. } = seg else { return String::new() };
    let mut s = String::from("~");
    if let Some(n) = name {
        s.push_str(n);
    }
    s.push('{');
    if let Some(q) = quantity {
        s.push_str(q);
    }
    if let Some(u) = unit {
        s.push('%');
        s.push_str(u);
    }
    s.push('}');
    s
}

pub fn write_segments(segments: &[Segment]) -> String {
    let mut out = String::new();
    for (i, seg) in segments.iter().enumerate() {
        let next_char = match segments.get(i + 1) {
            Some(Segment::Text { text }) => text.chars().next(),
            _ => None,
        };
        match seg {
            Segment::Text { text } => out.push_str(text),
            Segment::Ingredient { .. } => out.push_str(&token_ingredient(seg, next_char)),
            Segment::Cookware { .. } => out.push_str(&token_cookware(seg, next_char)),
            Segment::Timer { .. } => out.push_str(&token_timer(seg)),
            Segment::Comment { text, block } => {
                let at_line_end = match segments.get(i + 1) {
                    None => true,
                    Some(Segment::Text { text }) => text.starts_with('\n'),
                    _ => false,
                };
                if !*block && at_line_end && !text.contains('\n') {
                    out.push_str("-- ");
                    out.push_str(text);
                } else {
                    out.push_str("[- ");
                    out.push_str(text);
                    out.push_str(" -]");
                }
            }
        }
    }
    out
}

/// Serialise a recipe to a canonical `.cook` file.
pub fn write(recipe: &Recipe) -> String {
    let mut out = String::new();
    if !recipe.metadata.is_empty() {
        out.push_str("---\n");
        for (k, v) in &recipe.metadata {
            match v {
                Value::Array(a) => {
                    let items: Vec<String> = a.iter().filter_map(|x| x.as_str().map(|s| s.to_string())).collect();
                    if items.is_empty() {
                        continue;
                    }
                    if is_list_key(k) && items.iter().all(|i| !i.contains(',') && yaml_scalar(i) == *i) {
                        out.push_str(&format!("{}: {}\n", k, items.join(", ")));
                    } else {
                        let q: Vec<String> = items.iter().map(|i| metadata_edit::yaml_flow_item(i)).collect();
                        out.push_str(&format!("{}: [{}]\n", k, q.join(", ")));
                    }
                }
                Value::String(s) => out.push_str(&format!("{}: {}\n", k, yaml_scalar(s))),
                other => out.push_str(&format!("{}: {}\n", k, yaml_scalar(&other.to_string()))),
            }
        }
        out.push_str("---\n\n");
    }
    let mut first = true;
    for section in &recipe.sections {
        if let Some(name) = &section.name {
            if !first {
                // separated by the previous item's blank line
            }
            out.push_str(&format!("== {} ==\n\n", name));
        }
        for item in &section.items {
            match item {
                Item::Step { segments } => out.push_str(&write_segments(segments)),
                Item::Note { text } => out.push_str(&format!("> {}", text)),
                // picture tokens (docs/IMAGES.md) stay block comments, one per line
                Item::Comment { text } if text.lines().count() > 0 && text.lines().all(|l| crate::images::comment_picture(l).is_some()) => {
                    out.push_str(&text.lines().map(|l| format!("[- {} -]", l.trim())).collect::<Vec<_>>().join("\n"))
                }
                Item::Comment { text } => out.push_str(&format!("-- {}", text.replace('\n', " "))),
            }
            out.push_str("\n\n");
            first = false;
        }
    }
    let _ = first;
    let trimmed = out.trim_end().to_string();
    format!("{}\n", trimmed)
}

// ----------------------------------------------------------------------------
// Lint (line-numbered issues for the editor preview)
// ----------------------------------------------------------------------------

/// A parser or lint finding, with 1-based line and column in the source text.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct ParseIssue {
    pub line: usize,
    pub column: usize,
    pub message: String,
}

/// Most issues [`lint`] reports; beyond that one summary issue says how many were left out
/// (a text with one problem per token would otherwise produce a reply as large as itself).
pub const MAX_LINT_ISSUES: usize = 100;

/// Collects lint issues, computing line and column incrementally: issues arrive in source
/// order within a line, so the column is advanced from the previous issue instead of
/// re-walking the text from the start for every issue (which was quadratic).
struct LintSink {
    issues: Vec<ParseIssue>,
    omitted: usize,
    first_omitted: Option<(usize, usize)>,
}

impl LintSink {
    fn push(&mut self, line: usize, column: usize, message: impl Into<String>) {
        if self.issues.len() < MAX_LINT_ISSUES {
            self.issues.push(ParseIssue { line, column, message: message.into() });
        } else {
            self.omitted += 1;
            self.first_omitted.get_or_insert((line, column));
        }
    }

    fn finish(mut self) -> Vec<ParseIssue> {
        if let Some((line, column)) = self.first_omitted {
            self.issues.push(ParseIssue {
                line,
                column,
                message: format!("{} more issues not shown (only the first {MAX_LINT_ISSUES} are reported)", self.omitted),
            });
        }
        self.issues
    }
}

/// 1-based column of byte offset `at` in a line, advanced from a previous (offset, column).
struct ColCursor<'a> {
    line: &'a str,
    at: usize,
    col: usize,
    base: usize,
}

impl<'a> ColCursor<'a> {
    fn new(line: &'a str, base: usize) -> Self {
        ColCursor { line, at: 0, col: 1 + base, base }
    }

    fn column(&mut self, offset: usize) -> usize {
        if offset < self.at {
            // not expected (issues come in order); recount from the line start
            self.at = 0;
            self.col = 1 + self.base;
        }
        self.col += self.line[self.at..offset].chars().count();
        self.at = offset;
        self.col
    }
}

/// Walk the source and report problems the lenient parser would otherwise swallow
/// (unclosed front matter, unclosed `{` on a token, unclosed block comments). At most
/// [`MAX_LINT_ISSUES`] issues plus one summary. Linear in the input (up to a logarithmic
/// factor).
pub fn lint(src: &str) -> Vec<ParseIssue> {
    let mut sink = LintSink { issues: Vec::new(), omitted: 0, first_omitted: None };
    let (body_start, fm) = split_front_matter(src);
    if src.trim_start().starts_with("---") && fm.is_none() {
        sink.push(1, 1, "unclosed YAML front matter: missing the closing --- line");
    }

    let mut line_no = 1 + src.as_bytes()[..body_start].iter().filter(|&&b| b == b'\n').count();
    // the body can start inside a line (after a BOM): count what precedes it on that line
    let line_begin = src[..body_start].rfind('\n').map_or(0, |n| n + 1);
    let mut col_base = src[line_begin..body_start].chars().count();
    let mut in_block = false;
    let mut block_at = (0usize, 0usize);
    for line in src[body_start..].split_inclusive('\n') {
        let content = line.trim_end_matches(['\n', '\r']);
        if !in_block {
            if let Some(off) = content.find("[-") {
                if !content[off + 2..].contains("-]") {
                    in_block = true;
                    block_at = (line_no, 1 + col_base + content[..off].chars().count());
                }
            }
        } else if content.contains("-]") {
            in_block = false;
        }

        // skip lint of tokens inside an unclosed block comment
        if !in_block {
            lint_line_tokens(content, line_no, col_base, &mut sink);
        }
        if line.ends_with('\n') {
            line_no += 1;
        }
        col_base = 0;
    }
    if in_block {
        sink.push(block_at.0, block_at.1, "unclosed block comment: missing -]");
    }
    // picture references (docs/IMAGES.md)
    if src.contains("image") {
        let recipe = parse(src);
        // the findings come sorted by offset: one walk over the text places them all
        let (mut walked, mut line, mut column) = (0usize, 1usize, 1usize);
        for (at, message) in crate::images::lint_pictures(src, &recipe) {
            let at = at.min(src.len());
            if at < walked {
                // not expected (they are sorted); start the walk again
                (walked, line, column) = (0, 1, 1);
            }
            for c in src[walked..at].chars() {
                if c == '\n' {
                    (line, column) = (line + 1, 1);
                } else {
                    column += 1;
                }
            }
            work::LINT_SCAN.add((at - walked) as u64);
            walked = at;
            sink.push(line, column, message);
        }
        sink.issues.sort_by_key(|i| (i.line, i.column));
    }
    sink.finish()
}

fn lint_line_tokens(content: &str, line_no: usize, col_base: usize, sink: &mut LintSink) {
    let mut i = 0usize;
    let usable = if content.trim_start().starts_with("--") {
        0
    } else if let Some(c) = content.find(" --") {
        c
    } else {
        content.len()
    };
    let text = &content[..usable.min(content.len())];
    // positions of `{` and of token starts in this line, for the look-ahead questions below
    let (mut braces, mut closes, mut starts) = (vec![], vec![], vec![]);
    for (k, &b) in text.as_bytes().iter().enumerate() {
        match b {
            b'{' => braces.push(k),
            b'}' => closes.push(k),
            b'@' | b'#' | b'~' => starts.push(k),
            _ => {}
        }
    }
    let mut cols = ColCursor::new(content, col_base);

    while i < text.len() {
        let rest = &text[i..];
        let c = rest.chars().next().unwrap();
        let kind = match c {
            '@' => Some("ingredient"),
            '#' => Some("cookware"),
            '~' => Some("timer"),
            _ => None,
        };
        if let Some(kind) = kind {
            // skip things the parser would not treat as a token (`x@y`, `#1`)
            let mut j = 1;
            if kind == "ingredient" {
                while rest[j..].chars().next().is_some_and(|ch| matches!(ch, '&' | '?' | '-' | '+')) {
                    j += 1;
                }
            }
            let next = rest[j..].chars().next();
            let looks_like_token = match kind {
                "ingredient" => next.is_some_and(|ch| ch.is_alphanumeric() || ch == '.') || rest[j..].starts_with("./"),
                "cookware" => next.is_some_and(|ch| ch.is_alphabetic() || ch.is_ascii_digit()),
                "timer" => next == Some('{') || next.is_some_and(|ch| ch.is_alphabetic() || ch.is_ascii_digit()),
                _ => false,
            };
            if !looks_like_token {
                i += c.len_utf8();
                continue;
            }
            if kind == "cookware" && next.is_some_and(|ch| ch.is_ascii_digit()) {
                // As in the parser, a name led by a digit is cookware only when it runs into a
                // `{` that a `}` on this line closes; otherwise (`#1`, `#1 thing {`) it is
                // prose and gets no warning. Name characters hold no token start, so these
                // scans do not overlap and the line is still read once.
                let name_end = rest[j..].find(|ch| !name_char_allowed(ch, false)).map_or(text.len(), |k| i + j + k);
                let closed = text.as_bytes().get(name_end) == Some(&b'{') && Marks::next_in(&closes, name_end).is_some();
                if !closed {
                    i += c.len_utf8();
                    continue;
                }
            }
            if let Some(brace) = Marks::next_in(&braces, i) {
                // only treat `{` as this token's quantity if nothing obviously
                // terminates the name before it (another token start; a line has no newline)
                if Marks::next_in(&starts, i + j).is_some_and(|t| t < brace) {
                    i += c.len_utf8();
                    continue;
                }
                let inner_at = brace + 1;
                if let Some(rel) = text[inner_at..].find('}') {
                    let inner = &text[inner_at..inner_at + rel];
                    if inner.contains('{') {
                        let col = cols.column(i);
                        sink.push(
                            line_no,
                            col,
                            format!("unclosed {{{kind}}} quantity: `{{` is closed by a later `}}` on this line; add the missing `}}`"),
                        );
                    }
                    i = inner_at + rel + 1;
                    continue;
                } else {
                    let col = cols.column(i);
                    sink.push(line_no, col, format!("unclosed {{{kind}}} quantity: `{{` has no matching `}}` on this line"));
                    break;
                }
            } else if kind == "timer" {
                let col = cols.column(i);
                sink.push(line_no, col, "timer needs a quantity in braces, e.g. ~{10%minutes} or ~boil{10%minutes}");
                i += c.len_utf8();
                continue;
            }
        }
        i += c.len_utf8();
    }
}


// ----------------------------------------------------------------------------
// Tests
// ----------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servings_after_a_yield_word() {
        let servings = |v: &str| parse(&format!("---\ntitle: X\nservings: {v}\n---\n\nStir.\n")).derive("x.cook").servings;
        assert_eq!(servings("Serves 2-3"), Some(2));
        assert_eq!(servings("Makes 15 rolls"), Some(15));
        assert_eq!(servings("Yield: 4 cups"), Some(4));
        assert_eq!(servings("4-6 people"), Some(4));
        assert_eq!(servings("serving suggestion"), None);
        assert_eq!(servings("Servings4"), None, "the word must be followed by a space or colon");
        assert_eq!(strip_yield_word("Serves 2-3"), "2-3");
        assert_eq!(strip_yield_word(" makes: 15 rolls "), "15 rolls");
        assert_eq!(strip_yield_word("5 - 6 people"), "5 - 6 people");
        assert_eq!(strip_yield_word("Makes enough"), "Makes enough");
    }

    #[test]
    fn lint_reports_line_numbers() {
        let src = "---\ntitle: X\n---\n\nCook @pasta{200%g for ~{9%minutes}.\n";
        let issues = lint(src);
        assert!(issues.iter().any(|i| i.line == 5 && i.message.contains("unclosed")), "{issues:?}");

        let src2 = ">> title: X\n\nHello [- never closed\n";
        let issues = lint(src2);
        assert!(issues.iter().any(|i| i.message.contains("block comment")), "{issues:?}");
        let src3 = ">> title: X\n\nBoil for ~10 minutes.\n";
        let issues = lint(src3);
        assert!(issues.iter().any(|i| i.message.contains("timer")), "{issues:?}");
        assert!(lint("---\ntitle: X\n---\n\nCook @pasta{200%g} for ~{9%minutes}.\n").is_empty());
    }


    const SAMPLE: &str = "---\ntitle: Garlic Pasta\nservings: 2\ntags: [quick, vegetarian]\nprep time: 10 minutes\ncook time: 1h 5m\nsource: \"Grandma: the best\"\n---\n\n>> category: Dinner\n\n= Sauce =\n\nHeat @olive oil{2%tbsp} in a #large pan{}. -- low heat\nAdd @garlic{3%cloves}(minced) and stir for ~{2%minutes}.\n\n> Don't burn the garlic.\n\n== Pasta ==\n\nBoil @spaghetti{200%g} in #pot for ~boil{10-12%minutes}, then add @salt.\n[- remember to taste -]\n\nServe with @&salt{}, @parmesan{} and email me at x@ y, cost #1.\n";

    #[test]
    fn parses_everything() {
        let r = parse(SAMPLE);
        assert_eq!(r.metadata["title"], "Garlic Pasta");
        assert_eq!(r.metadata["tags"], serde_json::json!(["quick", "vegetarian"]));
        assert_eq!(r.metadata["category"], serde_json::json!(["Dinner"]));
        assert_eq!(r.sections.len(), 2);
        assert_eq!(r.sections[0].name.as_deref(), Some("Sauce"));
        let ing = r.ingredients();
        let names: Vec<_> = ing.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["olive oil", "garlic", "spaghetti", "salt", "salt", "parmesan"]);
        assert_eq!(ing[0].quantity.as_deref(), Some("2"));
        assert_eq!(ing[0].unit.as_deref(), Some("tbsp"));
        assert_eq!(ing[1].note.as_deref(), Some("minced"));
        assert_eq!(ing[4].modifiers, "&");
        let cw = r.cookware();
        assert_eq!(cw.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["large pan", "pot"]);
        let t = r.timers();
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].seconds, Some(120));
        assert_eq!(t[1].name.as_deref(), Some("boil"));
        assert_eq!(t[1].seconds, Some(600));
        let steps = r.steps();
        assert_eq!(steps.len(), 3);
        assert!(steps[0].segments.iter().any(|s| matches!(s, Segment::Comment { text, .. } if text == "low heat")));
        assert!(r.sections[0].items.iter().any(|i| matches!(i, Item::Note { .. })));
        let d = r.derive("garlic-pasta.cook");
        assert_eq!(d.servings, Some(2));
        assert_eq!(d.prep_minutes, Some(10));
        assert_eq!(d.cook_minutes, Some(65));
        assert_eq!(d.total_minutes, Some(75));
        assert_eq!(d.tags, ["quick", "vegetarian"]);
        assert_eq!(d.categories, ["Dinner"]);
        assert_eq!(d.source.as_deref(), Some("Grandma: the best"));
    }

    #[test]
    fn front_matter_reader() {
        // a trailing comment is not part of a value (it used to be)
        let r = parse("---\nid: 0b7c2f9e-3a51-4d8c-9e2f-6a1b2c3d4e5f   # keep\ntags: [a, \"b, c\"] # x\ncategory:\n  # cuisine\n  - Main # main\n---\nS\n");
        assert_eq!(r.metadata["id"], "0b7c2f9e-3a51-4d8c-9e2f-6a1b2c3d4e5f");
        assert_eq!(r.metadata["tags"], serde_json::json!(["a", "b, c"]));
        assert_eq!(r.metadata["category"], serde_json::json!(["Main"]));
        // a BOM no longer hides the front matter
        let r = parse("\u{feff}---\ntitle: T\n---\nStep.\n");
        assert_eq!(r.metadata["title"], "T");
        assert_eq!(r.steps()[0].text, "Step.");
        let r = parse("\u{feff}>> title: T\nStep.\n");
        assert_eq!(r.metadata["title"], "T");
        // front matter wins over a `>>` line with the same key; lists are merged
        let r = parse("---\ntitle: A\ntags: a\n---\n>> title: B\n>> tags: b\nS\n");
        assert_eq!(r.metadata["title"], "A");
        assert_eq!(r.derive("x.cook").tags, ["a", "b"]);
        // the singular `>> tag:` is a tag key too
        assert_eq!(parse("---\ntags: a\n---\n>> tag: b\nS\n").derive("x.cook").tags, ["a", "b"]);
        // block scalars and nested maps read as before
        let r = parse("---\nd: |\n  a\n  b\nsource:\n  name: G\n---\nS\n");
        assert_eq!(r.metadata["d"], "a\nb");
        assert_eq!(r.metadata["source"], "");
        // writer quotes values that YAML would misread
        let mut r = parse("S\n");
        r.metadata.insert("tags".into(), serde_json::json!(["#x", "z"]));
        r.metadata.insert("note".into(), serde_json::json!("a # b"));
        let out = write(&r);
        assert!(out.contains("tags: [\"#x\", z]\n") && out.contains("note: \"a # b\"\n"), "{out}");
        assert_eq!(parse(&out).metadata["tags"], serde_json::json!(["#x", "z"]));
    }

    fn cookware_of(step: &str) -> Vec<(String, Option<String>)> {
        parse(&format!(">> title: X\n\n{step}\n")).cookware().into_iter().map(|c| (c.name, c.quantity)).collect()
    }

    #[test]
    fn cookware_led_by_a_digit_needs_braces() {
        let cw = |n: &str, q: Option<&str>| vec![(n.to_string(), q.map(str::to_string))];
        assert_eq!(cookware_of("Grease a #9-inch springform pan{}."), cw("9-inch springform pan", None));
        assert_eq!(cookware_of("Line an #8-inch pie plate{} with crust."), cw("8-inch pie plate", None));
        assert_eq!(cookware_of("Butter a #9x13 baking dish{}."), cw("9x13 baking dish", None));
        assert_eq!(cookware_of("Divide between #2 loaf pans{2}."), cw("2 loaf pans", Some("2")));
        // without braces closing the name on the same line, `#` and a digit is text
        for prose in ["Use #1 here.", "use pot #2b.", "cost #1.", "Put it in pot #1 and stir.", "my #1 tip {", "#1 thing {\nx}"] {
            assert_eq!(cookware_of(prose), vec![], "{prose}");
            assert!(parse(&format!(">> title: X\n\n{prose}\n")).steps()[0].segments.iter().all(|s| matches!(s, Segment::Text { .. })), "{prose}");
        }
        // the `{` after `@` belongs to the ingredient, not to `#1`
        let r = parse(">> title: X\n\nUse #1 and @flour{200%g}.\n");
        assert!(r.cookware().is_empty());
        assert_eq!(r.ingredients().iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["flour"]);
        // led by a letter: as before, bare or braced
        assert_eq!(cookware_of("Boil in #pot then drain."), cw("pot", None));
        assert_eq!(cookware_of("Heat a #large pan{}."), cw("large pan", None));
        assert_eq!(cookware_of("Use #bowls{2}."), cw("bowls", Some("2")));
    }

    #[test]
    fn cookware_led_by_a_digit_round_trips() {
        for step in ["Grease a #9-inch springform pan{}.", "Use #9x13 baking dish{} now.", "Use #2 loaf pans{2}.", "Use #9{} here."] {
            let a = parse_inline(step, 0);
            let out = write_segments(&a);
            let b = parse_inline(&out, 0);
            let cw = |v: &[Segment]| v.iter().filter_map(|s| match s { Segment::Cookware { name, quantity, .. } => Some((name.clone(), quantity.clone())), _ => None }).collect::<Vec<_>>();
            assert_eq!(cw(&a).len(), 1, "{step}");
            assert_eq!(cw(&a), cw(&b), "{step} -> {out}");
        }
        // a one-word name of digits alone is written with braces
        let seg = Segment::Cookware { index: None, name: "9".into(), quantity: None, span: None, braced: false };
        assert_eq!(write_segments(&[seg]), "#9{}");
    }

    #[test]
    fn lint_on_cookware_led_by_a_digit() {
        let lint_step = |step: &str| lint(&format!(">> title: X\n\n{step}\n"));
        for quiet in ["Grease a #9-inch springform pan{}.", "Use #2 loaf pans{2}.", "cost #1.", "pot #1 and pot #2b.", "Use #1 and @flour{200%g}.", "my #1 thing {", "my #1 thing { and more"] {
            assert!(lint_step(quiet).is_empty(), "{quiet}: {:?}", lint_step(quiet));
        }
        // a braced digit-led name with a nested `{` is reported like a letter-led one
        let issues = lint_step("Grease a #9-inch pan{1 {x}.");
        assert!(issues.iter().any(|i| i.message.contains("unclosed {cookware}")), "{issues:?}");
        let issues = lint_step("Grease a #large pan{1 {x}.");
        assert!(issues.iter().any(|i| i.message.contains("unclosed {cookware}")), "{issues:?}");
    }

    #[test]
    fn sample_recipes_name_their_sized_cookware() {
        let names = |src: &str| parse(src).cookware().into_iter().map(|c| c.name).collect::<Vec<_>>();
        assert!(names(include_str!("../samples/lemon-cheesecake.cook")).contains(&"9-inch springform pan".to_string()));
        assert!(names(include_str!("../samples/apple-pie.cook")).contains(&"8-inch pie plate".to_string()));
        assert!(names(include_str!("../samples/apple-crisp.cook")).contains(&"9x13 baking dish".to_string()));
    }
}
