//! Text for copy, print and sync.

use serde::{Deserialize, Serialize};

use super::aisles::OTHER;

/// One line as the text of a list shows it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextLine {
    /// The aisle's name; `None` is Other.
    pub aisle: Option<String>,
    /// The line as shown (`override_text` when set, else `display_text`).
    pub text: String,
    pub checked: bool,
}

/// Collapse whitespace, so a line stays one line.
fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A list as plain text for copy and print: the title, then each aisle with unticked lines in
/// the order of `aisles` (aisles the order does not name follow in the order they first appear,
/// Other last), each line as a Markdown task (`- [ ] 1.5 kg flour`), which reads as plain text
/// and becomes a check box in notes apps. Ticked lines follow under "In the cart"
/// (`- [x] ...`) when `with_checked` is set and are left out otherwise. Empty aisles are left
/// out.
pub fn list_text(title: &str, aisles: &[String], lines: &[TextLine], with_checked: bool) -> String {
    let aisle_of = |l: &TextLine| l.aisle.as_deref().map(str::trim).filter(|a| !a.is_empty()).unwrap_or(OTHER).to_string();
    let mut order: Vec<String> = aisles.iter().map(|a| a.trim().to_string()).filter(|a| a != OTHER).collect();
    for l in lines {
        let a = aisle_of(l);
        if a != OTHER && !order.contains(&a) {
            order.push(a);
        }
    }
    order.push(OTHER.to_string());
    let mut out = String::new();
    let title = one_line(title);
    if !title.is_empty() {
        out.push_str(&title);
        out.push('\n');
    }
    for aisle in &order {
        let these: Vec<&TextLine> = lines.iter().filter(|l| !l.checked && aisle_of(l) == *aisle).collect();
        if these.is_empty() {
            continue;
        }
        out.push('\n');
        out.push_str(aisle);
        out.push('\n');
        for l in these {
            out.push_str(&format!("- [ ] {}\n", one_line(&l.text)));
        }
    }
    if with_checked {
        let ticked: Vec<&TextLine> = lines.iter().filter(|l| l.checked).collect();
        if !ticked.is_empty() {
            out.push_str("\nIn the cart\n");
            for l in ticked {
                out.push_str(&format!("- [x] {}\n", one_line(&l.text)));
            }
        }
    }
    out
}

/// Longest item title sent to a destination (characters).
pub const MAX_TITLE_CHARS: usize = 200;

/// One item's title for a destination: the person's text when the line was changed by hand,
/// else the line without its notes ([`super::LineAmount::title`]: "8 lb pork butt roast"), on
/// one line, at most [`MAX_TITLE_CHARS`] characters.
pub fn item_title(computed_title: &str, override_text: Option<&str>) -> String {
    let t = override_text.map(one_line).filter(|t| !t.is_empty()).unwrap_or_else(|| one_line(computed_title));
    if t.chars().count() <= MAX_TITLE_CHARS {
        return t;
    }
    let mut s: String = t.chars().take(MAX_TITLE_CHARS - 1).collect();
    s = s.trim_end().to_string();
    s.push('…');
    s
}
