//! Mealie's recipe export: `recipes/<slug>/<slug>.json`, picture `images/original.<ext>`
//! beside it (`min-original.*` and `tiny-original.*` are smaller copies and are not read).
//!
//! An ingredient is one line: quantity, unit name, food name and note when it names a food
//! (the note after a comma: Mealie's `display` runs it into the name), else `display` or
//! `originalText`, else whatever of quantity, unit and note there is. A `title` on an ingredient (a heading) is not kept; a `title`
//! on an instruction is a section. Times are free text ("30 Minutes", "1 hour 15 minutes").

use serde_json::Value;

use super::{amount_text, clean, duration, has_content, http_url, line_steps, name_of, names, number, text, ConvertedRecipe, Format};
use crate::draft::jsonld::Instruction;

/// One Mealie recipe document.
pub fn convert(v: &Value, origin_name: &str) -> ConvertedRecipe {
    let mut c = ConvertedRecipe::new(Format::Mealie, origin_name);
    c.picture_files = vec!["images/original"];
    c.ld.name = text(v.get("name"));
    c.ld.description = text(v.get("description"));

    let mut headings = 0;
    for ing in v.get("recipeIngredient").and_then(Value::as_array).into_iter().flatten() {
        if let Some(line) = ingredient_line(ing) {
            c.ld.ingredients.push(line);
        }
        if text(ing.get("title")).is_some() {
            headings += 1;
        }
    }
    if headings > 0 {
        c.notes.push(format!("The ingredient list had {headings} heading{}; ingredients are not grouped in Cooklang, so the headings were left out.", if headings == 1 { "" } else { "s" }));
    }
    for step in v.get("recipeInstructions").and_then(Value::as_array).into_iter().flatten() {
        match step {
            Value::String(s) => line_steps(s, &mut c.ld.instructions),
            Value::Object(o) => {
                if let Some(t) = text(o.get("title")) {
                    c.ld.instructions.push(Instruction::Section(t));
                }
                if let Some(s) = o.get("text").and_then(Value::as_str) {
                    line_steps(s, &mut c.ld.instructions);
                }
            }
            _ => {}
        }
    }
    for note in v.get("notes").and_then(Value::as_array).into_iter().flatten() {
        let body = text(note.get("text"));
        let tip = match (text(note.get("title")), body) {
            (Some(t), Some(b)) => Some(format!("{t}: {b}")),
            (t, b) => t.or(b),
        };
        if let Some(t) = tip {
            c.ld.instructions.push(Instruction::Tip(t));
        }
    }

    c.ld.yield_text = text(v.get("recipeYield")).or_else(|| number(v.get("recipeServings")).filter(|n| *n > 0.0).map(amount_text));
    c.ld.prep_minutes = duration(v.get("prepTime"));
    c.ld.cook_minutes = duration(v.get("performTime")).or_else(|| duration(v.get("cookTime")));
    c.ld.total_minutes = duration(v.get("totalTime"));
    c.ld.keywords = names(v.get("tags"));
    c.ld.categories = names(v.get("recipeCategory"));
    c.source_url = http_url(v.get("orgURL").and_then(Value::as_str));

    let mut lost = vec![];
    if has_content(v.get("nutrition")) {
        lost.push("nutrition");
    }
    if has_content(v.get("tools")) {
        lost.push("tools");
    }
    if has_content(v.get("rating")) {
        lost.push("rating");
    }
    c.left_out(&lost);
    c
}

/// One ingredient as a line of text.
fn ingredient_line(ing: &Value) -> Option<String> {
    let o = match ing {
        Value::String(s) => return clean(s),
        Value::Object(o) => o,
        _ => return None,
    };
    if o.get("food").and_then(name_of).is_none() {
        for k in ["display", "originalText"] {
            if let Some(t) = text(o.get(k)) {
                return Some(t);
            }
        }
    }
    let mut parts: Vec<String> = vec![];
    if let Some(q) = number(o.get("quantity")).filter(|q| *q > 0.0) {
        parts.push(amount_text(q));
    }
    if let Some(u) = o.get("unit").and_then(name_of) {
        parts.push(u);
    }
    if let Some(f) = o.get("food").and_then(name_of) {
        parts.push(f);
    }
    let note = text(o.get("note"));
    let mut line = parts.join(" ");
    match note {
        Some(n) if line.is_empty() => line = n,
        Some(n) => line = format!("{line}, {n}"),
        None => {}
    }
    clean(&line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_recipe() {
        let v = json!({
            "name": "Pancakes", "slug": "pancakes", "description": "Fluffy.",
            "recipeYield": "4 servings", "prepTime": "10 Minutes", "performTime": "1 hour 5 minutes", "totalTime": "",
            "recipeIngredient": [
                {"title": "Batter", "quantity": 2, "unit": {"name": "cups"}, "food": {"name": "flour"}, "note": "sifted", "display": "", "originalText": null},
                {"quantity": 0, "unit": null, "food": null, "note": "a pinch of salt"},
                {"display": "1 egg", "quantity": 1},
                {"quantity": 0.5, "unit": {"name": "cup"}, "food": {"name": "salted butter"}, "note": "Half a cup makes softer rolls (melted)", "display": "½ cup salted butter Half a cup makes softer rolls (melted)"}
            ],
            "recipeInstructions": [{"title": "Mix", "text": "Whisk the flour and egg."}, {"text": "Fry."}],
            "notes": [{"title": "Tip", "text": "Rest the batter."}],
            "tags": [{"name": "Breakfast"}], "recipeCategory": [{"name": "Brunch"}],
            "orgURL": "https://example.org/pancakes", "nutrition": {"calories": "300"}
        });
        let c = convert(&v, "recipes/pancakes/pancakes.json");
        assert_eq!(c.ld.ingredients, ["2 cups flour, sifted", "a pinch of salt", "1 egg", "0.5 cup salted butter, Half a cup makes softer rolls (melted)"]);
        assert_eq!(c.ld.instructions[0], Instruction::Section("Mix".into()));
        assert_eq!(c.ld.instructions.last(), Some(&Instruction::Tip("Tip: Rest the batter.".into())));
        assert_eq!((c.ld.prep_minutes, c.ld.cook_minutes, c.ld.total_minutes), (Some(10), Some(65), None));
        assert_eq!(c.ld.keywords, ["Breakfast"]);
        assert_eq!(c.ld.categories, ["Brunch"]);
        assert_eq!(c.source_url.as_deref(), Some("https://example.org/pancakes"));
        assert!(c.notes.iter().any(|n| n.contains("nutrition")), "{:?}", c.notes);
        assert!(c.notes.iter().any(|n| n.contains("heading")), "{:?}", c.notes);
    }
}
