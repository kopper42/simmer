//! The tables of sections 4.3 and 4.4 as tests, one or more per row, and the rest of the rules.

use super::*;
use crate::density::{Known, Verdict};
use crate::models::DensitySource;

fn amt(q: &str, unit: &str) -> Option<Amount> {
    Amount::parse(q, Some(unit))
}

/// A recipe source at factor 1.
fn rs(q: &str, unit: &str) -> Source {
    Source::recipe(amt(q, unit), false, 1.0, None)
}

fn rs_note(q: &str, unit: &str, note: &str) -> Source {
    Source::recipe(amt(q, unit), false, 1.0, Some(note.into()))
}

fn ai_density(key: &str, d: f64, confirmed: bool) -> FoodKnowledge {
    let known = crate::density::resolve(key, Some(&Verdict::Density { density: d, liquid: false }));
    FoodKnowledge::new(key, &known, Some("ai"), confirmed, vec![])
}

fn conv(key: &str, from: &str, to: &str, factor: f64, source: ConversionSource) -> Conversion {
    Conversion { food_key: key.into(), from_unit: from.into(), to_unit: to.into(), factor, source }
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

// ----- the food key ----------------------------------------------------------------------------

#[test]
fn food_keys() {
    assert_eq!(food_key("Onions, chopped"), food_key("onion"));
    assert_eq!(food_key("onion"), "onion");
    assert_ne!(food_key("chicken stock"), food_key("beef stock"));
    assert_ne!(food_key("hot sauce"), food_key("sauce"));
    assert_eq!(food_key("cold butter"), food_key("butter"));
    assert_ne!(food_key("sesame oil"), food_key("vegetable oil"));
    assert_eq!(food_key("large eggs"), food_key("eggs"));
    assert_eq!(food_key("eggs"), "egg");
    assert_ne!(food_key("almond flour"), food_key("flour"));
    assert_ne!(food_key("brown sugar"), food_key("sugar"));
    assert_ne!(food_key("celery salt"), food_key("salt"));
    assert_eq!(food_key("Crème Fraîche"), "creme fraiche");
    assert_eq!(food_key("dragon fruit"), "dragon fruit");
    // nothing left after the ignorable words: the name itself
    assert_eq!(food_key("  Extra  "), "extra");
}

// ----- section 4.3, row by row -----------------------------------------------------------------

#[test]
fn row_500_g_plus_1_kg_flour() {
    let k = FoodKnowledge::table(&food_key("flour"));
    let line = combine(&[rs("500", "g"), rs("1", "kg")], &k);
    let t = line.total.as_ref().unwrap();
    assert_eq!(t.amount.unit, "kg");
    assert!(close(t.amount.min, 1.5) && close(t.amount.max, 1.5));
    assert!(!t.estimate);
    assert_eq!(line.display_text("flour"), "1.5 kg flour");
    assert!(line.question.is_none() && line.apart.is_empty());
}

#[test]
fn row_2_cups_plus_500_ml_broth_in_the_first_unit() {
    let k = FoodKnowledge::table(&food_key("broth"));
    let line = combine(&[rs("2", "cups"), rs("500", "ml")], &k);
    let t = line.total.as_ref().unwrap();
    assert_eq!(t.amount.unit, "cups");
    assert!(close(t.amount.min, 2.0 + 500.0 / 236.588));
    assert_eq!(line.amount_text(), "4.11 cups");
    // the other way round: millilitres, promoted to litres
    let line = combine(&[rs("500", "ml"), rs("2", "cups")], &k);
    assert_eq!(line.total.as_ref().unwrap().amount.unit, "ml");
    assert_eq!(line.amount_text(), "973 ml");
}

#[test]
fn row_range_plus_number_stays_a_range() {
    let k = FoodKnowledge::table(&food_key("garlic"));
    let line = combine(&[rs("1-2", "cloves"), rs("3", "cloves")], &k);
    let t = line.total.as_ref().unwrap();
    assert!(close(t.amount.min, 4.0) && close(t.amount.max, 5.0));
    assert_eq!(line.display_text("garlic"), "4–5 cloves garlic");
    // singular and plural spellings are the same word
    let line = combine(&[rs("1", "clove"), rs("2", "cloves")], &k);
    assert_eq!(line.amount_text(), "3 cloves");
}

#[test]
fn row_1_tsp_salt_plus_salt_to_taste() {
    let k = FoodKnowledge::table(&food_key("salt"));
    let line = combine(&[rs("1", "tsp"), Source::recipe(None, false, 1.0, None)], &k);
    assert!(line.to_taste);
    assert_eq!(line.total.as_ref().unwrap().amount.text(false), "1 tsp");
    assert_eq!(line.display_text("salt"), "1 tsp salt (and to taste)");
    assert_eq!(line.title("salt"), "1 tsp salt");
    // only to taste
    let line = combine(&[Source::recipe(None, false, 1.0, None)], &k);
    assert!(line.total.is_none() && line.groups.is_empty());
    assert_eq!(line.display_text("salt"), "salt (to taste)");
}

#[test]
fn row_cup_plus_grams_with_a_table_density() {
    let key = food_key("flour");
    let k = FoodKnowledge::table(&key);
    assert_eq!(k.density.unwrap().origin, DensityOrigin::Table);
    let line = combine(&[rs("1", "cup"), rs("250", "g")], &k);
    let t = line.total.as_ref().unwrap();
    assert!(t.estimate);
    assert_eq!(t.amount.unit, "g");
    assert!(close(t.amount.min, 375.0));
    assert_eq!(line.display_text("flour"), "≈ 375 g flour");
    assert!(line.question.is_none());
}

#[test]
fn row_cup_plus_grams_with_an_administrators_density() {
    let known = Known::Density { density: 0.5, liquid: false, source: DensitySource::Cache, entry: None };
    let k = FoodKnowledge::new("dragon fruit powder", &known, Some("admin"), false, vec![]);
    let line = combine(&[rs("1", "cup"), rs("100", "g")], &k);
    assert!(line.total.as_ref().unwrap().estimate);
    assert_eq!(line.amount_text(), "≈ 220 g");
    assert!(line.question.is_none());
}

#[test]
fn row_ai_density_is_asked_once_then_combined() {
    let k = ai_density("dragon fruit powder", 0.5, false);
    assert_eq!(k.density.unwrap().origin, DensityOrigin::Ai);
    let sources = [rs("1", "cup"), rs("100", "g")];
    let line = combine(&sources, &k);
    assert!(line.total.is_none());
    assert_eq!(line.amount_text(), "1 cup + 100 g");
    assert_eq!(line.apart, vec![ApartReason::DensityUnconfirmed]);
    let q = line.question.as_ref().unwrap();
    assert_eq!(q.kind, QuestionKind::Density);
    assert_eq!(q.amounts_text, "1 cup + 100 g");
    let s = q.suggestion.as_ref().unwrap();
    assert_eq!(s.text, "≈ 220 g");
    assert_eq!(s.confirms, vec![Confirm::Density { food_key: "dragon fruit powder".into() }]);
    // taking the suggestion confirms the density and combines
    let a = apply_answer(&sources, &k, &Answer::Suggestion);
    assert_eq!(a.confirms, s.confirms);
    assert_eq!(a.line.amount_text(), "≈ 220 g");
    assert!(a.line.question.is_none() && !a.keep_apart);
    // once confirmed, combined without asking
    let line = combine(&sources, &ai_density("dragon fruit powder", 0.5, true));
    assert_eq!(line.amount_text(), "≈ 220 g");
    assert!(line.question.is_none());
}

#[test]
fn row_no_density_is_kept_apart_and_not_asked() {
    let k = FoodKnowledge::none("dragon fruit powder");
    let line = combine(&[rs("1", "cup"), rs("100", "g")], &k);
    assert!(line.total.is_none());
    assert_eq!(line.apart, vec![ApartReason::NoDensity]);
    assert!(line.question.is_none());
    assert_eq!(line.display_text("dragon fruit powder"), "1 cup + 100 g dragon fruit powder");
    // the cache says "not weighed": the same, with its own reason
    let k = FoodKnowledge::new("dragon fruit powder", &Known::NotWeighed, Some("ai"), false, vec![]);
    let line = combine(&[rs("1", "cup"), rs("100", "g")], &k);
    assert_eq!(line.apart, vec![ApartReason::NotWeighed]);
    assert!(line.question.is_none());
}

#[test]
fn row_2_onions_plus_1_cup_chopped_onion() {
    let key = food_key("onion");
    let sources = [rs("2", ""), rs_note("1", "cup", "chopped")];
    let line = combine(&sources, &FoodKnowledge::table(&key));
    assert!(line.total.is_none());
    assert_eq!(line.apart, vec![ApartReason::NeedsConversion]);
    assert_eq!(line.display_text("onions"), "2 + 1 cup onions (chopped)");
    let q = line.question.as_ref().unwrap();
    assert_eq!(q.kind, QuestionKind::Conversion);
    assert!(q.suggestion.is_none());
    // with an AI conversion "1 cup chopped = 1 onion" there is a suggestion
    let mut k = FoodKnowledge::table(&key);
    k.conversions.push(conv(&key, "cup", "", 1.0, ConversionSource::Ai));
    let line = combine(&sources, &k);
    let s = line.question.as_ref().unwrap().suggestion.as_ref().unwrap();
    assert_eq!(s.text, "≈ 3");
    assert_eq!(s.confirms.len(), 1);
    // a text answer becomes the override
    let a = apply_answer(&sources, &k, &Answer::Text { text: "  4   onions ".into() });
    assert_eq!(a.override_text.as_deref(), Some("4 onions"));
    assert!(a.confirms.is_empty());
}

#[test]
fn row_3_onions_plus_200_g() {
    let key = food_key("onion");
    let sources = [rs("3", ""), rs("200", "g")];
    let mut k = FoodKnowledge::table(&key);
    let line = combine(&sources, &k);
    assert!(line.total.is_none());
    assert!(line.question.as_ref().unwrap().suggestion.is_none());
    // an AI conversion is only the suggestion
    k.conversions.push(conv(&key, "", "g", 150.0, ConversionSource::Ai));
    let line = combine(&sources, &k);
    assert!(line.total.is_none());
    let s = line.question.as_ref().unwrap().suggestion.as_ref().unwrap();
    assert_eq!(s.text, "≈ 650 g");
    let a = apply_answer(&sources, &k, &Answer::Suggestion);
    assert_eq!(a.line.amount_text(), "≈ 650 g");
    match &a.confirms[..] {
        [Confirm::Conversion(c)] => assert_eq!((c.from_unit.as_str(), c.to_unit.as_str(), c.factor), ("", "g", 150.0)),
        other => panic!("unexpected confirms {other:?}"),
    }
    // a person's conversion is applied without asking
    let k = k.with_confirmed(&a.confirms);
    assert_eq!(k.conversions[0].source, ConversionSource::User);
    let line = combine(&sources, &k);
    assert_eq!(line.amount_text(), "≈ 650 g");
    assert!(line.question.is_none());
}

#[test]
fn row_16_g_garlic_plus_3_cloves_plus_1_head() {
    let key = food_key("garlic");
    let sources = [rs("16", "g"), rs("3", "cloves"), rs("1", "head")];
    let line = combine(&sources, &FoodKnowledge::table(&key));
    assert!(line.total.is_none());
    assert_eq!(line.amount_text(), "16 g + 3 cloves + 1 head");
    assert_eq!(line.apart, vec![ApartReason::NeedsConversion]);
    assert!(line.question.as_ref().unwrap().suggestion.is_none());
    let mut k = FoodKnowledge::table(&key);
    k.conversions.push(conv(&key, "clove", "g", 5.0, ConversionSource::Ai));
    k.conversions.push(conv(&key, "head", "g", 50.0, ConversionSource::Ai));
    let line = combine(&sources, &k);
    let s = line.question.as_ref().unwrap().suggestion.as_ref().unwrap();
    // 16 + 15 + 50 = 81 g, an estimate rounded to 5 from 50
    assert!(close(s.groups[0].amount.min, 81.0));
    assert_eq!(s.text, "≈ 80 g");
    assert_eq!(s.confirms.len(), 2);
    // only one conversion known: the suggestion still leaves fewer groups
    let mut k = FoodKnowledge::table(&key);
    k.conversions.push(conv(&key, "clove", "g", 5.0, ConversionSource::Ai));
    let s = combine(&sources, &k).question.unwrap().suggestion.unwrap();
    assert_eq!(s.text, "≈ 31 g + 1 head");
}

#[test]
fn row_2_cups_bbq_sauce_plus_1_bottle() {
    let k = FoodKnowledge::none(&food_key("BBQ sauce"));
    let line = combine(&[rs("2", "cups"), rs("1", "bottle")], &k);
    assert!(line.total.is_none());
    assert_eq!(line.apart, vec![ApartReason::Package]);
    assert!(line.question.is_none());
    assert_eq!(line.display_text("BBQ sauce"), "2 cups + 1 bottle BBQ sauce");
    // package words add with the same word
    let line = combine(&[rs("1", "can"), rs("2", "cans")], &k);
    assert_eq!(line.amount_text(), "3 cans");
}

#[test]
fn row_chopped_and_sliced_keep_both_notes() {
    let k = FoodKnowledge::table(&food_key("onion"));
    let line = combine(&[rs_note("2", "", "chopped"), rs_note("1", "", "sliced"), rs_note("1", "", "Chopped")], &k);
    assert_eq!(line.amount_text(), "4");
    assert_eq!(line.notes, vec!["chopped".to_string(), "sliced".to_string()]);
    assert_eq!(line.display_text("onions"), "4 onions (chopped, sliced)");
    assert_eq!(line.title("onions"), "4 onions");
}

// ----- scale factors, fixed amounts, hand-added sources ------------------------------------------

#[test]
fn shares_are_base_times_factor_and_fixed_is_not_scaled() {
    let k = FoodKnowledge::table(&food_key("flour"));
    let s = Source::recipe(amt("250", "g"), false, 2.0, None);
    assert_eq!(s.share().unwrap().min, 500.0);
    // rescaling computes from the base: 3x after 2x is 750, not 1500
    let mut s2 = s.clone();
    s2.factor = 3.0;
    assert_eq!(s2.share().unwrap().min, 750.0);
    assert_eq!(s.base.as_ref().unwrap().min, 250.0);
    let fixed = Source::recipe(amt("=1", "tsp"), true, 4.0, None);
    assert_eq!(fixed.share().unwrap().min, 1.0);
    // a bad factor counts as 1
    let odd = Source::recipe(amt("2", ""), false, f64::NAN, None);
    assert_eq!(odd.share().unwrap().min, 2.0);
    let line = combine(&[s, Source::recipe(amt("1", "kg"), false, 0.5, None)], &k);
    assert_eq!(line.amount_text(), "1 kg");
}

#[test]
fn hand_added_text_is_kept_as_typed() {
    let f = parse_free_text("2x AA batteries");
    let line = combine(&[f.source()], &FoodKnowledge::none(&f.food_key));
    assert!(line.groups.is_empty() && !line.to_taste);
    assert_eq!(line.display_text(&f.name), "2x AA batteries");
    assert_eq!(line.title(&f.name), "2x AA batteries");
    // a typed food without an amount beside a recipe's amount: the amount shows
    let f = parse_free_text("milk");
    let k = FoodKnowledge::table(&f.food_key);
    let line = combine(&[f.source(), rs("2", "cups")], &k);
    assert_eq!(line.display_text("milk"), "2 cups milk");
}

#[test]
fn answers_have_the_shape_of_the_mcp_tools() {
    let a: Answer = serde_json::from_str(r#"{"use": "suggestion"}"#).unwrap();
    assert_eq!(a, Answer::Suggestion);
    let a: Answer = serde_json::from_str(r#"{"use": "apart"}"#).unwrap();
    assert_eq!(a, Answer::Apart);
    let a: Answer = serde_json::from_str(r#"{"use": "text", "text": "4 onions"}"#).unwrap();
    assert_eq!(a, Answer::Text { text: "4 onions".into() });
    // apart, and a suggestion where there is none, keep the amounts apart
    let sources = [rs("2", ""), rs("1", "cup")];
    let k = FoodKnowledge::table(&food_key("onion"));
    assert!(apply_answer(&sources, &k, &Answer::Apart).keep_apart);
    assert!(apply_answer(&sources, &k, &Answer::Suggestion).keep_apart);
    assert!(apply_answer(&sources, &k, &Answer::Text { text: "   ".into() }).keep_apart);
}

#[test]
fn knowledge_from_the_cache() {
    // a same_as verdict is the table entry's density, from the cache
    let known = crate::density::resolve("mystery flour", Some(&Verdict::SameAs("bread flour")));
    let k = FoodKnowledge::new("mystery flour", &known, Some("ai"), false, vec![]);
    assert_eq!(k.density.unwrap().origin, DensityOrigin::Ai);
    let k = FoodKnowledge::new("mystery flour", &known, Some("admin"), false, vec![]);
    assert_eq!(k.density.unwrap().origin, DensityOrigin::Admin);
    let k = FoodKnowledge::new("x", &Known::Unknown, None, false, vec![]);
    assert!(k.density.is_none() && !k.not_weighed);
}

// ----- section 4.4 -----------------------------------------------------------------------------

fn ticked(line: &LineAmount) -> Bought {
    Bought::of(line)
}

#[test]
fn ticked_more_from_a_recipe_gives_an_extra_line() {
    let k = FoodKnowledge::table(&food_key("milk"));
    let before = combine(&[rs("2", "cups")], &k);
    let bought = ticked(&before);
    assert_eq!(bought.text, "2 cups");
    let now = combine(&[rs("2", "cups"), rs("1", "cup")], &k);
    match ticked_state(&bought, &now, &k) {
        TickedState::Extra { extra, text } => {
            assert!(close(extra.amount.min, 1.0));
            assert_eq!(text, "1 cup");
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn ticked_rescaled_up_gives_an_extra_line() {
    let k = FoodKnowledge::table(&food_key("milk"));
    let bought = ticked(&combine(&[rs("2", "cups")], &k));
    let now = combine(&[Source::recipe(amt("2", "cups"), false, 1.5, None)], &k);
    let st = ticked_state(&bought, &now, &k);
    assert_eq!(st.message().as_deref(), Some("1 cup more needed"));
}

#[test]
fn ticked_rescaled_down_or_removed() {
    let k = FoodKnowledge::table(&food_key("milk"));
    let bought = ticked(&combine(&[rs("4", "cups")], &k));
    let now = combine(&[rs("3", "cups")], &k);
    let st = ticked_state(&bought, &now, &k);
    assert_eq!(st, TickedState::Less { bought: "4 cups".into(), needed: "3 cups".into() });
    assert_eq!(st.message().as_deref(), Some("bought 4 cups, now needed 3 cups"));
    let now = combine(&[], &k);
    assert_eq!(ticked_state(&bought, &now, &k), TickedState::NotNeeded { bought: "4 cups".into() });
}

#[test]
fn ticked_unchanged_and_not_comparable() {
    let k = FoodKnowledge::table(&food_key("milk"));
    let line = combine(&[rs("1", "l")], &k);
    let bought = ticked(&line);
    // the same amount in another unit is the same
    assert_eq!(ticked_state(&bought, &combine(&[rs("1000", "ml")], &k), &k), TickedState::Unchanged);
    assert_eq!(ticked_state(&bought, &line, &k), TickedState::Unchanged);
    // onions bought by count, now needed by weight with no conversion
    let ko = FoodKnowledge::table(&food_key("onion"));
    let bought = ticked(&combine(&[rs("2", "")], &ko));
    let st = ticked_state(&bought, &combine(&[rs("200", "g")], &ko), &ko);
    assert_eq!(st, TickedState::NotComparable { bought: "2".into(), needed: "200 g".into() });
    // a line kept apart now cannot be compared either
    let st = ticked_state(&bought, &combine(&[rs("2", ""), rs("1", "cup")], &ko), &ko);
    assert!(matches!(st, TickedState::NotComparable { .. }));
}

#[test]
fn ticked_across_volume_and_mass_with_a_density() {
    let k = FoodKnowledge::table(&food_key("flour"));
    let bought = ticked(&combine(&[rs("1", "cup")], &k));
    let now = combine(&[rs("1", "cup"), rs("250", "g")], &k);
    match ticked_state(&bought, &now, &k) {
        TickedState::Extra { extra, text } => {
            assert!(extra.estimate);
            assert!(close(extra.amount.min, 250.0));
            assert_eq!(text, "≈ 250 g");
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn ticked_ranges_compare_end_by_end() {
    let k = FoodKnowledge::table(&food_key("garlic"));
    let bought = ticked(&combine(&[rs("1-2", "cloves")], &k));
    let now = combine(&[rs("1-2", "cloves"), rs("3", "cloves")], &k);
    match ticked_state(&bought, &now, &k) {
        TickedState::Extra { text, .. } => assert_eq!(text, "3 cloves"),
        other => panic!("unexpected {other:?}"),
    }
}

// ----- reading a recipe ------------------------------------------------------------------------

#[test]
fn recipe_lines_follow_the_modifiers() {
    let src = "Mix @flour{500%g}(sifted), @salt{=1%tsp}, @?parsley{1%bunch} and @-water{100%ml}.\n\n\
               Add @&flour{100%g} for dusting, @eggs{2-3}, @sugar{some} and @pepper{}.\n\n\
               Serve with @./sauces/pesto{2%tbsp}.\n";
    let lines = offered_lines_of(src);
    let foods: Vec<&OfferedFood> = lines.iter().filter_map(|l| if let Offered::Food(f) = l { Some(f) } else { None }).collect();
    let names: Vec<&str> = foods.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, vec!["flour", "salt", "parsley", "eggs", "sugar", "pepper"]);
    let flour = foods[0];
    assert_eq!(flour.base, Some(Amount::one(500.0, "g")));
    assert_eq!(flour.note.as_deref(), Some("sifted"));
    assert_eq!(flour.food_key, food_key("flour"));
    assert_eq!(flour.raw_text, "500 g flour");
    let salt = foods[1];
    assert!(salt.fixed);
    assert_eq!(salt.base, Some(Amount::one(1.0, "tsp")));
    assert_eq!(salt.source(3.0).share().unwrap().min, 1.0);
    assert!(foods[2].optional && !foods[0].optional);
    assert_eq!(foods[3].base, Some(Amount::range(2.0, 3.0, "")));
    assert_eq!(foods[4].base, None);
    assert_eq!(foods[4].note.as_deref(), Some("some"));
    assert_eq!(foods[5].base, None);
    let refs: Vec<&OfferedRecipe> = lines.iter().filter_map(|l| if let Offered::Recipe(r) = l { Some(r) } else { None }).collect();
    assert_eq!(refs.len(), 1);
    assert_eq!(refs[0].path, "./sauces/pesto");
    assert_eq!(refs[0].name, "Pesto");
    assert_eq!(refs[0].asked, Some(Amount::one(2.0, "tbsp")));
    // recipe order is kept, the reference in its place
    assert!(matches!(lines.last(), Some(Offered::Recipe(_))));
}

// ----- free text -------------------------------------------------------------------------------

#[test]
fn free_text() {
    let f = parse_free_text("2 lemons");
    assert_eq!((f.name.as_str(), f.amount.clone()), ("lemons", Some(Amount::one(2.0, ""))));
    assert_eq!(f.food_key, "lemon");
    let f = parse_free_text("500g flour");
    assert_eq!(f.amount, Some(Amount::one(500.0, "g")));
    assert_eq!(f.food_key, food_key("flour"));
    let f = parse_free_text("1-2 cloves garlic, minced");
    assert_eq!(f.amount, Some(Amount::range(1.0, 2.0, "cloves")));
    assert_eq!(f.note.as_deref(), Some("minced"));
    assert_eq!(f.food_key, food_key("garlic"));
    for typed in ["paper towels", "2x AA batteries", "3rd shelf thing"] {
        let f = parse_free_text(typed);
        assert_eq!(f.name, typed);
        assert_eq!(f.amount, None);
        assert_eq!(f.note, None);
    }
    // no amount: the text as typed, the food key from the parser's name
    let f = parse_free_text("Salt");
    assert_eq!(f.name, "Salt");
    assert_eq!(f.food_key, food_key("salt"));
    let f = parse_free_text("  1 ½ cups   milk ");
    assert_eq!(f.text, "1 ½ cups milk");
    assert_eq!(f.amount, Some(Amount::one(1.5, "cups")));
}

#[test]
fn pasted_lists() {
    let block = "- 2 eggs\n\n* milk\n- [ ] bread\n☐ butter\n   \n• 1 cup  sugar\n[x] paper towels\n2. not a bullet\n";
    assert_eq!(split_pasted(block), vec!["2 eggs", "milk", "bread", "butter", "1 cup sugar", "paper towels", "2. not a bullet"]);
}

// ----- staples ---------------------------------------------------------------------------------

#[test]
fn staples_match_the_whole_key() {
    let kosher = Staple::new("kosher salt", &["salt"]);
    assert!(kosher.covers(&food_key("kosher salt")));
    assert!(kosher.covers(&food_key("Salt")));
    assert!(!kosher.covers(&food_key("celery salt")));
    let defaults = default_staples();
    for name in ["salt", "kosher salt", "sea salt", "pepper", "black pepper", "olive oil", "oil", "water", "ice cubes"] {
        assert!(staple_for(&defaults, &food_key(name)).is_some(), "{name}");
    }
    for name in ["celery salt", "bell pepper", "truffle oil", "onion", "garlic salt", "coconut water"] {
        assert!(staple_for(&defaults, &food_key(name)).is_none(), "{name}");
    }
}

#[test]
fn staple_suggestions_rank_by_use() {
    let usage = vec![
        ("onion".to_string(), 12),
        ("onions".to_string(), 3),
        ("Salt".to_string(), 40),
        ("butter".to_string(), 20),
        ("garlic".to_string(), 15),
        ("saffron".to_string(), 1),
        ("./pizza-dough".to_string(), 30),
    ];
    let s = suggest_staples(&usage, &default_staples(), &["Garlic".to_string()], 2, 10);
    let names: Vec<(&str, u32)> = s.iter().map(|x| (x.name.as_str(), x.recipes)).collect();
    assert_eq!(names, vec![("butter", 20), ("onion", 15)]);
    assert_eq!(suggest_staples(&usage, &default_staples(), &[], 2, 1).len(), 1);
}

// ----- aisles ----------------------------------------------------------------------------------

#[test]
fn default_aisles_in_order() {
    assert_eq!(
        DEFAULT_AISLES,
        &[
            "Produce", "Bakery", "Meat & seafood", "Dairy & eggs", "Frozen", "Pasta, rice & grains", "Soups & canned", "Baking", "Spices",
            "Condiments & oils", "International", "Snacks", "Drinks", "Household", "Other"
        ]
    );
}

#[test]
fn aisle_guesses() {
    let a = |name: &str| aisle_for(&food_key(name));
    assert_eq!(a("onion"), Some("Produce"));
    assert_eq!(a("Onions, chopped"), Some("Produce"));
    assert_eq!(a("bell pepper"), Some("Produce"));
    assert_eq!(a("black pepper"), Some("Spices"));
    assert_eq!(a("large eggs"), Some("Dairy & eggs"));
    assert_eq!(a("all-purpose flour"), Some("Baking"));
    assert_eq!(a("teff flour"), Some("Baking"));
    assert_eq!(a("chicken stock"), Some("Soups & canned"));
    assert_eq!(a("ground beef"), Some("Meat & seafood"));
    assert_eq!(a("wild salmon"), Some("Meat & seafood"));
    assert_eq!(a("boneless skinless chicken thighs"), Some("Meat & seafood"));
    assert_eq!(a("frozen mango chunks"), Some("Frozen"));
    assert_eq!(a("frozen peas"), Some("Frozen"));
    assert_eq!(a("canned artichokes"), Some("Soups & canned"));
    assert_eq!(a("dried tarragon"), Some("Spices"));
    assert_eq!(a("fresh tarragon"), Some("Produce"));
    assert_eq!(a("sesame oil"), Some("Condiments & oils"));
    assert_eq!(a("truffle oil"), Some("Condiments & oils"));
    assert_eq!(a("fish sauce"), Some("International"));
    assert_eq!(a("aged gouda cheese"), Some("Dairy & eggs"));
    assert_eq!(a("paper towels"), Some("Household"));
    assert_eq!(a("parmesan"), Some("Dairy & eggs"));
    assert_eq!(a("xyzzy"), None);
    assert_eq!(aisle_for(""), None);
}

#[test]
fn the_aisle_table_is_large_and_uses_known_aisles() {
    let n: usize = AISLE_FOODS.iter().map(|(_, names)| names.len()).sum();
    assert!(n >= 300, "{n} foods");
    for (aisle, _) in AISLE_FOODS {
        assert!(DEFAULT_AISLES.contains(aisle));
    }
    for (_, aisle) in AISLE_LAST_WORD {
        assert!(DEFAULT_AISLES.contains(aisle));
    }
}

// ----- text ------------------------------------------------------------------------------------

#[test]
fn list_as_text() {
    let line = |aisle: Option<&str>, text: &str, checked: bool| TextLine { aisle: aisle.map(Into::into), text: text.into(), checked };
    let aisles: Vec<String> = DEFAULT_AISLES.iter().map(|s| s.to_string()).collect();
    let lines = vec![
        line(Some("Baking"), "1.5 kg flour", false),
        line(None, "2x AA batteries", false),
        line(Some("Produce"), "2 + 1 cup onions (chopped)", false),
        line(Some("Produce"), "3 lemons", true),
        line(Some("Corner shop"), "newspaper", false),
    ];
    let t = list_text("Groceries", &aisles, &lines, true);
    assert_eq!(
        t,
        "Groceries\n\nProduce\n- [ ] 2 + 1 cup onions (chopped)\n\nBaking\n- [ ] 1.5 kg flour\n\nCorner shop\n- [ ] newspaper\n\nOther\n- [ ] 2x AA batteries\n\nIn the cart\n- [x] 3 lemons\n"
    );
    let t = list_text("Groceries", &aisles, &lines, false);
    assert!(!t.contains("lemons") && !t.contains("In the cart"));
}

#[test]
fn item_titles() {
    let k = FoodKnowledge::table(&food_key("pork butt roast"));
    let line = combine(&[Source::recipe(amt("4", "lb"), false, 2.0, Some("bone in".into()))], &k);
    assert_eq!(item_title(&line.title("pork butt roast"), None), "8 lb pork butt roast");
    assert_eq!(line.display_text("pork butt roast"), "8 lb pork butt roast (bone in)");
    assert_eq!(item_title("8 lb pork butt roast", Some("  1 big  roast ")), "1 big roast");
    let long = "x".repeat(300);
    assert_eq!(item_title(&long, None).chars().count(), MAX_TITLE_CHARS);
}

#[test]
fn hint_beside_a_total() {
    let k = FoodKnowledge::table(&food_key("pork shoulder"));
    let line = combine(&[rs("800", "g")], &k);
    let t = &line.total.unwrap().amount;
    assert_eq!(unit_hint(t, HintSetting::Us).as_deref(), Some("≈ 1 3/4 lb"));
    assert_eq!(HintSetting::parse("US"), Some(HintSetting::Us));
    assert_eq!(HintSetting::parse("imperial"), None);
}
