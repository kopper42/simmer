//! schema.org Recipe -> draft, without AI.
//!
//! The ingredient list of a page is free text ("2 cups flour") and the Cooklang body needs
//! the ingredients inline in the steps. This is done literally: each line is parsed
//! ([`super::ingredients::parse_line`]); its first mention by name in the step text becomes
//! `@name{qty%unit}`; ingredients no step names go into a first "Gather ..." step, so every
//! ingredient keeps its quantity; every guess is named in a warning. A line of the list that
//! is a heading ("For the dough:", "FILLING") is left out. Nothing is invented: a
//! quantity is only ever copied from the ingredient line.

use super::ingredients::{parse_line, IngredientLine};
use super::jsonld::{servings_from_yield, Instruction, LdRecipe};
use super::{cap_chars, one_line, Draft, AUTHOR_MAX, SERVINGS_TEXT_MAX};

/// Most tags taken from a page's `keywords`.
const MAX_KEYWORD_TAGS: usize = 8;

/// Step text as plain Cooklang text: nothing in it may be read as markup. `{}` become
/// parentheses, a `@`/`#` directly before a word gets a space, `--` (comment) and `[-`
/// (block comment) are broken up, and a line start that means a note, section or metadata
/// (`>`, `=`) is removed.
pub fn plain_cooklang_text(s: &str) -> String {
    let s = one_line(s).replace('{', "(").replace('}', ")").replace("--", "–").replace("[-", "[ -").replace("-]", "- ]");
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        out.push(c);
        if (c == '@' || c == '#' || c == '~') && chars.peek().is_some_and(|n| n.is_alphanumeric() || matches!(n, '.' | '&' | '?' | '+' | '-' | '{')) {
            out.push(' ');
        }
    }
    out.trim_start_matches(|c: char| c == '>' || c == '=' || c.is_whitespace()).trim_end_matches(|c: char| c == '=' || c.is_whitespace()).to_string()
}

/// Note text (the line after `> `): cleaned like step text ([`plain_cooklang_text`]), except
/// that a `#` before a number stays as the page writes it ("add it in step #3"): cookware
/// whose name starts with a digit needs braces, and the cleaning leaves none.
fn plain_note_text(s: &str) -> String {
    let t = plain_cooklang_text(s);
    let mut out = String::with_capacity(t.len());
    let mut chars = t.chars().peekable();
    while let Some(c) = chars.next() {
        out.push(c);
        if c == '#' && chars.peek() == Some(&' ') {
            let mut ahead = chars.clone();
            ahead.next();
            if ahead.peek().is_some_and(char::is_ascii_digit) {
                chars.next();
            }
        }
    }
    out
}

#[derive(Debug, Clone)]
enum Piece {
    Text(String),
    Token(String),
}

/// A step being marked up: plain text pieces, and tokens already placed (never searched again).
#[derive(Debug, Clone)]
struct MarkedStep {
    pieces: Vec<Piece>,
}

impl MarkedStep {
    fn render(&self) -> String {
        self.pieces.iter().map(|p| match p { Piece::Text(t) | Piece::Token(t) => t.as_str() }).collect()
    }

    /// Replace the first whole-word, case-insensitive occurrence of `phrase` in the text
    /// pieces with `token`. When the mention is directly preceded by one of `amounts` (the
    /// ingredient's own quantity as the page writes it, e.g. "100g "), that is taken into the
    /// token too, so the amount is not written twice. True when found.
    fn place(&mut self, phrase: &str, token: &str, amounts: &[String]) -> bool {
        for k in 0..self.pieces.len() {
            let Piece::Text(t) = &self.pieces[k] else { continue };
            if let Some((mut a, b)) = find_word(t, phrase) {
                for amt in amounts {
                    let before = t[..a].strip_suffix(' ').unwrap_or(&t[..a]);
                    if before.len() >= amt.len()
                        && before.is_char_boundary(before.len() - amt.len())
                        && before[before.len() - amt.len()..].eq_ignore_ascii_case(amt)
                        && before[..before.len() - amt.len()].chars().next_back().is_none_or(|c| !c.is_alphanumeric() && c != '/' && c != '.')
                    {
                        a = before.len() - amt.len();
                        break;
                    }
                }
                let (before, after) = (t[..a].to_string(), t[b..].to_string());
                let mut repl = vec![];
                if !before.is_empty() {
                    repl.push(Piece::Text(before));
                }
                repl.push(Piece::Token(token.to_string()));
                if !after.is_empty() {
                    repl.push(Piece::Text(after));
                }
                self.pieces.splice(k..=k, repl);
                return true;
            }
        }
        false
    }
}

/// Byte range of the first case-insensitive occurrence of `phrase` in `text` that is a
/// whole word (no letter or digit right before or after).
fn find_word(text: &str, phrase: &str) -> Option<(usize, usize)> {
    let want = phrase.to_lowercase();
    if want.is_empty() {
        return None;
    }
    let n_chars = want.chars().count();
    for (i, _) in text.char_indices() {
        let mut end = i;
        let mut count = 0;
        for (off, c) in text[i..].char_indices() {
            if count == n_chars {
                break;
            }
            end = i + off + c.len_utf8();
            count += 1;
        }
        if count < n_chars {
            return None;
        }
        if text[i..end].to_lowercase() != want {
            continue;
        }
        let before_ok = text[..i].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
        let after_ok = text[end..].chars().next().is_none_or(|c| !c.is_alphanumeric());
        if before_ok && after_ok {
            return Some((i, end));
        }
    }
    None
}

/// The ways a page writes an ingredient's amount right before its name ("100g", "1 tbsp",
/// "2 cups of", "2"), longest first.
fn amount_spellings(l: &IngredientLine) -> Vec<String> {
    let Some(q) = &l.quantity else { return vec![] };
    let mut v = vec![];
    if let Some(u) = &l.unit {
        for form in [format!("{q} {u} of"), format!("{q}{u} of"), format!("{q} {u}."), format!("{q} {u}"), format!("{q}{u}")] {
            v.push(form);
        }
    } else {
        v.push(q.clone());
    }
    v
}

/// Last words that do not name an ingredient on their own ("sliced", "juices"): never used
/// as a shorter name.
const NOT_A_HEAD: &[&str] = &[
    "diced", "sliced", "chopped", "minced", "grated", "crushed", "peeled", "melted", "softened", "juice", "juices", "zest", "large", "small", "medium", "fresh",
    "extra", "cooked", "uncooked", "divided", "powder", "leaves", "seeds", "oil", "sauce", "stock", "broth", "paste", "cream", "water", "mix", "pieces", "can",
];

/// A name of more words than this is a name with a note run into it ("salted butter Half a
/// cup can be used for softer rolls"): it is never matched by a shorter form, since its last
/// words say nothing about the ingredient.
const MAX_WORDS_FOR_SHORT: usize = 5;

/// True for a line of an ingredient list that is a heading, not an ingredient: no digit, and
/// either it ends with a colon ("For the dough:") or all its letters are capitals ("DOUGH").
/// The second kind counts only when the list has two or more of them (`caps_headings`), so a
/// single "MSG" stays an ingredient.
fn is_heading(line: &str, caps_headings: bool) -> bool {
    let t = one_line(line);
    let t = t.trim_matches(|c: char| matches!(c, '*' | '_' | '#' | '-' | '=') || c.is_whitespace());
    if t.chars().any(|c| c.is_ascii_digit()) || t.chars().filter(|c| c.is_alphabetic()).count() < 3 {
        return false;
    }
    t.ends_with(':') || (caps_headings && is_all_caps(t))
}

fn is_all_caps(t: &str) -> bool {
    !t.chars().any(|c| c.is_ascii_digit()) && t.chars().filter(|c| c.is_alphabetic()).count() >= 3 && t.chars().filter(|c| c.is_alphabetic()).all(char::is_uppercase)
}

/// Singular/plural spellings of the last word of `name` ("eggs" <-> "egg", "berries" <->
/// "berry", "tomatoes" <-> "tomato").
fn number_variants(name: &str) -> Vec<String> {
    let (head, last) = match name.rsplit_once(' ') {
        Some((h, l)) => (format!("{h} "), l.to_string()),
        None => (String::new(), name.to_string()),
    };
    let l = last.to_lowercase();
    let mut v = vec![];
    if let Some(s) = l.strip_suffix("ies") {
        v.push(format!("{s}y"));
    }
    if let Some(s) = l.strip_suffix("oes") {
        v.push(format!("{s}o"));
    }
    if let Some(s) = l.strip_suffix("es").filter(|s| s.ends_with(['s', 'x', 'z']) || s.ends_with("ch") || s.ends_with("sh")) {
        v.push(s.to_string());
    }
    if let Some(s) = l.strip_suffix('s').filter(|s| !s.ends_with('s')) {
        v.push(s.to_string());
    }
    if let Some(s) = l.strip_suffix('y') {
        v.push(format!("{s}ies"));
    }
    if l.ends_with('o') {
        v.push(format!("{l}es"));
    }
    if l.ends_with(['s', 'x', 'z']) || l.ends_with("ch") || l.ends_with("sh") {
        v.push(format!("{l}es"));
    } else if !l.ends_with('y') {
        v.push(format!("{l}s"));
    }
    v.into_iter().filter(|w| w.len() > 1 && *w != l).map(|w| format!("{head}{w}")).collect()
}

/// The result of converting a page's structured data.
pub struct Converted {
    pub draft: Draft,
    pub warnings: Vec<String>,
    /// The body without the page's recipe-card notes, when notes were added
    /// ([`LdRecipe::notes`]): the draft to fall back to should the notes make it fail a check.
    pub body_without_notes: Option<String>,
}

/// Convert a schema.org Recipe into a draft. `page_url` becomes the draft's `source`.
/// Returns `None` when the data has no name or no ingredients.
pub fn structured_draft(r: &LdRecipe, page_url: &str) -> Option<Converted> {
    structured_draft_from(r, page_url, Material::Page)
}

/// Where the structured data came from: the warnings speak of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Material {
    /// A web page's schema.org data (a draft). A recipe without ingredients is not converted.
    Page,
    /// A file of another recipe app (Import, `src/import_formats`). A recipe without
    /// ingredients is converted when it has steps.
    File,
}

/// [`structured_draft`] for data from `material`.
pub fn structured_draft_from(r: &LdRecipe, page_url: &str, material: Material) -> Option<Converted> {
    let title = r.name.clone().filter(|t| !t.trim().is_empty())?;
    if r.ingredients.is_empty() && (material == Material::Page || r.instructions.is_empty()) {
        return None;
    }
    let (the, the_s) = match material {
        Material::Page => ("The page", "the page's"),
        Material::File => ("The file", "the file's"),
    };
    let first = match material {
        Material::Page => "Converted from the page's schema.org recipe data without AI. Ingredient lines were split into quantity, unit and name by a simple parser and placed at their first mention in the steps; check the ingredients.",
        Material::File => "Converted to Cooklang without AI. Ingredient lines were split into quantity, unit and name by a simple parser and placed at their first mention in the steps; check the ingredients.",
    };
    let mut warnings = vec![first.to_string()];

    // ingredients
    let caps_headings = r.ingredients.iter().filter(|l| is_all_caps(one_line(l).trim())).count() >= 2;
    let headings: Vec<String> = r.ingredients.iter().filter(|l| is_heading(l, caps_headings)).map(|l| plain_cooklang_text(l)).collect();
    let lines: Vec<IngredientLine> = r.ingredients.iter().filter(|l| !is_heading(l, caps_headings)).map(|l| parse_line(l)).collect();
    let usable: Vec<usize> = (0..lines.len()).filter(|&i| !lines[i].name.is_empty()).collect();
    let unusable: Vec<String> = lines.iter().filter(|l| l.name.is_empty()).map(|l| plain_cooklang_text(&l.original)).filter(|s| !s.is_empty()).collect();

    // steps (sections and tips stay in place)
    enum Block {
        Section(String),
        Step(MarkedStep),
        Tip(String),
    }
    let mut blocks: Vec<Block> = vec![];
    for ins in &r.instructions {
        match ins {
            Instruction::Section(s) => {
                let n = plain_cooklang_text(s).replace('=', " ");
                let n = one_line(&n);
                if !n.is_empty() {
                    blocks.push(Block::Section(n));
                }
            }
            Instruction::Step(s) => {
                let t = plain_cooklang_text(s);
                if !t.is_empty() {
                    blocks.push(Block::Step(MarkedStep { pieces: vec![Piece::Text(t)] }));
                }
            }
            Instruction::Tip(s) => {
                let t = plain_cooklang_text(s);
                if !t.is_empty() {
                    blocks.push(Block::Tip(t));
                }
            }
        }
    }

    // place each ingredient at its first mention; longest names first, so "brown sugar"
    // claims its words before "sugar" looks
    let last_word = |n: &str| n.rsplit(' ').next().unwrap_or(n).to_lowercase();
    let word_count = |n: &str| n.split(' ').count();
    let mut order = usable.clone();
    order.sort_by_key(|&i| std::cmp::Reverse(lines[i].name.chars().count()));
    let mut placed = vec![false; lines.len()];
    let mut shortened: Vec<String> = vec![];
    let place_in = |blocks: &mut Vec<Block>, phrase: &str, l: &IngredientLine| -> bool {
        let (token, amounts) = (l.markup(), amount_spellings(l));
        for b in blocks.iter_mut() {
            if let Block::Step(st) = b
                && st.place(phrase, &token, &amounts)
            {
                return true;
            }
        }
        false
    };
    // 1. by the whole name
    for &i in &order {
        let l = &lines[i];
        let candidates = std::iter::once(l.name.clone()).chain(number_variants(&l.name));
        for phrase in candidates {
            if place_in(&mut blocks, &phrase, l) {
                placed[i] = true;
                break;
            }
        }
    }
    // 2. by the end of the name: "packed brown sugar" as "brown sugar", then as its last word
    // ("all-purpose flour" as "flour"). Only when no other ingredient that is still to be
    // placed could be meant by the same words.
    let ends_with_words = |name: &str, phrase: &str| {
        let (n, p) = (name.to_lowercase(), phrase.to_lowercase());
        n == p || n.ends_with(&format!(" {p}"))
    };
    // (all the longer endings first, so "sugar" is free for the granulated sugar once the
    // brown sugar has its place)
    for (heads_round, &i) in [false, true].into_iter().flat_map(|h| order.iter().map(move |i| (h, i))) {
        let l = &lines[i];
        let words: Vec<&str> = l.name.split(' ').collect();
        if placed[i] || words.len() < 2 || words.len() > MAX_WORDS_FOR_SHORT {
            continue;
        }
        let starts = if heads_round { words.len() - 1..words.len() } else { 1..words.len() - 1 };
        'found: for start in starts {
            let phrase = words[start..].join(" ");
            let head = last_word(&phrase);
            if heads_round && (head.chars().count() <= 2 || NOT_A_HEAD.contains(&head.as_str())) {
                break;
            }
            if usable.iter().any(|&j| j != i && !placed[j] && ends_with_words(&lines[j].name, &phrase)) {
                continue;
            }
            for cand in std::iter::once(phrase.clone()).chain(number_variants(&phrase)) {
                if place_in(&mut blocks, &cand, l) {
                    placed[i] = true;
                    shortened.push(format!("{} (as \"{cand}\")", l.name));
                    break 'found;
                }
            }
        }
    }
    // 3. several ingredients that end in the same word ("salted butter" for the dough, the
    // filling and the frosting) and that many steps naming it: one each, in the list's order
    let mut in_order: Vec<String> = vec![];
    let mut heads: Vec<String> = vec![];
    for &i in &usable {
        let head = last_word(&lines[i].name);
        if !placed[i] && !heads.contains(&head) {
            heads.push(head);
        }
    }
    for head in heads {
        let group: Vec<usize> = usable.iter().copied().filter(|&i| !placed[i] && last_word(&lines[i].name) == head).collect();
        if group.len() < 2 || head.chars().count() <= 2 || NOT_A_HEAD.contains(&head.as_str()) || group.iter().any(|&i| word_count(&lines[i].name) > MAX_WORDS_FOR_SHORT) {
            continue;
        }
        let phrases: Vec<String> = std::iter::once(head.clone()).chain(number_variants(&head)).collect();
        let mentions = |st: &MarkedStep| st.pieces.iter().any(|p| matches!(p, Piece::Text(t) if phrases.iter().any(|ph| find_word(t, ph).is_some())));
        let steps_naming: Vec<usize> = (0..blocks.len()).filter(|&k| matches!(&blocks[k], Block::Step(st) if mentions(st))).collect();
        if steps_naming.len() != group.len() {
            continue;
        }
        for (&i, &k) in group.iter().zip(&steps_naming) {
            let l = &lines[i];
            let (token, amounts) = (l.markup(), amount_spellings(l));
            if let Block::Step(st) = &mut blocks[k]
                && phrases.iter().any(|ph| st.place(ph, &token, &amounts))
            {
                placed[i] = true;
            }
        }
        in_order.push(format!("{} (\"{head}\")", group.iter().map(|&i| lines[i].name.as_str()).collect::<Vec<_>>().join(", ")));
    }
    let gather: Vec<String> = usable.iter().filter(|&&i| !placed[i]).map(|&i| lines[i].markup()).collect();
    let gather_names: Vec<String> = usable.iter().filter(|&&i| !placed[i]).map(|&i| lines[i].name.clone()).collect();

    // body (the author is a draft field now, not a note in the method)
    let mut paras: Vec<String> = vec![];
    if !gather.is_empty() || !unusable.is_empty() {
        let mut s = String::new();
        if !gather.is_empty() {
            s.push_str(&format!("Gather {}.", gather.join(", ")));
        }
        if !unusable.is_empty() {
            if !s.is_empty() {
                s.push(' ');
            }
            s.push_str(&format!("Also: {}.", unusable.join("; ")));
        }
        paras.push(s);
    }
    let mut steps = 0;
    for b in &blocks {
        match b {
            Block::Section(n) => paras.push(format!("== {n} ==")),
            Block::Step(st) => {
                steps += 1;
                paras.push(st.render());
            }
            Block::Tip(t) => paras.push(format!("> {t}")),
        }
    }
    // the notes of a web page's recipe card, after the steps, as note lines like the tips
    // (never searched for ingredients); one the page's data already has as a tip is not repeated
    let mut body_without_notes = None;
    if material == Material::Page && !r.notes.is_empty() {
        let key = |t: &str| t.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
        let mut seen: Vec<String> = blocks.iter().filter_map(|b| if let Block::Tip(t) = b { Some(key(t)) } else { None }).collect();
        let before = paras.len();
        for n in &r.notes {
            let t = plain_note_text(n);
            let k = key(&t);
            if k.is_empty() || seen.contains(&k) {
                continue;
            }
            seen.push(k);
            paras.push(format!("> {t}"));
        }
        if paras.len() > before {
            body_without_notes = Some(format!("{}\n", paras[..before].join("\n\n")));
        }
    }
    let body = format!("{}\n", paras.join("\n\n"));

    if !gather_names.is_empty() {
        warnings.push(format!("Not mentioned by name in any step, so listed in a first \"Gather\" step: {}.", gather_names.join(", ")));
    }
    if !shortened.is_empty() {
        warnings.push(format!("Matched to a shorter name in the steps (check these): {}.", shortened.join(", ")));
    }
    if !in_order.is_empty() {
        warnings.push(format!("Several ingredients are named by the same word in the steps; they were placed in the order of the ingredient list (check these): {}.", in_order.join("; ")));
    }
    if !headings.is_empty() {
        warnings.push(format!("These lines of the ingredient list read as headings and were left out: {}.", headings.join("; ")));
    }
    if !unusable.is_empty() {
        warnings.push(format!("These ingredient lines could not be read as ingredients and are kept as plain text in the first step: {}.", unusable.join("; ")));
    }
    if steps == 0 {
        warnings.push(match material {
            Material::Page => "The page's recipe data has no steps; only the ingredients were taken.".to_string(),
            Material::File => "The file has no steps; only the ingredients were taken.".to_string(),
        });
    }

    // servings, times: the number only for one plain number of servings, else the yield as text
    let mut servings_text = None;
    let servings = match r.yield_text.as_deref() {
        None => {
            warnings.push(format!("{the} did not say how many servings."));
            None
        }
        Some(y) => match servings_from_yield(y) {
            Some(n) => Some(n),
            None => {
                // without "Serves" / "Makes": the page shows "Serves 2-3" / "Makes 15 rolls" itself
                let y = cap_chars(&one_line(crate::cooklang::strip_yield_word(y)), SERVINGS_TEXT_MAX);
                warnings.push(format!("{the} gives the yield as \"{}\", which is not a number of servings; it is kept as the servings text.", cap_chars(&one_line(r.yield_text.as_deref().unwrap_or_default()), 60)));
                servings_text = Some(y);
                None
            }
        },
    };
    let sane = |m: Option<i32>| m.filter(|m| (1..=10_080).contains(m));
    let prep_minutes = sane(r.prep_minutes);
    let cook_minutes = sane(r.cook_minutes);
    if prep_minutes.is_none() && cook_minutes.is_none() {
        if let Some(t) = sane(r.total_minutes) {
            warnings.push(format!("{the} gives only a total time of {t} minutes; prep and cook time are left empty."));
        }
    }

    // keywords that only repeat the title or the author are not tags
    let title_l = title.to_lowercase();
    let author_l = r.author.as_deref().unwrap_or("").to_lowercase();
    let mut tags: Vec<String> = vec![];
    for k in r.keywords.iter().map(|k| k.to_lowercase()) {
        if k != title_l && k != author_l && !tags.contains(&k) {
            tags.push(k);
        }
    }
    let mut extra_keywords: Vec<String> = vec![];
    if tags.len() > MAX_KEYWORD_TAGS {
        warnings.push(format!("{the} lists {} keywords; only the first {MAX_KEYWORD_TAGS} were taken as tags.", tags.len()));
        extra_keywords = tags.split_off(MAX_KEYWORD_TAGS);
    }
    // suggestion candidates (the service keeps only existing labels, see `ai::Labels::structured`):
    // cuisines, categories and the keywords not taken as tags
    let suggested_tags: Vec<String> = r.cuisines.iter().chain(&r.categories).cloned().chain(extra_keywords).collect();
    let suggested_categories: Vec<String> = r.categories.iter().chain(&r.cuisines).cloned().collect();
    if !tags.is_empty() {
        warnings.push(format!("Tags were taken from {the_s} keywords; check them."));
    }

    let draft = Draft {
        title: cap_chars(&title, 200),
        description: r.description.clone().map(|d| cap_chars(&d, 2000)),
        author: r.author.as_deref().map(one_line).filter(|a| !a.is_empty()).map(|a| cap_chars(&a, AUTHOR_MAX)),
        servings,
        servings_text,
        prep_minutes,
        cook_minutes,
        source: Some(page_url.to_string()),
        tags,
        categories: r.categories.clone(),
        suggested_tags,
        suggested_categories,
        body,
        image: None,
        image_generated: false,
        source_images: vec![],
        adapted_from: None,
    };
    Some(Converted { draft, warnings, body_without_notes })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recipe(ings: &[&str], steps: &[&str]) -> LdRecipe {
        LdRecipe {
            name: Some("Pancakes".into()),
            yield_text: Some("4 servings".into()),
            ingredients: ings.iter().map(|s| s.to_string()).collect(),
            instructions: steps.iter().map(|s| Instruction::Step(s.to_string())).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn ingredients_are_placed_at_first_mention_and_the_rest_gathered() {
        let r = recipe(
            &["2 cups all-purpose flour", "2 eggs", "1 cup brown sugar", "1 tbsp sugar", "1 tsp vanilla extract", "Salt to taste"],
            &["Whisk the flour with the sugar and the brown sugar.", "Beat in the egg. Add more flour if needed.", "Fry."],
        );
        let c = structured_draft(&r, "https://example.com/p").unwrap();
        assert_eq!(
            c.draft.body,
            "Gather @vanilla extract{1%tsp}, @salt{}(to taste).\n\n\
             Whisk the @all-purpose flour{2%cups} with the @sugar{1%tbsp} and the @brown sugar{1%cups}.\n\n\
             Beat in the @eggs{2}. Add more flour if needed.\n\nFry.\n"
                .replace("{1%cups}", "{1%cup}")
        );
        assert_eq!(c.draft.servings, Some(4));
        assert_eq!(c.draft.source.as_deref(), Some("https://example.com/p"));
        let w = c.warnings.join("\n");
        assert!(w.contains("listed in a first \"Gather\" step: vanilla extract, salt."), "{w}");
        assert!(w.contains("all-purpose flour (as \"flour\")"), "{w}");
        // every ingredient is in the parsed recipe with its quantity
        let mut parsed = crate::cooklang::parse(&c.draft.body);
        parsed.finalize();
        let ings: Vec<(String, Option<String>)> = parsed.ingredients().into_iter().map(|i| (i.name, i.quantity)).collect();
        assert_eq!(ings.len(), 6, "{ings:?}");
        assert!(ings.contains(&("all-purpose flour".into(), Some("2".into()))));
        assert!(ings.contains(&("salt".into(), None)));
    }

    /// The shapes of a real import (Cinnamon Rolls, 2026-12-20) that went wrong: headings read
    /// as ingredients, a note run into a name and matched by its last word, three butters.
    #[test]
    fn headings_long_names_and_shared_names() {
        let r = recipe(
            &[
                "DOUGH",
                "1 cup warm milk",
                "2 1/2 teaspoons instant dry yeast Different yeast requires different proofing methods Consult the manufacturer's instructions",
                "1/3 cup salted butter",
                "1/2 cup granulated sugar",
                "FILLING",
                "1/2 cup salted butter",
                "1 cup packed brown sugar",
                "FROSTING",
                "1/3 cup salted butter",
                "2 cups powdered sugar",
            ],
            &[
                "Pour the warm milk in a bowl and sprinkle the yeast over top.",
                "Add the butter and sugar. Knead the dough.",
                "For the filling, combine the soft butter and brown sugar.",
                "For the frosting, beat the butter with the powdered sugar.",
                "Overnight Instructions: refrigerate.",
            ],
        );
        let c = structured_draft(&r, "u").unwrap();
        assert_eq!(
            c.draft.body,
            "Gather @instant dry yeast Different yeast requires different proofing methods Consult the manufacturer's instructions{2 1/2%teaspoons}.\n\n\
             Pour the @warm milk{1%cup} in a bowl and sprinkle the yeast over top.\n\n\
             Add the @salted butter{1/3%cup} and @granulated sugar{1/2%cup}. Knead the dough.\n\n\
             For the filling, combine the soft @salted butter{1/2%cup} and @packed brown sugar{1%cup}.\n\n\
             For the frosting, beat the @salted butter{1/3%cup} with the @powdered sugar{2%cups}.\n\n\
             Overnight Instructions: refrigerate.\n"
        );
        let w = c.warnings.join("\n");
        assert!(w.contains("read as headings and were left out: DOUGH; FILLING; FROSTING."), "{w}");
        assert!(w.contains("placed in the order of the ingredient list (check these): salted butter, salted butter, salted butter (\"butter\")"), "{w}");
        assert!(w.contains("packed brown sugar (as \"brown sugar\")") && w.contains("granulated sugar (as \"sugar\")"), "{w}");

        // not as many steps naming the word as ingredients sharing it: nothing is guessed
        let r = recipe(&["1/3 cup salted butter", "1/2 cup unsalted butter"], &["Melt the butter.", "Fry."]);
        let c = structured_draft(&r, "u").unwrap();
        assert_eq!(c.draft.body, "Gather @salted butter{1/3%cup}, @unsalted butter{1/2%cup}.\n\nMelt the butter.\n\nFry.\n");
        // one line in capitals is an ingredient; a line ending in a colon is a heading
        let r = recipe(&["MSG", "For the sauce:", "1 tbsp soy sauce"], &["Stir the MSG into the soy sauce."]);
        let c = structured_draft(&r, "u").unwrap();
        assert_eq!(c.draft.body, "Stir the @MSG{} into the @soy sauce{1%tbsp}.\n");
    }

    #[test]
    fn markup_in_page_text_is_neutralised() {
        let r = recipe(&["1 egg"], &["Bake @200C for {20} minutes -- or #until done. > not a note", "== not a section =="]);
        let c = structured_draft(&r, "u").unwrap();
        let parsed = crate::cooklang::parse(&c.draft.body);
        assert!(crate::cooklang::lint(&c.draft.body).is_empty(), "{:?}", crate::cooklang::lint(&c.draft.body));
        let mut p = parsed.clone();
        p.finalize();
        assert_eq!(p.ingredients().len(), 1, "{}", c.draft.body);
        assert!(p.cookware().is_empty() && p.timers().is_empty(), "{}", c.draft.body);
        assert!(c.draft.body.contains("@ 200C for (20) minutes – or # until done."), "{}", c.draft.body);
    }

    #[test]
    fn yields_and_times_are_not_guessed() {
        let mut r = recipe(&["1 loaf bread"], &["Slice the bread."]);
        r.yield_text = Some("1 loaf".into());
        r.total_minutes = Some(30);
        let c = structured_draft(&r, "u").unwrap();
        assert_eq!(c.draft.servings, None);
        assert_eq!((c.draft.prep_minutes, c.draft.cook_minutes), (None, None));
        let w = c.warnings.join("\n");
        assert!(w.contains("not a number of servings") && w.contains("only a total time of 30 minutes"), "{w}");
        assert_eq!(c.draft.servings_text.as_deref(), Some("1 loaf"));
        r.yield_text = Some("5 - 6 people".into());
        r.author = Some("Karina Carrel (Cafe Delites)".into());
        let c = structured_draft(&r, "u").unwrap();
        assert_eq!((c.draft.servings, c.draft.servings_text.as_deref()), (None, Some("5 - 6 people")));
        assert_eq!(c.draft.author.as_deref(), Some("Karina Carrel (Cafe Delites)"));
        r.yield_text = Some("Makes 15 rolls".into());
        assert_eq!(structured_draft(&r, "u").unwrap().draft.servings_text.as_deref(), Some("15 rolls"), "no yield word in the text");
        // suggestion candidates: cuisines, categories and the keywords beyond the first 8
        r.cuisines = vec!["Thai".into()];
        r.categories = vec!["Dinner".into()];
        r.keywords = (1..=10).map(|i| format!("k{i}")).collect();
        let c = structured_draft(&r, "u").unwrap();
        assert_eq!(c.draft.tags.len(), 8);
        assert_eq!(c.draft.suggested_tags, vec!["Thai", "Dinner", "k9", "k10"]);
        assert_eq!(c.draft.suggested_categories, vec!["Dinner", "Thai"]);
        assert!(!c.draft.body.contains("Recipe by"), "{}", c.draft.body);
        r.yield_text = None;
        assert!(structured_draft(&r, "u").unwrap().warnings.iter().any(|w| w == "The page did not say how many servings."));
        r.ingredients.clear();
        assert!(structured_draft(&r, "u").is_none());
    }

    #[test]
    fn the_amount_before_a_mention_is_taken_into_the_token() {
        let r = recipe(&["100g plain flour", "2 large eggs", "1 tbsp sunflower oil", "1 yellow onion diced ($0.95)"], &["Put 100g plain flour, 2 large eggs and 1 tbsp sunflower oil in a bowl.", "Add the yellow onion and 1/2 of the flour."]);
        let c = structured_draft(&r, "u").unwrap();
        assert_eq!(c.draft.body, "Put @plain flour{100%g}, @large eggs{2} and @sunflower oil{1%tbsp} in a bowl.\n\nAdd the @yellow onion{1}(diced) and 1/2 of the flour.\n");
        // a preparation word is never taken for the ingredient
        let r = recipe(&["3 green onions sliced"], &["Top with the sliced green onions."]);
        let c = structured_draft(&r, "u").unwrap();
        assert_eq!(c.draft.body, "Top with the sliced @green onions{3}(sliced).\n");
    }

    #[test]
    fn plural_variants() {
        assert!(number_variants("eggs").contains(&"egg".to_string()));
        assert!(number_variants("egg").contains(&"eggs".to_string()));
        assert!(number_variants("fresh berries").contains(&"fresh berry".to_string()));
        assert!(number_variants("tomatoes").contains(&"tomato".to_string()));
        assert!(number_variants("tomato").contains(&"tomatoes".to_string()));
        assert_eq!(find_word("Add the eggs, then eggplant", "egg"), None);
        assert_eq!(find_word("Add the Eggs.", "eggs"), Some((8, 12)));
    }

    #[test]
    fn page_notes_follow_the_steps_as_note_lines() {
        let html = r#"<script type="application/ld+json">{"@type":"Recipe","name":"Lentil Tofu Curry","recipeYield":"4","recipeIngredient":["1 cup red lentils","1 onion"],
            "recipeInstructions":[{"@type":"HowToStep","text":"Cook the red lentils with the onion."},{"@type":"HowToTip","text":"Keeps 3 days."}]}</script>
            <div class="tasty-recipes-notes"><h3>Notes</h3><p><strong>To Use Onion Powder:</strong> Swap the onion for 1 teaspoon of onion powder and add it in step #3.</p>
            <p>Keeps 3 days.</p><p>Top with @cilantro{} -- or {lime}. [- not a comment -] ~2 minutes</p></div>"#;
        let r = super::super::jsonld::find_recipe(html).unwrap();
        assert_eq!(r.notes.len(), 3);
        let c = structured_draft(&r, "https://example.com/p").unwrap();
        assert_eq!(
            c.draft.body,
            "Cook the @red lentils{1%cup} with the @onion{1}.\n\n> Keeps 3 days.\n\n\
             > To Use Onion Powder: Swap the onion for 1 teaspoon of onion powder and add it in step #3.\n\n\
             > Top with @ cilantro() – or (lime). [ - not a comment - ] ~ 2 minutes\n"
        );
        assert_eq!(c.body_without_notes.as_deref(), Some("Cook the @red lentils{1%cup} with the @onion{1}.\n\n> Keeps 3 days.\n"));
        // nothing in a note is markup: two ingredients (from the step), no cookware, timers or problems
        assert!(crate::cooklang::lint(&c.draft.body).is_empty(), "{:?}", crate::cooklang::lint(&c.draft.body));
        let mut p = crate::cooklang::parse(&c.draft.body);
        p.finalize();
        assert_eq!(p.ingredients().len(), 2, "{}", c.draft.body);
        assert!(p.cookware().is_empty() && p.timers().is_empty(), "{}", c.draft.body);
        // a note line even without the note's cleaning: `#3` after `> ` is not cookware
        let mut p = crate::cooklang::parse("Stir.\n\n> add it in step #3 and #4\n");
        p.finalize();
        assert!(p.cookware().is_empty());
        // a file import never takes notes, and without notes nothing changes
        let file = structured_draft_from(&r, "", Material::File).unwrap();
        assert_eq!(file.draft.body, c.body_without_notes.clone().unwrap());
        assert!(file.body_without_notes.is_none());
        let mut plain = r.clone();
        plain.notes.clear();
        let c2 = structured_draft(&plain, "u").unwrap();
        assert_eq!(Some(c2.draft.body), c.body_without_notes);
        assert!(c2.body_without_notes.is_none());
    }
}
