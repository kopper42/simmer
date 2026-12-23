//! A small, forgiving HTML scanner: enough to find JSON-LD scripts and to reduce a page to
//! readable text. No DOM is built. Malformed markup degrades to more or less text, never to a
//! panic.
//!
//! Every function is linear in the input (up to the length of the short tag names it looks
//! for): pages come from addresses users give, and a hostile one must not cost minutes of a
//! core. Every walk over tags goes through one [`Scanner`], which reads tags as a browser does
//! in the two respects that decide the cost:
//!
//! * A quote mark opens a quoted value only where an attribute value starts (after `=` and
//!   optional white space); anywhere else in a tag it is an ordinary character.
//! * A tag, comment or CDATA section that never closes swallows the rest of the input:
//!   nothing after its `<` is a tag (the rest is text, or for a comment nothing). So the end
//!   of a tag is looked for at most once past the last `>`, and a page of unclosed `<` costs
//!   one pass, not one pass per `<`.

/// Count of bytes examined, in tests: [`work_counter::measure`] runs a function under a
/// budget and fails as soon as it is exceeded, so a test of linear cost fails quickly (not
/// after hours) when the cost is quadratic.
#[inline]
fn work(n: usize) {
    #[cfg(test)]
    work_counter::add(n);
    #[cfg(not(test))]
    let _ = n;
}

#[cfg(test)]
pub(crate) mod work_counter {
    use std::cell::Cell;

    thread_local! {
        static COUNT: Cell<usize> = const { Cell::new(0) };
        static LIMIT: Cell<usize> = const { Cell::new(usize::MAX) };
    }

    pub(super) fn add(n: usize) {
        let c = COUNT.get().saturating_add(n);
        COUNT.set(c);
        if c > LIMIT.get() {
            let limit = LIMIT.replace(usize::MAX);
            panic!("work budget exceeded: more than {limit} bytes examined");
        }
    }

    /// `f()` and the bytes it examined; panics once they pass `limit`.
    pub(crate) fn measure<T>(limit: usize, f: impl FnOnce() -> T) -> (T, usize) {
        COUNT.set(0);
        LIMIT.set(limit);
        let r = f();
        LIMIT.set(usize::MAX);
        (r, COUNT.get())
    }
}

/// Position of `needle` (lowercase ASCII) in `hay` at or after `from`, ignoring ASCII case.
fn find_ci(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || from >= hay.len() || hay.len() - from < needle.len() {
        return None;
    }
    let first = needle[0];
    let last_start = hay.len() - needle.len();
    let mut i = from;
    while i <= last_start {
        work(1);
        if hay[i].eq_ignore_ascii_case(&first) {
            work(needle.len());
            if hay[i..i + needle.len()].eq_ignore_ascii_case(needle) {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

/// Where the tokenizer is inside a tag (see [`tag_end`]).
#[derive(Clone, Copy, PartialEq)]
enum In {
    Name,
    BeforeAttr,
    AttrName,
    AfterAttrName,
    BeforeValue,
    Quoted(u8),
    Unquoted,
}

/// End (exclusive, after `>`) of the tag starting at `start` (`<`), read as the HTML
/// tokenizer reads it: a quote mark opens a quoted value only where an attribute value
/// starts (after `=` and optional white space), so `href = "a>b"` is one value and the `>`
/// in it does not end the tag, while a stray `'` in a name or an unquoted value
/// (`title=don't`) is an ordinary character. `<!…>`, `<?…>` and `</` not followed by a
/// letter end at the first `>`. `None` when the tag is not closed.
fn tag_end(b: &[u8], start: usize) -> Option<usize> {
    let first_gt = |from: usize| {
        let r = b.get(from..).and_then(|r| r.iter().position(|&c| c == b'>'));
        work(r.map_or(b.len().saturating_sub(from), |p| p + 1));
        r.map(|p| from + p + 1)
    };
    match (b.get(start + 1), b.get(start + 2)) {
        (Some(b'!' | b'?'), _) => return first_gt(start + 2),
        (Some(b'/'), c) if !c.is_some_and(u8::is_ascii_alphabetic) => return first_gt(start + 2),
        _ => {}
    }
    let mut i = if b.get(start + 1) == Some(&b'/') { start + 2 } else { start + 1 };
    let mut st = In::Name;
    while i < b.len() {
        let c = b[i];
        work(1);
        let ws = c.is_ascii_whitespace();
        st = match st {
            In::Quoted(q) if c == q => In::BeforeAttr,
            In::Quoted(q) => In::Quoted(q),
            _ if c == b'>' => return Some(i + 1),
            In::Name if ws || c == b'/' => In::BeforeAttr,
            In::Name => In::Name,
            In::BeforeAttr if ws || c == b'/' => In::BeforeAttr,
            In::BeforeAttr => In::AttrName,
            In::AttrName if ws => In::AfterAttrName,
            In::AttrName if c == b'/' => In::BeforeAttr,
            In::AttrName if c == b'=' => In::BeforeValue,
            In::AttrName => In::AttrName,
            In::AfterAttrName if ws => In::AfterAttrName,
            In::AfterAttrName if c == b'=' => In::BeforeValue,
            In::AfterAttrName if c == b'/' => In::BeforeAttr,
            In::AfterAttrName => In::AttrName,
            In::BeforeValue if ws => In::BeforeValue,
            In::BeforeValue if c == b'"' || c == b'\'' => In::Quoted(c),
            In::BeforeValue => In::Unquoted,
            In::Unquoted if ws => In::BeforeAttr,
            In::Unquoted => In::Unquoted,
        };
        i += 1;
    }
    None
}

/// One token of a walk over a page: a tag `<…>`, or a comment (`<!-- … -->`, also
/// `<![CDATA[ … ]]>`), which callers drop with its content.
#[derive(Clone, Copy, Debug)]
struct Token {
    start: usize,
    /// After the closing `>`; the end of the input for a comment that never closes.
    end: usize,
    comment: bool,
}

/// The one way to walk the tags of a page. It carries the browser rule: once a tag,
/// comment or closing tag is found never to close, no tag starts at or after its `<`, so
/// no later call looks for an end again. Every walk only moves forward (a caller that skips
/// an element continues after it), so a walk costs one pass over the page.
struct Scanner<'a> {
    html: &'a str,
    /// No tag starts at or after this position: the `<` of something that never closes, or
    /// the end of the input.
    dead: usize,
    /// No `]]>` at or after this position (found once, so a page of `<![CDATA[` is not
    /// searched to its end again for each).
    no_cdata_end: usize,
}

impl<'a> Scanner<'a> {
    fn new(html: &'a str) -> Self {
        Scanner { html, dead: html.len(), no_cdata_end: usize::MAX }
    }

    /// The scanner of `self.html[from..to]`, knowing what this one knows: something that
    /// never closes in the page does not close in a piece of it either.
    fn sub(&self, from: usize, to: usize) -> Scanner<'a> {
        Scanner { html: &self.html[from..to], dead: self.dead.saturating_sub(from).min(to - from), no_cdata_end: self.no_cdata_end.saturating_sub(from) }
    }

    /// The next tag or comment at or after `pos`. A lone `<` in text (not followed by a
    /// letter, `/`, `!` or `?`) is text. `None` at the end, and from the first tag that never
    /// closes on.
    fn next(&mut self, mut pos: usize) -> Option<Token> {
        let b = self.html.as_bytes();
        while pos < self.dead {
            let Some(off) = b[pos..self.dead].iter().position(|&c| c == b'<') else {
                work(self.dead - pos);
                return None;
            };
            work(off + 1);
            let start = pos + off;
            if b[start..].starts_with(b"<!--") {
                // `<!-->` and `<!--->` are whole (empty) comments, as in a browser
                return Some(self.closed_by(start, b"-->", start + 2));
            }
            if b[start..].starts_with(b"<![CDATA[") {
                return Some(self.cdata(start));
            }
            let next = b.get(start + 1).copied().unwrap_or(b' ');
            if !(next.is_ascii_alphabetic() || next == b'/' || next == b'!' || next == b'?') {
                pos = start + 1;
                continue;
            }
            match tag_end(b, start) {
                Some(end) => return Some(Token { start, end, comment: false }),
                None => {
                    self.dead = start;
                    return None;
                }
            }
        }
        None
    }

    /// The comment starting at `start`, ended by `close` found at or after `from`; never
    /// closed: it runs to the end of the input and no tag follows.
    fn closed_by(&mut self, start: usize, close: &[u8], from: usize) -> Token {
        let b = self.html.as_bytes();
        match find_ci(b, close, from) {
            Some(e) => Token { start, end: e + close.len(), comment: true },
            None => {
                self.dead = start;
                Token { start, end: b.len(), comment: true }
            }
        }
    }

    /// The CDATA section starting at `start`, dropped like a comment: it ends at `]]>` (as
    /// in SVG), or where there is none at the first `>` (as a browser reads it in HTML).
    /// Neither: it runs to the end of the input and no tag follows.
    fn cdata(&mut self, start: usize) -> Token {
        let b = self.html.as_bytes();
        let from = start + 9;
        if from < self.no_cdata_end {
            match find_ci(b, b"]]>", from) {
                Some(e) => return Token { start, end: e + 3, comment: true },
                None => self.no_cdata_end = from,
            }
        }
        match tag_end(b, start) {
            Some(end) => Token { start, end, comment: true },
            None => {
                self.dead = start;
                Token { start, end: b.len(), comment: true }
            }
        }
    }

    /// The text of the tag `t`.
    fn tag(&self, t: Token) -> &'a str {
        &self.html[t.start..t.end]
    }

    /// Where an element whose content is text, not markup, ends when its opening tag ends at
    /// `from`: `(content_end, element_end)` at the first `</name`, whatever the text looks
    /// like. None: the end of the input. A closing tag that never closes swallows the rest.
    fn raw_end(&mut self, name: &str, from: usize) -> (usize, usize) {
        let b = self.html.as_bytes();
        let close = format!("</{name}");
        match find_ci(b, close.as_bytes(), from) {
            Some(c) if c < self.dead => match tag_end(b, c) {
                Some(e) => (c, e),
                None => {
                    self.dead = c;
                    (c, b.len())
                }
            },
            _ => (b.len(), b.len()),
        }
    }

    /// Where the element `name` whose opening tag ends at `open_end` ends: `(content_end,
    /// element_end)`. Nested elements of the same name are counted; the content of raw-text
    /// elements (`RAW_TEXT`) is not read as markup. Never closed: the end of the input.
    fn element_end(&mut self, name: &str, open_end: usize) -> (usize, usize) {
        let len = self.html.len();
        if RAW_TEXT.contains(&name) {
            return self.raw_end(name, open_end);
        }
        let mut depth = 1usize;
        let mut pos = open_end;
        while let Some(t) = self.next(pos) {
            pos = t.end;
            if t.comment {
                continue;
            }
            let tag = self.tag(t);
            let (n, closing) = tag_name(tag);
            if !closing && RAW_TEXT.contains(&n.as_str()) {
                pos = self.raw_end(&n, t.end).1;
                continue;
            }
            if n != name {
                continue;
            }
            if closing {
                depth -= 1;
                if depth == 0 {
                    return (t.start, t.end);
                }
            } else if !tag.ends_with("/>") {
                depth += 1;
            }
        }
        (len, len)
    }
}

/// Lowercase tag name of the tag text `<name ...>` / `</name>` and whether it is a closing tag.
fn tag_name(tag: &str) -> (String, bool) {
    let inner = tag.trim_start_matches('<');
    let (closing, inner) = match inner.strip_prefix('/') {
        Some(r) => (true, r),
        None => (false, inner),
    };
    let name: String = inner.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == ':').collect();
    work(name.len() + 2);
    (name.to_ascii_lowercase(), closing)
}

/// Value of attribute `name` (lowercase) in the tag text `<tag a="b" c=d e>`.
pub fn attr(tag: &str, name: &str) -> Option<String> {
    work(tag.len());
    let b = tag.as_bytes();
    // skip `<` and the tag name
    let mut i = 1;
    while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'>' && b[i] != b'/' {
        i += 1;
    }
    loop {
        while i < b.len() && (b[i].is_ascii_whitespace() || b[i] == b'/') {
            i += 1;
        }
        if i >= b.len() || b[i] == b'>' {
            return None;
        }
        let ns = i;
        while i < b.len() && !b[i].is_ascii_whitespace() && !matches!(b[i], b'=' | b'>' | b'/') {
            i += 1;
        }
        let an = tag[ns..i].to_ascii_lowercase();
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut value = String::new();
        if i < b.len() && b[i] == b'=' {
            i += 1;
            while i < b.len() && b[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < b.len() && (b[i] == b'"' || b[i] == b'\'') {
                let q = b[i];
                let vs = i + 1;
                i = vs;
                while i < b.len() && b[i] != q {
                    i += 1;
                }
                value = tag[vs..i.min(tag.len())].to_string();
                i += 1;
            } else {
                let vs = i;
                while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'>' {
                    i += 1;
                }
                value = tag[vs..i].to_string();
            }
        }
        if an == name {
            return Some(decode_entities(&value));
        }
    }
}

/// Elements whose content is text, not markup, for [`ld_json_scripts`] and [`page_title`]:
/// a `<script` or `<title` written inside them is not an element.
const TEXT_ONLY: &[&str] = &["script", "style", "textarea", "title", "xmp"];

/// The contents of every `<script type="application/ld+json">` element, in page order.
pub fn ld_json_scripts(html: &str) -> Vec<String> {
    let mut sc = Scanner::new(html);
    let mut out = vec![];
    let mut pos = 0;
    while let Some(t) = sc.next(pos) {
        pos = t.end;
        if t.comment {
            continue;
        }
        let tag = sc.tag(t);
        let (name, closing) = tag_name(tag);
        if closing || !TEXT_ONLY.contains(&name.as_str()) {
            continue;
        }
        let (close, end) = sc.raw_end(&name, t.end);
        let is_ld = name == "script" && attr(tag, "type").is_some_and(|t| t.trim().to_ascii_lowercase().starts_with("application/ld+json"));
        if is_ld {
            out.push(html[t.end..close].to_string());
        }
        pos = end;
    }
    out
}

/// The page's `<title>` text, if any.
pub fn page_title(html: &str) -> Option<String> {
    let mut sc = Scanner::new(html);
    let mut pos = 0;
    while let Some(t) = sc.next(pos) {
        pos = t.end;
        if t.comment {
            continue;
        }
        let (name, closing) = tag_name(sc.tag(t));
        if closing || !TEXT_ONLY.contains(&name.as_str()) {
            continue;
        }
        if name == "title" {
            let close = find_ci(html.as_bytes(), b"</title", t.end)?;
            let t = super::one_line(&decode_entities(&html[t.end..close]));
            return (!t.is_empty()).then_some(t);
        }
        pos = sc.raw_end(&name, t.end).1;
    }
    None
}

/// Elements whose whole content is dropped from the readable text.
const SKIP: &[&str] = &["script", "style", "noscript", "svg", "iframe", "template", "nav", "footer", "form", "button", "select", "head", "object", "canvas"];
/// Elements that start a new line.
const BLOCK: &[&str] = &[
    "p", "div", "br", "tr", "h1", "h2", "h3", "h4", "h5", "h6", "section", "article", "ul", "ol", "table", "dd", "dt", "dl", "blockquote", "pre", "hr",
    "header", "aside", "main", "figure", "figcaption", "td", "th",
];

/// Reduce HTML (a page or a fragment) to readable text: scripts, styles, navigation, forms
/// and comments are dropped, block elements become line breaks, list items get "- ",
/// entities are decoded, whitespace is collapsed (no blank lines). At most
/// `max_chars` characters, cut at a line end where possible. A tag that never closes and
/// everything after it are text.
pub fn html_to_text(html: &str, max_chars: usize) -> String {
    let mut sc = Scanner::new(html);
    let mut raw = String::new();
    let mut pos = 0;
    let mut text_start = 0;
    while let Some(t) = sc.next(pos) {
        raw.push_str(&decode_entities(&html[text_start..t.start]));
        pos = t.end;
        text_start = t.end;
        if t.comment {
            continue;
        }
        let tag = sc.tag(t);
        let (name, closing) = tag_name(tag);
        if !closing && SKIP.contains(&name.as_str()) && !tag.ends_with("/>") {
            // the first closing tag of the name ends it (nesting is not counted)
            pos = sc.raw_end(&name, t.end).1;
            text_start = pos;
            raw.push('\n');
            continue;
        }
        if name == "li" && !closing {
            raw.push_str("\n- ");
        } else if BLOCK.contains(&name.as_str()) || name == "li" {
            raw.push('\n');
        } else {
            raw.push(' ');
        }
    }
    if text_start < html.len() {
        raw.push_str(&decode_entities(&html[text_start..]));
    }
    // collapse whitespace: lines trimmed, runs of spaces folded, no blank lines
    let mut out = String::new();
    for line in raw.lines() {
        let l = super::one_line(line);
        if l.is_empty() || l == "-" {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&l);
    }
    if out.chars().count() > max_chars {
        let cut: String = out.chars().take(max_chars).collect();
        out = match cut.rfind('\n') {
            Some(p) if p > cut.len() / 2 => cut[..p].to_string(),
            _ => cut,
        };
    }
    out
}

/// Text of a JSON-LD string value: entities decoded, and HTML markup reduced to text when
/// the value carries any (some sites put `<p>`/`<br>` or `&lt;p&gt;` in their data).
pub fn value_text(s: &str) -> String {
    let d = decode_entities(s);
    if d.contains('<') && d.contains('>') {
        html_to_text(&d, usize::MAX)
    } else {
        d.trim().to_string()
    }
}

/// Recipe-card plugins that write a "Notes" section only into the page's HTML (schema.org
/// has no notes field): the class of the notes element, and classes of elements inside it
/// that are the section's heading, not a note. The first element in the page with any of
/// these classes (a whole class token) is the notes section. Add a plugin by adding a row.
const NOTE_CARDS: &[(&str, &[&str])] = &[
    // Tasty Recipes: <div class="tasty-recipes-notes"><h3>Notes</h3>(<div class="tasty-recipes-notes-body">)<p>…
    ("tasty-recipes-notes", &["tasty-recipes-notes-title"]),
    // WP Recipe Maker: <div class="wprm-recipe-notes-container"><h3 class="wprm-recipe-header
    // wprm-recipe-notes-header">Notes</h3><div class="wprm-recipe-notes"><span style="display: block;">…
    ("wprm-recipe-notes-container", &["wprm-recipe-header", "wprm-recipe-notes-header"]),
    ("wprm-recipe-notes", &["wprm-recipe-header", "wprm-recipe-notes-header"]),
    // Mediavine Create: <div class="mv-create-notes"><h2 class="mv-create-notes-title">Notes</h2>
    // <div class="mv-create-notes-content"><p>…
    ("mv-create-notes", &["mv-create-notes-title"]),
];
/// Most notes taken from a page.
const MAX_NOTES: usize = 30;
/// Most characters of one note (longer ones are cut with "…").
const MAX_NOTE_CHARS: usize = 1_000;
/// Most characters of all notes together; the note that would pass it is not taken.
const MAX_NOTES_CHARS: usize = 6_000;
/// Elements whose content is never note text (raw text, media, controls).
const NOTE_SKIP: &[&str] = &["script", "style", "noscript", "svg", "iframe", "template", "button", "form", "select", "object", "canvas", "textarea"];
/// Elements whose content is text, not markup: the first closing tag ends them.
const RAW_TEXT: &[&str] = &["script", "style", "textarea", "noscript", "template"];
/// Headings: the section's own title, dropped with their content.
const HEADINGS: &[&str] = &["h1", "h2", "h3", "h4", "h5", "h6"];
/// Formatting elements: no break and no space, so "<strong>To Use:</strong> Swap" stays one note.
const INLINE: &[&str] = &["a", "strong", "b", "em", "i", "u", "s", "span", "small", "sup", "sub", "mark", "abbr", "code", "del", "ins", "cite", "q", "font", "time", "img"];
/// A line that is only the section's name (some cards write it in a paragraph, not a heading).
const NOTE_TITLES: &[&str] = &["notes", "note", "recipe notes", "recipe note", "tips", "recipe tips", "notes and tips", "notes & tips"];

/// Whether the opening tag text `tag` has one of `classes` as a whole class token.
fn has_class(tag: &str, classes: &[&str]) -> bool {
    attr(tag, "class").is_some_and(|c| c.split_ascii_whitespace().any(|t| classes.iter().any(|k| t.eq_ignore_ascii_case(k))))
}

/// The notes of the page's recipe card (Tasty Recipes, WP Recipe Maker, Mediavine Create;
/// see `NOTE_CARDS`), one plain one-line text per paragraph, list item or line, in page
/// order. The section's heading is dropped, a note's bold lead-in is kept as text. Empty
/// when the page has no such section. Bounded: at most `MAX_NOTES` notes of at most
/// `MAX_NOTE_CHARS` characters, `MAX_NOTES_CHARS` in all.
pub fn recipe_card_notes(html: &str) -> Vec<String> {
    let mut sc = Scanner::new(html);
    let mut pos = 0;
    while let Some(t) = sc.next(pos) {
        pos = t.end;
        if t.comment {
            continue;
        }
        let tag = sc.tag(t);
        let (name, closing) = tag_name(tag);
        if closing || name.is_empty() {
            continue;
        }
        if NOTE_SKIP.contains(&name.as_str()) && !tag.ends_with("/>") {
            pos = sc.element_end(&name, t.end).1;
            continue;
        }
        let Some(classes) = attr(tag, "class") else { continue };
        let Some((_, headers)) = NOTE_CARDS.iter().find(|(class, _)| classes.split_ascii_whitespace().any(|t| t.eq_ignore_ascii_case(class))) else { continue };
        if tag.ends_with("/>") {
            continue;
        }
        let (content_end, _) = sc.element_end(&name, t.end);
        return note_lines(sc.sub(t.end, content_end), headers);
    }
    vec![]
}

/// The notes in the content of a notes section (all of `sc`'s input): block elements,
/// `<br>` and list items separate notes; headings, elements with a `headers` class and
/// raw-text elements are dropped with their content, comments without a trace.
fn note_lines(mut sc: Scanner<'_>, headers: &[&str]) -> Vec<String> {
    let html = sc.html;
    let mut notes: Vec<String> = vec![];
    let mut total = 0usize;
    let mut line = String::new();
    // false once a cap is reached
    let mut push = |line: &mut String, notes: &mut Vec<String>| -> bool {
        let t = super::one_line(&std::mem::take(line));
        let bare = t.trim_end_matches(':').trim().to_lowercase();
        if t.is_empty() || !t.chars().any(char::is_alphanumeric) || NOTE_TITLES.contains(&bare.as_str()) {
            return true;
        }
        let t = super::cap_chars(&t, MAX_NOTE_CHARS);
        let n = t.chars().count();
        if notes.len() >= MAX_NOTES || total + n > MAX_NOTES_CHARS {
            return false;
        }
        total += n;
        notes.push(t);
        true
    };
    let mut pos = 0;
    let mut text_start = 0;
    while let Some(t) = sc.next(pos) {
        line.push_str(&decode_entities(&html[text_start..t.start]));
        pos = t.end;
        text_start = t.end;
        if t.comment {
            continue;
        }
        let tag = sc.tag(t);
        let (name, closing) = tag_name(tag);
        if !closing && !tag.ends_with("/>") && (NOTE_SKIP.contains(&name.as_str()) || HEADINGS.contains(&name.as_str()) || has_class(tag, headers)) {
            pos = sc.element_end(&name, t.end).1;
            text_start = pos;
            if !HEADINGS.contains(&name.as_str()) && INLINE.contains(&name.as_str()) {
                continue;
            }
            if !push(&mut line, &mut notes) {
                return notes;
            }
            continue;
        }
        let block_span = name == "span" && !closing && attr(tag, "style").is_some_and(|st| st.to_ascii_lowercase().replace(' ', "").contains("display:block"));
        if INLINE.contains(&name.as_str()) && !block_span {
            continue;
        }
        if !INLINE.contains(&name.as_str()) && !BLOCK.contains(&name.as_str()) && name != "li" {
            // an element of no known kind: a space keeps words apart
            line.push(' ');
            continue;
        }
        if !push(&mut line, &mut notes) {
            return notes;
        }
    }
    if text_start < html.len() {
        line.push_str(&decode_entities(&html[text_start..]));
    }
    push(&mut line, &mut notes);
    notes
}

/// Decode HTML character references: numeric (`&#38;`, `&#x26;`) and the named ones that
/// occur in recipe pages. Unknown names are kept as written. A reference ends with a `;`
/// within 12 bytes of its `&`; no further is looked, so the cost is linear.
pub fn decode_entities(s: &str) -> String {
    let b = s.as_bytes();
    let amp = |from: usize| {
        let r = b[from..].iter().position(|&c| c == b'&');
        work(r.map_or(b.len() - from, |p| p + 1));
        r.map(|p| from + p)
    };
    let Some(mut p) = amp(0) else {
        return s.to_string();
    };
    let mut out = String::with_capacity(s.len());
    let mut done = 0;
    loop {
        out.push_str(&s[done..p]);
        // the `;` within the next 12 bytes; `;` is ASCII, so both slices below end on a
        // character boundary whatever the window cuts
        let window = &b[p + 1..(p + 13).min(b.len())];
        work(window.len());
        let decoded = window.iter().position(|&c| c == b';').and_then(|k| {
            let name = &s[p + 1..p + 1 + k];
            let ch = if let Some(num) = name.strip_prefix('#') {
                let n = match num.strip_prefix(['x', 'X']) {
                    Some(h) => u32::from_str_radix(h, 16).ok(),
                    None => num.parse::<u32>().ok(),
                };
                n.and_then(char::from_u32).filter(|c| *c != '\0').map(|c| c.to_string())
            } else {
                named_entity(name).map(str::to_string)
            };
            ch.map(|c| (c, k + 2))
        });
        done = match decoded {
            Some((c, len)) => {
                out.push_str(&c);
                p + len
            }
            None => {
                out.push('&');
                p + 1
            }
        };
        match amp(done) {
            Some(n) => p = n,
            None => break,
        }
    }
    out.push_str(&s[done..]);
    out
}

fn named_entity(name: &str) -> Option<&'static str> {
    Some(match name {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        "nbsp" => " ",
        "ndash" => "–",
        "mdash" => "—",
        "hellip" => "…",
        "lsquo" => "‘",
        "rsquo" => "’",
        "ldquo" => "“",
        "rdquo" => "”",
        "laquo" => "«",
        "raquo" => "»",
        "deg" => "°",
        "prime" => "′",
        "Prime" => "″",
        "frac12" => "½",
        "frac14" => "¼",
        "frac34" => "¾",
        "frac13" => "⅓",
        "frac23" => "⅔",
        "frac18" => "⅛",
        "times" => "×",
        "middot" => "·",
        "bull" => "•",
        "copy" => "©",
        "reg" => "®",
        "trade" => "™",
        "eacute" => "é",
        "egrave" => "è",
        "ecirc" => "ê",
        "euml" => "ë",
        "aacute" => "á",
        "agrave" => "à",
        "acirc" => "â",
        "auml" => "ä",
        "aring" => "å",
        "iacute" => "í",
        "icirc" => "î",
        "iuml" => "ï",
        "oacute" => "ó",
        "ocirc" => "ô",
        "ouml" => "ö",
        "oslash" => "ø",
        "uacute" => "ú",
        "ugrave" => "ù",
        "ucirc" => "û",
        "uuml" => "ü",
        "ccedil" => "ç",
        "ntilde" => "ñ",
        "szlig" => "ß",
        "Auml" => "Ä",
        "Ouml" => "Ö",
        "Uuml" => "Ü",
        "Eacute" => "É",
        "aelig" => "æ",
        "AElig" => "Æ",
        "oelig" => "œ",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_ld_json_scripts_in_any_case_and_quoting() {
        let html = r#"<html><head><SCRIPT type='application/ld+json'>{"a":1}</SCRIPT>
            <script>var x = "<script type=\"application/ld+json\">";</script>
            <script data-x=">" type="application/ld+json; charset=utf-8">[{"b":2}]</script>
            <script type="text/javascript">{"c":3}</script></head></html>"#;
        let s = ld_json_scripts(html);
        assert_eq!(s, vec![r#"{"a":1}"#.to_string(), r#"[{"b":2}]"#.to_string()]);
        assert!(ld_json_scripts("<script type=application/ld+json>{}").len() == 1, "unclosed script still yields its text");
    }

    #[test]
    fn readable_text_drops_scripts_navigation_and_keeps_lists() {
        let html = "<html><head><title>T &amp; U</title><style>p{}</style></head><body><nav><a>Home</a> <a>Recipes</a></nav>\
            <h1>Pancakes</h1><!-- comment --><p>Fluffy&nbsp;and   light.</p><ul><li>2 cups flour</li><li>1 egg</li></ul>\
            <script>alert(1)</script><footer>(c) site</footer><p>Mix &lt;well&gt;.</p></body></html>";
        let t = html_to_text(html, 10_000);
        assert_eq!(t, "Pancakes\nFluffy and light.\n- 2 cups flour\n- 1 egg\nMix <well>.");
        assert_eq!(page_title(html).as_deref(), Some("T & U"));
        let long = html_to_text(&"<p>line of text</p>".repeat(100), 50);
        assert!(long.chars().count() <= 50 && long.ends_with("text"), "{long}");
        assert_eq!(html_to_text("a < b and c<d", 100), "a < b and c<d");
    }

    #[test]
    fn entities() {
        assert_eq!(decode_entities("a 30cm / 12&Prime; pan"), "a 30cm / 12″ pan");
        assert_eq!(decode_entities("Mac &amp; cheese &#8211; &#x2013; &frac12; cup &bogus; & more"), "Mac & cheese – – ½ cup &bogus; & more");
        assert_eq!(value_text("&lt;p&gt;Stir.&lt;/p&gt;&lt;p&gt;Serve.&lt;/p&gt;"), "Stir.\nServe.");
        assert_eq!(attr(r#"<a href="x" TYPE = 'application/ld+json' >"#, "type").as_deref(), Some("application/ld+json"));
        assert_eq!(attr("<a b>", "b").as_deref(), Some(""));
        assert_eq!(attr("<a b>", "c"), None);
    }

    /// The Tasty Recipes card of https://kaynutrition.com/lentil-tofu-curry/ as served.
    const TASTY: &str = r#"<div class="tasty-recipes-instructions"><ol><li>Serve.</li></ol></div>
	<div class="tasty-recipes-notes">
		<h3>Notes</h3>
		<p><strong>To Use Brown or Green Lentils:</strong> Swap the red lentils for 1 cup of brown or green lentils and increase the cooking time to 20-25 minutes.</p>
<p><strong>To Use Onion Powder:</strong> Swap the onion for 1 teaspoon of onion powder and add it in step #3.</p>
<p><strong>To Use Garlic Powder:</strong> Swap the garlic cloves for 2 teaspoons of garlic powder and add it in step #4.</p>
<p><strong>To Use Ground Ginger:</strong> Swap the fresh ginger root for 1 teaspoon of ground ginger and add it in step #4.</p>
	</div>
	<div class="tasty-recipes-nutrition"><h3>Nutrition</h3><ul><li>Calories: 593</li></ul></div>"#;

    #[test]
    fn tasty_recipes_notes() {
        let n = recipe_card_notes(TASTY);
        assert_eq!(n.len(), 4, "{n:?}");
        assert_eq!(n[0], "To Use Brown or Green Lentils: Swap the red lentils for 1 cup of brown or green lentils and increase the cooking time to 20-25 minutes.");
        assert_eq!(n[1], "To Use Onion Powder: Swap the onion for 1 teaspoon of onion powder and add it in step #3.");
        assert!(n.iter().all(|t| !t.contains("Notes") && !t.contains("Calories")), "{n:?}");
        // the newer body wrapper, nested divs inside the section
        let html = r#"<div class="tasty-recipes-notes"><h3 class="tasty-recipes-notes-title">Notes</h3><div class="tasty-recipes-notes-body"><div><p>Keeps 3 days.</p></div><p>Freezes well.</p></div></div><div class="x"><p>Not a note.</p></div>"#;
        assert_eq!(recipe_card_notes(html), vec!["Keeps 3 days.", "Freezes well."]);
    }

    #[test]
    fn wp_recipe_maker_notes() {
        // as recipetineats.com and loveandlemons.com serve it: block spans, spacers, unquoted classes
        let html = r#"<style>.wprm-recipe-notes-container p { margin: 0 }</style><script>var s = '<div class="wprm-recipe-notes">no</div>';</script>
<div id="recipe-1-notes" class="wprm-recipe-notes-container wprm-block-text-normal"><h3 class="wprm-recipe-header wprm-recipe-notes-header wprm-block-text-normal" style=""><i class="fas fa-pencil"></i> Recipe Notes:</h3><div
class=wprm-recipe-notes><span style="display: block;"><strong>1. Chicken &ndash; </strong>Best cut for this dish.</span><div class="wprm-spacer"></div>
<span style="display: block;">*Tahini brands I prefer are: <a
href=https://example.com/ >Cedar&rsquo;s</a>, and <a href="https://example.com/s">Soom</a></span></div></div><p>After the card.</p>"#;
        assert_eq!(recipe_card_notes(html), vec!["1. Chicken – Best cut for this dish.", "*Tahini brands I prefer are: Cedar’s, and Soom"]);
        // the inner element alone, and a header outside a heading tag
        let html = r#"<div class="wprm-recipe-notes"><div class="wprm-recipe-header">Notes</div><p>Use ripe ones.</p></div>"#;
        assert_eq!(recipe_card_notes(html), vec!["Use ripe ones."]);
    }

    #[test]
    fn mediavine_create_notes() {
        let html = r#"<div class="mv-create-notes mv-create-notes-slot-v2"><h2 class="mv-create-notes-title mv-create-title-secondary">Notes</h2><div class="mv-create-notes-content"><p>Use day-old rice.</p><ul><li>Swap peas for corn.</li><li>Add <em>an egg</em>.</li></ul></div></div>"#;
        assert_eq!(recipe_card_notes(html), vec!["Use day-old rice.", "Swap peas for corn.", "Add an egg."]);
    }

    #[test]
    fn notes_need_a_whole_class_and_a_section() {
        assert!(recipe_card_notes("<p>No card here.</p>").is_empty());
        assert!(recipe_card_notes("").is_empty());
        // other classes that only share a prefix, and a mention in text, are not the section
        let html = r#"<div class="tasty-recipes-notes-extra"><p>x</p></div><div class="my-wprm-recipe-notes"><p>y</p></div><p>class="mv-create-notes"</p><div class="wprm-recipe-ingredient-notes">z</div>"#;
        assert!(recipe_card_notes(html).is_empty(), "{:?}", recipe_card_notes(html));
        // a paragraph that is only the section's name, <br> lines, entities
        let html = r#"<div class="mv-create-notes"><p><strong>Notes:</strong></p><p>One.<br>Two &amp; three.<br/><br></p></div>"#;
        assert_eq!(recipe_card_notes(html), vec!["One.", "Two & three."]);
    }

    #[test]
    fn malformed_notes_never_panic_and_are_bounded() {
        // never closed: the rest of the input is the section
        assert_eq!(recipe_card_notes(r#"<div class="tasty-recipes-notes"><p>Open <b>ended"#), vec!["Open ended"]);
        for bad in [r#"<div class="tasty-recipes-notes""#, r#"<div class='tasty-recipes-notes'><"#, "<div class=tasty-recipes-notes><p>a < b</p><!-- open", r#"<div class="wprm-recipe-notes"><script>"#, "<<<>>></div></div>", "<div class=\"mv-create-notes\">é<p>ü</p>"] {
            let _ = recipe_card_notes(bad);
        }
        assert_eq!(recipe_card_notes("<div class=tasty-recipes-notes><p>a < b</p>"), vec!["a < b"]);
        // caps: count, length of one note, length of all
        let many = format!(r#"<div class="tasty-recipes-notes">{}</div>"#, "<p>A note.</p>".repeat(500));
        assert_eq!(recipe_card_notes(&many).len(), MAX_NOTES);
        let long = format!(r#"<div class="tasty-recipes-notes"><p>{}</p></div>"#, "word ".repeat(2_000));
        let n = recipe_card_notes(&long);
        assert_eq!(n.len(), 1);
        assert_eq!(n[0].chars().count(), MAX_NOTE_CHARS);
        let big = format!(r#"<div class="tasty-recipes-notes">{}</div>"#, format!("<li>{}</li>", "x".repeat(900)).repeat(20));
        let n = recipe_card_notes(&big);
        assert!(n.iter().map(|t| t.chars().count()).sum::<usize>() <= MAX_NOTES_CHARS && n.len() == MAX_NOTES_CHARS / 900, "{}", n.len());
    }

    /// Pages of about a megabyte made of one piece repeated: the worst cases of a scanner that
    /// looks for the end of a tag, a comment, an element or an entity from every start.
    fn hostile_pages() -> Vec<(String, String)> {
        const MB: usize = 1 << 20;
        let rep = |p: &str| p.repeat(MB / p.len());
        let mut pages = vec![];
        for piece in ["<", "<a ", "<a", "&", "<a '", "<a \"", "<a b=\"", "<a b='>", "<a b=\"x>", "<!--", "<![CDATA[", "<script>", "<script", "<div", "<div>", "</", "</a", "</a \"", "<!", "<?", "= \"'<>&", "<title>", "<h3>", "<svg>", "<nav>", "<noscript>", "<span style=\"display:block\">", "&#", "&amp", "&#x26;"] {
            pages.push((format!("{piece:?} repeated"), rep(piece)));
            // inside a recipe card's notes, and after a JSON-LD script, so every walker reaches it
            pages.push((format!("notes then {piece:?}"), format!("<div class=\"tasty-recipes-notes\"><p>A note.</p>{}", rep(piece))));
            pages.push((format!("{piece:?} with a closed tag"), rep(&format!("{piece}<p>x</p>"))));
        }
        // the review's case: a JSON-LD string of one `>` and many `<a` (read by value_text)
        pages.push(("JSON-LD of <a".into(), format!(r#"<script type="application/ld+json">{{"@type":"Recipe","name":"x","recipeIngredient":[">{}"]}}</script>"#, rep("<a"))));
        pages.push(("JSON-LD of &".into(), format!(r#"<script type="application/ld+json">{{"@type":"Recipe","name":"x","recipeIngredient":["{}"]}}</script>"#, rep("&"))));
        pages.push(("nested headings in notes".into(), format!("<div class=\"mv-create-notes\">{}", rep("<h3><div><script></script>"))));
        pages
    }

    /// Bytes examined per byte of page, at most.
    const PER_BYTE: usize = 48;

    #[test]
    fn every_walker_is_linear_on_hostile_pages() {
        for (what, page) in hostile_pages() {
            let budget = PER_BYTE * page.len() + 4096;
            let runs: [(&str, &dyn Fn()); 5] = [
                ("html_to_text", &|| drop(html_to_text(&page, 50_000))),
                ("page_title", &|| drop(page_title(&page))),
                ("ld_json_scripts", &|| drop(ld_json_scripts(&page))),
                ("recipe_card_notes", &|| drop(recipe_card_notes(&page))),
                ("find_recipe", &|| drop(super::super::jsonld::find_recipe(&page))),
            ];
            for (name, run) in runs {
                let ((), n) = work_counter::measure(budget, run);
                assert!(n <= budget, "{name} on {what}: {n} bytes examined for {} bytes", page.len());
            }
        }
    }

    #[test]
    fn decode_entities_is_linear() {
        const MB: usize = 1 << 20;
        for piece in ["&", "&#", "&#x", "&a", "&amp", "&aaaaaaaaaaa", "&aaaaaaaaaaaa;", "&€", "&aaaaaaaaaa€", "x&amp;", "&;"] {
            let s = piece.repeat(MB / piece.len());
            let budget = 16 * s.len() + 64;
            let (_, n) = work_counter::measure(budget, || decode_entities(&s));
            assert!(n <= budget, "{piece:?}: {n} bytes examined for {}", s.len());
        }
        // one `&` at the front and a `;` only at the end
        let s = format!("&{};", "a".repeat(MB));
        let (d, n) = work_counter::measure(4 * s.len(), || decode_entities(&s));
        assert_eq!(d, s);
        assert!(n <= 4 * s.len());
    }

    #[test]
    fn entities_at_the_edge_of_the_window() {
        // `;` at most 12 bytes after `&` (11 bytes of name); a 3-byte character across the edge
        let ten = "a".repeat(10);
        for s in [
            format!("&{ten}€;"),
            format!("&{ten}€"),
            format!("&{ten}a€;"),
            format!("&{ten}é;"),
            format!("&{ten}aé"),
            "&€€€€;".to_string(),
            "&€€€€".to_string(),
            "&é".to_string(),
            "€&".to_string(),
            "&".to_string(),
            format!("&#{};", "9".repeat(10)),
        ] {
            assert_eq!(decode_entities(&s), s, "{s:?}");
        }
        // 11 bytes of name and a `;`: looked at, not an entity, kept
        assert_eq!(decode_entities("&aaaaaaaaaaa;"), "&aaaaaaaaaaa;");
        assert_eq!(decode_entities("&#x0001F600;€"), "😀€");
        assert_eq!(decode_entities("€&amp;€&frac12;&#38;"), "€&€½&");
        assert_eq!(decode_entities("&&amp;&;&#0;&#xZZ;"), "&&&;&#0;&#xZZ;");
    }

    #[test]
    fn quotes_open_only_where_a_value_starts() {
        // white space around `=`: the `>` inside the quoted value does not end the tag
        let html = r#"<p>A<a href = "a>b">B</a><meta content = 'x > y'>C</p>"#;
        assert_eq!(html_to_text(html, 1000), "A B C");
        assert_eq!(attr(r#"<a href = "a>b">"#, "href").as_deref(), Some("a>b"));
        assert_eq!(tag_end(br#"<a href = "a>b">"#, 0), Some(16));
        assert_eq!(tag_end(b"<meta content =\n'x > y'>", 0), Some(24));
        // a stray quote mark in a name or an unquoted value is an ordinary character
        assert_eq!(html_to_text("<a href=x title=don't>One</a> <p class=a\"b>Two</p><p>Three</p>", 1000), "One\nTwo\nThree");
        assert_eq!(tag_end(b"<a \"x <b>", 0), Some(9));
        assert_eq!(tag_end(b"<a b=\"x\"c='>'>", 0), Some(14));
        // `<!…>`, `<?…>` and a bogus closing tag end at the first `>`
        assert_eq!(tag_end(b"<!DOCTYPE html \"a>b\">", 0), Some(18));
        assert_eq!(tag_end(b"<?xml a='>'?>", 0), Some(10));
        assert_eq!(tag_end(b"</ x='>'>", 0), Some(7));
        assert_eq!(tag_end(b"</a x='>'>", 0), Some(10));
    }

    #[test]
    fn a_stray_quote_in_a_tag_keeps_the_recipe() {
        for stray in ["<a href=x title=don't>Don't</a>", "<p class=a\"b>q</p>", "<img alt=Mom's src=x.jpg>", "<div data-x=it's>"] {
            let html = format!(
                r#"<html><body>{stray}<div class="wprm-recipe-notes"><p>Use ripe ones.</p></div>
                <script type="application/ld+json">{{"@type":"Recipe","name":"Pie","recipeIngredient":["1 apple"]}}</script></body></html>"#
            );
            let r = super::super::jsonld::find_recipe(&html).unwrap_or_else(|| panic!("{stray}"));
            assert_eq!(r.name.as_deref(), Some("Pie"));
            assert_eq!(r.notes, vec!["Use ripe ones."], "{stray}");
        }
    }

    #[test]
    fn a_tag_that_never_closes_swallows_the_rest() {
        // before it: read as before; after it: text, never a tag
        let html = r#"<p>one</p><p>two <a href="x>three <b>four</b>"#;
        assert_eq!(html_to_text(html, 1000), "one\ntwo <a href=\"x>three <b>four</b>");
        let html = r#"<title>T</title><script type="application/ld+json">{"a":1}</script><p x='><script type="application/ld+json">{"b":2}</script>"#;
        assert_eq!(ld_json_scripts(html), vec![r#"{"a":1}"#.to_string()]);
        assert_eq!(page_title(r#"<meta x="><title>T</title>"#), None);
        assert_eq!(page_title(r#"<!-- <title>Old</title> --><script>"<title>"</script><title>New</title>"#).as_deref(), Some("New"));
        assert_eq!(recipe_card_notes(r#"<div class="mv-create-notes"><p>One.</p><p>Two <a b='>three</p><p>four</p>"#), vec!["One.", "Two <a b='>three</p><p>four</p>"]);
        // a later tag that would close is not read either
        assert_eq!(html_to_text("a <b c='<d>e</d>", 100), "a <b c='<d>e</d>");
        // white space and a stray `<` do not end a tag; `>` does
        assert_eq!(html_to_text("a <b c <d>e</d>", 100), "a e");
        // an unclosed comment: the rest is dropped; a CDATA section with no `]]>` ends at the
        // first `>`, as a browser reads it in HTML; an unclosed script: its text
        assert_eq!(html_to_text("<p>a</p><!-- b <p>c</p>", 100), "a");
        assert_eq!(html_to_text("<p>a</p><![CDATA[ b <p>c</p>", 100), "a
c");
        assert_eq!(html_to_text("<p>a</p><![CDATA[ b", 100), "a");
        assert_eq!(html_to_text("<p>a</p><![CDATA[ x>y ]]><p>c</p>", 100), "a\nc");
        assert_eq!(ld_json_scripts("<script type=application/ld+json>{\"a\":<"), vec!["{\"a\":<".to_string()]);
        assert_eq!(html_to_text("<p>a</p><script>x <p>y</p>", 100), "a");
        // empty comments, as a browser reads them
        assert_eq!(html_to_text("a<!-->b<!--->c<!---->d", 100), "abcd");
    }

    #[test]
    fn comments_in_notes_leave_no_trace() {
        let html = "<div class=\"mv-create-notes\"><!-- wp:paragraph --><p>Keep<!-- x --> cold.</p><!-- /wp:paragraph --></div>";
        assert_eq!(recipe_card_notes(html), vec!["Keep cold."]);
    }
}
