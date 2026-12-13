//! Adding a note to a recipe without the editor (`POST /api/recipes/{id}/notes`,
//! `recipes_add_note`).
//!
//! A note is one Cooklang `>` line, appended to a `== Notes ==` section at the end of the
//! file: `> 2026-12-07, alex: Halved the sugar.` (the name is left out when the caller is
//! not a web user). The date and name are plain text in the line, so the file reads the same
//! everywhere and a note is removed or reworded like any other line, in the editor.
//!
//! Everything here is a pure function of the text; the write path (`service::write`) reads
//! the current file from Git, calls [`append_note`] and commits the result.

use chrono::NaiveDate;

use crate::cooklang::{self, Item};
use crate::error::{AppError, AppResult};

/// Name of the section notes are appended to (matched case-insensitively).
pub const NOTES_SECTION: &str = "Notes";
/// Longest note, in characters, after whitespace is collapsed.
pub const NOTE_MAX_CHARS: usize = 500;
/// Longest writer name put in a note, in characters.
const WHO_MAX_CHARS: usize = 64;

/// One line of plain text from what the user typed: line breaks, tabs and every other
/// control or line-separator character become a space and runs of whitespace collapse, so
/// the note can never start a second line (a step, a section or `>>` metadata). Refuses an
/// empty note and one longer than [`NOTE_MAX_CHARS`].
pub fn clean_note_text(text: &str) -> AppResult<String> {
    let out = one_line(text);
    if out.is_empty() {
        return Err(AppError::BadRequest("the note is empty; write something to add".into()));
    }
    let n = out.chars().count();
    if n > NOTE_MAX_CHARS {
        return Err(AppError::BadRequest(format!("the note is {n} characters long; the limit is {NOTE_MAX_CHARS}. Shorten it, or edit the recipe for longer text")));
    }
    Ok(out)
}

fn one_line(s: &str) -> String {
    let cleaned: String = s.chars().map(|c| if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{feff}') { ' ' } else { c }).collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The note as it is written after `> `: `<date>, <who>: <text>`, or `<date>: <text>`
/// without a name.
pub fn note_line(text: &str, date: NaiveDate, who: Option<&str>) -> String {
    let who = who.map(one_line).map(|w| w.chars().take(WHO_MAX_CHARS).collect::<String>()).filter(|w| !w.is_empty());
    match who {
        Some(w) => format!("{}, {w}: {text}", date.format("%Y-%m-%d")),
        None => format!("{}: {text}", date.format("%Y-%m-%d")),
    }
}

/// `src` with one note appended. `text` must come from [`clean_note_text`].
///
/// The note goes at the end of the file. When the last section is not already the notes
/// section, a `== Notes ==` heading is added first. The file's line ending (LF or CRLF) is
/// kept, blank lines at the end are replaced by exactly one line ending, and nothing else
/// in the file changes.
///
/// The result is parsed again: the note must be the last item of a final notes section and
/// the only new note. That fails when the file ends inside a block comment that was never
/// closed (the new lines would be part of the comment); the caller gets a 422
/// `note_not_appendable` telling them to edit the recipe.
pub fn append_note(src: &str, text: &str, date: NaiveDate, who: Option<&str>) -> AppResult<String> {
    let line = note_line(text, date, who);
    let nl = if src.contains("\r\n") { "\r\n" } else { "\n" };
    let before = cooklang::parse(src);
    let in_notes = before.sections.last().and_then(|s| s.name.as_deref()).is_some_and(is_notes_name);

    let kept = src.trim_end_matches(|c: char| c.is_whitespace() && c != '\u{feff}');
    let mut out = String::with_capacity(src.len() + line.len() + 32);
    out.push_str(kept);
    if !kept.is_empty() && kept != "\u{feff}" {
        out.push_str(nl);
    }
    if !in_notes {
        if !kept.is_empty() && kept != "\u{feff}" {
            out.push_str(nl);
        }
        out.push_str(&format!("== {NOTES_SECTION} =={nl}{nl}"));
    }
    out.push_str("> ");
    out.push_str(&line);
    out.push_str(nl);

    let after = cooklang::parse(&out);
    let landed = after.sections.last().is_some_and(|s| {
        s.name.as_deref().is_some_and(is_notes_name) && matches!(s.items.last(), Some(Item::Note { text: t }) if *t == line)
    });
    if !landed || count_notes(&after) != count_notes(&before) + 1 {
        return Err(AppError::Unprocessable {
            message: "the note could not be added: the recipe text ends in a way a note cannot follow (usually a `[-` comment that is never closed with `-]`). Edit the recipe to fix that, then add the note".into(),
            reason: "note_not_appendable",
            path: None,
        });
    }
    Ok(out)
}

fn is_notes_name(name: &str) -> bool {
    name.trim().eq_ignore_ascii_case(NOTES_SECTION)
}

fn count_notes(r: &cooklang::Recipe) -> usize {
    r.sections.iter().flat_map(|s| &s.items).filter(|i| matches!(i, Item::Note { .. })).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 7).unwrap()
    }

    fn add(src: &str, text: &str, who: Option<&str>) -> String {
        append_note(src, &clean_note_text(text).unwrap(), day(), who).unwrap()
    }

    #[test]
    fn the_first_note_adds_the_section_and_later_notes_join_it() {
        let src = "---\ntitle: Soup\n---\nBoil @water{1%l}.\n";
        let one = add(src, "Needs more salt.", Some("alex"));
        assert_eq!(one, "---\ntitle: Soup\n---\nBoil @water{1%l}.\n\n== Notes ==\n\n> 2026-12-07, alex: Needs more salt.\n");
        let two = add(&one, "Good cold too.", None);
        assert_eq!(two, format!("{one}> 2026-12-07: Good cold too.\n"));
        // the method is untouched and both notes are in the last section
        let r = cooklang::parse(&two);
        assert_eq!(r.sections.len(), 2);
        assert_eq!(r.sections[1].name.as_deref(), Some("Notes"));
        assert_eq!(r.sections[1].items.len(), 2);
        assert_eq!(cooklang::parse(src).sections[0].items.len(), r.sections[0].items.len());
    }

    #[test]
    fn an_existing_notes_section_is_used_whatever_its_case_and_spacing() {
        let src = "Mix.\n\n= notes\n\n> Old note.\n\n\n";
        assert_eq!(add(src, "New.", None), "Mix.\n\n= notes\n\n> Old note.\n> 2026-12-07: New.\n");
        // a notes section that is not the last one is left alone: a new one goes at the end
        let mid = "== Notes ==\n\n> Up top.\n\n== Method ==\n\nMix.\n";
        assert_eq!(add(mid, "New.", None), format!("{mid}\n== Notes ==\n\n> 2026-12-07: New.\n"));
    }

    #[test]
    fn line_endings_and_a_missing_final_newline_are_kept_tidy() {
        assert_eq!(add("Mix.\r\n", "Ok.", None), "Mix.\r\n\r\n== Notes ==\r\n\r\n> 2026-12-07: Ok.\r\n");
        assert_eq!(add("Mix.", "Ok.", None), "Mix.\n\n== Notes ==\n\n> 2026-12-07: Ok.\n");
        assert_eq!(add("", "Ok.", None), "== Notes ==\n\n> 2026-12-07: Ok.\n");
        assert_eq!(add("---\ntitle: T\n---\n", "Ok.", None), "---\ntitle: T\n---\n\n== Notes ==\n\n> 2026-12-07: Ok.\n");
    }

    #[test]
    fn hostile_text_stays_one_plain_note_line() {
        let src = "Mix.\n";
        let out = add(src, "  first\n>> title: Hacked\r\n== Method ==\n[- open\t@salt{1%g}  ", Some("a\nb"));
        let r = cooklang::parse(&out);
        assert_eq!(r.sections.len(), 2);
        assert!(r.metadata.get("title").is_none());
        match r.sections[1].items.as_slice() {
            [Item::Note { text }] => assert_eq!(text, "2026-12-07, a b: first >> title: Hacked == Method == [- open @salt{1%g}"),
            other => panic!("{other:?}"),
        }
        // and a note can follow it
        let again = add(&out, "second", None);
        assert_eq!(cooklang::parse(&again).sections[1].items.len(), 2);
    }

    #[test]
    fn empty_and_overlong_notes_are_refused() {
        assert!(matches!(clean_note_text(" \n\t "), Err(AppError::BadRequest(_))));
        assert!(clean_note_text(&"é".repeat(NOTE_MAX_CHARS)).is_ok());
        assert!(matches!(clean_note_text(&"é".repeat(NOTE_MAX_CHARS + 1)), Err(AppError::BadRequest(_))));
    }

    #[test]
    fn a_file_that_ends_inside_an_open_comment_is_refused() {
        let e = append_note("Mix.\n[- never closed\n", "Ok.", day(), None).unwrap_err();
        assert!(matches!(e, AppError::Unprocessable { reason: "note_not_appendable", .. }), "{e:?}");
    }
}
