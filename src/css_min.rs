//! A small, conservative CSS minifier, used at build time only: build.rs includes this file
//! (`#[path = "src/css_min.rs"] mod css_min;`) for the stylesheets the page loads
//! (`css/app.css` and `css/print.css`). It is not a module of the crate, and it has no
//! dependencies, so a test can include it the same way.
//!
//! What it does, outside quoted strings only (`"..."`, `'...'`, copied byte for byte with their
//! escapes):
//!   * a comment (`/* ... */`) becomes whitespace;
//!   * a run of whitespace becomes one space;
//!   * that space is dropped at the start and the end, and next to `{`, `}` and `;`;
//!   * a `;` right before `}` is dropped.
//!
//! Nothing else changes: a space next to `:`, `,`, `(`, `)`, `>`, `+`, `-`, `~` or `*` stays,
//! so `calc(1px + 2px)`, `a :hover` (not `a:hover`), `@media screen and (...)`, the
//! combinators, and the values a browser keeps as written (custom properties, the fallback of
//! `var()`) keep their meaning and their exact text. A backslash escape outside a string
//! (`\;`, `\ `) is copied with the character after it. The output is valid UTF-8 when the
//! input is: only ASCII bytes are removed or added.

/// The minified copy of `src` (see the module comment).
pub fn minify_css(src: &str) -> String {
    let b = src.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    // a space is owed before the next byte (whitespace or a comment was skipped)
    let mut space = false;
    let mut i = 0;
    // push `c`, with the owed space first unless it may be dropped there
    fn emit(out: &mut Vec<u8>, space: &mut bool, c: u8) {
        if *space && !out.is_empty() && !matches!(out.last(), Some(b'{' | b'}' | b';')) {
            out.push(b' ');
        }
        *space = false;
        out.push(c);
    }
    while i < b.len() {
        let c = b[i];
        match c {
            b'"' | b'\'' => {
                emit(&mut out, &mut space, c);
                i += 1;
                while i < b.len() {
                    let d = b[i];
                    out.push(d);
                    i += 1;
                    if d == b'\\' && i < b.len() {
                        out.push(b[i]);
                        i += 1;
                    } else if d == c {
                        break;
                    }
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i = match src[i + 2..].find("*/") {
                    Some(end) => i + 2 + end + 2,
                    None => b.len(),
                };
                space = true;
            }
            b' ' | b'\t' | b'\n' | b'\r' | b'\x0c' => {
                space = true;
                i += 1;
            }
            b'\\' => {
                emit(&mut out, &mut space, c);
                i += 1;
                if i < b.len() {
                    out.push(b[i]);
                    i += 1;
                }
            }
            b'{' | b'}' | b';' => {
                space = false;
                // `;}` -> `}`, unless that `;` is escaped (`\;`)
                if c == b'}' && out.last() == Some(&b';') && out.len() >= 2 && out[out.len() - 2] != b'\\' {
                    out.pop();
                }
                out.push(c);
                i += 1;
            }
            _ => {
                emit(&mut out, &mut space, c);
                i += 1;
            }
        }
    }
    // only ASCII was added or removed, and every multi-byte sequence was copied whole
    String::from_utf8(out).unwrap_or_else(|_| src.to_string())
}
