//! The shopping-list engine through the crate's public API, the way the service drives it:
//! offered lines from a recipe become sources, stored rows are put back together, and a
//! question is answered. The rules themselves are tested in `src/shopping/tests.rs`.

use simmer::shopping::{
    apply_answer, combine, food_key, offered_lines_of, parse_free_text, Amount, Answer, Conversion, ConversionSource, FoodKnowledge, Offered,
    Source,
};

#[test]
fn a_recipe_and_a_typed_line_make_one_line() {
    let recipe = "Melt @butter{2%tbsp}, add @onions{2}(sliced) and @garlic{3%cloves}.\n";
    let lines = offered_lines_of(recipe);
    let onion = lines
        .iter()
        .find_map(|l| match l {
            Offered::Food(f) if f.food_key == food_key("onion") => Some(f.clone()),
            _ => None,
        })
        .expect("the onions are offered");
    // the recipe is on the list at twice its servings; a person typed one more onion
    let typed = parse_free_text("1 onion");
    assert_eq!(typed.food_key, onion.food_key);
    let sources = vec![onion.source(2.0), typed.source()];
    let k = FoodKnowledge::table(&onion.food_key);
    let line = combine(&sources, &k);
    assert_eq!(line.display_text("onions"), "5 onions (sliced)");
    // stored as rows and read back, the line is the same
    let json = serde_json::to_string(&sources).unwrap();
    let back: Vec<Source> = serde_json::from_str(&json).unwrap();
    assert_eq!(combine(&back, &k), line);
}

#[test]
fn a_question_answered_with_its_suggestion() {
    let key = food_key("garlic");
    let sources = vec![
        Source::recipe(Amount::parse("2", Some("cloves")), false, 1.0, None),
        Source::recipe(Amount::parse("10", Some("g")), false, 1.0, None),
    ];
    let mut k = FoodKnowledge::table(&key);
    k.conversions.push(Conversion { food_key: key.clone(), from_unit: "clove".into(), to_unit: "g".into(), factor: 5.0, source: ConversionSource::Ai });
    let line = combine(&sources, &k);
    let q = line.question.expect("asked");
    assert_eq!(q.suggestion.as_ref().unwrap().text, "≈ 20 g");
    let answer: Answer = serde_json::from_str(r#"{"use": "suggestion"}"#).unwrap();
    let a = apply_answer(&sources, &k, &answer);
    assert_eq!(a.line.amount_text(), "≈ 20 g");
    assert_eq!(a.confirms.len(), 1);
}
