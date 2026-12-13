//! Markup advice on a recipe's text alone (docs/RECIPE_WARNINGS.md). Pure and linear in the
//! input. Unlike [`crate::cooklang::lint`], whose findings are
//! errors, these are advisory and never block a save.
//!
//! Every check works on what [`crate::cooklang::parse`] actually produced (token spans,
//! `braced`, quantity and unit as split at the first `%`), so a finding always describes
//! how the page will really show the recipe. Precision beats recall: each check stays
//! silent on the legitimate forms listed in its tests (`tests/rq_lint.rs`).
//!
//! Codes (one row each in docs/RECIPE_WARNINGS.md):
//! `cookware_multiword`, `ingredient_multiword`, `unit_has_amounts`, `unit_has_note`,
//! `quantity_has_unit`, `quantity_suspicious`, `markup_in_note`, `alternative_ingredients`,
//! `title_all_caps`, `title_quoted`.

use crate::cooklang::{self, Item, Segment};
use crate::metadata_edit;
use crate::models::RecipeWarning;

/// Findings computed at most; the caller reports 50. Bounding the count bounds the cost of
/// computing columns (each is at most one line long), which keeps the whole pass linear.
const MAX_FINDINGS: usize = 200;

/// Advisory findings for the `.cook` text `src`, with 1-based line and column.
pub fn advisories(src: &str) -> Vec<RecipeWarning> {
    if src.trim().is_empty() {
        return vec![];
    }
    advisories_parsed(src, &cooklang::parse(src))
}

/// [`advisories`] for a text already parsed: `recipe` must be what [`cooklang::parse`] gave
/// for `src` (finalized or not; the checks read only spans, names, quantities, units, notes
/// and metadata). Saves a second parse when the caller has the recipe at hand (the preview).
pub fn advisories_parsed(src: &str, recipe: &cooklang::Recipe) -> Vec<RecipeWarning> {
    if src.trim().is_empty() {
        return vec![];
    }
    let mut out = Out { src, line_starts: line_starts(src), items: Vec::new() };

    for section in &recipe.sections {
        for item in &section.items {
            if let Item::Step { segments } = item {
                check_step(&mut out, segments);
            }
        }
    }
    check_notes(&mut out);
    check_title(&mut out, recipe);

    out.items.sort_by_key(|w| (w.line.is_none(), w.line, w.column));
    out.items
}

// ----------------------------------------------------------------------------
// Output and positions
// ----------------------------------------------------------------------------

struct Out<'a> {
    src: &'a str,
    line_starts: Vec<usize>,
    items: Vec<RecipeWarning>,
}

/// A message is one line: runs of whitespace in quoted text (a token spanning two lines of
/// a paragraph) become one space.
fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn line_starts(src: &str) -> Vec<usize> {
    let mut v = vec![0];
    v.extend(src.bytes().enumerate().filter(|&(_, b)| b == b'\n').map(|(i, _)| i + 1));
    v
}

impl Out<'_> {
    fn full(&self) -> bool {
        self.items.len() >= MAX_FINDINGS
    }

    /// Push a finding at byte offset `at` of the full text.
    fn push(&mut self, code: &str, at: usize, message: String) {
        if self.full() {
            return;
        }
        let at = at.min(self.src.len());
        let idx = self.line_starts.partition_point(|&s| s <= at) - 1;
        let begin = self.line_starts[idx];
        let column = self.src.get(begin..at).map_or(1, |s| s.chars().count() + 1);
        let message = one_line(&message);
        self.items.push(RecipeWarning { code: code.to_string(), message, line: Some(idx + 1), column: Some(column) });
    }
}

// ----------------------------------------------------------------------------
// Steps: tokens, units, quantities, alternatives
// ----------------------------------------------------------------------------

fn check_step(out: &mut Out, segments: &[Segment]) {
    for (k, seg) in segments.iter().enumerate() {
        if out.full() {
            return;
        }
        match seg {
            Segment::Ingredient { name, quantity, unit, note, span: Some((s, e)), braced, .. } => {
                if !braced {
                    check_multiword(out, "ingredient", *s, *e);
                } else {
                    check_amount(out, *s, name, quantity.as_deref(), unit.as_deref(), note.as_deref());
                }
                check_alternative(out, segments, k);
            }
            Segment::Cookware { span: Some((s, e)), braced: false, .. } => check_multiword(out, "cookware", *s, *e),
            _ => {}
        }
    }
}

/// Words that may follow a single-word token in ordinary prose: function words, pronouns,
/// and verbs whose subject is the ingredient ("let the @dough rest"). A token followed by
/// one of these (or by an `-ly` adverb, an `-ed` participle or an `-ing` form, as in
/// "@pasta reserving water") is taken to be one word on purpose. Anything else after a space is likely the rest of the name.
const PROSE_WORDS: &[&str] = &[
    // articles, conjunctions, prepositions
    "a", "an", "the", "and", "or", "nor", "but", "if", "then", "than", "so", "as", "at", "by", "for", "from",
    "in", "into", "of", "off", "on", "onto", "out", "over", "per", "to", "until", "till", "up", "upon", "with",
    "within", "without", "while", "when", "where", "whether", "which", "that", "this", "these", "those",
    "about", "above", "across", "after", "against", "along", "among", "around", "before", "behind", "below",
    "beneath", "beside", "besides", "between", "beyond", "down", "during", "except", "inside", "near",
    "outside", "past", "since", "through", "throughout", "toward", "towards", "under", "underneath", "via",
    "yet", "plus", "minus", "instead", "unless", "because", "once", "twice", "like", "vs", "versus", "etc",
    // pronouns, quantifiers, adverbs that do not end in -ly
    "it", "its", "them", "they", "their", "you", "your", "we", "our", "i", "my", "he", "she", "his", "her",
    "all", "any", "both", "each", "either", "every", "few", "more", "most", "much", "no", "not", "now",
    "only", "other", "same", "some", "such", "too", "very", "also", "again", "aside", "away", "together",
    "first", "last", "next", "later", "here", "there", "well", "just", "still", "even", "almost", "already",
    "enough", "halfway", "less", "one", "two", "three", "half", "whole", "too", "afterwards", "ahead",
    "back", "overnight", "throughout",
    // verbs and auxiliaries that follow a subject
    "is", "are", "was", "were", "be", "been", "being", "has", "have", "had", "will", "would", "should", "can",
    "could", "may", "might", "must", "do", "does", "did", "rest", "rests", "rise", "rises", "sit", "sits",
    "cool", "cools", "soften", "softens", "melt", "melts", "dissolve", "dissolves", "boil", "boils",
    "simmer", "simmers", "thicken", "thickens", "brown", "browns", "cook", "cooks", "bake", "bakes",
    "stand", "stands", "set", "sets", "come", "comes", "reach", "reaches", "turn", "turns", "become",
    "becomes", "start", "starts", "begin", "begins", "get", "gets", "look", "looks", "smell", "smells",
    "form", "forms", "float", "floats", "shimmer", "shimmers", "sizzle", "sizzles", "wilt", "wilts",
    "release", "releases", "absorb", "absorbs", "stay", "stays", "remain", "remains", "need", "needs",
    "take", "takes", "burn", "burns", "stick", "sticks", "bubble", "bubbles", "foam", "foams", "separate",
    "separates", "keep", "keeps", "go", "goes", "make", "makes", "puff", "puffs", "double", "doubles",
    "harden", "hardens", "darken", "darkens", "evaporate", "evaporates", "caramelize", "caramelizes",
    "work", "works", "heat", "heats", "warm", "warms", "fit", "fits", "hold", "holds",
    "proof", "proofs", "chill", "chills", "reduce", "reduces", "cut", "cuts", "drain", "drains", "marinate",
    "marinates", "relax", "relaxes", "steep", "steeps", "settle", "settles", "soak", "soaks", "thaw", "thaws",
    "freeze", "freezes", "firm", "firms", "brine", "brines", "cure", "cures", "ferment", "ferments",
    "infuse", "infuses", "mellow", "mellows", "toast", "toasts", "fry", "fries", "roast", "roasts", "sear",
    "sears", "grill", "grills", "steam", "steams", "poach", "poaches", "braise", "braises", "char", "chars",
    "crisp", "crisps", "render", "renders", "emulsify", "emulsifies", "curdle", "curdles", "collapse",
    "collapses", "split", "splits", "peel", "chop", "slice", "dice", "mince", "grate", "crush", "mash",
    "halve", "quarter", "whisk", "beat", "fold", "stir", "toss", "mix", "combine", "blend", "pour", "add",
    "serve", "season", "sprinkle", "spread", "place", "put", "remove", "transfer", "discard", "reserve",
    "return", "divide", "shape", "roll", "knead", "rinse", "wash", "pat", "dry", "trim", "pit", "core",
    "seed", "stem", "cover", "wrap", "refrigerate", "store", "let", "allow", "leave",
    // "al dente", "à la"
    "al", "à", "la",
];

fn is_prose_word(w: &str) -> bool {
    let lw = w.to_lowercase();
    PROSE_WORDS.contains(&lw.as_str())
        || (lw.len() > 3 && (lw.ends_with("ly") || lw.ends_with("ed")))
        || (lw.len() > 4 && lw.ends_with("ing"))
}

/// An unbraced `@word` or `#word` followed on the same line by spaces and another word: the
/// parser takes only the first word (`#stand mixer` is cookware "stand"). Silent when the
/// next word reads as prose (see [`PROSE_WORDS`]) or anything but a space follows.
fn check_multiword(out: &mut Out, kind: &str, s: usize, e: usize) {
    let src = out.src;
    let after = &src[e..];
    let gap = after.len() - after.trim_start_matches([' ', '\t']).len();
    if gap == 0 {
        return;
    }
    let rest = &after[gap..];
    let word_len: usize = rest
        .char_indices()
        .take_while(|(_, c)| c.is_alphabetic() || *c == '-' || *c == '\'')
        .last()
        .map_or(0, |(i, c)| i + c.len_utf8());
    let word = rest[..word_len].trim_end_matches(['-', '\'']);
    if word.is_empty() || !rest.starts_with(|c: char| c.is_alphabetic()) || is_prose_word(word) {
        return;
    }
    // Ingredients are stricter than cookware: an unbraced `@word` is often the subject or
    // object of a verb ("let @dough proof for an hour"), and unbraced multi-word ingredients
    // are rare in practice. The next word must also end the phrase: punctuation, the end of
    // the line, or a connecting word ("@olive oil and", "@olive oil.").
    if kind == "ingredient" {
        let after_word = &rest[word.len()..];
        let ends_phrase = match after_word.chars().next() {
            None | Some('\n' | '\r' | ',' | '.' | ';' | ':' | ')' | '!' | '?') => true,
            Some(' ' | '\t') => {
                let next: String = after_word.trim_start_matches([' ', '\t']).chars().take_while(|c| c.is_alphabetic()).collect();
                const CONNECTORS: &[&str] = &["and", "or", "with", "to", "in", "into", "until", "over", "on", "for", "from", "then"];
                CONNECTORS.contains(&next.to_lowercase().as_str())
            }
            _ => false,
        };
        if !ends_phrase {
            return;
        }
    }
    let token = &src[s..e];
    let name = token.trim_start_matches(['@', '#', '&', '?', '-', '+']);
    let code = if kind == "cookware" { "cookware_multiword" } else { "ingredient_multiword" };
    out.push(
        code,
        s,
        format!("Only \"{name}\" is taken as the {kind}; write {token} {word}{{}} for a multi-word name."),
    );
}

/// Unit nouns, singular, lowercase, without a final `.`. Used to tell a real (multi-word)
/// unit from a unit with a note in it, and to find unit words in a quantity.
const UNIT_NOUNS: &[&str] = &[
    "cup", "c", "tablespoon", "tbsp", "tbs", "tbl", "tbsps", "teaspoon", "tsp", "tsps", "ounce", "oz", "pound",
    "lb", "lbs", "gram", "g", "gr", "kg", "kilogram", "kilo", "mg", "ml", "milliliter", "millilitre", "cl", "dl",
    "l", "liter", "litre", "quart", "qt", "pint", "pt", "gallon", "gal", "can", "jar", "package", "pkg",
    "packet", "pack", "bag", "box", "bottle", "container", "carton", "tub", "stick", "clove", "head", "bunch",
    "sprig", "stalk", "rib", "slice", "piece", "pinch", "dash", "handful", "leaf", "sheet", "loaf",
    "fillet", "filet", "strip", "cube", "drop", "scoop", "knob", "inch", "cm", "mm", "block", "envelope",
    "tin", "spoon", "spoonful", "glass", "mug", "shot", "splash", "bulb", "ear", "wedge", "sachet", "pouch",
    "cupful", "jigger", "dozen", "batch", "serving", "portion",
];

/// Words that may come before a unit noun in a multi-word unit (`fl oz`, `heaping tablespoon`).
const UNIT_MODIFIERS: &[&str] = &[
    "fl", "fluid", "heaping", "heaped", "level", "scant", "rounded", "generous", "small", "medium", "large",
    "extra-large", "x-large", "big", "full", "half", "whole",
];

fn unit_noun(w: &str) -> bool {
    let w = w.trim_end_matches('.').to_lowercase();
    if UNIT_NOUNS.contains(&w.as_str()) {
        return true;
    }
    w.strip_suffix("es").is_some_and(|s| UNIT_NOUNS.contains(&s))
        || w.strip_suffix('s').is_some_and(|s| UNIT_NOUNS.contains(&s))
        || matches!(w.as_str(), "leaves" | "loaves" | "knives")
}

/// Containers that come in sizes (`a 14.5 oz can`).
fn container_noun(w: &str) -> bool {
    let w = w.trim_end_matches('.').to_lowercase();
    let w = w.strip_suffix("es").filter(|s| *s == "box" || *s == "pouch").map(str::to_string).unwrap_or(w);
    let w = w.strip_suffix('s').unwrap_or(&w);
    matches!(
        w,
        "can" | "jar" | "package" | "pkg" | "packet" | "pack" | "bag" | "box" | "bottle" | "container" | "carton"
            | "tub" | "tin" | "envelope" | "pouch" | "sachet" | "block" | "stick"
    )
}

/// Units of weight or volume: a range up to one of these may be a package size (`1-28%oz`).
fn size_unit(w: &str) -> bool {
    let w = w.trim().trim_end_matches('.').to_lowercase();
    let w = w.strip_suffix('s').filter(|s| s.len() > 1).unwrap_or(&w);
    matches!(
        w,
        "oz" | "ounce" | "fl oz" | "fluid ounce" | "g" | "gram" | "gr" | "kg" | "kilogram" | "ml" | "milliliter"
            | "millilitre" | "l" | "liter" | "litre" | "lb" | "pound" | "cl" | "dl"
    )
}

fn unit_modifier(w: &str) -> bool {
    UNIT_MODIFIERS.contains(&w.trim_end_matches('.').to_lowercase().as_str())
}

/// True for a unit of several words that is a unit: modifiers then a unit noun.
fn multiword_unit_ok(words: &[&str]) -> bool {
    match words.split_last() {
        Some((last, init)) => unit_noun(last) && init.iter().all(|w| unit_modifier(w)),
        None => true,
    }
}

fn starts_with_number(q: &str) -> bool {
    q.trim_start_matches('=').trim_start().starts_with(|c: char| c.is_ascii_digit() || "¼½¾⅓⅔⅛⅜⅝⅞".contains(c))
}

/// `@name{q%u}(note)` as text, for suggested fixes.
fn token_text(name: &str, q: &str, unit: &str, note: &str) -> String {
    let inner = if unit.is_empty() { q.to_string() } else { format!("{q}%{unit}") };
    if note.is_empty() { format!("@{name}{{{inner}}}") } else { format!("@{name}{{{inner}}}({note})") }
}

fn join_note(parts: &[&str], existing: Option<&str>) -> String {
    let mut v: Vec<&str> = parts.iter().map(|p| p.trim()).filter(|p| !p.is_empty()).collect();
    if let Some(n) = existing.map(str::trim).filter(|n| !n.is_empty()) {
        v.push(n);
    }
    v.join(", ")
}

fn check_amount(out: &mut Out, at: usize, name: &str, quantity: Option<&str>, unit: Option<&str>, note: Option<&str>) {
    let q = quantity.unwrap_or("").trim();
    // an unclosed `{` swallowed text up to a later `}`: cooklang::lint reports that as an error
    if q.contains(['{', '~', '@', '#']) || unit.is_some_and(|u| u.contains(['{', '~', '@', '#'])) {
        return;
    }
    if let Some(u) = unit {
        if check_unit(out, at, name, q, u, note) {
            return;
        }
    }
    if q.is_empty() {
        return;
    }
    if starts_with_number(q) && check_quantity_units(out, at, name, q, unit, note) {
        return;
    }
    check_suspicious(out, at, name, q, unit, note);
}

/// The unit holds more than a unit. Returns true when it reported.
fn check_unit(out: &mut Out, at: usize, name: &str, q: &str, u: &str, note: Option<&str>) -> bool {
    let raw = format!("{q}%{u}");
    if u.contains(['%', '/']) {
        // `cups/6 3/4%ounces/192%grams`: keep the first amount, note the others
        let first = u.split(['/', '%']).next().unwrap_or("").trim();
        let others = u[first.len()..].trim_start_matches(['/', ' ']).replace('%', " ");
        let fix = token_text(name, q, first, &join_note(&[&others], note));
        out.push(
            "unit_has_amounts",
            at,
            format!("The unit in {{{raw}}} holds more than one amount; keep one quantity and unit and move the rest to a note, e.g. {fix}."),
        );
        return true;
    }
    let words: Vec<&str> = u.split_whitespace().collect();
    let has_paren = u.contains(['(', ')', ',']);
    if !has_paren && (words.len() <= 1 || multiword_unit_ok(&words)) {
        return false;
    }
    // longest leading run of words that is a unit (at least the first word)
    let head_end = u.find(['(', ',']).unwrap_or(u.len());
    let head_words: Vec<&str> = u[..head_end].split_whitespace().collect();
    let mut keep = 1.min(head_words.len());
    for n in (2..=head_words.len()).rev() {
        if multiword_unit_ok(&head_words[..n]) {
            keep = n;
            break;
        }
    }
    let tail = u[head_end..].trim_matches(|c: char| c == '(' || c == ')' || c == ',' || c.is_whitespace());
    let tail = tail.replace(['(', ')'], "");
    // A size before a container (`14.5 oz can`, `14-ounce can`, `ounce can`): the container
    // is the unit and the size goes to the note. When the size has no number of its own
    // (`{8%ounce can}`), the quantity was the size: one container of that size.
    let fix = if head_words.len() >= 2 && head_words.last().is_some_and(|w| container_noun(w)) {
        let (container, size) = head_words.split_last().unwrap();
        let size = size.join(" ");
        if size.starts_with(|c: char| c.is_ascii_digit()) {
            token_text(name, q, container, &join_note(&[&size, &tail], note))
        } else {
            let sized = format!("{q} {size}");
            token_text(name, "1", container, &join_note(&[&sized, &tail], note))
        }
    } else {
        let unit_part = head_words[..keep].join(" ");
        let rest_words = head_words[keep..].join(" ");
        token_text(name, q, &unit_part, &join_note(&[&rest_words, &tail], note))
    };
    out.push(
        "unit_has_note",
        at,
        format!("The unit \"{u}\" in {{{raw}}} has words that are not a unit, which the page and shopping list then show as the unit; move them to a note, e.g. {fix}."),
    );
    true
}

/// A quantity that starts with a number and contains unit words or a parenthesis
/// (`8 ounces/226 grams`, `1 28 oz can`, `2 (15oz)`). Returns true when it reported.
fn check_quantity_units(out: &mut Out, at: usize, name: &str, q: &str, unit: Option<&str>, note: Option<&str>) -> bool {
    let has_paren = q.contains('(');
    let has_unit_word = q.split(|c: char| !c.is_alphabetic()).any(|w| !w.is_empty() && unit_noun(w));
    if !has_paren && !has_unit_word {
        return false;
    }
    // Build a suggestion: parenthesised parts and `/` alternatives become the note; the
    // leading number is the quantity; a unit noun at the end of the rest is the unit.
    let mut notes: Vec<String> = vec![];
    let mut main = String::new();
    let mut depth = 0usize;
    let mut cur = String::new();
    for c in q.chars() {
        match c {
            '(' => {
                depth += 1;
                if depth == 1 {
                    main.push_str(&cur);
                    cur.clear();
                    continue;
                }
            }
            ')' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    notes.push(cur.trim().to_string());
                    cur.clear();
                    continue;
                }
            }
            _ => {}
        }
        cur.push(c);
    }
    if depth > 0 {
        notes.push(cur.trim().to_string());
    } else {
        main.push_str(&cur);
    }
    // `8 ounces/226 grams`: the part after a `/` between words is another amount
    let mut main = main.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some(p) = main.find(|c: char| c.is_alphabetic()).and_then(|a| main[a..].find('/').map(|s| a + s)) {
        notes.push(main[p + 1..].trim().to_string());
        main.truncate(p);
    }
    let toks: Vec<&str> = main.split_whitespace().collect();
    // leading quantity: a number, or a whole number and a fraction (`1 1/2`)
    let mut n = 0;
    if toks.first().is_some_and(|t| t.chars().all(|c| c.is_ascii_digit() || "./-–¼½¾⅓⅔⅛⅜⅝⅞".contains(c))) {
        n = 1;
        if toks.len() > 1 && toks[1].contains('/') && toks[1].chars().all(|c| c.is_ascii_digit() || c == '/') {
            n = 2;
        }
    }
    let qty = toks[..n].join(" ");
    let mut rest: Vec<&str> = toks[n..].to_vec();
    let mut new_unit = unit.unwrap_or("").to_string();
    if new_unit.is_empty() && rest.last().is_some_and(|w| unit_noun(w) && !w.starts_with(|c: char| c.is_ascii_digit())) {
        new_unit = rest.pop().unwrap_or_default().to_string();
    }
    let rest = rest.join(" ");
    let mut note_parts: Vec<&str> = vec![rest.as_str()];
    note_parts.extend(notes.iter().map(String::as_str));
    let fix = token_text(name, if qty.is_empty() { q } else { &qty }, &new_unit, &join_note(&note_parts, note));
    let raw = match unit {
        Some(u) => format!("{q}%{u}"),
        None => q.to_string(),
    };
    out.push(
        "quantity_has_unit",
        at,
        format!("The quantity \"{q}\" in {{{raw}}} has unit words or sizes in it, so it neither scales nor shows a unit; write the amount as {{quantity%unit}} with sizes in a note, e.g. {fix}."),
    );
    true
}

/// Quantities that parse as something the writer did not mean: `2+` (not a number) and a
/// range like `1-28` whose top is many times its bottom (meant: one 28 oz can).
fn check_suspicious(out: &mut Out, at: usize, name: &str, q: &str, unit: Option<&str>, note: Option<&str>) {
    let raw = match unit {
        Some(u) => format!("{q}%{u}"),
        None => q.to_string(),
    };
    let u = unit.unwrap_or("");
    if let Some(num) = q.strip_suffix('+').map(str::trim) {
        if cooklang::parse_quantity(num).is_some() {
            let fix = token_text(name, num, u, &join_note(&["or more"], note));
            out.push(
                "quantity_suspicious",
                at,
                format!("The quantity \"{q}\" in {{{raw}}} is not a number, so it cannot scale; write the number and say \"or more\" in a note, e.g. {fix}."),
            );
        }
        return;
    }
    let body = q.trim_start_matches('=').trim();
    let Some(dash) = body.find(['-', '–']) else { return };
    let (lo, hi) = (&body[..dash], body[dash..].trim_start_matches(['-', '–']));
    let (Some(lo), Some(hi)) = (cooklang::parse_quantity(lo), cooklang::parse_quantity(hi)) else { return };
    if lo > 0.0 && lo <= 2.0 && hi >= 10.0 && hi >= 8.0 * lo {
        let lo_text = body[..dash].trim();
        if !size_unit(u) {
            out.push(
                "quantity_suspicious",
                at,
                format!("The quantity \"{q}\" in {{{raw}}} reads as a range from {lo_text} to {}; if you did not mean a range, write a single amount and put the rest in a note.", hi_text(body, dash)),
            );
            return;
        }
        let size = if u.is_empty() { hi_text(body, dash) } else { format!("{} {u}", hi_text(body, dash)) };
        let fix = token_text(name, lo_text, "can", &join_note(&[&size], note));
        out.push(
            "quantity_suspicious",
            at,
            format!("The quantity \"{q}\" in {{{raw}}} reads as a range from {lo_text} to {}; if you mean {lo_text} {size} can or package, write {fix}.", hi_text(body, dash)),
        );
    }
}

fn hi_text(body: &str, dash: usize) -> String {
    body[dash..].trim_start_matches(['-', '–']).trim().to_string()
}

/// `@A{..} or @B{..}`: two ingredients where the recipe means one of them.
fn check_alternative(out: &mut Out, segments: &[Segment], k: usize) {
    let (Some(Segment::Text { text }), Some(Segment::Ingredient { span: Some((_, e2)), name: b, .. })) =
        (segments.get(k + 1), segments.get(k + 2))
    else {
        return;
    };
    let Segment::Ingredient { span: Some((s1, _)), name: a, quantity, unit, .. } = &segments[k] else { return };
    let between = text.trim().trim_start_matches(',').trim();
    if !between.eq_ignore_ascii_case("or") {
        return;
    }
    // not the second half of a chain already reported (`@a or @b or @c` reports once)
    if k >= 2
        && matches!(&segments[k - 1], Segment::Text { text } if text.trim().trim_start_matches(',').trim().eq_ignore_ascii_case("or"))
        && matches!(&segments[k - 2], Segment::Ingredient { .. })
    {
        return;
    }
    let src = out.src;
    let shown = src.get(*s1..*e2).unwrap_or("").to_string();
    let fix = token_text(a, quantity.as_deref().unwrap_or(""), unit.as_deref().unwrap_or(""), &format!("or {b}"));
    let fix = if quantity.is_none() && unit.is_none() { format!("@{a}{{}}(or {b})") } else { fix };
    out.push(
        "alternative_ingredients",
        *s1,
        format!("\"{shown}\" puts both on the shopping list; mark one ingredient and name the other in its note, e.g. {fix}."),
    );
}

// ----------------------------------------------------------------------------
// `>` note lines
// ----------------------------------------------------------------------------

/// Ingredient, cookware or timer markup on a `>` note line: notes are shown as written, so
/// the page shows `@queso fresco{}` literally. One finding per line. Lines are classified
/// the way [`cooklang::parse`] does (front matter, block comments, `>>` metadata skipped).
fn check_notes(out: &mut Out) {
    let src = out.src;
    let body_start = metadata_edit::read_front_matter(src).map_or(metadata_edit::bom_len(src), |(b, _)| b);
    let mut pos = body_start;
    let mut lines = cooklang::LineClassifier::default();
    for line in src[body_start..].split_inclusive('\n') {
        if out.full() {
            return;
        }
        let line_start = pos;
        pos += line.len();
        let content = line.trim_end_matches(['\n', '\r']);
        if lines.classify(content) == cooklang::LineKind::Note {
            let trimmed = content.trim_start();
            let base = line_start + (content.len() - trimmed.len()) + 1;
            report_note_markup(out, &trimmed[1..], base);
        }
    }
}

fn report_note_markup(out: &mut Out, text: &str, base: usize) {
    let src = out.src;
    for seg in cooklang::parse_inline(text, base) {
        let span = match &seg {
            Segment::Ingredient { span, .. } | Segment::Cookware { span, .. } | Segment::Timer { span, .. } => *span,
            _ => None,
        };
        let Some((s, e)) = span else { continue };
        // only braced tokens: `@kingarthurbaking` or `#vegan` in a note is a handle or a
        // hashtag, not markup someone meant for a step
        let braced = match &seg {
            Segment::Ingredient { braced, .. } | Segment::Cookware { braced, .. } => *braced,
            _ => true,
        };
        if !braced {
            continue;
        }
        // `me@example.com` is an address, not markup
        if src[..s].chars().next_back().is_some_and(|c| c.is_alphanumeric()) {
            continue;
        }
        let shown = &src[s..e];
        let kind = match seg {
            Segment::Ingredient { .. } => "ingredient",
            Segment::Cookware { .. } => "cookware",
            _ => "timer",
        };
        out.push(
            "markup_in_note",
            s,
            format!("Notes (lines starting with >) are shown as written, so \"{shown}\" appears literally on the page; write plain words in the note or move the {kind} into a step."),
        );
        return;
    }
}

// ----------------------------------------------------------------------------
// Title
// ----------------------------------------------------------------------------

/// Short all-capital words that are fine in a title (acronyms, numerals).
const ACRONYMS: &[&str] = &[
    "BBQ", "BLT", "PB", "PBJ", "NY", "NYC", "USA", "US", "UK", "IPA", "DIY", "TV", "OG", "XL", "XXL", "II", "III",
    "IV", "VI", "MSG", "KFC", "LA", "GF", "DF", "AB", "OK", "BLTS",
];

fn check_title(out: &mut Out, recipe: &cooklang::Recipe) {
    let Some(title) = cooklang::meta_value(&recipe.metadata, &["title"]) else { return };
    let at = title_position(out.src);
    let quotes = ['"', '\'', '“', '”', '‘', '’', '«', '»', '„'];
    let mut chars = title.chars();
    if title.chars().count() >= 2
        && chars.next().is_some_and(|c| quotes.contains(&c))
        && chars.next_back().is_some_and(|c| quotes.contains(&c))
    {
        let inner = title.trim_matches(|c| quotes.contains(&c)).trim();
        let msg = format!("The title {title} has literal quote marks that show on the page; write title: {inner}.");
        push_meta(out, "title_quoted", at, msg);
        return;
    }
    if title.chars().any(|c| c.is_lowercase()) {
        return;
    }
    // all-capital words that are not known acronyms; one short word alone ("BOM", "7 UP")
    // may well be an acronym or a brand, so it takes a word of four letters or two words
    let caps: Vec<&str> = title
        .split(|c: char| !c.is_alphabetic())
        .filter(|w| w.chars().count() >= 2 && w.chars().all(|c| c.is_uppercase()) && !ACRONYMS.contains(w))
        .collect();
    if !(caps.len() >= 2 || caps.iter().any(|w| w.chars().count() >= 4)) {
        return;
    }
    let fixed = title
        .split(' ')
        .map(|w| {
            let letters: String = w.chars().filter(|c| c.is_alphabetic()).collect();
            if ACRONYMS.contains(&letters.as_str()) {
                return w.to_string();
            }
            let mut first = true;
            w.chars()
                .map(|c| {
                    if c.is_alphabetic() {
                        let r: String = if first { c.to_uppercase().collect() } else { c.to_lowercase().collect() };
                        first = false;
                        r
                    } else {
                        c.to_string()
                    }
                })
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join(" ");
    let msg = format!("The title \"{title}\" is in all capitals; write it in normal capitalisation, e.g. \"{fixed}\".");
    push_meta(out, "title_all_caps", at, msg);
}

fn push_meta(out: &mut Out, code: &str, at: Option<usize>, msg: String) {
    match at {
        Some(at) => out.push(code, at, msg),
        None => out.items.push(RecipeWarning { code: code.into(), message: one_line(&msg), line: None, column: None }),
    }
}

/// Byte offset of the value of the `title` key: in the front matter, else on a `>>` line.
fn title_position(src: &str) -> Option<usize> {
    let body_start = metadata_edit::read_front_matter(src).map(|(b, _)| b);
    let mut pos = 0;
    let mut in_front = body_start.is_some();
    let mut first = true;
    for line in src.split_inclusive('\n') {
        let line_start = pos;
        pos += line.len();
        let content = line.trim_end_matches(['\n', '\r']);
        if first {
            first = false;
            if in_front {
                continue; // the opening `---`
            }
        }
        if in_front && body_start.is_some_and(|b| line_start >= b) {
            in_front = false;
        }
        let (key_part, off) = if in_front {
            (content, 0)
        } else if let Some(r) = content.trim_start().strip_prefix(">>") {
            (r, content.len() - r.len())
        } else {
            continue;
        };
        if let Some((k, v)) = key_part.split_once(':') {
            if metadata_edit::norm_key(k) == "title" {
                let lead = v.len() - v.trim_start().len();
                return Some(line_start + off + k.len() + 1 + lead);
            }
        }
    }
    None
}
