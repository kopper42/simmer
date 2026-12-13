//! Tandoor's "Default" export: a zip holding one zip per recipe, each with `recipe.json`
//! and `image.<ext>`. A step's `name` is a section; ingredients sit in the steps and are
//! collected into one list; an `is_header` ingredient (a heading) is left out; an amount of
//! 0 or `no_amount` means no quantity. `working_time` is the prep time and `waiting_time`
//! the cook time (minutes).

use serde_json::Value;

use super::{amount_text, has_content, http_url, line_steps, minutes, name_of, names, number, text, ConvertedRecipe, Format};
use crate::draft::jsonld::Instruction;

/// One Tandoor `recipe.json`.
pub fn convert(v: &Value, origin_name: &str) -> ConvertedRecipe {
    let mut c = ConvertedRecipe::new(Format::Tandoor, origin_name);
    c.picture_files = vec!["image"];
    c.ld.name = text(v.get("name"));
    c.ld.description = text(v.get("description"));
    let mut headings = 0;
    for step in v.get("steps").and_then(Value::as_array).into_iter().flatten() {
        if let Some(n) = text(step.get("name")) {
            c.ld.instructions.push(Instruction::Section(n));
        }
        for ing in step.get("ingredients").and_then(Value::as_array).into_iter().flatten() {
            if ing.get("is_header").and_then(Value::as_bool) == Some(true) {
                headings += 1;
                continue;
            }
            if let Some(line) = ingredient_line(ing) {
                c.ld.ingredients.push(line);
            }
        }
        if let Some(s) = step.get("instruction").and_then(Value::as_str) {
            line_steps(s, &mut c.ld.instructions);
        }
    }
    if headings > 0 {
        c.notes.push(format!("The ingredient list had {headings} heading{}; ingredients are not grouped in Cooklang, so the headings were left out.", if headings == 1 { "" } else { "s" }));
    }
    let servings = number(v.get("servings")).filter(|n| *n > 0.0).map(amount_text);
    c.ld.yield_text = match (servings, text(v.get("servings_text"))) {
        (Some(n), Some(t)) => Some(format!("{n} {t}")),
        (Some(n), None) => Some(n),
        (None, _) => None,
    };
    c.ld.prep_minutes = minutes(v.get("working_time"));
    c.ld.cook_minutes = minutes(v.get("waiting_time"));
    c.ld.keywords = names(v.get("keywords"));
    c.source_url = http_url(v.get("source_url").and_then(Value::as_str));
    let mut lost = vec![];
    if has_content(v.get("nutrition")) {
        lost.push("nutrition");
    }
    c.left_out(&lost);
    c
}

fn ingredient_line(ing: &Value) -> Option<String> {
    let food = ing.get("food").and_then(name_of);
    let note = text(ing.get("note"));
    let mut parts: Vec<String> = vec![];
    let no_amount = ing.get("no_amount").and_then(Value::as_bool) == Some(true);
    if !no_amount && let Some(a) = number(ing.get("amount")).filter(|a| *a > 0.0) {
        parts.push(amount_text(a));
        if let Some(u) = ing.get("unit").and_then(name_of) {
            parts.push(u);
        }
    }
    if let Some(f) = food {
        parts.push(f);
    }
    let line = parts.join(" ");
    let line = match note {
        Some(n) if line.is_empty() => n,
        Some(n) => format!("{line}, {n}"),
        None => line,
    };
    super::clean(&line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_recipe() {
        let v = json!({
            "name": "Soup", "description": "Hot.", "servings": 4, "servings_text": "", "working_time": 10, "waiting_time": 0,
            "keywords": [{"name": "winter"}], "source_url": "https://example.org/soup",
            "steps": [
                {"name": "Base", "instruction": "Chop the onion.\n\nFry it.", "ingredients": [
                    {"is_header": true, "food": {"name": "Vegetables"}},
                    {"food": {"name": "onion"}, "unit": null, "amount": 1, "note": "", "no_amount": false},
                    {"food": {"name": "salt"}, "unit": {"name": "g"}, "amount": "0.000", "no_amount": true}
                ]},
                {"name": "", "instruction": "Add 500 ml water.", "ingredients": [{"food": {"name": "water"}, "unit": {"name": "ml"}, "amount": 500.0}]}
            ]
        });
        let c = convert(&v, "x.zip");
        assert_eq!(c.ld.ingredients, ["1 onion", "salt", "500 ml water"]);
        assert_eq!(c.ld.instructions[0], Instruction::Section("Base".into()));
        assert_eq!(c.ld.yield_text.as_deref(), Some("4"));
        assert_eq!((c.ld.prep_minutes, c.ld.cook_minutes), (Some(10), None));
        assert_eq!(c.ld.keywords, ["winter"]);
        assert_eq!(c.notes.len(), 1);
    }
}
