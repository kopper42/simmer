//! Markup advisories (`recipe_lint::advisories`, docs/RECIPE_WARNINGS.md "Markup"): every
//! real example the checks were written for fires, and near-misses stay silent.

use simmer::models::RecipeWarning;
use simmer::recipe_lint::advisories;

const HEAD: &str = "---\ntitle: Test Recipe\n---\n\n";

fn run(body: &str) -> Vec<RecipeWarning> {
    advisories(&format!("{HEAD}{body}\n"))
}

fn codes(body: &str) -> Vec<String> {
    run(body).into_iter().map(|w| w.code).collect()
}

#[track_caller]
fn fires(body: &str, code: &str) -> RecipeWarning {
    let ws = run(body);
    let hit: Vec<_> = ws.iter().filter(|w| w.code == code).cloned().collect();
    assert_eq!(hit.len(), 1, "expected one {code} for {body:?}, got {ws:#?}");
    let w = hit[0].clone();
    assert!(w.line.is_some() && w.column.is_some(), "{w:?}");
    assert!(!w.message.contains('\n') && w.message.ends_with('.'), "one sentence: {}", w.message);
    w
}

#[track_caller]
fn silent(body: &str) {
    let ws = run(body);
    assert!(ws.is_empty(), "expected no warnings for {body:?}, got {ws:#?}");
}

// ----- multi-word cookware / ingredients ---------------------------------------

#[test]
fn multiword_cookware_examples() {
    let w = fires("In the bowl of a #stand mixer, combine @flour{2%cups}.", "cookware_multiword");
    assert!(w.message.contains("\"stand\"") && w.message.contains("#stand mixer{}"), "{}", w.message);
    // line 5 (after 3 front-matter lines and a blank line), column of the `#`
    assert_eq!((w.line, w.column), (Some(5), Some(18)));

    let ws = run("Blend with an #immersion blender, #regular blender works too.");
    let cw: Vec<_> = ws.iter().filter(|w| w.code == "cookware_multiword").collect();
    assert_eq!(cw.len(), 2, "{ws:#?}");
    assert!(cw[0].message.contains("#immersion blender{}"));
    assert!(cw[1].message.contains("#regular blender{}"));

    let ws = run("Purée in a #blender or #food processor.");
    assert_eq!(ws.len(), 1, "{ws:#?}");
    assert_eq!(ws[0].code, "cookware_multiword");
    assert!(ws[0].message.contains("\"food\"") && ws[0].message.contains("#food processor{}"));
}

#[test]
fn multiword_ingredient() {
    let w = fires("Drizzle with @olive oil and serve.", "ingredient_multiword");
    assert!(w.message.contains("@olive oil{}"), "{}", w.message);
    fires("Add @?red pepper, if using.", "ingredient_multiword");
    // stricter than cookware: the second word must end the phrase, so a three-word name
    // without braces is missed (precision over recall; unbraced names are rare)
    silent("Add @red pepper flakes.");
    fires("Toss with @olive oil, salt and pepper.", "ingredient_multiword");
}

#[test]
fn multiword_near_misses() {
    silent("Heat a #pan over medium heat.");
    silent("Use a #griddle or large skillet.");
    silent("Put everything in a #pot and stir with a #wooden spoon{}.");
    silent("Preheat the #oven to 200 degrees.");
    silent("Grease the #pan generously.");
    silent("Let the @dough rest for an hour.");
    silent("Season with @salt to taste.");
    silent("Add @eggs one at a time.");
    silent("Add @onion, then @garlic.");
    silent("Add @onion chopped.");
    silent("Bake in the #oven 20 minutes.");
    silent("Fold in @butter\nslowly.");
    silent("Stir in @sugar until it dissolves.");
    silent("Mail me@example.com or call #1 for help.");
    silent("Use a #large pot{} and #stand mixer{}.");
    // ordinary prose after an unbraced ingredient
    silent("Let @dough proof for an hour.");
    silent("Add @potatoes cut into cubes.");
    silent("Cook @pasta al dente.");
    silent("Let the @dough chill overnight.");
    silent("Let @sauce reduce by half.");
    silent("Drain @pasta reserving water.");
    silent("Place @chicken skin side down.");
    silent("Pour the batter into a #pan lined with paper.");
}

// ----- units and quantities ----------------------------------------------------

#[test]
fn unit_with_a_note() {
    let w = fires("Beat @egg{1%large whole}.", "unit_has_note");
    assert!(w.message.contains("\"large whole\"") && w.message.contains("@egg{1%large}(whole)"), "{}", w.message);
    let w = fires("Add @lemon juice{1-1 1/2%tablespoons fresh}.", "unit_has_note");
    assert!(w.message.contains("@lemon juice{1-1 1/2%tablespoons}(fresh)"), "{}", w.message);
    let w = fires("Heat @neutral oil{1%cup (240 ml)}.", "unit_has_note");
    assert!(w.message.contains("@neutral oil{1%cup}(240 ml)"), "{}", w.message);
    // an existing note is kept
    let w = fires("Beat @egg{1%large whole}(beaten).", "unit_has_note");
    assert!(w.message.contains("(whole, beaten)"), "{}", w.message);
    assert!(!w.message.contains("scaled"), "{}", w.message);
    // size before a container: the container is the unit, the size the note
    let w = fires("Add @tomatoes{1%14.5 oz can}.", "unit_has_note");
    assert!(w.message.contains("@tomatoes{1%can}(14.5 oz)"), "{}", w.message);
    let w = fires("Add @tomatoes{1%14-ounce can}.", "unit_has_note");
    assert!(w.message.contains("@tomatoes{1%can}(14-ounce)"), "{}", w.message);
    // the quantity was the size: one container of that size
    let w = fires("Add @tomato paste{8%ounce can}.", "unit_has_note");
    assert!(w.message.contains("@tomato paste{1%can}(8 ounce)"), "{}", w.message);
    let w = fires("Add @beans{2%15 oz cans}(drained).", "unit_has_note");
    assert!(w.message.contains("@beans{2%cans}(15 oz, drained)"), "{}", w.message);
}

#[test]
fn unit_with_several_amounts() {
    let w = fires("Mix @bread flour{1 1/2%cups/6 3/4%ounces/192%grams}.", "unit_has_amounts");
    assert!(w.message.contains("@bread flour{1 1/2%cups}(6 3/4 ounces/192 grams)"), "{}", w.message);
    assert_eq!(codes("Mix @bread flour{1 1/2%cups/6 3/4%ounces/192%grams}."), ["unit_has_amounts"]);
}

#[test]
fn quantity_with_unit_words() {
    let w = fires("Beat @cream cheese{8 ounces/226 grams}.", "quantity_has_unit");
    assert!(w.message.contains("@cream cheese{8%ounces}(226 grams)"), "{}", w.message);
    let w = fires("Proof @active dry yeast{1 (0.25 ounce) package}.", "quantity_has_unit");
    assert!(w.message.contains("@active dry yeast{1%package}(0.25 ounce)"), "{}", w.message);
    let w = fires("Add @tomato sauce{2 (15oz)}.", "quantity_has_unit");
    assert!(w.message.contains("@tomato sauce{2}(15oz)"), "{}", w.message);
    let w = fires("Add @whole peeled tomatoes{1 28 oz can}.", "quantity_has_unit");
    assert!(w.message.contains("@whole peeled tomatoes{1%can}(28 oz)"), "{}", w.message);
    let w = fires("Add @fire roasted diced tomatoes{1 15oz. can}.", "quantity_has_unit");
    assert!(w.message.contains("{1%can}(15oz.)"), "{}", w.message);
    fires("Add @garlic{3 cloves}.", "quantity_has_unit");
}

#[test]
fn suspicious_quantities() {
    let w = fires("Add @crushed tomatoes{1-28%oz}.", "quantity_suspicious");
    assert!(w.message.contains("@crushed tomatoes{1%can}(28 oz)"), "{}", w.message);
    let w = fires("Add @tomatoes{1-14.5%ounces}.", "quantity_suspicious");
    assert!(w.message.contains("@tomatoes{1%can}(14.5 ounces)"), "{}", w.message);
    // not a size unit: no can suggested
    let w = fires("Add @chips{1-12%cookies}.", "quantity_suspicious");
    assert!(!w.message.contains("can") && w.message.contains("single amount"), "{}", w.message);
    let w = fires("Add @eggs{1-12}.", "quantity_suspicious");
    assert!(!w.message.contains("can"), "{}", w.message);
    let w = fires("Stir in @thai red curry paste{2+%tablespoons}.", "quantity_suspicious");
    assert!(w.message.contains("@thai red curry paste{2%tablespoons}(or more)"), "{}", w.message);
}

#[test]
fn legitimate_amounts_stay_silent() {
    for body in [
        "Beat @egg{1%large}.",
        "Add @salt{pinch}.",
        "Add @salt{a pinch} and @pepper{some%grinds}.",
        "Add @lemon juice{1-1 1/2%teaspoons}.",
        "Add @eggs{3-4}.",
        "Squeeze @lime{1/2%lime}.",
        "Make @./danish-dough{1%batch}.",
        "Add @thyme{12%sprigs}.",
        "Add @rum{1%fl oz}.",
        "Add @butter{25–30%g}.",
        "Add @flour{1 1/2%cups} and @milk{1.5%l}.",
        "Add @butter{2,5%g} and @vanilla{3/4%tsp}.",
        "Add @sugar{1%heaping tablespoon} and @flour{1%scant cup}.",
        "Add @tomatoes{1%large can} and @garlic{2%large cloves}.",
        "Add @water{=1-2%cups} and @yeast{= 7%g}.",
        "Add @salt{1 - 2%pinches} and @chili{1–2}.",
        "Top with @cheese{to taste} and @herbs{a handful%bunch}.",
        "Add @onions{2 large}.",
        "Add @water{1-2%cups} and @stock{10-12%cups}.",
        "Add @salt{ 1 % tsp } and @pepper{ 2 } and @oil{3 %tbsp}.",
        "Add @tomatoes{1%can}(28 oz).",
        "Add @cream{1%fluid ounce}.",
        // malformed (unclosed brace): cooklang::lint reports it as an error, not repeated here
        "Add @flour{200%g and stir for ~{9%minutes}.",
    ] {
        silent(body);
    }
}

// ----- markup in notes ---------------------------------------------------------

#[test]
fn markup_in_note_line() {
    let w = fires("Cook it.\n\n> For serving: @queso fresco{}, or @Monterey jack cheese{shredded} and #tongs.", "markup_in_note");
    assert!(w.message.contains("@queso fresco{}"), "{}", w.message);
    assert_eq!((w.line, w.column), (Some(7), Some(16)));
    fires("> Rest it ~{10%minutes} before slicing.", "markup_in_note");
    fires(">Use a #cast iron{} pan.", "markup_in_note");
}

#[test]
fn note_near_misses() {
    silent("> Do not let the garlic brown too much or it will turn bitter.");
    silent("> Questions? Mail me@example.com, or see recipe #2.");
    silent(">> servings: 4");
    silent("> Source: @kingarthurbaking on Instagram");
    silent("> #vegan #weeknight");
    silent("Mix @flour{1%cup}.\n> Plain note.");
    // inside a block comment the line is not a note
    silent("Mix it. [- an open comment\n> @flour{1%cup}\n-] done.");
}

// ----- alternatives ------------------------------------------------------------

#[test]
fn alternative_as_two_ingredients() {
    let w = fires("Pour in @white vinegar{3%cups} or @apple cider vinegar{3%cups}.", "alternative_ingredients");
    assert!(w.message.contains("@white vinegar{3%cups}(or apple cider vinegar)"), "{}", w.message);
    assert!(w.message.contains("\"@white vinegar{3%cups} or @apple cider vinegar{3%cups}\""));
    fires("Melt @ghee{2%tablespoon} or @butter{2%tablespoon}.", "alternative_ingredients");
    fires("Melt @ghee{2%tablespoon}, or @butter{2%tablespoon}.", "alternative_ingredients");
    // a chain is reported once
    assert_eq!(codes("Use @lime{1} or @lemon{1} or @orange{1}."), ["alternative_ingredients"]);
    // a pair split over two lines of a paragraph: the message stays on one line
    let w = fires("Melt @ghee{2%tablespoons} or\n@butter{2%tablespoons}.", "alternative_ingredients");
    assert!(w.message.contains("\"@ghee{2%tablespoons} or @butter{2%tablespoons}\""), "{}", w.message);
}

#[test]
fn alternative_near_misses() {
    silent("Add @salt{1%tsp} and @pepper{1%tsp}.");
    silent("Add @salt{1%tsp}, then @pepper{1%tsp} or more to taste.");
    silent("Add @ghee{2%tablespoons}(or butter).");
    silent("Purée in a #blender{} or #food processor{}.");
    silent("Add @salt{1%tsp} or so, then @pepper{}.");
}

// ----- title -------------------------------------------------------------------

fn with_title(fm: &str) -> Vec<RecipeWarning> {
    advisories(&format!("---\n{fm}\n---\n\nMix @flour{{1%cup}}.\n"))
}

#[test]
fn title_examples() {
    let ws = with_title("title: PIZZA SAUCE");
    assert_eq!(ws.len(), 1, "{ws:#?}");
    assert_eq!(ws[0].code, "title_all_caps");
    assert!(ws[0].message.contains("\"Pizza Sauce\""), "{}", ws[0].message);
    assert_eq!((ws[0].line, ws[0].column), (Some(2), Some(8)));

    let ws = with_title("title: \"\\\"Sauce\\\"\"");
    assert_eq!(ws.len(), 1, "{ws:#?}");
    assert_eq!(ws[0].code, "title_quoted");
    assert!(ws[0].message.contains("title: Sauce"), "{}", ws[0].message);

    // single quotes kept inside a double-quoted YAML string
    let ws = with_title("title: \"'Sauce'\"");
    assert_eq!(ws.iter().map(|w| w.code.as_str()).collect::<Vec<_>>(), ["title_quoted"], "{ws:#?}");
    assert!(ws[0].message.contains("title: Sauce"), "{}", ws[0].message);
    let ws = with_title("title: “Grandma's Pie”");
    assert_eq!(ws.iter().map(|w| w.code.as_str()).collect::<Vec<_>>(), ["title_quoted"]);

    assert_eq!(with_title("title: BBQ RIBS")[0].code, "title_all_caps");
    assert_eq!(with_title("title: PHO GA")[0].code, "title_all_caps");
    let ws = advisories("Mix @flour{1%cup}.\n>> title: GREEN SALAD\n");
    assert_eq!(ws.len(), 1, "{ws:#?}");
    assert_eq!((ws[0].line, ws[0].column), (Some(2), Some(11)));
}

#[test]
fn title_near_misses() {
    for fm in [
        "title: Pizza Sauce",
        "title: BLT",
        "title: BBQ Chicken",
        "title: \"Pizza Sauce\"",
        "title: 'Pizza Sauce'",
        "title: Pasta: the \"best\"",
        "title: Grandma's \"famous\" pie",
        "title: A",
        "title: 7 UP",
        "title: Mac & Cheese II",
        "title: BOM",
        "title: TEA",
    ] {
        let ws = with_title(fm);
        assert!(ws.is_empty(), "{fm}: {ws:#?}");
    }
}

// ----- robustness, fixtures ----------------------------------------------------

