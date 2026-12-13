//! A small, forgiving HTML scanner: enough to find JSON-LD scripts and to reduce a page to
//! readable text. No DOM is built; every function is linear in the input (up to the length
//! of the short tag names it looks for). Malformed markup degrades to more or less text,
//! never to a panic.

/// Position of `needle` (lowercase ASCII) in `hay` at or after `from`, ignoring ASCII case.
fn find_ci(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || from >= hay.len() || hay.len() - from < needle.len() {
        return None;
    }
    let first = needle[0];
    let last_start = hay.len() - needle.len();
    let mut i = from;
    while i <= last_start {
        if hay[i].eq_ignore_ascii_case(&first) && hay[i..i + needle.len()].eq_ignore_ascii_case(needle) {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// End (exclusive, after `>`) of the tag starting at `start` (`<`), skipping quoted
/// attribute values. `None` when the tag is not closed.
fn tag_end(b: &[u8], start: usize) -> Option<usize> {
    let mut i = start + 1;
    let mut quote: Option<u8> = None;
    while i < b.len() {
        let c = b[i];
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == b'"' || c == b'\'' => quote = Some(c),
            None if c == b'>' => return Some(i + 1),
            None => {}
        }
        i += 1;
    }
    None
}

/// Lowercase tag name of the tag text `<name ...>` / `</name>` and whether it is a closing tag.
fn tag_name(tag: &str) -> (String, bool) {
    let inner = tag.trim_start_matches('<');
    let (closing, inner) = match inner.strip_prefix('/') {
        Some(r) => (true, r),
        None => (false, inner),
    };
    let name: String = inner.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == ':').collect();
    (name.to_ascii_lowercase(), closing)
}

/// Value of attribute `name` (lowercase) in the tag text `<tag a="b" c=d e>`.
pub fn attr(tag: &str, name: &str) -> Option<String> {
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

/// The contents of every `<script type="application/ld+json">` element, in page order.
pub fn ld_json_scripts(html: &str) -> Vec<String> {
    let b = html.as_bytes();
    let mut out = vec![];
    let mut pos = 0;
    while let Some(start) = find_ci(b, b"<script", pos) {
        let Some(end) = tag_end(b, start) else { break };
        let tag = &html[start..end];
        let close = find_ci(b, b"</script", end).unwrap_or(b.len());
        let is_ld = attr(tag, "type").is_some_and(|t| t.trim().to_ascii_lowercase().starts_with("application/ld+json"));
        if is_ld {
            out.push(html[end..close].to_string());
        }
        pos = close.max(end);
    }
    out
}

/// The page's `<title>` text, if any.
pub fn page_title(html: &str) -> Option<String> {
    let b = html.as_bytes();
    let start = find_ci(b, b"<title", 0)?;
    let end = tag_end(b, start)?;
    let close = find_ci(b, b"</title", end)?;
    let t = super::one_line(&decode_entities(&html[end..close]));
    (!t.is_empty()).then_some(t)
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
/// `max_chars` characters, cut at a line end where possible.
pub fn html_to_text(html: &str, max_chars: usize) -> String {
    let b = html.as_bytes();
    let mut raw = String::new();
    let mut i = 0;
    let mut text_start = 0;
    while i < b.len() {
        if b[i] != b'<' {
            i += 1;
            continue;
        }
        raw.push_str(&decode_entities(&html[text_start..i]));
        if b[i..].starts_with(b"<!--") {
            i = find_ci(b, b"-->", i + 4).map_or(b.len(), |e| e + 3);
            text_start = i;
            continue;
        }
        let next = b.get(i + 1).copied().unwrap_or(b' ');
        if !(next.is_ascii_alphabetic() || next == b'/' || next == b'!' || next == b'?') {
            // a lone `<` in text
            raw.push('<');
            i += 1;
            text_start = i;
            continue;
        }
        let Some(end) = tag_end(b, i) else {
            // never closed: text, not a tag
            raw.push('<');
            i += 1;
            text_start = i;
            continue;
        };
        let (name, closing) = tag_name(&html[i..end]);
        if !closing && SKIP.contains(&name.as_str()) && !html[i..end].ends_with("/>") {
            let close = format!("</{name}");
            i = find_ci(b, close.as_bytes(), end).map_or(b.len(), |c| tag_end(b, c).unwrap_or(b.len()));
            text_start = i;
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
        i = end;
        text_start = i;
    }
    if text_start < b.len() {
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

/// Decode HTML character references: numeric (`&#38;`, `&#x26;`) and the named ones that
/// occur in recipe pages. Unknown names are kept as written.
pub fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(p) = rest.find('&') {
        out.push_str(&rest[..p]);
        rest = &rest[p..];
        let semi = rest[1..].find(';').map(|i| i + 1).filter(|&i| i <= 12);
        let decoded = semi.and_then(|i| {
            let name = &rest[1..i];
            let ch = if let Some(num) = name.strip_prefix('#') {
                let n = match num.strip_prefix(['x', 'X']) {
                    Some(h) => u32::from_str_radix(h, 16).ok(),
                    None => num.parse::<u32>().ok(),
                };
                n.and_then(char::from_u32).filter(|c| *c != '\0').map(|c| c.to_string())
            } else {
                named_entity(name).map(str::to_string)
            };
            ch.map(|c| (c, i + 1))
        });
        match decoded {
            Some((c, len)) => {
                out.push_str(&c);
                rest = &rest[len..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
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
        assert_eq!(decode_entities("Mac &amp; cheese &#8211; &#x2013; &frac12; cup &bogus; & more"), "Mac & cheese – – ½ cup &bogus; & more");
        assert_eq!(value_text("&lt;p&gt;Stir.&lt;/p&gt;&lt;p&gt;Serve.&lt;/p&gt;"), "Stir.\nServe.");
        assert_eq!(attr(r#"<a href="x" TYPE = 'application/ld+json' >"#, "type").as_deref(), Some("application/ld+json"));
        assert_eq!(attr("<a b>", "b").as_deref(), Some(""));
        assert_eq!(attr("<a b>", "c"), None);
    }
}
