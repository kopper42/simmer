//! The search box: one parser for both backends, written out as FTS5 query text (SQLite)
//! or as `to_tsquery` text (Postgres).
//!
//! The syntax is that of a web search box: plain words (all must match), `"quoted phrases"`,
//! `-word` (must not match), `word*` (any word that starts with it) and `or` between
//! alternatives. Search matches whole words and word prefixes on the full-text index
//! (docs/MCP.md, "Search"):
//! * an unquoted word that is a word of the collection matches as a whole word only: `pie`
//!   finds "pie" and "pies", not "piece"; `boiling` finds "boil" and "boiled" (the typed word
//!   is stemmed, by the same stemmer as the index). See "Known words" below;
//! * an unquoted word that is not a word of the collection takes a prefix: `tom` finds
//!   "tomato" (and is completed, see "Fragments past the stem");
//! * `word*` (an unquoted single word with a trailing `*`) always takes a prefix: `pie*` finds
//!   "piece" too;
//! * a quoted phrase is exact: its words in that order, each a whole (stemmed) word;
//! * a negated word follows the same rule (`-nut` leaves out "nut" and "nuts" when "nut" is a
//!   word of the collection, `-nut*` also "nutmeg"); `-"nut"` is always the whole word.
//!
//! Neither query language ever sees the user's text. It is read here and written again from
//! safe pieces only: quoted runs of letters and digits, the operators of the target language
//! and parentheses. No input can make either a syntax error.
//!
//! What is kept equal on both backends:
//! * words are split where the tokenizers split them (anything that is not a letter or a
//!   digit), so `gluten-free` is the phrase `gluten free` (each part a prefix, unquoted);
//! * English stop words ("the", "and", "with", ..) are dropped, as the `english`
//!   configuration drops them; a query of stop words only matches nothing;
//! * `or` binds weaker than the implied "and"; a dangling `or` or `-` is ignored;
//! * an alternative made of negations only (`-nuts`) matches every recipe without the word.
//!   FTS5 cannot express that (its `NOT` needs a left side), so for FTS5 such alternatives
//!   are returned separately and the caller matches their complement; `to_tsquery` has `!`.
//!
//! Fragments past the stem. SQLite stems with Porter, Postgres with Snowball (Porter 2), and
//! both stem a typed prefix like a word before matching it against the stems in the index. A
//! fragment that stops at or before the stem matches that way ("roa", "roast" for
//! "roasting"); one that runs past it does not ("roasti" against the stem "roast", "runni"
//! against "run"), and where the stemmers cut a word at different points ("generously",
//! "quickly") such a fragment matched on one backend only. So every unquoted single-word term
//! of at least [`MIN_FRAGMENT`] characters, positive or negated, that is taken as a prefix
//! (not a known word, or written `word*`) is also completed through the vocabulary of the
//! index (`search_words`: the lower-cased whole words of every search document, see
//! `search_words`): it matches as a prefix OR as any of up to [`MAX_EXPANSIONS`] whole words
//! that start with it (the shortest, then in byte order), each an exact word that the engine
//! stems like the indexed one: `("roasti"* OR "roasting")`, `('roasti':* | 'roasting')`. The
//! caller looks the completions up ([`fragments`], one statement per search) and passes them
//! in; they are written only after the same letters-and-digits check as the user's words.
//! Every prefix of an indexed word from [`MIN_FRAGMENT`] characters on that is not itself a
//! known word therefore finds it on both backends, as long as the word is among the
//! completions looked up. A fragment no indexed word starts with is completed with the common
//! English endings instead (`roasti` to "roasting", matched as a whole word and so through its
//! stem: the collection may only say "roasted"). Still not matched: the middle of a word, a
//! quoted fragment (exact), a fragment joined to other words by punctuation (`slow-roasti`: a
//! phrase of prefixes, not completed), a fragment with more than [`MAX_EXPANSIONS`]
//! completions beyond its prefix match, and a word longer than [`MAX_WORD`] characters.
//! docs/MCP.md ("Search") says so.
//!
//! Known words. A prefix made every word find its longer words: `pie` found "piece", `egg`
//! "eggplant", `corn` "cornstarch". So an unquoted single-word term `f` (lower-cased, at least
//! [`MIN_FRAGMENT`] characters, without a trailing `*`) is a known word when the vocabulary
//! holds `f` or one of its plain plural or singular neighbours ([`neighbours`]: `f`+"s",
//! `f`+"es", `f` without a trailing "s" or "es"), and then it matches as a whole word: the
//! typed word, OR each of those neighbours the vocabulary holds, each an exact word that the
//! engine stems: `("pie" OR "pies")`, `('pie' | 'pies')`. The neighbours are written too
//! because the stemmers do not always give a word and its plural one stem: Porter stems
//! "pies" to "pi" and "pie" to "pie", so on SQLite the typed word alone would miss the other
//! form. The caller looks the neighbours up in the same statement as the completions
//! ([`known_candidates`]); only neighbours built here from the typed word are written, never a
//! word read from the database. A word shorter than [`MIN_FRAGMENT`] is never in the
//! vocabulary and stays a prefix. The vocabulary is not thinned by a single delete (see
//! `search_words`), so a word no recipe uses any more still counts as known, and matches
//! nothing, until a full reindex.
//!
//! Limits. Search is open to anonymous visitors in the default configuration, so the text is
//! read once per request ([`read`]) and refused (400, never cut short) when it is longer than
//! [`MAX_QUERY_CHARS`] characters, has more than [`MAX_TERMS`] terms or more than
//! [`MAX_ALTERNATIVES`] alternatives. The other repeated pieces of the syntax are bounded by
//! these: the words of a phrase (or of a word with punctuation inside) and the `*` and `-`
//! marks by the length, negations by the terms, the completions of a fragment by
//! [`MAX_EXPANSIONS`]. So the generated query has at most [`MAX_TERMS`] terms of at most
//! [`MAX_EXPANSIONS`] + 1 words each (a phrase: at most half the length in words), and SQLite
//! at most [`MAX_ALTERNATIVES`] negation-only subqueries.

use std::collections::{HashMap, HashSet};

use crate::error::{AppError, AppResult};

/// The longest search text, in characters (not bytes) of the trimmed text, counted before any
/// other work. Provisional: the owner signs the three limits off. The numbers are also written
/// in the description of `q` (src/models.rs), of the MCP tool `recipes_search` (src/mcp.rs),
/// of `GET /api/recipes` (src/routes.rs), in docs/MCP.md ("Search") and tests/search_limits.rs.
pub(crate) const MAX_QUERY_CHARS: usize = 256;
/// The most terms of one search: words and quoted phrases, negated ones included, each counted
/// once per alternative after repeats and stop words are dropped (`pie pie` is one term).
pub(crate) const MAX_TERMS: usize = 32;
/// The most alternatives (groups joined with `or`) of one search; an empty one (a dangling
/// `or`) does not count.
pub(crate) const MAX_ALTERNATIVES: usize = 8;

/// The stop words of Postgres's `english` text search configuration (`english.stop`).
const STOP_WORDS: &[&str] = &[
    "i", "me", "my", "myself", "we", "our", "ours", "ourselves", "you", "your", "yours", "yourself", "yourselves", "he", "him", "his",
    "himself", "she", "her", "hers", "herself", "it", "its", "itself", "they", "them", "their", "theirs", "themselves", "what", "which",
    "who", "whom", "this", "that", "these", "those", "am", "is", "are", "was", "were", "be", "been", "being", "have", "has", "had",
    "having", "do", "does", "did", "doing", "a", "an", "the", "and", "but", "if", "or", "because", "as", "until", "while", "of", "at",
    "by", "for", "with", "about", "against", "between", "into", "through", "during", "before", "after", "above", "below", "to", "from",
    "up", "down", "in", "out", "on", "off", "over", "under", "again", "further", "then", "once", "here", "there", "when", "where", "why",
    "how", "all", "any", "both", "each", "few", "more", "most", "other", "some", "such", "no", "nor", "not", "only", "own", "same", "so",
    "than", "too", "very", "s", "t", "can", "will", "just", "don", "should", "now",
];

pub(super) fn is_stop(token: &str) -> bool {
    let t = token.to_lowercase();
    STOP_WORDS.contains(&t.as_str())
}

/// A translated query, as FTS5 text.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct FtsQuery {
    /// FTS5 query text for the alternatives that have at least one positive term.
    pub positive: Option<String>,
    /// One FTS5 query text per alternative made of negations only: a recipe matches the
    /// alternative when it does NOT match this text.
    pub negative_only: Vec<String>,
}

impl FtsQuery {
    /// Can this query match anything through the full-text index?
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.positive.is_none() && self.negative_only.is_empty()
    }
}

/// What the vocabulary of the index (`search_words`) says about the words of one search (see
/// the module comment), read by `search_words::expansions` in one statement per search.
#[derive(Debug, Default)]
pub(super) struct Expansions {
    /// Lower-cased fragment -> the words of the vocabulary that start with it.
    completions: HashMap<String, Vec<String>>,
    /// The words of [`known_candidates`] that the vocabulary holds.
    known: HashSet<String>,
}

impl Expansions {
    pub fn new() -> Self {
        Self::default()
    }

    /// `word` of the vocabulary starts with `fragment`.
    pub fn add_completion(&mut self, fragment: String, word: String) {
        self.completions.entry(fragment).or_default().push(word);
    }

    /// `word` (one of [`known_candidates`]) is in the vocabulary.
    pub fn add_known(&mut self, word: String) {
        self.known.insert(word);
    }
}

/// A fragment shorter than this (in characters) is not completed: it matches as a prefix only.
pub(super) const MIN_FRAGMENT: usize = 3;
/// At most this many whole words complete one fragment (the shortest, then alphabetical).
pub(super) const MAX_EXPANSIONS: usize = 40;
/// At most this many distinct fragments of one search are completed (the first ones); the
/// others match as prefixes only. A search box holds a few words; this bounds pasted text.
pub(super) const MAX_FRAGMENTS: usize = 64;
/// Words longer than this (in characters) are not kept in `search_words`, and a fragment
/// longer than this is not completed.
pub(super) const MAX_WORD: usize = 64;

/// Is `w` safe to write into either query language: non-empty, letters and digits only?
fn is_plain(w: &str) -> bool {
    !w.is_empty() && w.chars().all(char::is_alphanumeric)
}

/// The vocabulary form of a token (lower case); `None` when it is not kept: a stop word,
/// shorter than [`MIN_FRAGMENT`] or longer than [`MAX_WORD`] characters, or not letters and
/// digits only once lower-cased (some letters lower-case to a letter and a combining mark).
pub(super) fn vocabulary_word(token: &str) -> Option<String> {
    let n = token.chars().count();
    if !(MIN_FRAGMENT..=MAX_WORD).contains(&n) || is_stop(token) {
        return None;
    }
    let w = token.to_lowercase();
    is_plain(&w).then_some(w)
}

/// The fragments of `query` to complete through the vocabulary: every unquoted single-word
/// term, positive or negated, of [`MIN_FRAGMENT`] to [`MAX_WORD`] characters, lower-cased,
/// each once, in the order they appear, at most [`MAX_FRAGMENTS`]. Empty when the search has
/// no such term (then no lookup is needed).
pub(super) fn fragments(query: &Parsed) -> Vec<String> {
    looked_up(query).into_iter().map(|(f, _)| f).collect()
}

/// The words of `query` to look for in the vocabulary to tell whether a term is a known word
/// (module comment, "Known words"): the [`neighbours`] of every fragment of [`fragments`] that
/// is typed at least once without a trailing `*`, each once.
pub(super) fn known_candidates(query: &Parsed) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut seen: HashSet<String> = HashSet::new();
    for (f, plain) in looked_up(query) {
        if plain {
            for w in neighbours(&f) {
                if seen.insert(w.clone()) {
                    out.push(w);
                }
            }
        }
    }
    out
}

/// [`fragments`], each with whether it is typed at least once without a trailing `*`.
fn looked_up(query: &Parsed) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = vec![];
    // fragment -> its place in `out`
    let mut at: HashMap<String, usize> = HashMap::new();
    for g in &query.0 {
        for t in g.positive.iter().chain(g.negative.iter()) {
            if let Some(f) = fragment_of(t) {
                if let Some(&k) = at.get(&f) {
                    out[k].1 |= !t.star;
                } else {
                    if out.len() == MAX_FRAGMENTS {
                        return out;
                    }
                    at.insert(f.clone(), out.len());
                    out.push((f, !t.star));
                }
            }
        }
    }
    out
}

/// The words that make `f` (a lower-cased fragment) a known word when the vocabulary holds
/// one of them: `f`, `f`+"s", `f`+"es", and `f` without a trailing "s" or "es" when at least
/// [`MIN_FRAGMENT`] characters are left. `f` comes first.
fn neighbours(f: &str) -> Vec<String> {
    let mut out = vec![f.to_string(), format!("{f}s"), format!("{f}es")];
    for end in ["s", "es"] {
        if let Some(short) = f.strip_suffix(end) {
            if short.chars().count() >= MIN_FRAGMENT {
                out.push(short.to_string());
            }
        }
    }
    out
}

/// The whole words a term matches when it is a known word (module comment, "Known words"):
/// the typed word as it was typed, then each other [`neighbours`] of it that `ex` says the
/// vocabulary holds. `None` when it is not a known word, or is written `word*`: then it is a
/// prefix. The neighbours are built here from the typed word, never read from `ex`.
fn whole_words(t: &Term, ex: &Expansions) -> Option<Vec<String>> {
    if t.star {
        return None;
    }
    let f = fragment_of(t)?;
    let known: Vec<String> = neighbours(&f).into_iter().filter(|w| ex.known.contains(w) && is_plain(w) && !is_stop(w)).collect();
    if known.is_empty() {
        return None;
    }
    let mut out = vec![t.words[0].clone()];
    out.extend(known.into_iter().filter(|w| *w != f));
    Some(out)
}

/// The fragment of a term, when it is one to complete (see [`fragments`]).
fn fragment_of(t: &Term) -> Option<String> {
    if !t.prefix || t.words.len() != 1 {
        return None;
    }
    let w = &t.words[0];
    let n = w.chars().count();
    if !(MIN_FRAGMENT..=MAX_WORD).contains(&n) {
        return None;
    }
    let f = w.to_lowercase();
    is_plain(&f).then_some(f)
}

/// The whole words a term is completed to: those of `ex` for its fragment that are safe to
/// write (letters and digits only, checked again here: they come from the database), and not
/// the fragment itself (its prefix already matches it).
///
/// A fragment no indexed word starts with is completed with the common English endings
/// instead ([`with_endings`]): the collection may say "roasted" and never "roasting", and
/// `roasti` on the way to "roasting" must still find it.
fn completions(t: &Term, ex: &Expansions) -> Vec<String> {
    let Some(f) = fragment_of(t) else { return vec![] };
    let found: Vec<String> = ex.completions.get(&f).into_iter().flatten().filter(|w| is_plain(w) && **w != f && !is_stop(w)).take(MAX_EXPANSIONS).cloned().collect();
    if found.is_empty() { with_endings(&f) } else { found }
}

/// The endings a partly typed word is completed with when the vocabulary has no word for it.
const ENDINGS: &[&str] = &["ing", "ings", "ed", "er", "ers", "es", "ies", "ly"];
/// Fewest characters of a fragment before the started ending.
const MIN_BEFORE_ENDING: usize = 3;

/// The words `f` (lower-cased letters and digits) would be if the ending it has started were
/// finished: `roasti` gives "roasting", "roastings" and "roasties", `runni` "running",
/// `generousl` "generously", and `runn` (a doubled consonant, where an ending is about to
/// start) "running", "runned", "runner", ... Each is matched as a whole word, which the engine stems like the
/// indexed ones ("roasting" to "roast", the stem of "roasted"); a made-up word matches
/// nothing. Empty when `f` does not end in the start of an ending.
fn with_endings(f: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    // a doubled consonant is where an ending is about to start: `runn` on the way to "running"
    let last: Vec<char> = f.chars().rev().take(2).collect();
    let doubled = last.len() == 2 && last[0] == last[1] && last[0].is_ascii_alphabetic() && !"aeiou".contains(last[0]);
    for e in ENDINGS {
        if doubled && f.chars().count() > MIN_BEFORE_ENDING {
            out.push(format!("{f}{e}"));
        }
        for k in 1..e.len() {
            let (typed, rest) = e.split_at(k);
            if f.ends_with(typed) && f.chars().count() - k >= MIN_BEFORE_ENDING {
                let w = format!("{f}{rest}");
                if !out.contains(&w) && !is_stop(&w) {
                    out.push(w);
                }
            }
        }
    }
    out
}

/// The tokens of `s` as the `unicode61` tokenizer finds them: runs of letters and digits.
pub(super) fn tokens(s: &str) -> Vec<&str> {
    s.split(|c: char| !c.is_alphanumeric()).filter(|t| !t.is_empty()).collect()
}

/// One search term: a word, or several words that must follow each other (a quoted phrase,
/// or an unquoted word with punctuation inside). Tokens hold letters and digits only.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Term {
    words: Vec<String>,
    /// Unquoted: every word matches as a prefix, unless a single word is a known word.
    prefix: bool,
    /// A single unquoted word typed with a trailing `*`: a prefix even when it is a known word.
    star: bool,
}

/// One search term from the text of one item; `None` when nothing but stop words is left.
/// Stop words at the ends of a phrase are dropped (Postgres drops them everywhere and keeps
/// the distance between the remaining words).
fn term(text: &str, prefix: bool) -> Option<Term> {
    let mut t = tokens(text);
    while t.first().is_some_and(|w| is_stop(w)) {
        t.remove(0);
    }
    while t.last().is_some_and(|w| is_stop(w)) {
        t.pop();
    }
    if t.is_empty() {
        return None;
    }
    Some(Term { words: t.into_iter().map(str::to_string).collect(), prefix, star: false })
}

#[derive(Default)]
struct Group {
    positive: Vec<Term>,
    negative: Vec<Term>,
    /// The terms of `positive` and `negative` (with whether negated), to keep each once.
    seen: HashSet<(bool, Term)>,
}

/// The text of the search box, read into alternatives and checked against the limits (see the
/// module comment). Read once per request by [`read`]; every function that writes or looks up
/// a search takes this, not the text.
#[derive(Default)]
pub(super) struct Parsed(Vec<Group>);

impl Parsed {
    /// Read without the limits: only for tests of the parser on long texts.
    #[cfg(test)]
    pub(super) fn unchecked(query: &str) -> Self {
        Parsed(parse(query))
    }

    /// The number of terms of every alternative (what [`MAX_TERMS`] bounds).
    pub(super) fn terms(&self) -> usize {
        self.0.iter().map(|g| g.positive.len() + g.negative.len()).sum()
    }

    /// The number of alternatives (what [`MAX_ALTERNATIVES`] bounds).
    pub(super) fn alternatives(&self) -> usize {
        self.0.len()
    }
}

/// Read the text of the search box (trimmed by the caller) once, refusing it with a 400 when
/// it is over one of the limits: [`MAX_QUERY_CHARS`] is counted before any parsing work, the
/// other two on the parse. A text over a limit is never cut short.
pub(super) fn read(query: &str) -> AppResult<Parsed> {
    // stops counting at the first character past the limit
    if query.chars().nth(MAX_QUERY_CHARS).is_some() {
        return Err(AppError::BadRequest(format!("The search text is too long: at most {MAX_QUERY_CHARS} characters.")));
    }
    let parsed = Parsed(parse(query));
    if parsed.alternatives() > MAX_ALTERNATIVES {
        return Err(AppError::BadRequest(format!("The search has too many alternatives: at most {MAX_ALTERNATIVES} joined with \"or\".")));
    }
    if parsed.terms() > MAX_TERMS {
        return Err(AppError::BadRequest(format!("The search has too many terms: at most {MAX_TERMS} words or quoted phrases.")));
    }
    Ok(parsed)
}

/// Read the text of the search box into alternatives (see the module comment). Groups with
/// no term are dropped; a repeated term within a group is kept once (`a AND a` is `a`, looked
/// up in a set), so a pasted text that repeats a word does not grow the query.
fn parse(query: &str) -> Vec<Group> {
    let chars: Vec<char> = query.chars().collect();
    let mut groups: Vec<Group> = vec![Group::default()];
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_whitespace() {
            i += 1;
            continue;
        }
        // a `-` at the start of an item, followed by something, negates the item
        let mut negated = false;
        if chars[i] == '-' {
            match chars.get(i + 1) {
                Some(c) if !c.is_whitespace() => {
                    negated = true;
                    i += 1;
                }
                _ => {
                    i += 1;
                    continue;
                }
            }
        }
        let text: String;
        let quoted = chars[i] == '"';
        if quoted {
            // to the closing quote, or to the end when it is missing
            let end = chars[i + 1..].iter().position(|c| *c == '"').map(|p| i + 1 + p).unwrap_or(chars.len());
            text = chars[i + 1..end].iter().collect();
            i = (end + 1).min(chars.len());
        } else {
            let end = chars[i..].iter().position(|c| c.is_whitespace() || *c == '"').map(|p| i + p).unwrap_or(chars.len());
            text = chars[i..end].iter().collect();
            i = end;
        }
        if !quoted && !negated && text.eq_ignore_ascii_case("or") {
            groups.push(Group::default());
            continue;
        }
        if let Some(mut t) = term(&text, !quoted) {
            // `pie*`: tokens() drops the `*`, so it is read from the text
            t.star = !quoted && t.words.len() == 1 && text.ends_with('*');
            let g = groups.last_mut().expect("there is always a group");
            if g.seen.insert((negated, t.clone())) {
                if negated { g.negative.push(t) } else { g.positive.push(t) }
            }
        }
    }
    groups.retain(|g| !g.positive.is_empty() || !g.negative.is_empty());
    groups
}

/// A term as FTS5 text: `"word"*`, `"one"* + "two"*` (unquoted), `"one two"` (quoted); a
/// completed fragment `("roasti"* OR "roasting")`; a known word `"pie"` or `("pie" OR "pies")`.
fn fts5_term(t: &Term, ex: &Expansions) -> String {
    if let Some(words) = whole_words(t, ex) {
        // letters and digits only (the typed token and neighbours built from it)
        let alts: Vec<String> = words.iter().map(|w| format!("\"{w}\"")).collect();
        return if alts.len() == 1 { alts.join("") } else { format!("({})", alts.join(" OR ")) };
    }
    let more = completions(t, ex);
    if !more.is_empty() {
        let alts: Vec<String> = more.iter().map(|w| format!("\"{w}\"")).collect();
        return format!("(\"{}\"* OR {})", t.words[0], alts.join(" OR "));
    }
    if t.prefix {
        t.words.iter().map(|w| format!("\"{w}\"*")).collect::<Vec<_>>().join(" + ")
    } else {
        // tokens hold letters and digits only, so nothing needs escaping inside the quotes
        format!("\"{}\"", t.words.join(" "))
    }
}

/// Translate the text of the search box into FTS5 query text, without completing fragments.
#[cfg(test)]
pub(super) fn translate(query: &str) -> FtsQuery {
    translate_with(&Parsed::unchecked(query), &Expansions::new())
}

/// Translate the search into FTS5 query text, completing fragments through `ex` (from
/// [`fragments`] of the same search). See the module comment.
pub(super) fn translate_with(query: &Parsed, ex: &Expansions) -> FtsQuery {
    let mut out = FtsQuery::default();
    let mut alternatives: Vec<String> = vec![];
    for g in &query.0 {
        let pos: Vec<String> = g.positive.iter().map(|t| fts5_term(t, ex)).collect();
        let neg: Vec<String> = g.negative.iter().map(|t| fts5_term(t, ex)).collect();
        match (pos.is_empty(), neg.is_empty()) {
            (true, true) => {}
            (true, false) => out.negative_only.push(neg.join(" OR ")),
            (false, true) => alternatives.push(format!("({})", pos.join(" AND "))),
            (false, false) => alternatives.push(format!("(({}) NOT ({}))", pos.join(" AND "), neg.join(" OR "))),
        }
    }
    if !alternatives.is_empty() {
        out.positive = Some(alternatives.join(" OR "));
    }
    out
}

/// A term as `to_tsquery` text: `'word':*`, `('one':* <-> 'two':*)`, `('one' <-> 'two')`; a
/// completed fragment `('roasti':* | 'roasting')`; a known word `'pie'` or `('pie' | 'pies')`.
fn tsquery_term(t: &Term, ex: &Expansions) -> String {
    if let Some(words) = whole_words(t, ex) {
        // letters and digits only (the typed token and neighbours built from it)
        let alts: Vec<String> = words.iter().map(|w| format!("'{w}'")).collect();
        return if alts.len() == 1 { alts.join("") } else { format!("({})", alts.join(" | ")) };
    }
    let more = completions(t, ex);
    if !more.is_empty() {
        let alts: Vec<String> = more.iter().map(|w| format!("'{w}'")).collect();
        return format!("('{}':* | {})", t.words[0], alts.join(" | "));
    }
    let mark = if t.prefix { ":*" } else { "" };
    // tokens hold letters and digits only, so nothing needs escaping inside the quotes
    let words: Vec<String> = t.words.iter().map(|w| format!("'{w}'{mark}")).collect();
    if words.len() == 1 { words.into_iter().next().unwrap_or_default() } else { format!("({})", words.join(" <-> ")) }
}

/// Translate the text of the search box into text for Postgres's `to_tsquery('english', ..)`;
/// `None` when it has no term (stop words only, or punctuation), which matches nothing. The
/// same parse as [`translate_with`], so both backends read the same syntax. Without completing
/// fragments.
#[cfg(test)]
pub(super) fn tsquery(query: &str) -> Option<String> {
    tsquery_with(&Parsed::unchecked(query), &Expansions::new())
}

/// [`tsquery`] of a search read by [`read`], completing fragments through `ex` (from
/// [`fragments`] of the same search).
pub(super) fn tsquery_with(query: &Parsed, ex: &Expansions) -> Option<String> {
    let alternatives: Vec<String> = query
        .0
        .iter()
        .map(|g| {
            let pos: Vec<String> = g.positive.iter().map(|t| tsquery_term(t, ex)).collect();
            let neg: Vec<String> = g.negative.iter().map(|t| tsquery_term(t, ex)).collect();
            let not = (!neg.is_empty()).then(|| format!("!({})", neg.join(" | ")));
            match (pos.is_empty(), not) {
                (true, Some(not)) => not,
                (false, None) => format!("({})", pos.join(" & ")),
                (false, Some(not)) => format!("({} & {not})", pos.join(" & ")),
                (true, None) => unreachable!("empty groups are dropped by parse"),
            }
        })
        .collect();
    (!alternatives.is_empty()).then(|| alternatives.join(" | "))
}

#[cfg(test)]
mod tests {
    use super::*;

    // the tests below read texts longer than the limits allow, so without the limits
    fn fragments(q: &str) -> Vec<String> {
        super::fragments(&Parsed::unchecked(q))
    }
    fn known_candidates(q: &str) -> Vec<String> {
        super::known_candidates(&Parsed::unchecked(q))
    }
    fn translate_with(q: &str, ex: &Expansions) -> FtsQuery {
        super::translate_with(&Parsed::unchecked(q), ex)
    }
    fn tsquery_with(q: &str, ex: &Expansions) -> Option<String> {
        super::tsquery_with(&Parsed::unchecked(q), ex)
    }

    fn pos(q: &str) -> Option<String> {
        translate(q).positive
    }

    #[test]
    fn plain_words_must_all_match_as_prefixes() {
        assert_eq!(pos("garlic pasta").as_deref(), Some("(\"garlic\"* AND \"pasta\"*)"));
        assert_eq!(pos("  Garlic\tPASTA \n").as_deref(), Some("(\"Garlic\"* AND \"PASTA\"*)"));
        assert_eq!(tsquery("garlic pasta").as_deref(), Some("('garlic':* & 'pasta':*)"));
    }

    #[test]
    fn phrases_negations_and_alternatives() {
        assert_eq!(pos("\"olive oil\" garlic").as_deref(), Some("(\"olive oil\" AND \"garlic\"*)"));
        assert_eq!(pos("pasta -cream").as_deref(), Some("((\"pasta\"*) NOT (\"cream\"*))"));
        assert_eq!(pos("pasta -cream -\"pine nuts\"").as_deref(), Some("((\"pasta\"*) NOT (\"cream\"* OR \"pine nuts\"))"));
        assert_eq!(pos("soup or stew").as_deref(), Some("(\"soup\"*) OR (\"stew\"*)"));
        assert_eq!(pos("quick soup OR slow stew").as_deref(), Some("(\"quick\"* AND \"soup\"*) OR (\"slow\"* AND \"stew\"*)"));
        // an unclosed quote runs to the end
        assert_eq!(pos("\"olive oil").as_deref(), Some("(\"olive oil\")"));

        assert_eq!(tsquery("\"olive oil\" garlic").as_deref(), Some("(('olive' <-> 'oil') & 'garlic':*)"));
        assert_eq!(tsquery("pasta -cream -\"pine nuts\"").as_deref(), Some("('pasta':* & !('cream':* | ('pine' <-> 'nuts')))"));
        assert_eq!(tsquery("quick soup OR slow stew").as_deref(), Some("('quick':* & 'soup':*) | ('slow':* & 'stew':*)"));
    }

    #[test]
    fn negations_alone_are_returned_separately() {
        let q = translate("-nuts");
        assert_eq!(q.positive, None);
        assert_eq!(q.negative_only, vec!["\"nuts\"*".to_string()]);
        let q = translate("soup or -nuts -milk");
        assert_eq!(q.positive.as_deref(), Some("(\"soup\"*)"));
        assert_eq!(q.negative_only, vec!["\"nuts\"* OR \"milk\"*".to_string()]);
        // to_tsquery has a NOT of its own
        assert_eq!(tsquery("-nuts").as_deref(), Some("!('nuts':*)"));
        assert_eq!(tsquery("soup or -nuts -\"milk\"").as_deref(), Some("('soup':*) | !('nuts':* | 'milk')"));
    }

    #[test]
    fn stop_words_are_dropped() {
        assert_eq!(pos("the soup with a carrot").as_deref(), Some("(\"soup\"* AND \"carrot\"*)"));
        assert!(translate("the and of").is_empty());
        assert_eq!(tsquery("the and of"), None);
        assert!(translate("-the").is_empty());
        assert_eq!(tsquery("-the"), None);
        // inside a phrase they stay (the index has them); at its ends they go
        assert_eq!(pos("\"salt and pepper\"").as_deref(), Some("(\"salt and pepper\")"));
        assert_eq!(tsquery("\"salt and pepper\"").as_deref(), Some("(('salt' <-> 'and' <-> 'pepper'))"));
        assert_eq!(pos("\"the soup\"").as_deref(), Some("(\"soup\")"));
        // a quoted or negated `or` is a stop word, not the operator
        assert_eq!(pos("soup \"or\" stew").as_deref(), Some("(\"soup\"* AND \"stew\"*)"));
    }

    #[test]
    fn a_repeated_term_is_kept_once() {
        assert_eq!(pos("pasta Pasta pasta pasta").as_deref(), Some("(\"pasta\"* AND \"Pasta\"*)"));
        assert_eq!(tsquery(&"pasta ".repeat(20_000)).as_deref(), Some("('pasta':*)"));
        // a word and the same word quoted are different terms (prefix and exact)
        assert_eq!(pos("pasta \"pasta\"").as_deref(), Some("(\"pasta\"* AND \"pasta\")"));
    }

    #[test]
    fn punctuation_never_reaches_either_query_language() {
        assert_eq!(pos("gluten-free").as_deref(), Some("(\"gluten\"* + \"free\"*)"));
        assert_eq!(tsquery("gluten-free").as_deref(), Some("(('gluten':* <-> 'free':*))"));
        assert_eq!(pos("crème brûlé").as_deref(), Some("(\"crème\"* AND \"brûlé\"*)").map(|t| t.replace("\"crème\"*", "(\"crème\"* OR \"crèmed\" OR \"crèmer\" OR \"crèmers\" OR \"crèmes\")")).as_deref());
        assert_eq!(pos("AND NOT NEAR(a b)").as_deref(), Some("(\"NEAR\"* AND \"b\"*)"));
        let nasty = [
            "", "   ", "-", "- -", "\"", "\"\"", "or", "or or", "()", "*", "^", ":", "a:b", "a*", "(a", "a)", "'", "\\", "\0", "-\"\"", "{}[]<>", "x:*",
            "a & b | !c", "<->", "a <2> b", "'quoted'", "it's", "a''b", "!", "&", "|", "pie*", "*pie", "-pie*", "pie**", "\"pie\"*", "*",
        ];
        for q in nasty {
            let t = translate(q);
            for text in t.positive.iter().chain(t.negative_only.iter()) {
                assert!(text.chars().all(|c| c.is_alphanumeric() || matches!(c, '"' | ' ' | '(' | ')' | '*' | '+')), "{q:?} -> {text:?}");
                assert_eq!(text.matches('"').count() % 2, 0, "{q:?} -> {text:?}");
            }
            if let Some(text) = tsquery(q) {
                assert!(text.chars().all(|c| c.is_alphanumeric() || matches!(c, '\'' | ' ' | '(' | ')' | ':' | '*' | '&' | '|' | '!' | '<' | '-' | '>')), "{q:?} -> {text:?}");
                assert_eq!(text.matches('\'').count() % 2, 0, "{q:?} -> {text:?}");
            }
        }
        assert!(translate("* ^ : ( ) ' \\").is_empty());
        assert_eq!(tsquery("* ^ : ( ) ' \\ & | !"), None);
        assert_eq!(pos("a:b* (c)").as_deref(), Some("(\"b\"* AND \"c\"*)"));
        // `it` and `s` are stop words, so is `a`
        assert_eq!(tsquery("it's a''b").as_deref(), Some("('b':*)"));
    }

    fn ex(pairs: &[(&str, &[&str])]) -> Expansions {
        let mut e = Expansions::new();
        for (f, ws) in pairs {
            for w in *ws {
                e.add_completion(f.to_string(), w.to_string());
            }
        }
        e
    }

    #[test]
    fn fragments_are_unquoted_single_words_of_three_letters_or_more() {
        assert_eq!(fragments("Roasti ba -runni \"bakin\" gluten-free roasti ROASTI or qui"), vec!["roasti", "runni", "qui"]);
        assert!(fragments("ab \"roasting\" -\"nut\" the").is_empty());
        assert_eq!(fragments(&"x".repeat(MAX_WORD + 1)), Vec::<String>::new());
        let many: String = (0..200).map(|i| format!("w{i:03} ")).collect();
        assert_eq!(fragments(&many).len(), MAX_FRAGMENTS);
        assert!(fragments(&"pasta ".repeat(20_000)) == vec!["pasta"]);
    }

    #[test]
    fn a_fragment_matches_as_a_prefix_or_as_any_of_its_whole_words() {
        let e = ex(&[("roasti", &["roasting", "roastings"]), ("runni", &["running"])]);
        assert_eq!(translate_with("Roasti", &e).positive.as_deref(), Some("((\"Roasti\"* OR \"roasting\" OR \"roastings\"))"));
        assert_eq!(tsquery_with("Roasti", &e).as_deref(), Some("(('Roasti':* | 'roasting' | 'roastings'))"));
        // negated too; quoted and multi-word terms are not completed
        assert_eq!(translate_with("soup -runni", &e).positive.as_deref(), Some("((\"soup\"*) NOT ((\"runni\"* OR \"running\")))"));
        assert_eq!(translate_with("-runni", &e).negative_only, vec!["(\"runni\"* OR \"running\")".to_string()]);
        assert_eq!(tsquery_with("-runni", &e).as_deref(), Some("!(('runni':* | 'running'))"));
        assert_eq!(translate_with("\"roasti\"", &e).positive.as_deref(), Some("(\"roasti\")"));
        assert_eq!(tsquery_with("roasti-runni", &e).as_deref(), Some("(('roasti':* <-> 'runni':*))"));
        // the fragment itself is left out (its prefix matches it); nothing left: as before
        let e = ex(&[("pasta", &["pasta"])]);
        assert_eq!(tsquery_with("pasta", &e).as_deref(), Some("('pasta':*)"));
        // a repeated term is still written once
        let e = ex(&[("past", &["pasta"])]);
        assert_eq!(tsquery_with(&"past ".repeat(20_000), &e).as_deref(), Some("(('past':* | 'pasta'))"));
    }

    #[test]
    fn a_fragment_without_a_word_in_the_vocabulary_is_completed_with_the_common_endings() {
        assert_eq!(with_endings("roasti"), vec!["roasting", "roastings", "roasties"]);
        assert_eq!(with_endings("roastin"), vec!["roasting", "roastings"]);
        assert_eq!(with_endings("runni"), vec!["running", "runnings", "runnies"]);
        assert_eq!(with_endings("roaste"), vec!["roasted", "roaster", "roasters", "roastes"]);
        assert_eq!(with_endings("generousl"), vec!["generously"]);
        assert_eq!(with_endings("runn"), vec!["running", "runnings", "runned", "runner", "runners", "runnes", "runnies", "runnly"]);
        assert_eq!(with_endings("egg"), Vec::<String>::new());
        // nothing started, or too little before it
        assert_eq!(with_endings("zzzznomatch"), Vec::<String>::new());
        assert_eq!(with_endings("abe"), Vec::<String>::new());
        let none = Expansions::new();
        assert_eq!(tsquery_with("Roasti", &none).as_deref(), Some("(('Roasti':* | 'roasting' | 'roastings' | 'roasties'))"));
        assert_eq!(translate_with("-runni", &none).negative_only, vec!["(\"runni\"* OR \"running\" OR \"runnings\" OR \"runnies\")".to_string()]);
        // quoted and multi-word terms are left alone; a word of the vocabulary wins
        assert_eq!(tsquery_with("\"roasti\" slow-roasti", &none).as_deref(), Some("('roasti' & ('slow':* <-> 'roasti':*))"));
        assert_eq!(tsquery_with("roasti", &ex(&[("roasti", &["roastiness"])])).as_deref(), Some("(('roasti':* | 'roastiness'))"));
    }

    #[test]
    fn completions_from_the_database_are_checked_before_they_are_written() {
        let e = ex(&[("roa", &["roa'st", "ro\"ad", "roa st", "roa*", "", "the", "roast"])]);
        assert_eq!(translate_with("roa", &e).positive.as_deref(), Some("((\"roa\"* OR \"roast\"))"));
        assert_eq!(tsquery_with("roa", &e).as_deref(), Some("(('roa':* | 'roast'))"));
        let many: Vec<String> = (0..100).map(|i| format!("roa{i}")).collect();
        let mut e = Expansions::new();
        for w in many {
            e.add_completion("roa".to_string(), w);
        }
        assert_eq!(tsquery_with("roa", &e).unwrap().matches('|').count(), MAX_EXPANSIONS);
    }

    fn known(mut e: Expansions, words: &[&str]) -> Expansions {
        for w in words {
            e.add_known(w.to_string());
        }
        e
    }

    #[test]
    fn a_trailing_star_marks_a_single_word_as_a_prefix() {
        let none = Expansions::new();
        assert_eq!(pos("pie*").as_deref(), Some("(\"pie\"*)"));
        assert_eq!(tsquery("-pie* pie**").as_deref(), Some("('pie':* & !('pie':*))"));
        // `pie` and `pie*` are different terms; a star elsewhere is punctuation
        assert_eq!(pos("pie pie*").as_deref(), Some("(\"pie\"* AND \"pie\"*)"));
        assert_eq!(pos("*pie pie*crust \"pie\"*").as_deref(), Some("(\"pie\"* AND \"pie\"* + \"crust\"* AND \"pie\")"));
        assert_eq!(tsquery_with("gluten-free*", &none).as_deref(), Some("(('gluten':* <-> 'free':*))"));
        let e = known(ex(&[("pie", &["pie", "pies", "piece", "pieces"])]), &["pie", "pies"]);
        assert_eq!(tsquery_with("pie*", &e).as_deref(), Some("(('pie':* | 'pies' | 'piece' | 'pieces'))"));
        assert_eq!(translate_with("pie*", &e).positive.as_deref(), Some("((\"pie\"* OR \"pies\" OR \"piece\" OR \"pieces\"))"));
    }

    #[test]
    fn a_known_word_matches_as_a_whole_word_only() {
        let e = known(ex(&[("pie", &["pie", "pies", "piece", "pieces"]), ("tom", &["tomato", "tomatoes"])]), &["pie", "pies"]);
        assert_eq!(translate_with("Pie", &e).positive.as_deref(), Some("((\"Pie\" OR \"pies\"))"));
        assert_eq!(tsquery_with("Pie", &e).as_deref(), Some("(('Pie' | 'pies'))"));
        // a fragment that is not a word of the collection: prefix and completions, as before
        assert_eq!(tsquery_with("pie tom", &e).as_deref(), Some("(('pie' | 'pies') & ('tom':* | 'tomato' | 'tomatoes'))"));
        // only the word itself in the vocabulary: the word alone
        let e = known(Expansions::new(), &["pie"]);
        assert_eq!(translate_with("pie", &e).positive.as_deref(), Some("(\"pie\")"));
        assert_eq!(tsquery_with("pie", &e).as_deref(), Some("('pie')"));
        // quoted and multi-word terms are not affected
        assert_eq!(tsquery_with("\"pie\" pie-crust", &e).as_deref(), Some("('pie' & ('pie':* <-> 'crust':*))"));
        // too short for the vocabulary: a prefix
        assert_eq!(tsquery_with("pi", &known(Expansions::new(), &["pi"])).as_deref(), Some("('pi':*)"));
    }

    #[test]
    fn a_plural_or_singular_in_the_vocabulary_makes_a_known_word_both_ways() {
        // the collection says only "pie": `pies` is a known word, written with its neighbour
        let e = known(Expansions::new(), &["pie"]);
        assert_eq!(tsquery_with("pies", &e).as_deref(), Some("(('pies' | 'pie'))"));
        // the collection says only "pies": `pie` too
        let e = known(Expansions::new(), &["pies"]);
        assert_eq!(translate_with("pie", &e).positive.as_deref(), Some("((\"pie\" OR \"pies\"))"));
        let e = known(Expansions::new(), &["tomato"]);
        assert_eq!(tsquery_with("tomatoes", &e).as_deref(), Some("(('tomatoes' | 'tomato'))"));
        let e = known(Expansions::new(), &["dishes"]);
        assert_eq!(tsquery_with("dish", &e).as_deref(), Some("(('dish' | 'dishes'))"));
        assert_eq!(neighbours("tomatoes"), vec!["tomatoes", "tomatoess", "tomatoeses", "tomatoe", "tomato"]);
        assert_eq!(neighbours("pies"), vec!["pies", "piess", "pieses", "pie"]);
        assert_eq!(neighbours("gas"), vec!["gas", "gass", "gases"]);
    }

    #[test]
    fn a_negated_known_word_leaves_out_only_the_whole_word() {
        let e = known(ex(&[("nut", &["nut", "nuts", "nutmeg"])]), &["nut", "nuts"]);
        assert_eq!(translate_with("-nut", &e).negative_only, vec!["(\"nut\" OR \"nuts\")".to_string()]);
        assert_eq!(tsquery_with("soup -nut", &e).as_deref(), Some("('soup':* & !(('nut' | 'nuts')))"));
        assert_eq!(translate_with("-nut*", &e).negative_only, vec!["(\"nut\"* OR \"nuts\" OR \"nutmeg\")".to_string()]);
        assert_eq!(tsquery_with("-nut*", &e).as_deref(), Some("!(('nut':* | 'nuts' | 'nutmeg'))"));
    }

    #[test]
    fn the_words_that_tell_a_known_word_are_built_from_the_typed_word_only() {
        assert_eq!(known_candidates("Pies pie* tom -nut ab \"egg\" a-b"), vec!["pies", "piess", "pieses", "pie", "tom", "toms", "tomes", "nut", "nuts", "nutes"]);
        assert!(known_candidates("pie* -nut* \"egg\"").is_empty());
        assert_eq!(known_candidates("pie* pie"), vec!["pie", "pies", "piees"]);
        assert_eq!(fragments("pie* pie"), vec!["pie"]);
        // what the database answers is never written: only neighbours of the typed word
        let e = known(Expansions::new(), &["pie'", "pie s", "pi\"e", "piecrust"]);
        assert_eq!(tsquery_with("pie", &e).as_deref(), Some("('pie':*)"));
        let e = known(Expansions::new(), &["the"]);
        assert_eq!(tsquery_with("thes", &e).as_deref(), Some("('thes':*)"));
    }

    #[test]
    fn vocabulary_words() {
        assert_eq!(vocabulary_word("Roasting").as_deref(), Some("roasting"));
        assert_eq!(vocabulary_word("ab"), None);
        assert_eq!(vocabulary_word("With"), None);
        assert_eq!(vocabulary_word(&"x".repeat(MAX_WORD + 1)), None);
        assert_eq!(vocabulary_word("Crème").as_deref(), Some("crème"));
        // lower-cases to `i` and a combining dot, which is not a letter
        assert_eq!(vocabulary_word("İzmir"), None);
    }

    #[test]
    fn dangling_operators_are_ignored() {
        assert_eq!(pos("soup or").as_deref(), Some("(\"soup\"*)"));
        assert_eq!(pos("or soup").as_deref(), Some("(\"soup\"*)"));
        assert_eq!(pos("soup - stew").as_deref(), Some("(\"soup\"* AND \"stew\"*)"));
        assert_eq!(pos("soup -").as_deref(), Some("(\"soup\"*)"));
        assert_eq!(tsquery("or soup or").as_deref(), Some("('soup':*)"));
    }

    fn refused(q: &str) -> String {
        match read(q) {
            Err(AppError::BadRequest(m)) => m,
            Err(e) => panic!("{q:?}: not a bad request: {e:?}"),
            Ok(p) => panic!("{q:?}: accepted with {} terms, {} alternatives", p.terms(), p.alternatives()),
        }
    }

    /// `n` distinct words that are not stop words: `w001 w002 ..`.
    fn words(n: usize) -> Vec<String> {
        (1..=n).map(|i| format!("w{i:03}")).collect()
    }

    #[test]
    fn the_length_is_counted_in_characters_before_parsing() {
        assert!(read(&"a".repeat(MAX_QUERY_CHARS)).is_ok());
        assert!(refused(&"a".repeat(MAX_QUERY_CHARS + 1)).contains(&MAX_QUERY_CHARS.to_string()));
        // characters, not bytes: 256 two-byte letters are allowed
        assert!(read(&"é".repeat(MAX_QUERY_CHARS)).is_ok());
        assert!(read(&"é".repeat(MAX_QUERY_CHARS + 1)).is_err());
        // what read the whole text before: 64 KB of distinct words
        let pasted = words(16_000).join(" ");
        assert!(refused(&pasted).contains("too long"));
    }

    #[test]
    fn terms_and_alternatives_are_capped() {
        let at = words(MAX_TERMS).join(" ");
        assert!(at.chars().count() <= MAX_QUERY_CHARS);
        assert_eq!(read(&at).unwrap().terms(), MAX_TERMS);
        assert!(refused(&words(MAX_TERMS + 1).join(" ")).contains(&MAX_TERMS.to_string()));
        // negations and phrases are terms too
        let mixed: Vec<String> = words(MAX_TERMS + 1).iter().enumerate().map(|(i, w)| if i % 2 == 0 { format!("-{w}") } else { format!("\"{w} x\"") }).collect();
        assert!(refused(&mixed.join(" ")).contains("terms"));
        // repeats and stop words are not counted: they are not written
        let repeated = format!("{at} w001 W002 w001 the and with");
        assert!(repeated.chars().count() <= MAX_QUERY_CHARS);
        assert_eq!(Parsed::unchecked(&repeated).terms(), MAX_TERMS + 1, "W002 is another term (case is kept)");
        assert!(refused(&repeated).contains("terms"));
        let repeated = format!("{at} w001 w002 w001 the and with");
        assert_eq!(read(&repeated).unwrap().terms(), MAX_TERMS);

        let at = words(MAX_ALTERNATIVES).join(" or ");
        assert_eq!(read(&at).unwrap().alternatives(), MAX_ALTERNATIVES);
        assert!(refused(&words(MAX_ALTERNATIVES + 1).join(" or ")).contains(&MAX_ALTERNATIVES.to_string()));
        // dangling `or`s make no alternative
        assert_eq!(read(&format!("or or {at} or or")).unwrap().alternatives(), MAX_ALTERNATIVES);
        // negation-only alternatives: the shape SQLite answered "Expression tree is too large"
        let neg: Vec<String> = words(MAX_ALTERNATIVES + 1).iter().map(|w| format!("-{w}")).collect();
        assert!(refused(&neg.join(" or ")).contains("alternatives"));
        assert_eq!(super::translate_with(&read(&neg[..MAX_ALTERNATIVES].join(" or ")).unwrap(), &Expansions::new()).negative_only.len(), MAX_ALTERNATIVES);
    }

    #[test]
    fn a_repeated_term_is_kept_once_in_first_seen_order() {
        let p = read("oil egg Oil oil egg -egg -egg \"egg\" \"egg\"").unwrap();
        assert_eq!(p.terms(), 5);
        assert_eq!(super::tsquery_with(&p, &Expansions::new()).as_deref(), Some("('oil':* & 'egg':* & 'Oil':* & 'egg' & !('egg':*))"));
    }

    #[test]
    fn the_largest_allowed_search_writes_a_bounded_query() {
        // 32 fragments, each with more completions in the vocabulary than are written
        let ws: Vec<String> = (0..MAX_TERMS).map(|i| format!("roa{i}")).collect();
        let q = ws.join(" ");
        assert!(q.chars().count() <= MAX_QUERY_CHARS);
        let p = read(&q).unwrap();
        let mut e = Expansions::new();
        for w in &ws {
            for k in 0..100 {
                e.add_completion(w.to_lowercase(), format!("{w}x{k}"));
            }
        }
        let bound = MAX_TERMS * (MAX_EXPANSIONS + 1);
        let ts = super::tsquery_with(&p, &e).unwrap();
        assert_eq!(ts.matches('\'').count() / 2, bound);
        let f = super::translate_with(&p, &e);
        assert_eq!(f.positive.unwrap().matches('"').count() / 2, bound);
        assert_eq!(super::fragments(&p).len(), MAX_TERMS);
    }
}
