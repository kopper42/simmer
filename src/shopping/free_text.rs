//! Free text: the list's own add field, a pasted list, and items pulled from a destination
//! (sections 3.2 and 6.3). Read by the parser the drafts use for ingredient lines
//! ([`crate::draft::ingredients::parse_line`]), not the Cooklang parser.

use serde::{Deserialize, Serialize};

use super::combine::Source;
use super::food_key;
use super::units::Amount;
use crate::draft::ingredients::parse_line;

/// One line of free text, read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FreeText {
    /// The text as typed (whitespace collapsed).
    pub text: String,
    /// The food's name when the text reads as an amount and a food; otherwise the text as typed.
    pub name: String,
    pub food_key: String,
    /// The amount, when the text reads as an amount and a food.
    pub amount: Option<Amount>,
    pub note: Option<String>,
}

impl FreeText {
    /// The hand-added source this text makes.
    pub fn source(&self) -> Source {
        Source::hand(self.amount.clone(), self.note.clone(), &self.text)
    }
}

/// True when the first word starts with a number and runs on into letters that are not the
/// unit the parser found: "2x AA batteries", "3rd shelf". "200g" is fine.
fn number_runs_into_word(text: &str, unit: Option<&str>) -> bool {
    let first = text.split_whitespace().next().unwrap_or("");
    if !first.chars().next().is_some_and(|c| c.is_numeric()) {
        return false;
    }
    let tail: String = first.chars().skip_while(|c| c.is_numeric() || matches!(c, '/' | '.' | ',' | '-' | '–' | '—' | '⁄')).collect();
    let tail = tail.trim_end_matches([',', '.']);
    if tail.is_empty() {
        return false;
    }
    !unit.is_some_and(|u| u.eq_ignore_ascii_case(tail))
}

/// Read one line of free text. When it reads as an amount and a food ("2 lemons", "500 g
/// flour", "1-2 cloves garlic, minced") the name, amount and note are those of the parser;
/// otherwise ("paper towels", "2x AA batteries", "salt") the line keeps the text exactly as
/// typed as its name, with no amount. The food key is made from the parser's name either way,
/// so a typed "Salt" is the same food as a recipe's salt.
pub fn parse_free_text(line: &str) -> FreeText {
    let text = line.split_whitespace().collect::<Vec<_>>().join(" ");
    let p = parse_line(&text);
    let amount = match (&p.quantity, p.name.is_empty()) {
        (Some(q), false) if !number_runs_into_word(&text, p.unit.as_deref()) => Amount::parse(q, p.unit.as_deref()),
        _ => None,
    };
    let key_name = if p.name.is_empty() { text.as_str() } else { p.name.as_str() };
    let food_key = food_key(key_name);
    match amount {
        Some(amount) => FreeText { text: text.clone(), name: p.name.clone(), food_key, amount: Some(amount), note: p.note.clone() },
        None => FreeText { name: text.clone(), text, food_key, amount: None, note: None },
    }
}

/// The lines of a pasted block: blank lines dropped, list bullets and check boxes ("- ",
/// "* ", "• ", "- [ ] ", "[x] ", "☐ ") removed, whitespace collapsed. Numbered lists are left
/// as they are: "2. eggs" cannot be told from an amount.
pub fn split_pasted(block: &str) -> Vec<String> {
    let mut out = vec![];
    for line in block.lines() {
        let mut t = line.trim();
        loop {
            let before = t;
            for p in ["- ", "* ", "+ ", "• ", "· ", "◦ ", "‣ ", "– "] {
                if let Some(r) = t.strip_prefix(p) {
                    t = r.trim_start();
                }
            }
            for p in ["[ ]", "[x]", "[X]", "☐", "☑", "☒", "▢", "□", "•", "◦"] {
                if let Some(r) = t.strip_prefix(p) {
                    t = r.trim_start();
                }
            }
            if t == before {
                break;
            }
        }
        let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
        if !t.is_empty() {
            out.push(t);
        }
    }
    out
}
