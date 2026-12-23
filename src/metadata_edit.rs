//! Lossless edits of recipe metadata in `.cook` source text.
//!
//! Every operation takes the source text and returns new text in which only the
//! line(s) of the edited key changed. Everything else stays byte for byte: other
//! keys and their quoting, comments, blank lines, key order, line endings (LF or
//! CRLF), a UTF-8 byte order mark, and the presence or absence of a final newline.
//! The module does not depend on the step parser.
//!
//! # What it understands
//!
//! * YAML front matter: `---` on the first line (after an optional BOM) up to the next
//!   `---` line. Inside it, top-level `key: value` entries with a plain, single-quoted or
//!   double-quoted scalar, a one-line flow list (`[a, "b c"]`) or a block list
//!   (`- a` lines), plus comments and blank lines anywhere.
//! * `>> key: value` lines in the recipe body, found exactly the way
//!   [`crate::cooklang::parse`] finds them (not inside a `[- … -]` block comment).
//! * List keys, read the way the index reads them: tags are `tags`/`tag`, categories
//!   are `category`/`categories`/`course`; the effective list is the union of every
//!   matching key in either style, case-insensitively de-duplicated. A scalar value of
//!   a list key is a comma-separated list.
//!
//! # What it refuses
//!
//! Anything it cannot edit without guessing is refused with a [`MetaError`] and no
//! change: unclosed or invalid front matter (including duplicate keys), a key that
//! appears twice, a scalar key set in both styles, nested mappings, multi-line
//! values (block scalars, folded plain or quoted scalars, multi-line flow lists),
//! anchors, aliases and tags, and values a `>>` line cannot hold.
//!
//! # Precedence between the two styles
//!
//! For a single-valued key, a value in the YAML front matter wins over a `>>` line
//! with the same key; the `>>` value is ignored (the Cooklang library and cookcli
//! treat `>>` lines in a file with front matter as step text). List keys are the
//! union of both styles. [`crate::cooklang::parse`] applies the same rule.
//!
//! # Where new keys go
//!
//! A key that does not exist yet is added to the front matter, just before the closing
//! `---`. A file with no front matter and no `>>` lines gets front matter at the top.
//! A file that keeps its metadata only in `>>` lines gets a new `>>` line instead,
//! because adding front matter would turn its `>>` lines into step text for cookcli;
//! the exception is the recipe id, which must live in front matter (see
//! [`set_recipe_id`] and [`move_meta_lines_to_front_matter`]).
//!
//! # Recipe id
//!
//! The persistent recipe id is the reserved key [`ID_KEY`] (`id`), a hyphenated UUID
//! stored in YAML front matter. Client-facing edits refuse every key in
//! [`RESERVED_KEYS`]; only [`set_recipe_id`] writes it. If a file carries `id` in both
//! styles, the front matter value is the id. A `>> id:` line in a file without a front
//! matter `id` is read as the id for compatibility, but is never written.

use std::ops::Range;

use uuid::Uuid;

/// Keys that client-supplied metadata may not set, change or remove.
pub const RESERVED_KEYS: &[&str] = &["id"];
/// The metadata key that holds the persistent recipe id.
pub const ID_KEY: &str = "id";
/// Longest metadata key accepted from a client.
pub const MAX_KEY_LEN: usize = 64;

/// Errors. Line numbers are 1-based physical lines of the source.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MetaError {
    #[error("the YAML front matter is malformed (line {line}): {reason}")]
    MalformedFrontMatter { line: usize, reason: String },
    #[error("metadata key {key:?} appears more than once (lines {lines:?}); refusing to guess which one is meant")]
    DuplicateKey { key: String, lines: Vec<usize> },
    #[error("metadata key {key:?} is set both in the YAML front matter and in a `>>` line; refusing to guess which one to change")]
    KeyInBothStyles { key: String },
    #[error("metadata key {key:?} (line {line}) holds a nested mapping, which this editor does not read or change")]
    NestedMapping { key: String, line: usize },
    #[error("metadata key {key:?} (line {line}) holds a multi-line value, which this editor does not read or change")]
    MultilineValue { key: String, line: usize },
    #[error("metadata key {key:?} (line {line}) has a value this editor does not support: {reason}")]
    UnsupportedValue { key: String, line: usize, reason: String },
    #[error("metadata key {key:?} holds a list, not a single value")]
    NotAScalar { key: String },
    #[error("invalid metadata key {key:?}: a key must start with an ASCII letter and contain only ASCII letters, digits, single spaces, '_', '-' and '.' (at most 64 characters)")]
    InvalidKey { key: String },
    #[error("metadata key {key:?} is reserved and can only be changed by the server")]
    ReservedKey { key: String },
    #[error("invalid metadata value {value:?}: {reason}")]
    InvalidValue { value: String, reason: String },
    #[error("invalid recipe id {value:?}: expected a hyphenated UUID")]
    InvalidId { value: String },
    #[error("the recipe already has the id {existing}")]
    IdAlreadySet { existing: String },
    #[error("the recipe keeps its metadata in `>>` lines and has no YAML front matter; move it into front matter first")]
    MetaLinesOnly,
    #[error("could not change the list value {value:?}: the edited text still reads differently than intended; the recipe is unchanged")]
    ListEditFailed { value: String },
    #[error(
        "this recipe's id is {existing}, but the text you sent carries a different id ({sent}). An edit cannot change a recipe's id: \
         keep the `id` line as it was (or remove it; it is then written back). To give a recipe a new id, use the repair operation \
         (POST /api/recipes/{{path}}/new-id)"
    )]
    IdChanged { existing: String, sent: String },
    #[error(
        "this recipe has no persistent id, and an edit cannot add one (the text you sent carries id {sent}); remove the `id` line \
         and save again. To give the recipe a persistent id, normalise it (POST /api/recipes/{{id}}/normalize-id)"
    )]
    IdAdded { sent: String },
}

pub type MetaResult<T> = Result<T, MetaError>;

/// A list-valued metadata key and the names the index treats as the same list.
/// `aliases` are compared after [`norm_key`]; `canonical` is the name used when the
/// key has to be created.
#[derive(Debug, Clone, Copy)]
pub struct ListKey<'a> {
    pub canonical: &'a str,
    pub aliases: &'a [&'a str],
}

pub const TAGS: ListKey<'static> = ListKey { canonical: "tags", aliases: &["tags", "tag"] };
pub const CATEGORIES: ListKey<'static> = ListKey { canonical: "category", aliases: &["category", "categories", "course"] };

impl ListKey<'_> {
    fn matches(&self, key: &str) -> bool {
        let n = norm_key(key);
        self.aliases.iter().any(|a| norm_key(a) == n)
    }
}

/// How the index compares keys: trimmed, lowercased, with space, `-` and `.` as `_`.
pub fn norm_key(k: &str) -> String {
    k.trim().to_lowercase().replace([' ', '-', '.'], "_")
}

/// True when `key` is one of [`RESERVED_KEYS`] (compared with [`norm_key`]).
pub fn is_reserved(key: &str) -> bool {
    let n = norm_key(key);
    RESERVED_KEYS.iter().any(|r| norm_key(r) == n)
}

/// Accept only conservative metadata keys from clients, so a key can never inject a
/// line, a comment or a front-matter fence: an ASCII letter, then ASCII letters,
/// digits, `_`, `-`, `.` and single inner spaces, at most [`MAX_KEY_LEN`] bytes.
pub fn validate_key(key: &str) -> MetaResult<()> {
    let ok = !key.is_empty()
        && key.len() <= MAX_KEY_LEN
        && key.as_bytes()[0].is_ascii_alphabetic()
        && key.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ' '))
        && !key.ends_with(' ')
        && !key.contains("  ");
    if ok { Ok(()) } else { Err(MetaError::InvalidKey { key: key.to_string() }) }
}

fn check_client_key(key: &str) -> MetaResult<()> {
    validate_key(key)?;
    if is_reserved(key) {
        return Err(MetaError::ReservedKey { key: key.to_string() });
    }
    Ok(())
}

fn norm_item(s: &str) -> String {
    s.trim().to_lowercase()
}

// ----------------------------------------------------------------------------
// YAML scalar quoting
// ----------------------------------------------------------------------------

/// How a scalar is quoted in YAML.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quote {
    Plain,
    Single,
    Double,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ctx {
    Block,
    Flow,
}

fn is_break_or_control(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{feff}')
}

/// Can `v` be written as a plain (unquoted) YAML scalar and read back unchanged as a
/// string? Deliberately conservative.
fn plain_ok(v: &str, ctx: Ctx) -> bool {
    let (Some(first), Some(last)) = (v.chars().next(), v.chars().last()) else { return false };
    if first.is_whitespace() || last.is_whitespace() {
        return false;
    }
    if "-?:,[]{}#&*!|>'\"%@`".contains(first) {
        return false;
    }
    if v.contains(": ") || v.contains(":\t") || v.ends_with(':') || v.contains(" #") || v.contains("\t#") {
        return false;
    }
    if v.chars().any(is_break_or_control) {
        return false;
    }
    if ctx == Ctx::Flow && v.contains([',', '[', ']', '{', '}', ':', '#']) {
        return false;
    }
    !matches!(
        v.to_ascii_lowercase().as_str(),
        "true" | "false" | "yes" | "no" | "on" | "off" | "y" | "n" | "null" | "~"
    )
}

fn double_quote(v: &str) -> String {
    let mut out = String::with_capacity(v.len() + 2);
    out.push('"');
    for c in v.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0' => out.push_str("\\0"),
            '\u{85}' => out.push_str("\\N"),
            '\u{2028}' => out.push_str("\\L"),
            '\u{2029}' => out.push_str("\\P"),
            c if is_break_or_control(c) => {
                let n = c as u32;
                if n <= 0xff {
                    out.push_str(&format!("\\x{n:02x}"));
                } else {
                    out.push_str(&format!("\\u{n:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn single_quote(v: &str) -> String {
    format!("'{}'", v.replace('\'', "''"))
}

fn encode(v: &str, ctx: Ctx, prefer: Quote) -> String {
    match prefer {
        Quote::Double => double_quote(v),
        Quote::Single if !v.chars().any(is_break_or_control) => single_quote(v),
        _ if plain_ok(v, ctx) => v.to_string(),
        _ => double_quote(v),
    }
}

/// `v` as a YAML scalar for a block value (`key: <here>`), quoted only when needed.
pub fn yaml_scalar(v: &str) -> String {
    encode(v, Ctx::Block, Quote::Plain)
}

/// `v` as an item of a YAML flow list (`[<here>, …]`), quoted only when needed.
pub fn yaml_flow_item(v: &str) -> String {
    encode(v, Ctx::Flow, Quote::Plain)
}

/// Decode a double-quoted scalar at the start of `s`. Returns the value and the bytes
/// consumed (closing quote included), `Err(true)` when unclosed, `Err(false)` for an
/// invalid escape.
fn parse_double(s: &str) -> Result<(String, usize), bool> {
    debug_assert!(s.starts_with('"'));
    let mut out = String::new();
    let mut it = s.char_indices().skip(1);
    while let Some((i, c)) = it.next() {
        match c {
            '"' => return Ok((out, i + 1)),
            '\\' => {
                let Some((_, e)) = it.next() else { return Err(true) };
                fn hex(it: &mut impl Iterator<Item = (usize, char)>, n: usize) -> Option<char> {
                    let mut v = 0u32;
                    for _ in 0..n {
                        v = v * 16 + it.next()?.1.to_digit(16)?;
                    }
                    char::from_u32(v)
                }
                let ch = match e {
                    '0' => '\0',
                    'a' => '\u{7}',
                    'b' => '\u{8}',
                    't' | '\t' => '\t',
                    'n' => '\n',
                    'v' => '\u{b}',
                    'f' => '\u{c}',
                    'r' => '\r',
                    'e' => '\u{1b}',
                    ' ' => ' ',
                    '"' => '"',
                    '/' => '/',
                    '\\' => '\\',
                    'N' => '\u{85}',
                    '_' => '\u{a0}',
                    'L' => '\u{2028}',
                    'P' => '\u{2029}',
                    'x' => hex(&mut it, 2).ok_or(false)?,
                    'u' => hex(&mut it, 4).ok_or(false)?,
                    'U' => hex(&mut it, 8).ok_or(false)?,
                    _ => return Err(false),
                };
                out.push(ch);
            }
            c => out.push(c),
        }
    }
    Err(true)
}

/// Decode a single-quoted scalar at the start of `s`. `None` when unclosed.
fn parse_single(s: &str) -> Option<(String, usize)> {
    debug_assert!(s.starts_with('\''));
    let b = s.as_bytes();
    let mut out = String::new();
    let mut i = 1;
    let mut seg = 1;
    while i < b.len() {
        if b[i] == b'\'' {
            if b.get(i + 1) == Some(&b'\'') {
                out.push_str(&s[seg..i + 1]);
                i += 2;
                seg = i;
                continue;
            }
            out.push_str(&s[seg..i]);
            return Some((out, i + 1));
        }
        i += 1;
    }
    None
}

/// Strip one pair of matching outer quotes, the way the index reads list parts.
fn unquote_part(s: &str) -> String {
    let b = s.as_bytes();
    if b.len() >= 2 && b[0] == b'"' && b[b.len() - 1] == b'"' {
        match parse_double(s) {
            Ok((v, n)) if n == s.len() => v,
            _ => s[1..s.len() - 1].to_string(),
        }
    } else if b.len() >= 2 && b[0] == b'\'' && b[b.len() - 1] == b'\'' {
        s[1..s.len() - 1].replace("''", "'")
    } else {
        s.to_string()
    }
}

/// Split a comma-separated list value (`"a, b"` or `"[a, b]"`) the way the index does:
/// trimmed parts, outer quotes removed, empty parts dropped.
pub fn split_list_value(v: &str) -> Vec<String> {
    let v = v.trim();
    let v = v.strip_prefix('[').and_then(|x| x.strip_suffix(']')).unwrap_or(v);
    v.split(',').map(|s| unquote_part(s.trim())).filter(|s| !s.is_empty()).collect()
}

/// Parts of a comma list with their byte ranges inside `text` (outer brackets honoured).
fn comma_parts(text: &str) -> (Range<usize>, Vec<(String, Range<usize>)>) {
    let t = text.trim();
    let lead = text.len() - text.trim_start().len();
    let (inner, base) = match t.strip_prefix('[').and_then(|x| x.strip_suffix(']')) {
        Some(i) => (i, lead + 1),
        None => (t, lead),
    };
    let mut out = vec![];
    let mut pos = 0;
    for part in inner.split(',') {
        let tp = part.trim();
        let pl = part.len() - part.trim_start().len();
        let v = unquote_part(tp);
        if !v.is_empty() {
            out.push((v, base + pos + pl..base + pos + pl + tp.len()));
        }
        pos += part.len() + 1;
    }
    (base..base + inner.len(), out)
}

// ----------------------------------------------------------------------------
// Document model
// ----------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct Line {
    start: usize,
    text_end: usize,
    end: usize,
}

#[derive(Debug, Clone)]
struct Item {
    value: String,
    /// raw bytes of the item, quotes included
    range: Range<usize>,
    quote: Quote,
}

#[derive(Debug, Clone)]
struct BlockItem {
    line: usize,
    item: Item,
}

/// Where a value can be inserted on a key line with no value (`key:` or `key: # c`).
#[derive(Debug, Clone, Copy)]
struct Slot {
    at: usize,
    space_before: bool,
    comment_after: bool,
}

#[derive(Debug, Clone)]
enum Kind {
    Empty(Slot),
    Scalar { value: String, quote: Quote },
    Flow { items: Vec<Item>, open: usize, close: usize },
    Block { items: Vec<BlockItem> },
    Nested,
    /// readable multi-line value (folded plain/quoted scalar, indented scalar)
    Multiline(String),
    /// `|` / `>` block scalar, read the way the index always read it
    BlockScalar(String),
    Unsupported(String),
}

#[derive(Debug, Clone)]
struct Entry {
    key: String,
    key_line: usize,
    last_line: usize,
    /// raw value bytes on the key line, without a trailing comment
    value_range: Range<usize>,
    kind: Kind,
    /// the value as the old reader saw it (text after the first `:`, trimmed)
    raw: String,
}

#[derive(Debug, Clone)]
struct MetaLine {
    line: usize,
    key: String,
    value: String,
    value_range: Range<usize>,
    space_before: bool,
}

struct Doc<'a> {
    src: &'a str,
    bom: usize,
    lines: Vec<Line>,
    /// (closing fence line, entries)
    fm: Option<(usize, Vec<Entry>)>,
    fm_unclosed: bool,
    fm_errors: Vec<(usize, String)>,
    meta: Vec<MetaLine>,
    eol: &'a str,
}

fn split_lines(src: &str, from: usize) -> Vec<Line> {
    let mut out = vec![];
    let mut pos = from;
    for l in src[from..].split_inclusive('\n') {
        let end = pos + l.len();
        let text_end = if l.ends_with("\r\n") {
            end - 2
        } else if l.ends_with('\n') {
            end - 1
        } else {
            end
        };
        out.push(Line { start: pos, text_end, end });
        pos = end;
    }
    out
}

fn blank(t: &str) -> bool {
    t.trim().is_empty()
}

/// Byte length of a plain value before a ` #` comment.
fn plain_len(s: &str) -> usize {
    let b = s.as_bytes();
    for i in 0..b.len() {
        if b[i] == b'#' && (i == 0 || b[i - 1] == b' ' || b[i - 1] == b'\t') {
            return s[..i].trim_end().len();
        }
    }
    s.trim_end().len()
}

/// Is `tail` (what follows a closed value) empty or only a comment?
fn tail_ok(tail: &str) -> bool {
    let t = tail.trim_start();
    t.is_empty() || (t.starts_with('#') && t.len() < tail.len())
}

/// Strict split of a top-level line into (key, byte offset after the `:`).
fn split_key(t: &str) -> Option<(String, usize)> {
    let (key, after) = if t.starts_with('"') {
        let (k, n) = parse_double(t).ok()?;
        (k, n)
    } else if t.starts_with('\'') {
        let (k, n) = parse_single(t)?;
        (k, n)
    } else {
        if t.starts_with(['?', '[', '{', '&', '*', '!', '|', '>', '%', '@', '`', ':', ',', ']', '}']) {
            return None;
        }
        let b = t.as_bytes();
        let mut found = None;
        for i in 0..b.len() {
            if b[i] == b'#' && i > 0 && (b[i - 1] == b' ' || b[i - 1] == b'\t') {
                return None;
            }
            if b[i] == b':' && (i + 1 == b.len() || b[i + 1] == b' ' || b[i + 1] == b'\t') {
                found = Some(i);
                break;
            }
        }
        let i = found?;
        let k = t[..i].trim_end();
        if k.is_empty() {
            return None;
        }
        return Some((k.to_string(), i + 1));
    };
    let rest = &t[after..];
    let ws = rest.len() - rest.trim_start_matches([' ', '\t']).len();
    let r = &rest[ws..];
    if !r.starts_with(':') {
        return None;
    }
    let r2 = &r[1..];
    if !(r2.is_empty() || r2.starts_with([' ', '\t'])) {
        return None;
    }
    Some((key, after + ws + 1))
}

enum FlowErr {
    Unclosed,
    Nested,
    Bad,
}

/// Parse a one-line flow list at the start of `s` (which starts with `[`).
/// Returns items (ranges relative to `s`) and the offset of the closing `]`.
fn parse_flow(s: &str) -> Result<(Vec<Item>, usize), FlowErr> {
    let b = s.as_bytes();
    let mut items = vec![];
    let mut i = 1;
    let mut expect_item = true;
    loop {
        while i < b.len() && (b[i] == b' ' || b[i] == b'\t') {
            i += 1;
        }
        if i >= b.len() {
            return Err(FlowErr::Unclosed);
        }
        match b[i] {
            // a trailing comma before `]` is allowed
            b']' => return Ok((items, i)),
            b',' => {
                if expect_item {
                    return Err(FlowErr::Bad);
                }
                expect_item = true;
                i += 1;
            }
            _ if !expect_item => return Err(FlowErr::Bad),
            b'[' | b'{' => return Err(FlowErr::Nested),
            b'"' => {
                let (v, n) = parse_double(&s[i..]).map_err(|u| if u { FlowErr::Unclosed } else { FlowErr::Bad })?;
                items.push(Item { value: v, range: i..i + n, quote: Quote::Double });
                i += n;
                expect_item = false;
            }
            b'\'' => {
                let (v, n) = parse_single(&s[i..]).ok_or(FlowErr::Unclosed)?;
                items.push(Item { value: v, range: i..i + n, quote: Quote::Single });
                i += n;
                expect_item = false;
            }
            b'#' | b'&' | b'*' | b'!' | b'|' | b'>' | b'%' | b'@' | b'`' => return Err(FlowErr::Bad),
            _ => {
                let start = i;
                while i < b.len() && b[i] != b',' && b[i] != b']' {
                    if b[i] == b'[' || b[i] == b'{' || b[i] == b'}' {
                        return Err(FlowErr::Nested);
                    }
                    if b[i] == b'#' && (b[i - 1] == b' ' || b[i - 1] == b'\t') {
                        return Err(FlowErr::Bad);
                    }
                    i += 1;
                }
                if i >= b.len() {
                    return Err(FlowErr::Unclosed);
                }
                let raw = s[start..i].trim_end();
                if raw.contains(": ") || raw.ends_with(':') {
                    return Err(FlowErr::Nested);
                }
                items.push(Item { value: raw.to_string(), range: start..start + raw.len(), quote: Quote::Plain });
                expect_item = false;
            }
        }
    }
}

/// Parse one scalar (block list item) from `s`; ranges relative to `s`.
fn parse_item_scalar(s: &str) -> Result<Item, String> {
    if s.starts_with('"') {
        let (v, n) = parse_double(s).map_err(|_| "unclosed or invalid double-quoted item".to_string())?;
        if !tail_ok(&s[n..]) {
            return Err("text after a quoted item".into());
        }
        return Ok(Item { value: v, range: 0..n, quote: Quote::Double });
    }
    if s.starts_with('\'') {
        let (v, n) = parse_single(s).ok_or("unclosed single-quoted item")?;
        if !tail_ok(&s[n..]) {
            return Err("text after a quoted item".into());
        }
        return Ok(Item { value: v, range: 0..n, quote: Quote::Single });
    }
    if s.starts_with(['[', '{']) {
        return Err("nested collection in a list".into());
    }
    if s.starts_with(['&', '*', '!', '|', '>', '%', '@', '`', '#']) || s.starts_with("- ") || s == "-" {
        return Err("unsupported list item".into());
    }
    let n = plain_len(s);
    let v = &s[..n];
    if v.is_empty() {
        return Err("empty list item".into());
    }
    if v.contains(": ") || v.contains(":\t") || v.ends_with(':') {
        return Err("list of mappings".into());
    }
    Ok(Item { value: v.to_string(), range: 0..n, quote: Quote::Plain })
}

impl<'a> Doc<'a> {
    fn new(src: &'a str) -> Self {
        crate::cooklang::work::META_PARSES.add(1);
        let bom = if src.starts_with('\u{feff}') { 3 } else { 0 };
        let lines = split_lines(src, bom);
        let eol = lines
            .iter()
            .find(|l| l.end > l.text_end)
            .map(|l| &src[l.text_end..l.end])
            .unwrap_or("\n");
        let mut doc = Doc { src, bom, lines, fm: None, fm_unclosed: false, fm_errors: vec![], meta: vec![], eol };
        let mut body_line = 0;
        if doc.lines.first().map(|l| doc.text(l).trim_end() == "---").unwrap_or(false) {
            match (1..doc.lines.len()).find(|&i| doc.text(&doc.lines[i]).trim_end() == "---") {
                Some(close) => {
                    let entries = doc.scan_front_matter(close);
                    doc.fm = Some((close, entries));
                    body_line = close + 1;
                }
                None => {
                    doc.fm_unclosed = true;
                    doc.fm_errors.push((0, "the front matter is not closed by a `---` line".into()));
                }
            }
        }
        doc.meta = doc.scan_meta_lines(body_line);
        doc
    }

    fn text(&self, l: &Line) -> &'a str {
        &self.src[l.start..l.text_end]
    }

    fn line_text(&self, i: usize) -> &'a str {
        self.text(&self.lines[i])
    }

    fn eol_of(&self, i: usize) -> &'a str {
        let l = &self.lines[i];
        &self.src[l.text_end..l.end]
    }

    /// 1-based physical line number of line index `i`.
    fn lineno(&self, i: usize) -> usize {
        i + 1
    }

    fn err(&mut self, i: usize, reason: impl Into<String>) {
        self.fm_errors.push((i, reason.into()));
    }

    fn scan_front_matter(&mut self, close: usize) -> Vec<Entry> {
        let mut entries: Vec<Entry> = vec![];
        let mut i = 1;
        while i < close {
            let t = self.line_text(i);
            if blank(t) || t.trim_start().starts_with('#') {
                i += 1;
                continue;
            }
            if t.starts_with([' ', '\t']) || t.starts_with('-') {
                self.err(i, "indented or list content outside any key");
                i += 1;
                continue;
            }
            let (key, after, strict) = match split_key(t) {
                Some((k, a)) => (k, a, true),
                None => match t.find(':') {
                    Some(c) => (unquote_part(t[..c].trim()), c + 1, false),
                    None => {
                        self.err(i, "line is not a `key: value` entry");
                        i += 1;
                        continue;
                    }
                },
            };
            if !strict {
                self.err(i, "line is not a valid `key: value` entry");
            }
            let line_start = self.lines[i].start;
            let rest = &t[after..];
            let lead = rest.len() - rest.trim_start().len();
            let v0 = after + lead;
            let vtext = &t[v0..];
            let abs = line_start + v0;
            let raw = rest.trim().to_string();

            // continuation lines (block scalars treat every indented line as content)
            let block_scalar = strict && (vtext.starts_with('|') || vtext.starts_with('>'));
            let mut last = i;
            let mut cont: Vec<usize> = vec![];
            let mut j = i + 1;
            while j < close {
                let u = self.line_text(j);
                if blank(u) {
                    j += 1;
                    continue;
                }
                let indented = u.starts_with([' ', '\t']);
                if block_scalar {
                    if indented {
                        cont.push(j);
                        last = j;
                        j += 1;
                        continue;
                    }
                    if u.starts_with('#') {
                        j += 1;
                        continue;
                    }
                    break;
                }
                if u.trim_start().starts_with('#') {
                    j += 1;
                    continue;
                }
                if indented || u.starts_with('-') {
                    cont.push(j);
                    last = j;
                    j += 1;
                    continue;
                }
                break;
            }

            let slot = Slot { at: abs, space_before: lead > 0, comment_after: !vtext.is_empty() };
            let (value_range, kind) = if !strict {
                (abs..abs + plain_len(vtext), Kind::Unsupported(raw.clone()))
            } else if vtext.is_empty() || vtext.starts_with('#') {
                if cont.is_empty() {
                    (abs..abs, Kind::Empty(slot))
                } else {
                    let kind = self.classify_indented(i, &cont);
                    (abs..abs, kind)
                }
            } else if vtext.starts_with('"') || vtext.starts_with('\'') {
                let parsed = if vtext.starts_with('"') {
                    parse_double(vtext).map_err(|u| u)
                } else {
                    parse_single(vtext).ok_or(true)
                };
                let q = if vtext.starts_with('"') { Quote::Double } else { Quote::Single };
                match parsed {
                    Ok((v, n)) => {
                        if !tail_ok(&vtext[n..]) {
                            self.err(i, "text after a quoted value");
                            (abs..abs + n, Kind::Unsupported(raw.clone()))
                        } else if !cont.is_empty() {
                            self.err(cont[0], "unexpected indented line after a quoted value");
                            (abs..abs + n, Kind::Unsupported(raw.clone()))
                        } else {
                            (abs..abs + n, Kind::Scalar { value: v, quote: q })
                        }
                    }
                    Err(true) if !cont.is_empty() => {
                        let mut s = vtext.to_string();
                        for &c in &cont {
                            s.push(' ');
                            s.push_str(self.line_text(c).trim());
                        }
                        let folded = match q {
                            Quote::Double => parse_double(&s).map(|x| x.0).unwrap_or(s),
                            _ => parse_single(&s).map(|x| x.0).unwrap_or(s),
                        };
                        (abs..abs + vtext.len(), Kind::Multiline(folded))
                    }
                    Err(true) => {
                        self.err(i, "unclosed quoted value");
                        (abs..abs + vtext.len(), Kind::Unsupported(raw.clone()))
                    }
                    Err(false) => {
                        self.err(i, "invalid escape in a double-quoted value");
                        (abs..abs + vtext.len(), Kind::Unsupported(raw.clone()))
                    }
                }
            } else if vtext.starts_with('[') {
                match parse_flow(vtext) {
                    Ok((items, close_at)) => {
                        let items: Vec<Item> = items
                            .into_iter()
                            .map(|it| Item { range: abs + it.range.start..abs + it.range.end, ..it })
                            .collect();
                        if !tail_ok(&vtext[close_at + 1..]) {
                            self.err(i, "text after a flow list");
                            (abs..abs + close_at + 1, Kind::Unsupported(raw.clone()))
                        } else if !cont.is_empty() {
                            self.err(cont[0], "unexpected indented line after a flow list");
                            (abs..abs + close_at + 1, Kind::Unsupported(raw.clone()))
                        } else {
                            (abs..abs + close_at + 1, Kind::Flow { items, open: abs, close: abs + close_at })
                        }
                    }
                    Err(FlowErr::Unclosed) if !cont.is_empty() => {
                        (abs..abs + vtext.len(), Kind::Unsupported("a flow list over several lines".into()))
                    }
                    Err(FlowErr::Nested) => (abs..abs + vtext.len(), Kind::Unsupported("a nested collection in a flow list".into())),
                    Err(_) => {
                        self.err(i, "malformed flow list");
                        (abs..abs + vtext.len(), Kind::Unsupported(raw.clone()))
                    }
                }
            } else if vtext.starts_with('{') {
                (abs..abs + vtext.len(), Kind::Nested)
            } else if block_scalar {
                let ind = vtext.trim_end();
                let ind_len = ind.find(|c: char| c.is_whitespace()).unwrap_or(ind.len());
                let (indicator, tail) = vtext.split_at(ind_len);
                if !indicator[1..].chars().all(|c| c == '+' || c == '-' || c.is_ascii_digit()) || !tail_ok(tail) {
                    self.err(i, "malformed block scalar header");
                    (abs..abs + vtext.len(), Kind::Unsupported(raw.clone()))
                } else {
                    // the index's historical reading: trimmed lines joined with \n (`|`) or a space (`>`)
                    let mut parts: Vec<String> = vec![];
                    for k in i + 1..=last {
                        parts.push(self.line_text(k).trim().to_string());
                    }
                    while parts.last().map(|p| p.is_empty()).unwrap_or(false) {
                        parts.pop();
                    }
                    let sep = if indicator.starts_with('|') { "\n" } else { " " };
                    (abs..abs + ind_len, Kind::BlockScalar(parts.join(sep)))
                }
            } else if vtext.starts_with(['&', '*', '!']) {
                (abs..abs + plain_len(vtext), Kind::Unsupported("anchors, aliases and tags".into()))
            } else if vtext.starts_with(['@', '`', '%', '|', '>'])
                || vtext.starts_with("- ")
                || vtext == "-"
                || vtext.starts_with("? ")
                || vtext.starts_with(": ")
                || vtext == ":"
                || vtext == "?"
            {
                self.err(i, "a value may not start with this character");
                (abs..abs + plain_len(vtext), Kind::Unsupported(raw.clone()))
            } else {
                let n = plain_len(vtext);
                let v = &vtext[..n];
                if v.contains(": ") || v.contains(":\t") || v.ends_with(':') {
                    self.err(i, "a plain value may not contain `: ` or end with `:`");
                    (abs..abs + n, Kind::Unsupported(raw.clone()))
                } else if !cont.is_empty() {
                    if cont.iter().any(|&c| self.line_text(c).starts_with('-')) {
                        self.err(cont[0], "a list item after a scalar value");
                        (abs..abs + n, Kind::Unsupported(raw.clone()))
                    } else {
                        let mut s = v.to_string();
                        for &c in &cont {
                            let ct = self.line_text(c).trim();
                            s.push(' ');
                            s.push_str(&ct[..plain_len(ct)]);
                        }
                        (abs..abs + n, Kind::Multiline(s))
                    }
                } else {
                    (abs..abs + n, Kind::Scalar { value: v.to_string(), quote: Quote::Plain })
                }
            };
            entries.push(Entry { key, key_line: i, last_line: last, value_range, kind, raw });
            i = last + 1;
        }
        // duplicate keys make the YAML invalid
        // (a set: comparing every key with every earlier one was quadratic)
        let mut seen = std::collections::HashSet::new();
        for e in &entries {
            if !seen.insert(e.key.as_str()) {
                self.fm_errors.push((e.key_line, format!("duplicate key {:?}", e.key)));
            }
        }
        entries
    }

    /// An empty key line followed by indented lines: block list, nested mapping or scalar.
    fn classify_indented(&mut self, key_line: usize, cont: &[usize]) -> Kind {
        let dash = |t: &str| {
            let s = t.trim_start();
            s == "-" || s.starts_with("- ") || s.starts_with("-\t")
        };
        if cont.iter().all(|&c| dash(self.line_text(c))) {
            let mut items = vec![];
            let mut indent: Option<usize> = None;
            for &c in cont {
                let t = self.line_text(c);
                let ind = t.len() - t.trim_start().len();
                if *indent.get_or_insert(ind) != ind {
                    self.err(c, "list items are not aligned");
                    return Kind::Unsupported("misaligned list".into());
                }
                let after = &t[ind + 1..];
                let ws = after.len() - after.trim_start().len();
                let off = ind + 1 + ws;
                match parse_item_scalar(&t[off..]) {
                    Ok(it) => {
                        let base = self.lines[c].start + off;
                        items.push(BlockItem { line: c, item: Item { range: base + it.range.start..base + it.range.end, ..it } });
                    }
                    Err(reason) => return Kind::Unsupported(reason),
                }
            }
            return Kind::Block { items };
        }
        let first = self.line_text(cont[0]);
        if dash(first) {
            return Kind::Unsupported("a list item over several lines".into());
        }
        if split_key(first.trim_start()).is_some() {
            return Kind::Nested;
        }
        if cont.iter().any(|&c| dash(self.line_text(c)) && !self.line_text(c).starts_with([' ', '\t'])) {
            self.err(key_line, "mixed list and scalar content");
            return Kind::Unsupported("mixed content".into());
        }
        let parts: Vec<&str> = cont.iter().map(|&c| self.line_text(c).trim()).collect();
        Kind::Multiline(parts.join(" "))
    }

    /// `>>` lines, found exactly as `cooklang::parse` finds them.
    fn scan_meta_lines(&self, body_line: usize) -> Vec<MetaLine> {
        let mut out = vec![];
        let mut lines = crate::cooklang::LineClassifier::default();
        for i in body_line..self.lines.len() {
            let content = self.line_text(i);
            if lines.classify(content) == crate::cooklang::LineKind::Meta {
                let rest = &content.trim()[2..];
                if let Some((k, v)) = rest.split_once(':') {
                    let key = k.trim();
                    if !key.is_empty() {
                        let lead = content.len() - content.trim_start().len();
                        let colon_end = rest.len() - v.len();
                        let v_lead = v.len() - v.trim_start().len();
                        let value = v.trim();
                        let start = self.lines[i].start + lead + 2 + colon_end + v_lead;
                        out.push(MetaLine {
                            line: i,
                            key: key.to_string(),
                            value: value.to_string(),
                            value_range: start..start + value.len(),
                            space_before: v_lead > 0,
                        });
                    }
                }
            }
        }
        out
    }

    fn require_valid(&self) -> MetaResult<()> {
        if let Some((line, reason)) = self.fm_errors.first() {
            return Err(MetaError::MalformedFrontMatter { line: self.lineno(*line), reason: reason.clone() });
        }
        Ok(())
    }

    fn entries(&self) -> &[Entry] {
        self.fm.as_ref().map(|f| f.1.as_slice()).unwrap_or(&[])
    }

    fn fm_matches(&self, n: &str) -> Vec<usize> {
        self.entries().iter().enumerate().filter(|(_, e)| norm_key(&e.key) == n).map(|(i, _)| i).collect()
    }

    fn meta_matches(&self, n: &str) -> Vec<usize> {
        self.meta.iter().enumerate().filter(|(_, m)| norm_key(&m.key) == n).map(|(i, _)| i).collect()
    }

    fn entry_lines(&self, e: &Entry) -> Range<usize> {
        self.lines[e.key_line].start..self.lines[e.last_line].end
    }

    fn is_text_line(&self, i: usize) -> bool {
        let t = self.line_text(i).trim();
        !t.is_empty() && !t.starts_with('>') && !t.starts_with('=')
    }

    /// Remove a `>>` line without joining the paragraphs around it.
    fn remove_meta_line(&self, i: usize) -> (Range<usize>, String) {
        let l = self.lines[i];
        let first_body = self.fm.as_ref().map(|f| f.0 + 1).unwrap_or(0);
        let prev = i > first_body && self.is_text_line(i - 1);
        let next = i + 1 < self.lines.len() && self.is_text_line(i + 1);
        if prev && next {
            (l.start..l.text_end, String::new())
        } else if l.end == l.text_end && i > 0 {
            // last line without a newline: the file must still end without one, so take
            // the newline of the previous non-blank line (and the blank lines between)
            let from = (0..i).rev().find(|&p| !blank(self.line_text(p))).map(|p| self.lines[p].text_end).unwrap_or(self.bom);
            (from..l.end, String::new())
        } else {
            (l.start..l.end, String::new())
        }
    }

    fn scalar_error(&self, e: &Entry) -> Option<MetaError> {
        let line = self.lineno(e.key_line);
        let key = e.key.clone();
        match &e.kind {
            Kind::Scalar { .. } | Kind::Empty(_) => None,
            Kind::Flow { .. } | Kind::Block { .. } => Some(MetaError::NotAScalar { key }),
            Kind::Nested => Some(MetaError::NestedMapping { key, line }),
            Kind::Multiline(_) | Kind::BlockScalar(_) => Some(MetaError::MultilineValue { key, line }),
            Kind::Unsupported(r) => Some(MetaError::UnsupportedValue { key, line, reason: r.clone() }),
        }
    }

    fn dup_error(&self, key: &str, lines: impl IntoIterator<Item = usize>) -> MetaError {
        MetaError::DuplicateKey { key: key.to_string(), lines: lines.into_iter().map(|l| self.lineno(l)).collect() }
    }

    /// Insertion of a brand-new key. `fm_value` is the encoded YAML value, `meta_value`
    /// the raw `>>` value (`None` when the key must not go into a `>>` line).
    fn insert_new(&self, key: &str, fm_value: &str, meta_value: Option<&str>) -> MetaResult<(Range<usize>, String)> {
        let eol = self.eol;
        if let Some((close, _)) = &self.fm {
            let at = self.lines[*close].start;
            return Ok((at..at, format!("{key}: {fm_value}{eol}")));
        }
        if let Some(first) = self.meta.first() {
            let Some(mv) = meta_value else { return Err(MetaError::MetaLinesOnly) };
            let mut last = first.line;
            while last + 1 < self.lines.len() && self.line_text(last + 1).trim_start().starts_with(">>") {
                last += 1;
            }
            let l = self.lines[last];
            let sep = if mv.is_empty() { "" } else { " " };
            let text = if l.end == l.text_end {
                format!("{eol}>> {key}:{sep}{mv}")
            } else {
                format!(">> {key}:{sep}{mv}{eol}")
            };
            return Ok((l.end..l.end, text));
        }
        let at = self.bom;
        Ok((at..at, format!("---{eol}{key}: {fm_value}{eol}---{eol}")))
    }
}

impl Slot {
    /// Text to insert at `at` so that the key line holds `value`.
    fn fill(&self, value: &str) -> String {
        format!(
            "{}{}{}",
            if self.space_before { "" } else { " " },
            value,
            if self.comment_after { " " } else { "" }
        )
    }
}

fn apply(src: &str, mut edits: Vec<(Range<usize>, String)>) -> String {
    edits.sort_by(|a, b| b.0.start.cmp(&a.0.start));
    let mut out = src.to_string();
    for (r, t) in edits {
        out.replace_range(r, &t);
    }
    out
}

/// A `>>` scalar value: one line, no surrounding whitespace (the reader trims it).
fn check_meta_value(v: &str) -> MetaResult<()> {
    if v.chars().any(is_break_or_control) {
        return Err(MetaError::InvalidValue { value: v.into(), reason: "a `>>` line cannot hold line breaks or control characters".into() });
    }
    if v.trim() != v {
        return Err(MetaError::InvalidValue { value: v.into(), reason: "a `>>` value cannot start or end with whitespace".into() });
    }
    Ok(())
}

/// A list item that a comma list in a `>>` line can hold and read back unchanged.
fn check_meta_item(v: &str) -> MetaResult<()> {
    check_meta_value(v)?;
    let bad = |r: &str| Err(MetaError::InvalidValue { value: v.into(), reason: r.into() });
    if v.is_empty() {
        return bad("an empty list item");
    }
    if v.contains(',') {
        return bad("a comma-separated list item cannot contain a comma");
    }
    if unquote_part(v) != v || v.starts_with('[') || v.ends_with(']') {
        return bad("a comma-separated list item cannot be quoted or bracketed");
    }
    Ok(())
}

/// Can `v` be appended to / replaced inside a plain comma-list scalar in front matter?
fn comma_plain_ok(v: &str) -> bool {
    plain_ok(v, Ctx::Block) && !v.contains(',') && unquote_part(v) == v && !v.ends_with(']')
}

fn check_list_value(v: &str) -> MetaResult<()> {
    if v.trim().is_empty() {
        return Err(MetaError::InvalidValue { value: v.into(), reason: "a list item cannot be empty".into() });
    }
    if v.trim() != v {
        return Err(MetaError::InvalidValue { value: v.into(), reason: "a list item cannot start or end with whitespace".into() });
    }
    Ok(())
}

// ----------------------------------------------------------------------------
// Scalar keys
// ----------------------------------------------------------------------------

/// The value of a single-valued key, or `None` if it is not set. Keys are matched with
/// [`norm_key`]. Front matter wins over a `>>` line. Refuses (error) a key that occurs
/// twice in front matter, in two `>>` lines with different values, or whose value is a
/// list, a mapping or a multi-line value. An empty value reads as `Some("")`.
pub fn get(src: &str, key: &str) -> MetaResult<Option<String>> {
    let doc = Doc::new(src);
    doc.require_valid()?;
    let n = norm_key(key);
    let fm = doc.fm_matches(&n);
    if fm.len() > 1 {
        return Err(doc.dup_error(key, fm.iter().map(|&i| doc.entries()[i].key_line)));
    }
    if let Some(&i) = fm.first() {
        let e = &doc.entries()[i];
        if let Some(err) = doc.scalar_error(e) {
            return Err(err);
        }
        return Ok(Some(match &e.kind {
            Kind::Scalar { value, .. } => value.clone(),
            _ => String::new(),
        }));
    }
    let meta = doc.meta_matches(&n);
    if meta.is_empty() {
        return Ok(None);
    }
    let first = &doc.meta[meta[0]].value;
    if meta.iter().any(|&m| &doc.meta[m].value != first) {
        return Err(doc.dup_error(key, meta.iter().map(|&m| doc.meta[m].line)));
    }
    Ok(Some(first.clone()))
}

/// Set a single-valued key from client input. Refuses reserved and invalid keys.
pub fn set(src: &str, key: &str, value: &str) -> MetaResult<String> {
    check_client_key(key)?;
    set_unchecked(src, key, value)
}

/// Remove a key (every occurrence, in both styles) from client input. Refuses reserved
/// and invalid keys. Unchanged text when the key is absent.
pub fn remove(src: &str, key: &str) -> MetaResult<String> {
    check_client_key(key)?;
    remove_unchecked(src, key)
}

/// Set a key to a YAML boolean from client input (`key: true`, unquoted, so it reads as a
/// boolean; [`set`] would quote `"true"` to keep it a string). Refuses reserved and invalid keys.
pub fn set_bool(src: &str, key: &str, value: bool) -> MetaResult<String> {
    check_client_key(key)?;
    set_with(src, key, if value { "true" } else { "false" }, true)
}

fn set_unchecked(src: &str, key: &str, value: &str) -> MetaResult<String> {
    set_with(src, key, value, false)
}

/// Set a single-valued key; `literal` writes `value` as it is (a YAML boolean), else it is
/// encoded as a string scalar (quoted when it would otherwise read as something else).
fn set_with(src: &str, key: &str, value: &str, literal: bool) -> MetaResult<String> {
    let enc = |q: Quote| if literal { value.to_string() } else { encode(value, Ctx::Block, q) };
    let doc = Doc::new(src);
    doc.require_valid()?;
    let n = norm_key(key);
    let fm = doc.fm_matches(&n);
    let meta = doc.meta_matches(&n);
    if fm.len() > 1 {
        return Err(doc.dup_error(key, fm.iter().map(|&i| doc.entries()[i].key_line)));
    }
    if !fm.is_empty() && !meta.is_empty() {
        return Err(MetaError::KeyInBothStyles { key: key.to_string() });
    }
    if meta.len() > 1 {
        return Err(doc.dup_error(key, meta.iter().map(|&m| doc.meta[m].line)));
    }
    let edit = if let Some(&i) = fm.first() {
        let e = &doc.entries()[i];
        if let Some(err) = doc.scalar_error(e) {
            return Err(err);
        }
        match &e.kind {
            Kind::Scalar { value: old, quote } => {
                if old == value {
                    return Ok(src.to_string());
                }
                (e.value_range.clone(), enc(*quote))
            }
            Kind::Empty(slot) => (slot.at..slot.at, slot.fill(&enc(Quote::Plain))),
            _ => unreachable!("scalar_error covers other kinds"),
        }
    } else if let Some(&m) = meta.first() {
        let ml = &doc.meta[m];
        check_meta_value(value)?;
        if ml.value == value {
            return Ok(src.to_string());
        }
        let pre = if ml.space_before || value.is_empty() { "" } else { " " };
        (ml.value_range.clone(), format!("{pre}{value}"))
    } else {
        let mv = check_meta_value(value).ok().map(|_| value);
        if mv.is_none() && doc.fm.is_none() && !doc.meta.is_empty() {
            check_meta_value(value)?;
        }
        doc.insert_new(key, &enc(Quote::Plain), mv)?
    };
    Ok(apply(src, vec![edit]))
}

fn remove_unchecked(src: &str, key: &str) -> MetaResult<String> {
    let doc = Doc::new(src);
    doc.require_valid()?;
    let n = norm_key(key);
    let fm = doc.fm_matches(&n);
    if fm.len() > 1 {
        return Err(doc.dup_error(key, fm.iter().map(|&i| doc.entries()[i].key_line)));
    }
    let mut edits = vec![];
    if let Some(&i) = fm.first() {
        let e = &doc.entries()[i];
        match doc.scalar_error(e) {
            None | Some(MetaError::NotAScalar { .. }) => {}
            Some(err) => return Err(err),
        }
        edits.push((doc.entry_lines(e), String::new()));
    }
    let mut out = apply(src, edits);
    // `>>` lines one at a time: each removal may change the neighbours of the next
    loop {
        let d = Doc::new(&out);
        let Some(&m) = d.meta_matches(&n).first() else { break };
        let edit = d.remove_meta_line(d.meta[m].line);
        out = apply(&out, vec![edit]);
    }
    Ok(out)
}

// ----------------------------------------------------------------------------
// List keys
// ----------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum Container {
    Flow { items: Vec<Item>, open: usize, close: usize },
    Block { items: Vec<BlockItem> },
    /// plain comma list in front matter (`fm: true`) or a `>>` line; part ranges are absolute
    Comma { fm: bool, meta_line: Option<usize>, value_range: Range<usize>, inner: Range<usize>, parts: Vec<(String, Range<usize>)>, space_before: bool },
    /// quoted comma list in front matter; part ranges relative to `decoded`
    QuotedComma { value_range: Range<usize>, decoded: String, quote: Quote },
    Empty(Slot),
}

#[derive(Debug, Clone)]
struct Occ {
    key: String,
    c: Container,
    /// the whole front matter entry (key line to last line), `None` for a `>>` line
    whole: Option<Range<usize>>,
}

impl Container {
    fn values(&self) -> Vec<String> {
        match self {
            Container::Flow { items, .. } => items.iter().map(|i| i.value.clone()).collect(),
            Container::Block { items, .. } => items.iter().map(|i| i.item.value.clone()).collect(),
            Container::Comma { parts, .. } => parts.iter().map(|p| p.0.clone()).collect(),
            Container::QuotedComma { decoded, .. } => comma_parts(decoded).1.into_iter().map(|p| p.0).collect(),
            Container::Empty(_) => vec![],
        }
    }
}

fn list_occurrences(doc: &Doc, key: &ListKey) -> MetaResult<Vec<Occ>> {
    doc.require_valid()?;
    for a in key.aliases.iter().chain(std::iter::once(&key.canonical)) {
        if is_reserved(a) {
            return Err(MetaError::ReservedKey { key: a.to_string() });
        }
    }
    let mut out = vec![];
    for e in doc.entries().iter().filter(|e| key.matches(&e.key)) {
        let line = doc.lineno(e.key_line);
        let c = match &e.kind {
            Kind::Empty(slot) => Container::Empty(*slot),
            Kind::Flow { items, open, close } => Container::Flow { items: items.clone(), open: *open, close: *close },
            Kind::Block { items } => Container::Block { items: items.clone() },
            Kind::Scalar { value, quote: Quote::Plain } => {
                let (inner, parts) = comma_parts(value);
                let base = e.value_range.start;
                Container::Comma {
                    fm: true,
                    meta_line: None,
                    value_range: e.value_range.clone(),
                    inner: base + inner.start..base + inner.end,
                    parts: parts.into_iter().map(|(v, r)| (v, base + r.start..base + r.end)).collect(),
                    space_before: true,
                }
            }
            Kind::Scalar { value, quote } => Container::QuotedComma { value_range: e.value_range.clone(), decoded: value.clone(), quote: *quote },
            Kind::Nested => return Err(MetaError::NestedMapping { key: e.key.clone(), line }),
            Kind::Multiline(_) | Kind::BlockScalar(_) => return Err(MetaError::MultilineValue { key: e.key.clone(), line }),
            Kind::Unsupported(r) => return Err(MetaError::UnsupportedValue { key: e.key.clone(), line, reason: r.clone() }),
        };
        out.push(Occ { key: e.key.clone(), c, whole: Some(doc.entry_lines(e)) });
    }
    for m in doc.meta.iter().filter(|m| key.matches(&m.key)) {
        let (inner, parts) = comma_parts(&m.value);
        let base = m.value_range.start;
        out.push(Occ {
            key: m.key.clone(),
            c: Container::Comma {
                fm: false,
                meta_line: Some(m.line),
                value_range: m.value_range.clone(),
                inner: base + inner.start..base + inner.end,
                parts: parts.into_iter().map(|(v, r)| (v, base + r.start..base + r.end)).collect(),
                space_before: m.space_before,
            },
            whole: None,
        });
    }
    Ok(out)
}

/// The effective list: every key matching `key.aliases`, in both styles, in the order
/// the index reads them, trimmed and case-insensitively de-duplicated.
pub fn list(src: &str, key: &ListKey) -> MetaResult<Vec<String>> {
    let doc = Doc::new(src);
    let occs = list_occurrences(&doc, key)?;
    // the index groups values by exact key, in order of first appearance
    let mut order: Vec<&str> = vec![];
    for o in &occs {
        if !order.contains(&o.key.as_str()) {
            order.push(&o.key);
        }
    }
    let mut out: Vec<String> = vec![];
    let mut seen = std::collections::HashSet::new();
    for k in order {
        for o in occs.iter().filter(|o| o.key == k) {
            for v in o.c.values() {
                let v = v.trim().to_string();
                if !v.is_empty() && seen.insert(v.to_lowercase()) {
                    out.push(v);
                }
            }
        }
    }
    Ok(out)
}

fn flow_from(values: &[String]) -> String {
    format!("[{}]", values.iter().map(|v| yaml_flow_item(v)).collect::<Vec<_>>().join(", "))
}

fn sep_of(parts: &[Range<usize>], src: &str) -> String {
    if parts.len() >= 2 { src[parts[0].end..parts[1].start].to_string() } else { ", ".into() }
}

/// Remove item `k` (and one separator) from a comma/flow list given part ranges.
#[cfg(test)]
fn remove_part(parts: &[Range<usize>], k: usize) -> Range<usize> {
    if k == 0 { parts[0].start..parts[1].start } else { parts[k - 1].end..parts[k].end }
}

/// Remove item `k`. Removing the last item removes the whole key (entry or `>>` line).
#[cfg(test)]
fn remove_item(doc: &Doc, occ: &Occ, k: usize) -> Vec<(Range<usize>, String)> {
    if occ.c.values().len() == 1 {
        return match &occ.whole {
            Some(r) => vec![(r.clone(), String::new())],
            None => match &occ.c {
                Container::Comma { meta_line: Some(l), .. } => vec![doc.remove_meta_line(*l)],
                _ => vec![],
            },
        };
    }
    match &occ.c {
        Container::Flow { items, .. } => {
            let r: Vec<_> = items.iter().map(|i| i.range.clone()).collect();
            vec![(remove_part(&r, k), String::new())]
        }
        Container::Block { items, .. } => {
            let l = doc.lines[items[k].line];
            vec![(l.start..l.end, String::new())]
        }
        Container::Comma { parts, .. } => {
            let r: Vec<_> = parts.iter().map(|p| p.1.clone()).collect();
            vec![(remove_part(&r, k), String::new())]
        }
        Container::QuotedComma { value_range, decoded, quote } => {
            let r: Vec<_> = comma_parts(decoded).1.iter().map(|p| p.1.clone()).collect();
            let mut d = decoded.clone();
            d.replace_range(remove_part(&r, k), "");
            vec![(value_range.clone(), encode(&d, Ctx::Block, *quote))]
        }
        Container::Empty(_) => vec![],
    }
}

/// One item at a time; the reference the one-pass edits are tested against.
#[cfg(test)]
fn replace_item(doc: &Doc, c: &Container, k: usize, new: &str) -> MetaResult<Vec<(Range<usize>, String)>> {
    Ok(match c {
        Container::Flow { items, .. } => vec![(items[k].range.clone(), encode(new, Ctx::Flow, items[k].quote))],
        Container::Block { items, .. } => vec![(items[k].item.range.clone(), encode(new, Ctx::Block, items[k].item.quote))],
        Container::Comma { fm: true, value_range, parts, .. } => {
            if comma_plain_ok(new) {
                vec![(parts[k].1.clone(), new.to_string())]
            } else {
                let mut vals: Vec<String> = parts.iter().map(|p| p.0.clone()).collect();
                vals[k] = new.to_string();
                vec![(value_range.clone(), flow_from(&vals))]
            }
        }
        Container::Comma { fm: false, parts, .. } => {
            check_meta_item(new)?;
            vec![(parts[k].1.clone(), new.to_string())]
        }
        Container::QuotedComma { value_range, decoded, quote } => {
            let (_, parts) = comma_parts(decoded);
            if new.contains(',') || unquote_part(new) != new {
                let mut vals: Vec<String> = parts.iter().map(|p| p.0.clone()).collect();
                vals[k] = new.to_string();
                vec![(value_range.clone(), flow_from(&vals))]
            } else {
                let mut d = decoded.clone();
                d.replace_range(parts[k].1.clone(), new);
                vec![(value_range.clone(), encode(&d, Ctx::Block, *quote))]
            }
        }
        Container::Empty(_) => {
            let _ = doc;
            vec![]
        }
    })
}

fn append_item(doc: &Doc, c: &Container, new: &str) -> MetaResult<Vec<(Range<usize>, String)>> {
    append_items(doc, c, &[new.to_string()])
}

/// What [`edit_items`] does with one list item.
#[derive(Debug, Clone, PartialEq)]
enum Act {
    Keep,
    Remove,
    Replace(String),
}

/// Deletions (`from..to`) of one comma or flow list, given the part ranges and which parts
/// go: the same text sequential one-at-a-time removals leave (a removed part takes the
/// separator before it, a leading run of removed parts the separator after it). At least
/// one part must stay.
fn part_deletions(parts: &[Range<usize>], removed: &[bool]) -> Vec<Range<usize>> {
    let mut out = vec![];
    let first_kept = removed.iter().position(|r| !r).unwrap_or(parts.len());
    for k in 0..parts.len() {
        if !removed[k] {
            continue;
        }
        if k < first_kept {
            out.push(parts[k].start..parts[k + 1].start);
        } else {
            out.push(parts[k - 1].end..parts[k].end);
        }
    }
    out
}

/// The values of a container after `acts`.
fn values_after(c: &Container, acts: &[Act]) -> Vec<String> {
    c.values()
        .into_iter()
        .zip(acts)
        .filter_map(|(v, a)| match a {
            Act::Keep => Some(v),
            Act::Remove => None,
            Act::Replace(n) => Some(n.clone()),
        })
        .collect()
}

/// The edits that apply `acts` (one per item, not all `Remove`) to one container in one go,
/// the way [`replace_item`] and [`remove_item`] would one item at a time.
fn container_edits(doc: &Doc, c: &Container, acts: &[Act]) -> MetaResult<Vec<(Range<usize>, String)>> {
    let removed: Vec<bool> = acts.iter().map(|a| *a == Act::Remove).collect();
    let dels = |r: &[Range<usize>]| part_deletions(r, &removed).into_iter().map(|d| (d, String::new())).collect::<Vec<_>>();
    let replaced = || acts.iter().enumerate().filter_map(|(k, a)| if let Act::Replace(n) = a { Some((k, n.as_str())) } else { None });
    Ok(match c {
        Container::Flow { items, .. } => {
            let r: Vec<_> = items.iter().map(|i| i.range.clone()).collect();
            let mut e = dels(&r);
            e.extend(replaced().map(|(k, n)| (items[k].range.clone(), encode(n, Ctx::Flow, items[k].quote))));
            e
        }
        Container::Block { items, .. } => {
            let mut e: Vec<_> = (0..items.len())
                .filter(|&k| removed[k])
                .map(|k| {
                    let l = doc.lines[items[k].line];
                    (l.start..l.end, String::new())
                })
                .collect();
            e.extend(replaced().map(|(k, n)| (items[k].item.range.clone(), encode(n, Ctx::Block, items[k].item.quote))));
            e
        }
        Container::Comma { fm: true, value_range, parts, .. } => {
            if replaced().all(|(_, n)| comma_plain_ok(n)) {
                let r: Vec<_> = parts.iter().map(|p| p.1.clone()).collect();
                let mut e = dels(&r);
                e.extend(replaced().map(|(k, n)| (parts[k].1.clone(), n.to_string())));
                e
            } else {
                vec![(value_range.clone(), flow_from(&values_after(c, acts)))]
            }
        }
        Container::Comma { fm: false, parts, .. } => {
            let r: Vec<_> = parts.iter().map(|p| p.1.clone()).collect();
            let mut e = dels(&r);
            for (k, n) in replaced() {
                check_meta_item(n)?;
                e.push((parts[k].1.clone(), n.to_string()));
            }
            e
        }
        Container::QuotedComma { value_range, decoded, quote } => {
            if replaced().any(|(_, n)| n.contains(',') || unquote_part(n) != n) {
                vec![(value_range.clone(), flow_from(&values_after(c, acts)))]
            } else {
                let parts = comma_parts(decoded).1;
                let r: Vec<_> = parts.iter().map(|p| p.1.clone()).collect();
                let mut e = dels(&r);
                e.extend(replaced().map(|(k, n)| (parts[k].1.clone(), n.to_string())));
                vec![(value_range.clone(), encode(&apply(decoded, e), Ctx::Block, *quote))]
            }
        }
        Container::Empty(_) => vec![],
    })
}

/// Deletions that remove the `>>` lines `gone` (ascending line indexes) the way
/// [`Doc::remove_meta_line`] removes them one after the other, in document order: a line
/// already removed is no longer a neighbour, a line left blank is a blank neighbour.
fn meta_line_deletions(doc: &Doc, gone: &[usize]) -> Vec<Range<usize>> {
    use std::collections::HashMap;
    // per removed line: true = left blank, false = gone
    let mut state: HashMap<usize, bool> = HashMap::new();
    // per removed line: the nearest line before it that is still there when it is removed
    let mut near_of: HashMap<usize, Option<usize>> = HashMap::new();
    let first_body = doc.fm.as_ref().map(|f| f.0 + 1).unwrap_or(0);
    let mut out: Vec<Range<usize>> = vec![];
    for &i in gone {
        let l = doc.lines[i];
        let near = match i.checked_sub(1) {
            None => None,
            Some(j) if state.get(&j) == Some(&false) => near_of.get(&j).copied().flatten(),
            Some(j) => Some(j),
        };
        near_of.insert(i, near);
        let prev = match near {
            Some(j) if j >= first_body => state.get(&j).is_none() && doc.is_text_line(j),
            _ => false,
        };
        let next = i + 1 < doc.lines.len() && doc.is_text_line(i + 1);
        if prev && next {
            out.push(l.start..l.text_end);
            state.insert(i, true);
        } else if l.end == l.text_end && near.is_some() {
            // the last line (only it can lack a newline): walk back once
            let from = (0..i)
                .rev()
                .find(|&p| state.get(&p).is_none() && !blank(doc.line_text(p)))
                .map(|p| doc.lines[p].text_end)
                .unwrap_or(doc.bom);
            out.push(from..l.end);
            state.insert(i, false);
        } else {
            out.push(l.start..l.end);
            state.insert(i, false);
        }
    }
    // the ranges are all deletions: merge them into disjoint ones
    out.sort_by_key(|r| r.start);
    let mut merged: Vec<Range<usize>> = vec![];
    for r in out {
        match merged.last_mut() {
            Some(m) if r.start <= m.end => m.end = m.end.max(r.end),
            _ => merged.push(r),
        }
    }
    merged
}

/// Apply `act` to every item of every key and style the list is read from, in one pass:
/// `act` sees the items in document order (occurrences in the order
/// [`list_occurrences`] gives them). A key whose items are all removed is removed. The
/// result is the text the one-item-at-a-time edits ([`replace_item`], [`remove_item`])
/// give, but the document is parsed once, whatever the number of items.
fn edit_items(src: &str, key: &ListKey, mut act: impl FnMut(&str) -> Act) -> MetaResult<String> {
    let doc = Doc::new(src);
    let occs = list_occurrences(&doc, key)?;
    let mut edits: Vec<(Range<usize>, String)> = vec![];
    let mut gone_lines: Vec<usize> = vec![];
    for occ in &occs {
        let values = occ.c.values();
        let acts: Vec<Act> = values.iter().map(|v| act(v)).collect();
        if acts.iter().all(|a| *a == Act::Keep) {
            continue;
        }
        if acts.iter().all(|a| *a == Act::Remove) {
            match (&occ.whole, &occ.c) {
                (Some(r), _) => edits.push((r.clone(), String::new())),
                (None, Container::Comma { meta_line: Some(l), .. }) => gone_lines.push(*l),
                _ => {}
            }
            continue;
        }
        edits.extend(container_edits(&doc, &occ.c, &acts)?);
    }
    gone_lines.sort_unstable();
    edits.extend(meta_line_deletions(&doc, &gone_lines).into_iter().map(|r| (r, String::new())));
    Ok(apply(src, edits))
}

/// Append `new` (at least one value, none in the list yet) to container `c`: the text
/// [`append_item`] gives one value at a time, in one edit.
fn append_items(doc: &Doc, c: &Container, new: &[String]) -> MetaResult<Vec<(Range<usize>, String)>> {
    let src = doc.src;
    let all = || c.values().into_iter().chain(new.iter().cloned()).collect::<Vec<_>>();
    let joined = |sep: &str, enc: &dyn Fn(&str) -> String| new.iter().map(|n| format!("{sep}{}", enc(n))).collect::<String>();
    Ok(match c {
        Container::Flow { items, open, close } => {
            if items.is_empty() {
                vec![(*open..*close + 1, flow_from(new))]
            } else {
                let r: Vec<_> = items.iter().map(|i| i.range.clone()).collect();
                let at = r[r.len() - 1].end;
                vec![(at..at, joined(&sep_of(&r, src), &|n| yaml_flow_item(n)))]
            }
        }
        Container::Block { items, .. } => {
            let last = items.last().expect("block lists have items");
            let l = doc.lines[last.line];
            let prefix = &src[l.start..last.item.range.start];
            let eol = doc.eol_of(last.line);
            let eol = if eol.is_empty() { doc.eol } else { eol };
            let text = new.iter().map(|n| format!("{prefix}{}{eol}", encode(n, Ctx::Block, Quote::Plain))).collect::<String>();
            vec![(l.end..l.end, text)]
        }
        Container::Comma { fm: true, value_range, parts, .. } => {
            if !parts.is_empty() && new.iter().all(|n| comma_plain_ok(n)) {
                let r: Vec<_> = parts.iter().map(|p| p.1.clone()).collect();
                let at = r[r.len() - 1].end;
                vec![(at..at, joined(&sep_of(&r, src), &|n| n.to_string()))]
            } else if parts.is_empty() {
                // the first value turns the scalar into a flow list
                vec![(value_range.clone(), flow_from(new))]
            } else {
                vec![(value_range.clone(), flow_from(&all()))]
            }
        }
        Container::Comma { fm: false, value_range, inner, parts, space_before, .. } => {
            for n in new {
                check_meta_item(n)?;
            }
            if parts.is_empty() {
                let rest = joined(", ", &|n| n.to_string());
                let rest = rest.strip_prefix(", ").unwrap_or(&rest);
                if inner.start != value_range.start {
                    vec![(inner.clone(), rest.to_string())]
                } else {
                    let pre = if *space_before { "" } else { " " };
                    vec![(value_range.clone(), format!("{pre}{rest}"))]
                }
            } else {
                let r: Vec<_> = parts.iter().map(|p| p.1.clone()).collect();
                let at = r[r.len() - 1].end;
                vec![(at..at, joined(&sep_of(&r, src), &|n| n.to_string()))]
            }
        }
        Container::QuotedComma { value_range, decoded, quote } => {
            let (_, parts) = comma_parts(decoded);
            if new.iter().any(|n| n.contains(',') || unquote_part(n) != *n) {
                vec![(value_range.clone(), flow_from(&all()))]
            } else if parts.is_empty() {
                let rest = joined(", ", &|n| n.to_string());
                vec![(value_range.clone(), encode(rest.strip_prefix(", ").unwrap_or(&rest), Ctx::Block, *quote))]
            } else {
                let r: Vec<_> = parts.iter().map(|p| p.1.clone()).collect();
                let mut d = decoded.clone();
                d.insert_str(r[r.len() - 1].end, &joined(&sep_of(&r, decoded), &|n| n.to_string()));
                vec![(value_range.clone(), encode(&d, Ctx::Block, *quote))]
            }
        }
        Container::Empty(slot) => vec![(slot.at..slot.at, slot.fill(&flow_from(new)))],
    })
}

/// All (occurrence, item) positions whose value matches `value` case-insensitively.
fn find_items(occs: &[Occ], value: &str) -> Vec<(usize, usize)> {
    let want = norm_item(value);
    let mut out = vec![];
    for (o, occ) in occs.iter().enumerate() {
        for (k, v) in occ.c.values().iter().enumerate() {
            if norm_item(v) == want {
                out.push((o, k));
            }
        }
    }
    out
}

/// Add `value` to the list unless it is already in the effective list (compared
/// case-insensitively). It goes into the first matching key (front matter first),
/// keeping that list's style; a new key is created with the canonical name.
pub fn add_list_value(src: &str, key: &ListKey, value: &str) -> MetaResult<String> {
    check_list_value(value)?;
    let doc = Doc::new(src);
    let occs = list_occurrences(&doc, key)?;
    if !find_items(&occs, value).is_empty() {
        return Ok(src.to_string());
    }
    let edits = match occs.first() {
        Some(o) => append_item(&doc, &o.c, value)?,
        None => {
            let meta = check_meta_item(value).ok().map(|_| value);
            if meta.is_none() && doc.fm.is_none() && !doc.meta.is_empty() {
                check_meta_item(value)?;
            }
            vec![doc.insert_new(key.canonical, &flow_from(&[value.to_string()]), meta)?]
        }
    };
    Ok(apply(src, edits))
}

/// How many list items equal `value` (case-insensitively), counted over every key and
/// style the list is read from (a value repeated in a second key counts twice).
pub fn count_list_value(src: &str, key: &ListKey, value: &str) -> MetaResult<usize> {
    let doc = Doc::new(src);
    let occs = list_occurrences(&doc, key)?;
    Ok(find_items(&occs, value).len())
}

/// Remove `value` (case-insensitively) from every key and style it occurs in.
/// Unchanged text when it is absent.
pub fn remove_list_value(src: &str, key: &ListKey, value: &str) -> MetaResult<String> {
    remove_matches(src, key, value, 0)
}

/// Remove all matches of `value` except the first `keep`, in one pass whatever their number.
/// An error (and no change) if the result still holds a match it should not.
fn remove_matches(src: &str, key: &ListKey, value: &str, keep: usize) -> MetaResult<String> {
    let want = norm_item(value);
    let doc = Doc::new(src);
    let before = find_items(&list_occurrences(&doc, key)?, value).len();
    if before <= keep {
        return Ok(src.to_string());
    }
    let mut seen = 0;
    let out = edit_items(src, key, |v| {
        if norm_item(v) != want {
            return Act::Keep;
        }
        seen += 1;
        if seen > keep { Act::Remove } else { Act::Keep }
    })?;
    if count_list_value(&out, key, value)? != keep {
        return Err(MetaError::ListEditFailed { value: value.to_string() });
    }
    Ok(out)
}

/// Rename `from` to `to` everywhere it occurs. The first occurrence is replaced in
/// place (keeping the list style); further occurrences are removed. If `to` is already
/// in the list, `from` is simply removed (a merge). Unchanged when `from` is absent.
/// One pass whatever the number of occurrences.
pub fn rename_list_value(src: &str, key: &ListKey, from: &str, to: &str) -> MetaResult<String> {
    check_list_value(to)?;
    let doc = Doc::new(src);
    let occs = list_occurrences(&doc, key)?;
    let found = find_items(&occs, from);
    if found.is_empty() {
        return Ok(src.to_string());
    }
    let case_only = norm_item(from) == norm_item(to);
    if !case_only && !find_items(&occs, to).is_empty() {
        return remove_list_value(src, key, from);
    }
    let want = norm_item(from);
    let mut first = true;
    let out = edit_items(src, key, |v| {
        if norm_item(v) != want {
            Act::Keep
        } else if std::mem::take(&mut first) {
            if v == to { Act::Keep } else { Act::Replace(to.to_string()) }
        } else {
            Act::Remove
        }
    })?;
    if count_list_value(&out, key, from)? != usize::from(case_only) {
        return Err(MetaError::ListEditFailed { value: from.to_string() });
    }
    Ok(out)
}

/// Make the effective list equal to `values` (case-insensitive set semantics) with the
/// smallest edits: removed values are removed everywhere, new values are added to the
/// first list, a pure respelling is renamed in place, and when as many values are
/// removed as added they are renamed pairwise so the list keeps its order.
pub fn set_list(src: &str, key: &ListKey, values: &[String]) -> MetaResult<String> {
    use std::collections::{HashMap, HashSet};
    let current = list(src, key)?;
    let mut wanted: Vec<String> = vec![];
    let mut wanted_norms: HashSet<String> = HashSet::new();
    for v in values {
        let v = v.trim();
        check_list_value(v)?;
        if wanted_norms.insert(norm_item(v)) {
            wanted.push(v.to_string());
        }
    }
    let current_by_norm: HashMap<String, &String> = current.iter().map(|c| (norm_item(c), c)).collect();
    let removed: Vec<&String> = current.iter().filter(|c| !wanted_norms.contains(&norm_item(c))).collect();
    let added: Vec<String> = wanted.iter().filter(|w| !current_by_norm.contains_key(&norm_item(w))).cloned().collect();
    // a pure respelling: renamed in place, further spellings removed
    let respelled: HashMap<String, &String> =
        wanted.iter().filter(|w| current_by_norm.get(&norm_item(w)).is_some_and(|c| *c != *w)).map(|w| (norm_item(w), w)).collect();
    // removed values renamed pairwise into the added ones (the list keeps its order), else removed
    let pairwise = removed.len() == added.len();
    let renamed: HashMap<String, &String> = if pairwise { removed.iter().map(|r| norm_item(r)).zip(added.iter()).collect() } else { HashMap::new() };
    let removed: HashSet<String> = removed.iter().map(|r| norm_item(r)).collect();
    if removed.is_empty() && respelled.is_empty() && added.is_empty() {
        return Ok(src.to_string());
    }
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = edit_items(src, key, |v| {
        let n = norm_item(v);
        let target = if let Some(a) = renamed.get(&n) {
            *a
        } else if let Some(w) = respelled.get(&n) {
            *w
        } else if removed.contains(&n) {
            return Act::Remove;
        } else {
            return Act::Keep;
        };
        if !seen.insert(n) {
            Act::Remove
        } else if v == target.as_str() {
            Act::Keep
        } else {
            Act::Replace(target.clone())
        }
    })?;
    if !pairwise {
        out = add_list_values(&out, key, &added)?;
    }
    Ok(out)
}

/// Add `values` (none in the list yet, all distinct) the way [`add_list_value`] adds them
/// one after the other, parsing the document at most twice.
fn add_list_values(src: &str, key: &ListKey, values: &[String]) -> MetaResult<String> {
    let Some((first, rest)) = values.split_first() else { return Ok(src.to_string()) };
    let out = add_list_value(src, key, first)?;
    if rest.is_empty() {
        return Ok(out);
    }
    for v in rest {
        check_list_value(v)?;
    }
    let doc = Doc::new(&out);
    let occs = list_occurrences(&doc, key)?;
    let Some(o) = occs.first() else { return Err(MetaError::ListEditFailed { value: first.clone() }) };
    let edits = append_items(&doc, &o.c, rest)?;
    Ok(apply(&out, edits))
}

// ----------------------------------------------------------------------------
// Recipe id
// ----------------------------------------------------------------------------

/// Parse a recipe id: a hyphenated UUID (any case).
pub fn parse_recipe_id(s: &str) -> MetaResult<Uuid> {
    if s.len() == 36 {
        if let Ok(u) = Uuid::parse_str(s) {
            return Ok(u);
        }
    }
    Err(MetaError::InvalidId { value: s.to_string() })
}

/// The persistent recipe id, if the file has one. The front matter `id` wins; a `>> id:`
/// line is read only when front matter has no `id`. A value that is not a UUID is an
/// error, as are two different `>> id:` lines.
pub fn get_recipe_id(src: &str) -> MetaResult<Option<Uuid>> {
    match get(src, ID_KEY)? {
        None => Ok(None),
        Some(v) => parse_recipe_id(&v).map(Some),
    }
}

/// Write the recipe id into YAML front matter (creating the front matter when the file
/// has no metadata at all) and remove any `>> id:` lines. The only function that writes
/// a reserved key.
///
/// * The same id already present: unchanged text (apart from removing `>> id:` lines).
/// * A different valid id already present: [`MetaError::IdAlreadySet`] unless `force`.
/// * An existing `id` that is not a UUID: [`MetaError::InvalidId`] unless `force`.
/// * Metadata only in `>>` lines and no front matter: [`MetaError::MetaLinesOnly`]; call
///   [`move_meta_lines_to_front_matter`] first.
pub fn set_recipe_id(src: &str, id: &Uuid, force: bool) -> MetaResult<String> {
    let doc = Doc::new(src);
    doc.require_valid()?;
    if doc.fm.is_none() && !doc.meta.is_empty() {
        return Err(MetaError::MetaLinesOnly);
    }
    match get_recipe_id(src) {
        Ok(Some(existing)) if existing != *id && !force => {
            return Err(MetaError::IdAlreadySet { existing: existing.hyphenated().to_string() });
        }
        Ok(_) => {}
        Err(
            MetaError::InvalidId { .. }
            | MetaError::DuplicateKey { .. }
            | MetaError::NotAScalar { .. }
            | MetaError::NestedMapping { .. }
            | MetaError::MultilineValue { .. }
            | MetaError::UnsupportedValue { .. },
        ) if force => {}
        Err(e) => return Err(e),
    }
    let text = id.hyphenated().to_string();
    // drop `>> id:` lines first, so the key is only in front matter
    let mut out = src.to_string();
    loop {
        let d = Doc::new(&out);
        let Some(&m) = d.meta_matches(ID_KEY).first() else { break };
        let edit = d.remove_meta_line(d.meta[m].line);
        out = apply(&out, vec![edit]);
    }
    let d = Doc::new(&out);
    let fm = d.fm_matches(ID_KEY);
    if fm.len() > 1 {
        if !force {
            return Err(d.dup_error(ID_KEY, fm.iter().map(|&i| d.entries()[i].key_line)));
        }
        // forced repair: drop all but the first, then set it
        let edits: Vec<_> = fm.iter().skip(1).map(|&i| (d.entry_lines(&d.entries()[i]), String::new())).collect();
        out = apply(&out, edits);
    }
    let d = Doc::new(&out);
    if let Some(&i) = d.fm_matches(ID_KEY).first() {
        if let Kind::Scalar { value, .. } = &d.entries()[i].kind {
            if parse_recipe_id(value).ok() == Some(*id) {
                return Ok(out);
            }
        }
        if force && d.scalar_error(&d.entries()[i]).is_some() {
            // forced repair of a list, mapping or multi-line `id`: replace the whole entry
            let r = d.entry_lines(&d.entries()[i]);
            out = apply(&out, vec![(r, String::new())]);
        }
    }
    set_unchecked(&out, ID_KEY, &text)
}

/// Remove the recipe id (every `id` entry, in both styles). Like [`set_recipe_id`], a
/// privileged edit: only the server's own rewrites call it (a restore of an old version that
/// carried an id the current file does not have). Unchanged text when there is none.
pub fn remove_recipe_id(src: &str) -> MetaResult<String> {
    remove_unchecked(src, ID_KEY)
}

/// The privileged counterpart of the reserved-key guard for whole-text updates: given
/// the stored text (`existing`, `None` for a new recipe) and the text a client wants to
/// save, make sure the client neither sets nor changes the recipe id.
///
/// * New recipe: the text must not contain an `id` key (the server assigns ids).
/// * Existing recipe without an id: the text must not add one.
/// * Existing recipe with an id: the text must carry the same id; if it carries none,
///   the id is written back into its front matter (so a client that drops the key
///   cannot reset the recipe to path-derived identity).
pub fn preserve_recipe_id(existing: Option<&str>, new_text: &str) -> MetaResult<String> {
    let old = match existing {
        Some(e) => get_recipe_id(e).ok().flatten(),
        None => None,
    };
    let new = match get_recipe_id(new_text) {
        Ok(v) => v,
        Err(MetaError::InvalidId { value }) => {
            return Err(MetaError::ReservedKey { key: format!("{ID_KEY} (value {value:?})") });
        }
        Err(e) => {
            if old.is_some() {
                return Err(e);
            }
            // unreadable metadata: refuse only if an `id` key is visibly present
            let d = Doc::new(new_text);
            if !d.fm_matches(ID_KEY).is_empty() || !d.meta_matches(ID_KEY).is_empty() {
                return Err(MetaError::ReservedKey { key: ID_KEY.into() });
            }
            return Ok(new_text.to_string());
        }
    };
    match (old, new) {
        (None, None) => Ok(new_text.to_string()),
        (Some(a), Some(b)) if a == b => Ok(new_text.to_string()),
        (Some(a), None) => match set_recipe_id(new_text, &a, false) {
            // the client turned the front matter into `>>` lines: the id still belongs in front matter
            Err(MetaError::MetaLinesOnly) => move_meta_lines_to_front_matter(new_text).and_then(|t| set_recipe_id(&t, &a, false)),
            r => r,
        },
        (Some(a), Some(b)) => Err(MetaError::IdChanged { existing: a.hyphenated().to_string(), sent: b.hyphenated().to_string() }),
        (None, Some(b)) if existing.is_some() => Err(MetaError::IdAdded { sent: b.hyphenated().to_string() }),
        (None, Some(_)) => Err(MetaError::ReservedKey { key: ID_KEY.into() }),
    }
}

/// Move every `>>` metadata line into YAML front matter (created at the top if absent),
/// so the file can carry a recipe id. List keys become flow lists; other values are
/// quoted as needed. Refuses keys that are not valid YAML keys for this editor, a key
/// on several `>>` lines, and a key already set in front matter.
pub fn move_meta_lines_to_front_matter(src: &str) -> MetaResult<String> {
    let doc = Doc::new(src);
    doc.require_valid()?;
    if doc.meta.is_empty() {
        return Ok(src.to_string());
    }
    let mut lines = vec![];
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let fm_keys: std::collections::HashSet<String> = doc.entries().iter().map(|e| norm_key(&e.key)).collect();
    for m in &doc.meta {
        validate_key(&m.key)?;
        let n = norm_key(&m.key);
        if seen.contains(&n) {
            return Err(doc.dup_error(&m.key, doc.meta_matches(&n).iter().map(|&i| doc.meta[i].line)));
        }
        if fm_keys.contains(&n) {
            return Err(MetaError::KeyInBothStyles { key: m.key.clone() });
        }
        seen.insert(n);
        let is_list = TAGS.matches(&m.key) || CATEGORIES.matches(&m.key);
        let v = if is_list { flow_from(&split_list_value(&m.value)) } else { yaml_scalar(&m.value) };
        lines.push(format!("{}: {v}", m.key));
    }
    // every `>>` line removed in one pass, as one removal after the other would
    let gone: Vec<usize> = doc.meta.iter().map(|m| m.line).collect();
    let out = apply(src, meta_line_deletions(&doc, &gone).into_iter().map(|r| (r, String::new())).collect());
    let d = Doc::new(&out);
    let eol = d.eol;
    let block: String = lines.iter().map(|l| format!("{l}{eol}")).collect();
    let edit = match &d.fm {
        Some((close, _)) => {
            let at = d.lines[*close].start;
            (at..at, block)
        }
        None => (d.bom..d.bom, format!("---{eol}{block}---{eol}")),
    };
    Ok(apply(&out, vec![edit]))
}

// ----------------------------------------------------------------------------
// Inspection helpers
// ----------------------------------------------------------------------------

/// Check that the metadata layout is one this module can edit (closed, valid front
/// matter). Individual keys may still be refused.
pub fn check(src: &str) -> MetaResult<()> {
    Doc::new(src).require_valid()
}

/// 0-based, inclusive line spans of every front matter entry and `>>` line whose key
/// matches one of `keys` (compared with [`norm_key`]). Lines count from the start of
/// the file (a BOM does not add a line). Intended for tests and diagnostics.
pub fn entry_line_spans(src: &str, keys: &[&str]) -> Vec<(usize, usize)> {
    let doc = Doc::new(src);
    let want: Vec<String> = keys.iter().map(|k| norm_key(k)).collect();
    let mut out: Vec<(usize, usize)> = doc
        .entries()
        .iter()
        .filter(|e| want.contains(&norm_key(&e.key)))
        .map(|e| (e.key_line, e.last_line))
        .collect();
    out.extend(doc.meta.iter().filter(|m| want.contains(&norm_key(&m.key))).map(|m| (m.line, m.line)));
    out
}

/// Byte offset where the recipe body starts, the way the web editor splits a file:
/// after the front matter and the blank lines that follow it, or, without front
/// matter, after the leading `>>` and blank lines. A BOM is part of the head.
pub fn body_offset(src: &str) -> usize {
    let doc = Doc::new(src);
    let mut i = match &doc.fm {
        Some((close, _)) => close + 1,
        None => 0,
    };
    let skip_meta = doc.fm.is_none();
    while i < doc.lines.len() {
        let t = doc.line_text(i);
        if t.trim().is_empty() || (skip_meta && t.starts_with(">>")) {
            i += 1;
        } else {
            break;
        }
    }
    if i < doc.lines.len() { doc.lines[i].start } else { src.len() }
}

/// The line ending the file uses (that of its first line; `\n` if it has none).
pub fn line_ending(src: &str) -> &str {
    Doc::new(src).eol
}

// ----------------------------------------------------------------------------
// Lenient reading for the index
// ----------------------------------------------------------------------------

/// One front matter value as the index reads it.
#[derive(Debug, Clone)]
pub enum ReadValue {
    /// `key:` with nothing after it
    Empty,
    /// a one-line scalar, decoded
    Scalar(String),
    /// a flow or block list
    List(Vec<String>),
    /// a nested mapping (not read)
    Mapping,
    /// a multi-line value, folded or joined
    Text(String),
    /// something this reader does not understand: the raw text after the first `:`
    Raw(String),
}

/// The front matter of `src` as the index reads it: `(byte offset where the body
/// starts, entries in file order)`. `None` when the file has no closed front matter.
/// Never fails: invalid lines are skipped or returned as [`ReadValue::Raw`].
pub fn read_front_matter(src: &str) -> Option<(usize, Vec<(String, ReadValue)>)> {
    let doc = Doc::new(src);
    let (close, entries) = doc.fm.as_ref()?;
    let body = doc.lines[*close].end;
    let out = entries
        .iter()
        .map(|e| {
            let v = match &e.kind {
                Kind::Empty(_) => ReadValue::Empty,
                Kind::Scalar { value, .. } => ReadValue::Scalar(value.clone()),
                Kind::Flow { items, .. } => ReadValue::List(items.iter().map(|i| i.value.clone()).collect()),
                Kind::Block { items, .. } => ReadValue::List(items.iter().map(|i| i.item.value.clone()).collect()),
                Kind::Nested => ReadValue::Mapping,
                Kind::Multiline(s) | Kind::BlockScalar(s) => ReadValue::Text(s.clone()),
                Kind::Unsupported(_) => ReadValue::Raw(e.raw.clone()),
            };
            (e.key.clone(), v)
        })
        .collect();
    Some((body, out))
}

/// Byte offset of the body when there is no front matter: after a BOM, if any.
pub fn bom_len(src: &str) -> usize {
    if src.starts_with('\u{feff}') { 3 } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    const U1: &str = "0b7c2f9e-3a51-4d8c-9e2f-6a1b2c3d4e5f";
    const U2: &str = "11111111-2222-4333-8444-555555555555";

    fn tags(s: &str) -> Vec<String> {
        list(s, &TAGS).unwrap()
    }

    #[test]
    fn quoting() {
        assert_eq!(yaml_scalar("#x"), "\"#x\"");
        assert_eq!(yaml_scalar("a: b"), "\"a: b\"");
        assert_eq!(yaml_scalar(" lead"), "\" lead\"");
        assert_eq!(yaml_scalar("crème brûlée"), "crème brûlée");
        assert_eq!(yaml_scalar("yes"), "\"yes\"");
        assert_eq!(yaml_scalar("4"), "4");
        assert_eq!(yaml_scalar("a\nb"), "\"a\\nb\"");
        assert_eq!(yaml_flow_item("a, b"), "\"a, b\"");
        assert_eq!(yaml_flow_item("[x"), "\"[x\"");
        assert_eq!(yaml_flow_item("plain"), "plain");
        for v in ["#x", "a: b", " x ", "it's", "\"q\"", "a\\b", "tab\there", "ünï"] {
            let q = yaml_scalar(v);
            let back = if q.starts_with('"') { parse_double(&q).unwrap().0 } else { q.clone() };
            assert_eq!(back, v);
        }
        assert_eq!(parse_single("'it''s' x").unwrap(), ("it's".to_string(), 7));
    }

    #[test]
    fn comment_is_not_part_of_value() {
        let s = "---\nid: 0b7c2f9e-3a51-4d8c-9e2f-6a1b2c3d4e5f   # keep me\n---\nStep.\n";
        assert_eq!(get(s, "id").unwrap().as_deref(), Some(U1));
        assert_eq!(get_recipe_id(s).unwrap(), Some(Uuid::parse_str(U1).unwrap()));
        let out = set_recipe_id(s, &Uuid::parse_str(U2).unwrap(), true).unwrap();
        assert_eq!(out, format!("---\nid: {U2}   # keep me\n---\nStep.\n"));
    }

    #[test]
    fn block_list_stays_block_and_hash_is_quoted() {
        let s = "---\ntitle: T\ntags:\n  - a\n  - b\n---\n\nStep.\n";
        let out = add_list_value(s, &TAGS, "#hash").unwrap();
        assert_eq!(out, "---\ntitle: T\ntags:\n  - a\n  - b\n  - \"#hash\"\n---\n\nStep.\n");
        assert_eq!(tags(&out), ["a", "b", "#hash"]);
        assert_eq!(remove_list_value(&out, &TAGS, "#HASH").unwrap(), s);
    }

    #[test]
    fn removes_from_every_key_and_style() {
        let s = "---\ntitle: Two keys\ntags: a\ntag: [b, x]\n---\n\n>> tags: b, c\n\nStep.\n";
        assert_eq!(tags(s), ["a", "b", "c", "x"]);
        let out = remove_list_value(s, &TAGS, "b").unwrap();
        assert_eq!(out, "---\ntitle: Two keys\ntags: a\ntag: [x]\n---\n\n>> tags: c\n\nStep.\n");
        let out = remove_list_value(&out, &TAGS, "c").unwrap();
        assert_eq!(out, "---\ntitle: Two keys\ntags: a\ntag: [x]\n---\n\n\nStep.\n");
        let c = "---\ncategory: Main\n---\n\n>> course: Dessert\n\nStep.\n";
        let out = remove_list_value(c, &CATEGORIES, "dessert").unwrap();
        assert_eq!(list(&out, &CATEGORIES).unwrap(), ["Main"]);
    }

    #[test]
    fn rename_everywhere_and_merge() {
        let s = "---\ntags: [a, b]\n---\n\n>> tag: b\n\nStep.\n";
        let out = rename_list_value(s, &TAGS, "B", "z").unwrap();
        assert_eq!(out, "---\ntags: [a, z]\n---\n\n\nStep.\n");
        let out = rename_list_value(s, &TAGS, "b", "a").unwrap();
        assert_eq!(tags(&out), ["a"]);
        let out = rename_list_value(s, &TAGS, "b", "B").unwrap();
        assert_eq!(out, "---\ntags: [a, B]\n---\n\n\nStep.\n");
        assert_eq!(rename_list_value(s, &TAGS, "nope", "q").unwrap(), s);
    }

    #[test]
    fn creates_front_matter_or_meta_line() {
        assert_eq!(set("Step.\n", "servings", "4").unwrap(), "---\nservings: 4\n---\nStep.\n");
        assert_eq!(add_list_value("Step.", &TAGS, "a").unwrap(), "---\ntags: [a]\n---\nStep.");
        let ml = ">> title: X\n\nStep.\n";
        assert_eq!(set(ml, "servings", "4").unwrap(), ">> title: X\n>> servings: 4\n\nStep.\n");
        assert_eq!(set_recipe_id(ml, &Uuid::parse_str(U1).unwrap(), false), Err(MetaError::MetaLinesOnly));
        let moved = move_meta_lines_to_front_matter(">> title: X\n>> tags: a, b\n\nStep.\n").unwrap();
        assert_eq!(moved, "---\ntitle: X\ntags: [a, b]\n---\n\nStep.\n");
        let bom = "\u{feff}Step.\r\n";
        assert_eq!(set(bom, "title", "T").unwrap(), "\u{feff}---\r\ntitle: T\r\n---\r\nStep.\r\n");
    }

    #[test]
    fn refusals() {
        let dup = "---\ntags: [a]\ntags: [b]\n---\nS\n";
        assert!(matches!(add_list_value(dup, &TAGS, "c"), Err(MetaError::MalformedFrontMatter { .. })));
        let normdup = "---\nprep time: 1\nprep_time: 2\n---\nS\n";
        assert!(matches!(set(normdup, "prep time", "3"), Err(MetaError::DuplicateKey { .. })));
        let unclosed = "---\ntitle: X\n\nStep.\n";
        assert!(matches!(set(unclosed, "title", "Y"), Err(MetaError::MalformedFrontMatter { .. })));
        let nested = "---\nsource:\n  name: G\n---\nS\n";
        assert!(matches!(set(nested, "source", "x"), Err(MetaError::NestedMapping { .. })));
        let multi = "---\ndescription: |\n  a\n  b\n---\nS\n";
        assert!(matches!(set(multi, "description", "x"), Err(MetaError::MultilineValue { .. })));
        assert!(matches!(set(multi, "title", "x"), Ok(_)));
        let both = "---\ntitle: A\n---\n>> title: B\nS\n";
        assert!(matches!(set(both, "title", "C"), Err(MetaError::KeyInBothStyles { .. })));
        assert_eq!(get(both, "title").unwrap().as_deref(), Some("A"));
        assert!(matches!(set("S\n", "id", U1), Err(MetaError::ReservedKey { .. })));
        assert!(matches!(remove("S\n", "ID"), Err(MetaError::ReservedKey { .. })));
        for k in ["a\nb", "---", "x: y", "", " a", "a  b", "#c", "é"] {
            assert!(matches!(set("S\n", k, "v"), Err(MetaError::InvalidKey { .. })), "{k:?}");
        }
        assert!(matches!(set(">> a: b\nS\n", "c", "x\ny"), Err(MetaError::InvalidValue { .. })));
        assert!(matches!(add_list_value(">> tags: a\nS\n", &TAGS, "x, y"), Err(MetaError::InvalidValue { .. })));
        let bad = "---\ntitle: X\ntags: [a, b\nservings: : 2\n---\nS\n";
        assert!(matches!(list(bad, &TAGS), Err(MetaError::MalformedFrontMatter { line: 3, .. })));
    }

    #[test]
    fn recipe_id_rules() {
        let u1 = Uuid::parse_str(U1).unwrap();
        let u2 = Uuid::parse_str(U2).unwrap();
        let s = "---\ntitle: T\n---\nS\n";
        let a = set_recipe_id(s, &u1, false).unwrap();
        assert_eq!(a, format!("---\ntitle: T\nid: {U1}\n---\nS\n"));
        assert_eq!(set_recipe_id(&a, &u1, false).unwrap(), a);
        assert!(matches!(set_recipe_id(&a, &u2, false), Err(MetaError::IdAlreadySet { .. })));
        assert_eq!(get_recipe_id(&set_recipe_id(&a, &u2, true).unwrap()).unwrap(), Some(u2));
        let both = format!("---\nid: {U1}\n---\n>> id: {U2}\nS\n");
        assert_eq!(get_recipe_id(&both).unwrap(), Some(u1));
        assert_eq!(set_recipe_id(&both, &u1, false).unwrap(), format!("---\nid: {U1}\n---\nS\n"));
        assert!(matches!(get_recipe_id("---\nid: nope\n---\nS\n"), Err(MetaError::InvalidId { .. })));
        assert!(matches!(parse_recipe_id("0b7c2f9e3a514d8c9e2f6a1b2c3d4e5f"), Err(MetaError::InvalidId { .. })));
        // whole-text guard
        assert!(preserve_recipe_id(None, &a).is_err());
        assert_eq!(preserve_recipe_id(Some(&a), s).unwrap(), a);
        assert!(preserve_recipe_id(Some(s), &a).is_err());
        assert!(preserve_recipe_id(Some(&a), &set_recipe_id(s, &u2, false).unwrap()).is_err());
    }

    #[test]
    fn meta_line_removal_keeps_paragraphs_apart() {
        let s = "Mix it.\n>> tags: a\nBake it.";
        assert_eq!(remove_list_value(s, &TAGS, "a").unwrap(), "Mix it.\n\nBake it.");
        let s = ">> tags: a\nMix.\n>> tag: b";
        assert_eq!(remove_list_value(s, &TAGS, "b").unwrap(), ">> tags: a\nMix.");
    }

    #[test]
    fn quoted_comma_list_and_conversion() {
        let s = "---\ntags: \"a, b\"\n---\nS\n";
        assert_eq!(tags(s), ["a", "b"]);
        assert_eq!(add_list_value(s, &TAGS, "c").unwrap(), "---\ntags: \"a, b, c\"\n---\nS\n");
        let p = "---\ntags: a, b\n---\nS\n";
        assert_eq!(add_list_value(p, &TAGS, "#x").unwrap(), "---\ntags: [a, b, \"#x\"]\n---\nS\n");
        assert_eq!(add_list_value(p, &TAGS, "c").unwrap(), "---\ntags: a, b, c\n---\nS\n");
    }

    // ----- one-pass list edits against the old one-item-at-a-time edits ------------------

    /// The old `remove_matches`: re-parse and remove the first surplus match, until none is left.
    fn ref_remove_matches(src: &str, key: &ListKey, value: &str, keep: usize) -> MetaResult<String> {
        let mut out = src.to_string();
        for _ in 0..10_000 {
            let doc = Doc::new(&out);
            let occs = list_occurrences(&doc, key)?;
            let found = find_items(&occs, value);
            let Some(&(o, k)) = found.get(keep) else { return Ok(out) };
            let edits = remove_item(&doc, &occs[o], k);
            out = apply(&out, edits);
        }
        panic!("reference did not converge")
    }

    fn ref_append_item(doc: &Doc, c: &Container, new: &str) -> MetaResult<Vec<(Range<usize>, String)>> {
        let src = doc.src;
        Ok(match c {
            Container::Flow { items, open, close } => {
                if items.is_empty() {
                    vec![(*open..*close + 1, format!("[{}]", yaml_flow_item(new)))]
                } else {
                    let r: Vec<_> = items.iter().map(|i| i.range.clone()).collect();
                    let at = r[r.len() - 1].end;
                    vec![(at..at, format!("{}{}", sep_of(&r, src), yaml_flow_item(new)))]
                }
            }
            Container::Block { items, .. } => {
                let last = items.last().expect("block lists have items");
                let l = doc.lines[last.line];
                let prefix = &src[l.start..last.item.range.start];
                let eol = doc.eol_of(last.line);
                let eol = if eol.is_empty() { doc.eol } else { eol };
                vec![(l.end..l.end, format!("{prefix}{}{eol}", encode(new, Ctx::Block, Quote::Plain)))]
            }
            Container::Comma { fm: true, value_range, parts, .. } => {
                if parts.is_empty() {
                    vec![(value_range.clone(), flow_from(&[new.to_string()]))]
                } else if comma_plain_ok(new) {
                    let r: Vec<_> = parts.iter().map(|p| p.1.clone()).collect();
                    let at = r[r.len() - 1].end;
                    vec![(at..at, format!("{}{new}", sep_of(&r, src)))]
                } else {
                    let mut vals: Vec<String> = parts.iter().map(|p| p.0.clone()).collect();
                    vals.push(new.to_string());
                    vec![(value_range.clone(), flow_from(&vals))]
                }
            }
            Container::Comma { fm: false, value_range, inner, parts, space_before, .. } => {
                check_meta_item(new)?;
                if parts.is_empty() {
                    if inner.start != value_range.start {
                        // `>> tags: []`
                        vec![(inner.clone(), new.to_string())]
                    } else {
                        let pre = if *space_before { "" } else { " " };
                        vec![(value_range.clone(), format!("{pre}{new}"))]
                    }
                } else {
                    let r: Vec<_> = parts.iter().map(|p| p.1.clone()).collect();
                    let at = r[r.len() - 1].end;
                    vec![(at..at, format!("{}{new}", sep_of(&r, src)))]
                }
            }
            Container::QuotedComma { value_range, decoded, quote } => {
                let (_, parts) = comma_parts(decoded);
                if new.contains(',') || unquote_part(new) != new {
                    let mut vals: Vec<String> = parts.iter().map(|p| p.0.clone()).collect();
                    vals.push(new.to_string());
                    vec![(value_range.clone(), flow_from(&vals))]
                } else if parts.is_empty() {
                    vec![(value_range.clone(), encode(new, Ctx::Block, *quote))]
                } else {
                    let r: Vec<_> = parts.iter().map(|p| p.1.clone()).collect();
                    let mut d = decoded.clone();
                    d.insert_str(r[r.len() - 1].end, &format!("{}{new}", sep_of(&r, decoded)));
                    vec![(value_range.clone(), encode(&d, Ctx::Block, *quote))]
                }
            }
            Container::Empty(slot) => vec![(slot.at..slot.at, slot.fill(&flow_from(&[new.to_string()])))],
        })
    }

    fn ref_add(src: &str, key: &ListKey, value: &str) -> MetaResult<String> {
        check_list_value(value)?;
        let doc = Doc::new(src);
        let occs = list_occurrences(&doc, key)?;
        if !find_items(&occs, value).is_empty() {
            return Ok(src.to_string());
        }
        let edits = match occs.first() {
            Some(o) => ref_append_item(&doc, &o.c, value)?,
            None => return add_list_value(src, key, value),
        };
        Ok(apply(src, edits))
    }

    fn ref_rename(src: &str, key: &ListKey, from: &str, to: &str) -> MetaResult<String> {
        check_list_value(to)?;
        let doc = Doc::new(src);
        let occs = list_occurrences(&doc, key)?;
        let found = find_items(&occs, from);
        let Some(&(o, k)) = found.first() else { return Ok(src.to_string()) };
        let case_only = norm_item(from) == norm_item(to);
        if !case_only && !find_items(&occs, to).is_empty() {
            return ref_remove_matches(src, key, from, 0);
        }
        let out = if occs[o].c.values()[k] == to { src.to_string() } else { apply(src, replace_item(&doc, &occs[o].c, k, to)?) };
        ref_remove_matches(&out, key, from, if case_only { 1 } else { 0 })
    }

    /// The old `set_list`, one value at a time.
    fn ref_set_list(src: &str, key: &ListKey, values: &[String]) -> MetaResult<String> {
        let current = list(src, key)?;
        let mut wanted: Vec<String> = vec![];
        for v in values {
            let v = v.trim();
            check_list_value(v)?;
            if !wanted.iter().any(|w| norm_item(w) == norm_item(v)) {
                wanted.push(v.to_string());
            }
        }
        let removed: Vec<&String> = current.iter().filter(|c| !wanted.iter().any(|w| norm_item(w) == norm_item(c))).collect();
        let added: Vec<&String> = wanted.iter().filter(|w| !current.iter().any(|c| norm_item(c) == norm_item(w))).collect();
        let respelled: Vec<(&String, &String)> = wanted
            .iter()
            .filter_map(|w| current.iter().find(|c| norm_item(c) == norm_item(w) && *c != w).map(|c| (c, w)))
            .collect();
        let mut out = src.to_string();
        if removed.len() == added.len() {
            for (r, a) in removed.iter().zip(added.iter()) {
                out = ref_rename(&out, key, r, a)?;
            }
        } else {
            for r in &removed {
                out = ref_remove_matches(&out, key, r, 0)?;
            }
            for a in &added {
                out = ref_add(&out, key, a)?;
            }
        }
        for (old, new) in respelled {
            out = ref_rename(&out, key, old, new)?;
        }
        Ok(out)
    }

    /// Documents for the comparison: the metadata fixtures plus lists in every style with
    /// duplicates, neighbours and missing final newlines.
    fn edit_corpus() -> Vec<String> {
        let mut docs = vec![];
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/metadata");
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.extension().and_then(|x| x.to_str()) == Some("cook") {
                docs.push(std::fs::read_to_string(&p).unwrap());
            }
        }
        docs.sort();
        let lists = [
            "tags: [a, b, A, c, a]",
            "tags: [a]",
            "tags: [a, a]",
            "tags: [\"a\", 'b', a , c]",
            "tags: a, b, a, c",
            "tags: a,, a ,b",
            "tags: 'a, b, A'",
            "tags: \"a, x, a\"",
            "tags:\n  - a\n  - b\n  - A\n  # note\n  - a",
            "tags:\n  - a\n  - a",
            "tags: []",
            "tags:",
            "tags: [b, c]\ntag: [a, b]",
        ];
        for l in lists {
            docs.push(format!("---\ntitle: T\n{l}\nservings: 2\n---\nMix @flour{{1%cup}}.\n"));
            docs.push(format!("---\n{l}\n---\n>> tags: a, b\n>> tags: a\nStep text.\n>> tags: A\n\n>> tag: a"));
        }
        let metas = [
            ">> tags: a\n>> tags: a\n>> tags: b, a\n",
            "Intro text.\n>> tags: a\n>> tags: A\nMore text.\n",
            "Intro text.\n>> tags: a\nMore text.\n>> tags: a, a\n\n>> tags: a",
            ">> title: T\n>> tags: a\n\n\n>> tags: a",
            ">> tags: []\nStep.\n",
            "Step one.\n\n>> tags: a\n>> tag: a\n>> tags: c\nStep two.\n>> tags: a",
        ];
        for m in metas {
            docs.push(m.to_string());
            docs.push(m.replace('\n', "\r\n"));
            docs.push(format!("---\ntitle: T\n---\n{m}"));
        }
        docs
    }

    /// `new` is `old` without some comment lines: the one difference allowed. One item at a
    /// time, emptying a block list whose last item follows a comment removed the items one
    /// by one and left the comment behind as a stray line; removing the key in one go takes
    /// the comment with it.
    fn only_stray_comments_gone(new: &str, old: &str) -> bool {
        let mut n = new.split_inclusive('\n').peekable();
        for line in old.split_inclusive('\n') {
            if n.peek() == Some(&line) {
                n.next();
            } else if !line.trim_start().starts_with('#') {
                return false;
            }
        }
        n.next().is_none()
    }

    /// The old way of [`move_meta_lines_to_front_matter`]: remove the first `>>` line, parse
    /// again, until none is left.
    fn ref_strip_meta_lines(src: &str) -> String {
        let mut out = src.to_string();
        loop {
            let d = Doc::new(&out);
            let Some(m) = d.meta.first() else { break };
            let edit = d.remove_meta_line(m.line);
            out = apply(&out, vec![edit]);
        }
        out
    }

    #[test]
    fn meta_lines_are_removed_in_one_pass_as_one_at_a_time() {
        let docs = [
            ">> title: T\n>> tags: a\nStep one.\n>> servings: 2\nStep two.\n",
            "Intro.\n>> a: 1\n>> b: 2\nMore.\n\n>> c: 3\n\n>> d: 4",
            ">> a: 1\n\n\n>> b: 2",
            "\u{feff}>> a: 1\r\nText\r\n>> b: 2\r\n>> c: 3\r\nText\r\n",
            "---\ntitle: T\n---\n>> a: 1\nText\n>> b: 2",
            "Text\n>> a: 1\n>> b: 2\n>> c: 3\nText\n>> d: 4\n",
            ">> only: one",
        ];
        for src in docs {
            let doc = Doc::new(src);
            let gone: Vec<usize> = doc.meta.iter().map(|m| m.line).collect();
            let one_pass = apply(src, meta_line_deletions(&doc, &gone).into_iter().map(|r| (r, String::new())).collect());
            assert_eq!(one_pass, ref_strip_meta_lines(src), "{src:?}");
        }
        let many: String = (0..5000).map(|i| format!(">> key{i}: value {i}\nStep {i}.\n")).collect();
        let before = parses();
        let out = move_meta_lines_to_front_matter(&many).unwrap();
        assert!(parses() - before <= 4, "{} parses", parses() - before);
        assert!(out.starts_with("---\nkey0: value 0\n"), "{:.80}", out);
        assert!(!out.contains(">>"));
    }

    #[test]
    fn emptying_a_block_list_takes_its_comment_with_it() {
        let doc = "---\ntitle: T\ntags:\n  - a\n  - b\n  # note\n  - a\nservings: 2\n---\nS\n";
        assert_eq!(set_list(doc, &TAGS, &[]).unwrap(), "---\ntitle: T\nservings: 2\n---\nS\n");
    }

    #[test]
    fn one_pass_list_edits_match_the_one_item_at_a_time_edits() {
        let values = ["a", "A", "b", "c", "x", "Dessert"];
        let mut checked = 0;
        for doc in edit_corpus() {
            for key in [&TAGS, &CATEGORIES] {
                for v in values {
                    for keep in [0, 1, 2] {
                        assert_eq!(remove_matches(&doc, key, v, keep).ok(), ref_remove_matches(&doc, key, v, keep).ok(), "remove {v} keep {keep} in {doc:?}");
                    }
                    for to in ["a", "A", "z", "Zed", "x, y", "'q'", "b"] {
                        assert_eq!(rename_list_value(&doc, key, v, to).ok(), ref_rename(&doc, key, v, to).ok(), "rename {v} → {to} in {doc:?}");
                    }
                }
                for want in [
                    vec![],
                    vec!["a"],
                    vec!["A", "b"],
                    vec!["z"],
                    vec!["z", "y"],
                    vec!["c", "b", "a"],
                    vec!["q, r", "a"],
                    vec!["B", "new one", "x"],
                    vec!["a", "b", "c", "d", "e"],
                ] {
                    let want: Vec<String> = want.into_iter().map(String::from).collect();
                    let (new, old) = (set_list(&doc, key, &want).ok(), ref_set_list(&doc, key, &want).ok());
                    if let (Some(n), Some(o)) = (&new, &old) {
                        assert!(n == o || only_stray_comments_gone(n, o), "set {want:?} in {doc:?}:\n{n:?}\n{o:?}");
                    } else {
                        assert_eq!(new, old, "set {want:?} in {doc:?}");
                    }
                    checked += 1;
                }
            }
        }
        assert!(checked > 500, "{checked}");
    }

    fn parses() -> u64 {
        crate::cooklang::work::META_PARSES.local()
    }

    #[test]
    fn ten_thousand_duplicate_tags_take_a_bounded_number_of_parses() {
        let n = 10_000;
        let flow = format!("---\ntitle: T\ntags: [{}]\n---\nStep.\n", vec!["dup"; n].join(", "));
        let mut lines = String::from("Step.\n");
        for _ in 0..n {
            lines.push_str(">> tags: dup\n");
        }
        for doc in [flow, lines] {
            let before = parses();
            let out = remove_list_value(&doc, &TAGS, "dup").unwrap();
            assert!(parses() - before <= 4, "remove took {} parses", parses() - before);
            assert!(tags(&out).is_empty());
            assert!(out.contains("Step."));

            let before = parses();
            let out = rename_list_value(&doc, &TAGS, "dup", "single").unwrap();
            assert!(parses() - before <= 4, "rename took {} parses", parses() - before);
            assert_eq!(tags(&out), vec!["single"]);

            let before = parses();
            let out = rename_list_value(&doc, &TAGS, "dup", "DUP").unwrap();
            assert!(parses() - before <= 4, "respelling took {} parses", parses() - before);
            assert_eq!(tags(&out), vec!["DUP"]);
            assert_eq!(count_list_value(&out, &TAGS, "dup").unwrap(), 1);
        }
    }

    #[test]
    fn set_list_of_thousands_of_values_takes_a_bounded_number_of_parses() {
        let old: Vec<String> = (0..4000).map(|i| format!("old{i}")).collect();
        let doc = format!("---\ntitle: T\ntags: [{}]\n---\nStep.\n", old.join(", "));
        for new in [(0..4000).map(|i| format!("new{i}")).collect::<Vec<_>>(), (0..10).map(|i| format!("new{i}")).collect(), vec![]] {
            let before = parses();
            let out = set_list(&doc, &TAGS, &new).unwrap();
            assert!(parses() - before <= 6, "set_list took {} parses", parses() - before);
            assert_eq!(tags(&out), new);
        }
    }
}
