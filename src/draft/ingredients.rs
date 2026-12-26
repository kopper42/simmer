//! The ingredient-line parser: one free-text line of a schema.org `recipeIngredient` list
//! ("2 cups all-purpose flour, sifted") split into quantity, unit, name and note, so the
//! line can be written as a Cooklang ingredient (`@all-purpose flour{2%cups}(sifted)`).
//!
//! Deliberately small and literal: the quantity is copied as written (fractions, decimals,
//! ranges), never computed; a unit is only recognised from a fixed list; whatever is left is
//! the name, cleaned to the characters a Cooklang name may hold. A line it cannot read is
//! reported (`name` empty) so the caller keeps it as plain text instead of guessing.

/// One parsed ingredient line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IngredientLine {
    /// As written, e.g. `2`, `1 1/2`, `0.5`, `1-2`. `None` when the line has no amount.
    pub quantity: Option<String>,
    /// A recognised unit as written (`cups`, `g`, `tbsp`), without a trailing dot.
    pub unit: Option<String>,
    /// Cooklang-safe name (letters, digits, spaces, `'`, `-`, `_`). Empty: not usable.
    pub name: String,
    /// What followed a comma or stood in parentheses ("sifted", "14 oz"), Cooklang-safe.
    pub note: Option<String>,
    /// The line as it came (entities decoded, whitespace collapsed).
    pub original: String,
}

impl IngredientLine {
    /// Cooklang markup: `@name{quantity%unit}(note)`, always braced (names may have spaces).
    pub fn markup(&self) -> String {
        let amount = match (&self.quantity, &self.unit) {
            (Some(q), Some(u)) => format!("{q}%{u}"),
            (Some(q), None) => q.clone(),
            (None, _) => String::new(),
        };
        let note = self.note.as_ref().map(|n| format!("({n})")).unwrap_or_default();
        format!("@{}{{{amount}}}{note}", self.name)
    }
}

/// Units recognised after a quantity (compared lowercase, trailing dot removed).
const UNITS: &[&str] = &[
    "cup", "cups", "c", "tablespoon", "tablespoons", "tbsp", "tbsps", "tbs", "tbl", "tbls", "teaspoon", "teaspoons", "tsp", "tsps", "g", "gram", "grams", "gramme",
    "grammes", "gr", "kg", "kilo", "kilos", "kilogram", "kilograms", "mg", "ml", "millilitre", "millilitres", "milliliter", "milliliters", "l", "litre", "litres", "liter",
    "liters", "dl", "cl", "oz", "ounce", "ounces", "lb", "lbs", "pound", "pounds", "pinch", "pinches", "dash", "dashes", "clove", "cloves", "can", "cans", "tin", "tins",
    "package", "packages", "pkg", "pkgs", "packet", "packets", "stick", "sticks", "slice", "slices", "bunch", "bunches", "sprig", "sprigs", "handful", "handfuls",
    "quart", "quarts", "qt", "pint", "pints", "pt", "gallon", "gallons", "piece", "pieces", "head", "heads", "stalk", "stalks", "jar", "jars", "bottle", "bottles",
    "envelope", "envelopes", "drop", "drops", "sheet", "sheets", "knob", "cube", "cubes", "leaf", "leaves", "el", "tl", "msp", "prise", "bund", "zehe", "zehen",
    "becher", "dose", "dosen", "stück", "stk", "scheibe", "scheiben", "inch", "inches",
];

/// Phrases at the end of a name that are a note, not part of the name.
const TRAILING_NOTES: &[&str] = &[
    "or to taste", "to taste", "for serving", "to serve", "for garnish", "to garnish", "for decoration", "for dusting", "for frying", "for greasing", "for topping",
    "as needed", "optional", "if desired", "see notes", "see note", "at room temperature", "room temperature",
];

/// Preparation words at the end of a name ("yellow onion diced", "chicken breast boneless
/// and skinless"): moved to the note, so the name is what the steps call the ingredient.
const PREP_WORDS: &[&str] = &[
    "diced", "sliced", "chopped", "minced", "grated", "shredded", "crushed", "peeled", "melted", "softened", "uncooked", "cooked", "divided", "beaten", "drained",
    "rinsed", "halved", "quartered", "cubed", "julienned", "trimmed", "seeded", "deseeded", "cored", "pitted", "toasted", "sifted", "packed", "boneless", "skinless",
    "finely", "roughly", "thinly", "coarsely", "coarse", "freshly", "ground", "and", "or",
];

/// Containers that may follow a measured amount ("15 oz can tomatoes").
const CONTAINERS: &[&str] = &["can", "cans", "tin", "tins", "jar", "jars", "package", "packages", "packet", "packets", "bottle", "bottles", "box", "boxes", "bag", "bags"];

/// Byte position of `needle` (ASCII, lowercase) in `hay`, ignoring ASCII case.
fn find_ascii_ci(hay: &str, needle: &str) -> Option<usize> {
    let (h, n) = (hay.as_bytes(), needle.as_bytes());
    (0..h.len().saturating_sub(n.len() - 1)).find(|&i| h[i..].len() >= n.len() && h[i..i + n.len()].eq_ignore_ascii_case(n))
}

/// A note that is only a price ("$0.17", "$2.57**", "1,20 €") says nothing about the ingredient.
fn is_price(n: &str) -> bool {
    let t: String = n.chars().filter(|c| *c != '*' && !c.is_whitespace()).collect();
    let core = t.trim_start_matches(['$', '€', '£']).trim_end_matches(['$', '€', '£']);
    core.len() < t.len() && !core.is_empty() && core.chars().all(|c| c.is_ascii_digit() || c == '.' || c == ',')
}

fn unicode_fraction(c: char) -> Option<&'static str> {
    Some(match c {
        '½' => "1/2",
        '⅓' => "1/3",
        '⅔' => "2/3",
        '¼' => "1/4",
        '¾' => "3/4",
        '⅕' => "1/5",
        '⅖' => "2/5",
        '⅗' => "3/5",
        '⅘' => "4/5",
        '⅙' => "1/6",
        '⅚' => "5/6",
        '⅛' => "1/8",
        '⅜' => "3/8",
        '⅝' => "5/8",
        '⅞' => "7/8",
        _ => return None,
    })
}

/// Unicode fractions spelled out (`1½` -> `1 1/2`), fraction slash to `/`, list bullets and
/// checkbox glyphs removed, whitespace collapsed.
fn normalize(line: &str) -> String {
    let mut s = String::with_capacity(line.len());
    let mut prev: Option<char> = None;
    for c in line.chars() {
        // characters without width (a page's soft hyphens, zero-width spaces, a byte order mark)
        if matches!(c, '\u{200b}'..='\u{200f}' | '\u{2060}' | '\u{feff}' | '\u{00ad}') {
            continue;
        }
        if let Some(f) = unicode_fraction(c) {
            if prev.is_some_and(|p| p.is_ascii_digit()) {
                s.push(' ');
            }
            s.push_str(f);
        } else if c == '⁄' || c == '∕' {
            s.push('/');
        } else {
            s.push(c);
        }
        prev = Some(c);
    }
    let s = super::one_line(&s);
    s.trim_start_matches(|c: char| matches!(c, '-' | '–' | '—' | '*' | '•' | '▢' | '☐' | '□' | '◦' | '·' | '▪' | '‣' | '>' | '~') || c.is_whitespace()).to_string()
}

/// Byte length of a number at the start of `s`: `12`, `1.5`, `1,5`, `1/2`.
fn number_len(s: &str) -> usize {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i == 0 {
        return 0;
    }
    if i + 1 < b.len() && matches!(b[i], b'.' | b',' | b'/') && b[i + 1].is_ascii_digit() {
        let mut j = i + 1;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        // "1,000" style thousands would also match; that is still copied as written
        return j;
    }
    i
}

/// Length of an amount at the start of `s`: a number, optionally a mixed fraction
/// (`1 1/2`, also written `1 and 1/2`), optionally a range (`1-2`, `1 - 2`, `1 to 2`, `1–2`). Returns the byte length
/// and the normalised text.
pub(crate) fn amount(s: &str) -> Option<(usize, String)> {
    let first = number_len(s);
    if first == 0 {
        return None;
    }
    let mut end = first;
    let mut text = s[..first].to_string();
    // mixed fraction: "1 1/2"
    if !text.contains(['/', '.', ',']) {
        let rest = &s[end..];
        let ws = rest.len() - rest.trim_start().len();
        if ws > 0 {
            // "1 1/2", and the same written out: "1 and 1/2", "1 & 1/2"
            let mut skip = ws;
            for joiner in ["and ", "& "] {
                if rest[ws..].get(..joiner.len()).is_some_and(|p| p.eq_ignore_ascii_case(joiner)) {
                    let after = &rest[ws + joiner.len()..];
                    skip = ws + joiner.len() + (after.len() - after.trim_start().len());
                    break;
                }
            }
            let n = number_len(&rest[skip..]);
            if n > 0 && rest[skip..skip + n].contains('/') {
                text = format!("{text} {}", &rest[skip..skip + n]);
                end += skip + n;
            }
        }
    }
    // range: "1-2", "1 - 2", "1 to 2", "1–2"
    let rest = &s[end..];
    let t = rest.trim_start();
    let ws = rest.len() - t.len();
    let sep = ["-", "–", "—", "to "].iter().find(|p| t.starts_with(**p)).map(|p| p.len());
    if let Some(sl) = sep {
        let after = &t[sl..];
        let ws2 = after.len() - after.trim_start().len();
        let n = number_len(&after[ws2..]);
        if n > 0 {
            let mut second = after[ws2..ws2 + n].to_string();
            let mut extra = 0;
            // a mixed fraction as the upper bound
            let r2 = &after[ws2 + n..];
            let t2 = r2.trim_start();
            let n2 = number_len(t2);
            if n2 > 0 && t2[..n2].contains('/') && !second.contains('/') {
                second = format!("{second} {}", &t2[..n2]);
                extra = (r2.len() - t2.len()) + n2;
            }
            text = format!("{text}-{second}");
            end += ws + sl + ws2 + n + extra;
        }
    }
    Some((end, text))
}

/// Cooklang-safe name: letters, digits, spaces, `'`, `-`, `_`; `&` becomes "and", other
/// characters a space; at most 120 bytes.
pub fn clean_name(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '’' | '‘' | '`' => out.push('\''),
            '&' => out.push_str(" and "),
            c if c.is_alphanumeric() || matches!(c, ' ' | '\'' | '-' | '_') => out.push(c),
            _ => out.push(' '),
        }
    }
    let mut n = super::one_line(&out);
    n = n.trim_matches(|c: char| matches!(c, '-' | '\'' | '_' | ' ')).to_string();
    while n.len() > 120 {
        n.pop();
    }
    n.trim_end().to_string()
}

/// Text safe inside a Cooklang note `( ... )`: no parentheses, braces or token signs.
fn clean_note(s: &str) -> Option<String> {
    let t: String = s.chars().filter(|c| *c != '*').map(|c| if matches!(c, '(' | ')' | '{' | '}' | '[' | ']') { ' ' } else { c }).collect();
    let t = t.replace(['@', '#', '~'], " ").replace("--", "–");
    let t = super::one_line(&t);
    let t = t.trim_matches(|c: char| matches!(c, ',' | ';' | ':' | ' ' | '-')).to_string();
    (!t.is_empty()).then_some(t)
}

/// Parse one ingredient line.
pub fn parse_line(line: &str) -> IngredientLine {
    let original = super::one_line(line);
    let s = normalize(line);
    let mut notes: Vec<String> = vec![];
    let mut rest: &str = &s;
    let mut quantity = None;
    let mut unit = None;

    // "Optional: 1/2 cup chopped walnuts"
    if rest.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("optional")) {
        let after = &rest[8..];
        let t = after.trim_start_matches(|c: char| matches!(c, ':' | ',' | '-' | '–') || c.is_whitespace());
        if t.len() < after.len() && (after.starts_with([':', ',']) || t.starts_with(|c: char| c.is_ascii_digit())) && !t.is_empty() {
            notes.push("optional".to_string());
            rest = t;
        }
    }
    if let Some((len, q)) = amount(rest) {
        quantity = Some(q);
        rest = &rest[len..];
    }
    // "a pinch of", "an envelope of": "a"/"an" counts as 1 only before a unit
    let mut article_unit = false;
    if quantity.is_none() {
        let lower = rest.to_lowercase();
        for art in ["a ", "an "] {
            if lower.starts_with(art) {
                let after = &rest[art.len()..];
                let w = first_word(after);
                if is_unit(w) {
                    quantity = Some("1".to_string());
                    rest = after;
                    article_unit = true;
                }
                break;
            }
        }
    }
    if quantity.is_some() {
        rest = take_parens(rest, &mut notes);
        // a unit glued to the number ("200g") or the next word
        let w = first_word(rest);
        if is_unit(w) {
            // "fl oz" / "fluid ounces"
            let after = &rest[w.len()..];
            let w2 = first_word(after.trim_start());
            let lw = w.trim_end_matches('.').to_lowercase();
            if (lw == "fl" || lw == "fluid") && matches!(w2.trim_end_matches('.').to_lowercase().as_str(), "oz" | "ounce" | "ounces") {
                unit = Some(format!("{} {}", w.trim_end_matches('.'), w2.trim_end_matches('.')));
                rest = &after.trim_start()[w2.len()..];
            } else {
                unit = Some(w.trim_end_matches('.').to_string());
                rest = after;
            }
            // "15 oz can diced tomatoes": the container is a note
            let c = first_word(rest);
            if CONTAINERS.contains(&c.to_lowercase().as_str()) {
                let off = rest.find(c).unwrap_or(0);
                notes.push(c.to_string());
                rest = &rest[off + c.len()..];
            }
        } else if let Some((size, container, after)) = sized_container(rest) {
            // "1 28oz can crushed tomatoes", "3 8 ounce cans tomato sauce", "1 14-ounce can ...":
            // the container is the unit and its size a note
            unit = Some(container);
            notes.push(size);
            rest = after;
        } else if (w.eq_ignore_ascii_case("fl") || w.eq_ignore_ascii_case("fl.")) && !article_unit {
            let after = &rest[w.len()..];
            let w2 = first_word(after.trim_start());
            if matches!(w2.trim_end_matches('.').to_lowercase().as_str(), "oz" | "ounce" | "ounces") {
                unit = Some(format!("fl {}", w2.trim_end_matches('.')));
                rest = &after.trim_start()[w2.len()..];
            }
        }
        rest = take_parens(rest.trim_start(), &mut notes);
        // a second amount after the first: "1 cup plus 2 tablespoons milk", "2 teaspoons / 6 g
        // yeast", "1 cup or 240 ml water". It is a note; the first amount stays the quantity.
        while unit.is_some() {
            let t = rest.trim_start();
            let Some((word, after)) = [("plus ", "plus "), ("+ ", "plus "), ("/", ""), ("or ", "or ")]
                .iter()
                .find_map(|(k, w)| t.get(..k.len()).filter(|p| p.eq_ignore_ascii_case(k)).map(|_| (*w, t[k.len()..].trim_start())))
            else {
                break;
            };
            let Some((len, q)) = amount(after) else { break };
            let w = first_word(&after[len..]);
            if !is_unit(w) {
                break;
            }
            notes.push(format!("{word}{q} {}", w.trim_end_matches('.')));
            let tail = &after[len..];
            rest = take_parens(&tail[tail.find(w).unwrap_or(0) + w.len()..], &mut notes);
        }
        let t = rest.trim_start();
        if t.len() >= 3 && t[..3].eq_ignore_ascii_case("of ") {
            rest = &t[3..];
        }
    }

    // name, note: the first comma outside parentheses ends the name; parentheses are notes
    let mut depth = 0i32;
    let comma = rest.char_indices().find(|&(_, c)| {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        c == ',' && depth <= 0
    });
    let (mut name_part, comma_note) = match comma {
        Some((i, _)) => (rest[..i].to_string(), Some(rest[i + 1..].to_string())),
        None => (rest.to_string(), None),
    };
    while let (Some(a), Some(b)) = (name_part.find('('), name_part.find(')')) {
        if b < a {
            break;
        }
        notes.push(name_part[a + 1..b].to_string());
        name_part = format!("{} {}", &name_part[..a], &name_part[b + 1..]);
    }
    if let Some(n) = comma_note {
        notes.push(n);
    }
    // "yuca starch - sometimes called tapioca starch", "butter; softened": the rest is a note
    if let Some(p) = [" - ", " – ", " — ", "; "].iter().filter_map(|sep| name_part.find(sep)).min().filter(|p| *p > 0) {
        let tail = name_part[p..].trim_start_matches(|c: char| matches!(c, '-' | '–' | '—' | ';') || c.is_whitespace()).to_string();
        notes.push(tail);
        name_part = name_part[..p].to_string();
    }
    // " plus a little extra", " with juices": the rest is a note
    for sep in [" plus ", " with "] {
        if let Some(p) = find_ascii_ci(&name_part, sep).filter(|p| *p > 0) {
            notes.push(name_part[p + 1..].trim().to_string());
            name_part = name_part[..p].to_string();
        }
    }
    let mut trailing: Vec<String> = vec![];
    'trailing: loop {
        let keep = super::one_line(&name_part);
        let lower = keep.to_lowercase();
        for t in TRAILING_NOTES {
            if lower.ends_with(&format!(" {t}")) && lower.len() > t.len() + 1 && keep.is_char_boundary(keep.len() - t.len() - 1) {
                let cut = keep.len() - t.len() - 1;
                trailing.insert(0, keep[cut + 1..].to_string());
                name_part = keep[..cut].to_string();
                continue 'trailing;
            }
        }
        break;
    }
    notes.splice(0..0, trailing);
    // trailing preparation words
    let mut words: Vec<&str> = name_part.split_whitespace().collect();
    let mut prep: Vec<&str> = vec![];
    while words.len() > 1 && words.last().is_some_and(|w| PREP_WORDS.contains(&w.to_lowercase().as_str())) {
        prep.insert(0, words.pop().unwrap());
    }
    while prep.first().is_some_and(|w| matches!(w.to_lowercase().as_str(), "and" | "or")) {
        prep.remove(0);
    }
    if !prep.is_empty() {
        notes.insert(0, prep.join(" "));
        name_part = words.join(" ");
    }
    // "boneless & skinless, $2.57**": keep the words, drop the price
    let notes: Vec<String> = notes.iter().flat_map(|n| n.split(',')).map(str::trim).filter(|n| !n.is_empty() && !is_price(n) && !n.eq_ignore_ascii_case("s")).map(str::to_string).collect();
    let mut name = clean_name(&name_part);
    // a capitalised first word from list formatting: "Salt" -> "salt" (not "Parmesan Reggiano")
    if let Some(first) = name.split(' ').next()
        && first.chars().next().is_some_and(char::is_uppercase)
        && first.chars().skip(1).all(|c| !c.is_uppercase())
        && name.split(' ').skip(1).all(|w| !w.chars().next().is_some_and(char::is_uppercase))
    {
        let mut c = name.chars();
        let f = c.next().unwrap();
        name = f.to_lowercase().chain(c).collect();
    }
    let note = clean_note(&notes.iter().map(|n| n.trim()).filter(|n| !n.is_empty()).collect::<Vec<_>>().join(", "));
    IngredientLine { quantity, unit, name, note, original }
}

/// "28oz can ...", "8 ounce cans ...", "14-ounce can ..." at the start of `s`: the size
/// ("28 oz"), the container ("can") and what follows it.
fn sized_container(s: &str) -> Option<(String, String, &str)> {
    let t = s.trim_start();
    let (len, q) = amount(t)?;
    let after = t[len..].trim_start_matches(['-', ' ']);
    let u = first_word(after);
    if !is_unit(u) {
        return None;
    }
    let after = &after[u.len()..];
    let c = first_word(after);
    if !CONTAINERS.contains(&c.to_lowercase().as_str()) {
        return None;
    }
    let off = after.find(c)?;
    Some((format!("{q} {}", u.trim_end_matches('.')), c.to_string(), &after[off + c.len()..]))
}

fn first_word(s: &str) -> &str {
    let t = s.trim_start();
    let off = s.len() - t.len();
    let end = t.find(|c: char| c.is_whitespace() || c == ',' || c == '(').unwrap_or(t.len());
    &s[off..off + end]
}

fn is_unit(w: &str) -> bool {
    let lw = w.trim_end_matches('.').to_lowercase();
    !lw.is_empty() && UNITS.contains(&lw.as_str())
}

/// Leading `( ... )` groups of `s` go to `notes`; returns the rest.
fn take_parens<'a>(s: &'a str, notes: &mut Vec<String>) -> &'a str {
    let mut rest = s.trim_start();
    while rest.starts_with('(') {
        match rest.find(')') {
            Some(e) => {
                notes.push(rest[1..e].to_string());
                rest = rest[e + 1..].trim_start();
            }
            None => break,
        }
    }
    rest
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> (Option<String>, Option<String>, String, Option<String>) {
        let l = parse_line(s);
        (l.quantity, l.unit, l.name, l.note)
    }

    fn q(a: Option<&str>, u: Option<&str>, n: &str, note: Option<&str>) -> (Option<String>, Option<String>, String, Option<String>) {
        (a.map(Into::into), u.map(Into::into), n.into(), note.map(Into::into))
    }

    #[test]
    fn quantities_units_names_and_notes() {
        assert_eq!(p("2 cups all-purpose flour, sifted"), q(Some("2"), Some("cups"), "all-purpose flour", Some("sifted")));
        assert_eq!(p("1 1/2 tsp salt"), q(Some("1 1/2"), Some("tsp"), "salt", None));
        assert_eq!(p("1½ cups milk"), q(Some("1 1/2"), Some("cups"), "milk", None));
        assert_eq!(p("½ cup sugar"), q(Some("1/2"), Some("cup"), "sugar", None));
        assert_eq!(p("200g butter"), q(Some("200"), Some("g"), "butter", None));
        assert_eq!(p("0.5 l whole milk"), q(Some("0.5"), Some("l"), "whole milk", None));
        assert_eq!(p("1,5 kg Kartoffeln"), q(Some("1,5"), Some("kg"), "kartoffeln", None));
        assert_eq!(p("3 large eggs"), q(Some("3"), None, "large eggs", None));
        assert_eq!(p("1-2 cloves garlic, minced"), q(Some("1-2"), Some("cloves"), "garlic", Some("minced")));
        assert_eq!(p("1 to 2 tbsp. olive oil"), q(Some("1-2"), Some("tbsp"), "olive oil", None));
        assert_eq!(p("2 tablespoons (30 ml) olive oil"), q(Some("2"), Some("tablespoons"), "olive oil", Some("30 ml")));
        assert_eq!(p("1 (14 oz) can diced tomatoes"), q(Some("1"), Some("can"), "diced tomatoes", Some("14 oz")));
        assert_eq!(p("2 cups of chicken stock"), q(Some("2"), Some("cups"), "chicken stock", None));
        assert_eq!(p("8 fl oz cream"), q(Some("8"), Some("fl oz"), "cream", None));
        assert_eq!(p("a pinch of nutmeg"), q(Some("1"), Some("pinch"), "nutmeg", None));
        assert_eq!(p("Salt and pepper to taste"), q(None, None, "salt and pepper", Some("to taste")));
        assert_eq!(p("▢ 1 tsp baking soda"), q(Some("1"), Some("tsp"), "baking soda", None));
        assert_eq!(p("Fresh basil (optional)"), q(None, None, "fresh basil", Some("optional")));
        assert_eq!(p("4 Parmesan Reggiano rinds"), q(Some("4"), None, "Parmesan Reggiano rinds", None));
        assert_eq!(p("1 cup M&M’s"), q(Some("1"), Some("cup"), "M and M's", None));
        assert_eq!(p("1/4 teaspoon cayenne"), q(Some("1/4"), Some("teaspoon"), "cayenne", None));
        // shapes seen on real recipe sites (WP Recipe Maker with prices, BBC Good Food)
        assert_eq!(p("1 yellow onion diced ($0.95)"), q(Some("1"), None, "yellow onion", Some("diced")));
        assert_eq!(p("1 lb. chicken breast boneless and skinless ($2.57**)"), q(Some("1"), Some("lb"), "chicken breast", Some("boneless and skinless")));
        assert_eq!(p("15 oz. can fire roasted diced tomatoes with juices ($1.23)"), q(Some("15"), Some("oz"), "fire roasted diced tomatoes", Some("can, with juices")));
        assert_eq!(p("1/4 tsp black pepper coarse ground ($0.02)"), q(Some("1/4"), Some("tsp"), "black pepper", Some("coarse ground")));
        assert_eq!(p("1 tbsp sunflower or vegetable oil, plus a little extra for frying"), q(Some("1"), Some("tbsp"), "sunflower or vegetable oil", Some("plus a little extra for frying")));
        assert_eq!(p("lemon wedges to serve (optional)"), q(None, None, "lemon wedges", Some("to serve, optional")));
        assert_eq!(p("2 cooked beets"), q(Some("2"), None, "cooked beets", None));
        // the real Budget Bytes lines
        assert_eq!(p("1 lb. chicken breast (boneless & skinless, $2.57**)"), q(Some("1"), Some("lb"), "chicken breast", Some("boneless & skinless")));
        assert_eq!(p("¼ tsp black pepper (coarse ground, $0.02)"), q(Some("1/4"), Some("tsp"), "black pepper", Some("coarse ground")));
        assert_eq!(p("15 oz. can fire roasted diced tomatoes (with juices, $1.23)"), q(Some("15"), Some("oz"), "fire roasted diced tomatoes", Some("can, with juices")));
        assert_eq!(p("3 green onions (sliced, $0.37****)"), q(Some("3"), None, "green onions", Some("sliced")));
    }

    #[test]
    fn amounts_written_in_words_and_twice() {
        // shapes of a real export that came out as names ("and 1 2 cups whole milk")
        assert_eq!(p("1 and 1/2 cups (360ml) whole milk, warmed"), q(Some("1 1/2"), Some("cups"), "whole milk", Some("360ml, warmed")));
        assert_eq!(p("2 and 1/4 teaspoons Red Star Platinum yeast"), q(Some("2 1/4"), Some("teaspoons"), "Red Star Platinum yeast", None));
        assert_eq!(p("1 & 3/4 cups sugar"), q(Some("1 3/4"), Some("cups"), "sugar", None));
        assert_eq!(p("1 and 2 eggs").0.as_deref(), Some("1"), "only a fraction makes a mixed number");
        assert_eq!(p("1 cup plus 2 tablespoons low fat milk"), q(Some("1"), Some("cup"), "low fat milk", Some("plus 2 tablespoons")));
        assert_eq!(p("1 Tbsp plus 1/2 tsp instant yeast"), q(Some("1"), Some("Tbsp"), "instant yeast", Some("plus 1/2 tsp")));
        assert_eq!(p("2 teaspoons / 6 g active dry yeast"), q(Some("2"), Some("teaspoons"), "active dry yeast", Some("6 g")));
        assert_eq!(p("3 1/2 cups / 440 g bread flour (see below)"), q(Some("3 1/2"), Some("cups"), "bread flour", Some("440 g, see below")));
        assert_eq!(p("1 cup or 240 ml water"), q(Some("1"), Some("cup"), "water", Some("or 240 ml")));
        assert_eq!(p("1 cup plus extra flour"), q(Some("1"), Some("cup"), "plus extra flour", None), "no second amount: nothing is taken");
        assert_eq!(p("Optional: 1/2 cup (64g) chopped toasted walnuts"), q(Some("1/2"), Some("cup"), "chopped toasted walnuts", Some("optional, 64g")));
        assert_eq!(p("optional pinch of salt"), q(None, None, "optional pinch of salt", None));
        assert_eq!(p("\u{feff}3/4 cup granulated sugar"), q(Some("3/4"), Some("cup"), "granulated sugar", None));
        assert_eq!(p("– 2 1/4 cups all-purpose flour"), q(Some("2 1/4"), Some("cups"), "all-purpose flour", None));
        assert_eq!(p("1 28oz can crushed tomatoes"), q(Some("1"), Some("can"), "crushed tomatoes", Some("28 oz")));
        assert_eq!(p("3 8 ounce cans tomato sauce"), q(Some("3"), Some("cans"), "tomato sauce", Some("8 ounce")));
        assert_eq!(p("1 14-ounce can diced tomatoes, with juices"), q(Some("1"), Some("can"), "diced tomatoes", Some("14 ounce, with juices")));
        assert_eq!(p("2 Tablespoon(s) + 1 teaspoon(s) all-purpose flour (18 g)"), q(Some("2"), Some("Tablespoon"), "all-purpose flour", Some("plus 1 teaspoon, 18 g")));
        assert_eq!(p("1 inch ginger root, peeled"), q(Some("1"), Some("inch"), "ginger root", Some("peeled")));
        assert_eq!(p("3∕4 cup packed brown sugar"), q(Some("3/4"), Some("cup"), "packed brown sugar", None));
    }

    #[test]
    fn notes_without_a_comma() {
        assert_eq!(p("2 1/2 cups yuca starch - sometimes also called tapioca starch"), q(Some("2 1/2"), Some("cups"), "yuca starch", Some("sometimes also called tapioca starch")));
        assert_eq!(p("2 cups dry pinto beans SEE NOTES"), q(Some("2"), Some("cups"), "dry pinto beans", Some("SEE NOTES")));
        assert_eq!(p("1/2 cup diced pecans toasted if desired"), q(Some("1/2"), Some("cup"), "diced pecans", Some("toasted, if desired")));
        assert_eq!(p("5 tablespoons unsalted butter room temperature"), q(Some("5"), Some("tablespoons"), "unsalted butter", Some("room temperature")));
        assert_eq!(p("1 all-purpose flour"), q(Some("1"), None, "all-purpose flour", None), "a hyphen in a name is not a dash");
    }

    #[test]
    fn nothing_is_invented() {
        // no number: no quantity, and words are not taken for units
        assert_eq!(p("pinch salt"), q(None, None, "pinch salt", None));
        assert_eq!(p("Juice of one lemon"), q(None, None, "juice of one lemon", None));
        // an unknown word after a number is part of the name, not a unit
        assert_eq!(p("2 shallots"), q(Some("2"), None, "shallots", None));
        // nothing usable as a name
        let l = parse_line("2 (!!)");
        assert_eq!(l.name, "");
        assert_eq!(l.quantity.as_deref(), Some("2"));
    }

    #[test]
    fn markup_is_braced_cooklang() {
        assert_eq!(parse_line("2 cups flour, sifted").markup(), "@flour{2%cups}(sifted)");
        assert_eq!(parse_line("3 eggs").markup(), "@eggs{3}");
        assert_eq!(parse_line("salt").markup(), "@salt{}");
        let src = format!("Mix {}.\n", parse_line("1 (14 oz) can diced tomatoes (with juice)").markup());
        let r = crate::cooklang::parse(&src);
        let ing = r.ingredients();
        assert_eq!(ing.len(), 1);
        assert_eq!(ing[0].name, "diced tomatoes");
        assert_eq!(ing[0].quantity.as_deref(), Some("1"));
        assert_eq!(ing[0].unit.as_deref(), Some("can"));
    }
}
