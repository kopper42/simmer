//! Paprika's export: `.paprikarecipes`, a zip whose entries `<name>.paprikarecipe` are each
//! one gzipped JSON object (a single `.paprikarecipe` file is the same object).
//!
//! `ingredients` is one ingredient per line; blank lines and lines ending with `:` are
//! headings and are left out. `directions` is split into steps at blank lines (a text
//! without blank lines: one step per line); a line ending with `:` is a section. `notes`
//! become notes of the recipe. `source` (a site or book name) is the author, `source_url`
//! the source. The picture is `photo_data` (base64 JPEG).

use std::io::Read;

use serde_json::Value;

use super::{base64_bytes, clean, duration, has_content, http_url, text, ConvertedRecipe, Format};
use crate::draft::jsonld::Instruction;

/// The JSON of a `.paprikarecipe` entry: gunzipped, at most `cap` bytes. Reading stops at
/// the cap, so a gzip bomb costs no more than `cap` bytes of memory.
pub fn gunzip(bytes: &[u8], cap: usize) -> Result<Vec<u8>, String> {
    if bytes.len() < 2 || bytes[..2] != [0x1f, 0x8b] {
        return Err("not a gzip file; a Paprika recipe is gzipped JSON".into());
    }
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(bytes).take(cap as u64 + 1).read_to_end(&mut out).map_err(|e| format!("cannot be unpacked ({e})"))?;
    if out.len() > cap {
        return Err(format!("unpacks to more than {cap} bytes; not imported"));
    }
    Ok(out)
}

/// One Paprika recipe object.
pub fn convert(v: &Value, origin_name: &str) -> ConvertedRecipe {
    let mut c = ConvertedRecipe::new(Format::Paprika, origin_name);
    c.ld.name = text(v.get("name"));
    c.ld.description = v.get("description").and_then(Value::as_str).and_then(clean);
    let mut headings = 0;
    for line in v.get("ingredients").and_then(Value::as_str).unwrap_or("").lines() {
        let Some(l) = clean(line) else { continue };
        if l.ends_with(':') {
            headings += 1;
            continue;
        }
        c.ld.ingredients.push(l);
    }
    if headings > 0 {
        c.notes.push(format!("The ingredient list had {headings} heading{}; ingredients are not grouped in Cooklang, so the headings were left out.", if headings == 1 { "" } else { "s" }));
    }
    directions(v.get("directions").and_then(Value::as_str).unwrap_or(""), &mut c.ld.instructions);
    for para in paragraphs(v.get("notes").and_then(Value::as_str).unwrap_or("")) {
        c.ld.instructions.push(Instruction::Tip(para.join(" ")));
    }
    c.ld.yield_text = text(v.get("servings"));
    c.ld.prep_minutes = duration(v.get("prep_time"));
    c.ld.cook_minutes = duration(v.get("cook_time"));
    c.ld.total_minutes = duration(v.get("total_time"));
    c.ld.categories = super::names(v.get("categories"));
    let source = text(v.get("source"));
    c.source_url = http_url(v.get("source_url").and_then(Value::as_str));
    match source {
        // a link in `source`: the source, when `source_url` has none
        Some(s) if http_url(Some(&s)).is_some() => {
            if c.source_url.is_none() {
                c.source_url = Some(s);
            }
        }
        Some(s) => c.ld.author = Some(s),
        None => {}
    }
    match v.get("photo_data").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
        Some(d) => match base64_bytes(d) {
            Some(b) => c.picture = Some(b),
            None => c.notes.push("The picture in the file is not valid base64; it was left out.".into()),
        },
        None => c.picture_link = text(v.get("image_url")),
    }
    let mut lost = vec![];
    if has_content(v.get("nutritional_info")) {
        lost.push("nutrition");
    }
    if has_content(v.get("rating")) {
        lost.push("rating");
    }
    if has_content(v.get("difficulty")) {
        lost.push("difficulty");
    }
    c.left_out(&lost);
    c
}

/// Paragraphs (separated by blank lines) as their cleaned lines.
fn paragraphs(s: &str) -> Vec<Vec<String>> {
    let mut out: Vec<Vec<String>> = vec![];
    let mut cur: Vec<String> = vec![];
    for line in s.lines() {
        match clean(line) {
            Some(l) => cur.push(l),
            None if !cur.is_empty() => out.push(std::mem::take(&mut cur)),
            None => {}
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// The method: a paragraph is a step; a line ending with `:` is a section. A text with no
/// blank line at all is one step per line.
fn directions(s: &str, out: &mut Vec<Instruction>) {
    let paras = paragraphs(s);
    let one_block = paras.len() == 1;
    for para in paras {
        let mut step: Vec<String> = vec![];
        for line in para {
            if line.ends_with(':') && line.chars().count() <= 80 {
                if !step.is_empty() {
                    out.push(Instruction::Step(step.join(" ")));
                    step.clear();
                }
                out.push(Instruction::Section(line.trim_end_matches(':').trim().to_string()));
            } else if one_block {
                out.push(Instruction::Step(line));
            } else {
                step.push(line);
            }
        }
        if !step.is_empty() {
            out.push(Instruction::Step(step.join(" ")));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    fn gz(b: &[u8]) -> Vec<u8> {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(b).unwrap();
        e.finish().unwrap()
    }

    #[test]
    fn gunzip_is_capped() {
        let small = gz(b"{\"name\":\"x\"}");
        assert_eq!(gunzip(&small, 100).unwrap(), b"{\"name\":\"x\"}");
        let bomb = gz(&vec![b' '; 1_000_000]);
        assert!(bomb.len() < 10_000);
        assert!(gunzip(&bomb, 1000).unwrap_err().contains("more than 1000"));
        assert!(gunzip(b"{}", 1000).is_err());
    }

    #[test]
    fn a_recipe() {
        let v = json!({
            "name": "Bread", "ingredients": "For the dough:\n500 g flour\n\n1 tsp salt\n", "directions": "Mix:\nMix the flour and salt.\nKnead.\n\nBake for 30 minutes.",
            "notes": "Keeps a week.", "servings": "1 loaf", "prep_time": "15 min", "cook_time": "30 mins", "total_time": "",
            "source": "Grandma's book", "source_url": "", "categories": ["Baking"], "photo_data": "", "image_url": "https://example.org/bread.jpg", "rating": 5
        });
        let c = convert(&v, "Bread.paprikarecipe");
        assert_eq!(c.ld.ingredients, ["500 g flour", "1 tsp salt"]);
        assert_eq!(
            c.ld.instructions,
            [
                Instruction::Section("Mix".into()),
                Instruction::Step("Mix the flour and salt. Knead.".into()),
                Instruction::Step("Bake for 30 minutes.".into()),
                Instruction::Tip("Keeps a week.".into())
            ]
        );
        assert_eq!(c.ld.author.as_deref(), Some("Grandma's book"));
        assert_eq!(c.source_url, None);
        assert_eq!((c.ld.prep_minutes, c.ld.cook_minutes), (Some(15), Some(30)));
        assert_eq!(c.ld.categories, ["Baking"]);
        assert!(c.picture.is_none() && c.picture_link.is_some());
        // one block of lines: one step per line
        let mut out = vec![];
        directions("Mix.\nBake.", &mut out);
        assert_eq!(out.len(), 2);
    }
}
