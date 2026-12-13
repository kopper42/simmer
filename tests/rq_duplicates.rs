//! Duplicate-recipe warnings (docs/RECIPE_WARNINGS.md, codes `duplicate_title` and
//! `duplicate_source`): preview, create and update against an indexed throwaway repository.
//! Uses `TEST_DATABASE_URL` and skips when it is unset.

#[path = "review_correctness_support.rs"]
mod support;

use simmer::models::{PreviewRequest, RecipeWarning};
use simmer::service::AppService;
use support::*;

static DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const PULLED_PORK: &str = "---\ntitle: Instant Pot Pulled Pork\nsource: https://www.example.com/recipes/pulled-pork/\n---\n\nCook @pork shoulder{2%kg} in the #instant pot{} with @bbq sauce{1%cup}.\n";
const DANISH: &str = "---\ntitle: Danish Dough\n---\n\nFold @butter{250%g} into @flour{500%g}.\n";
const BBQ: &str = "---\ntitle: Homemade BBQ Sauce\n---\n\nSimmer @ketchup{2%cups} with @brown sugar{1/2%cup}.\n";
const PIZZA: &str = "---\ntitle: Pizza Sauce\nsource_url: https://cooking.example.org/recipes/1234-pizza-sauce\n---\n\nBlend @crushed tomatoes{800%g} with @garlic{2%cloves}.\n";
const DAY1: &str = "---\ntitle: Sourdough Day 1\nSource URL: https://bread.example.net/sourdough/day-1\n---\n\nFeed the @starter{50%g}.\n";
const GALETTE: &str = "---\ntitle: Plum Galette\nsource: \"Half Baked Harvest, https://www.halfbakedharvest.com/plum-galette/\"\n---\n\nBake @plums{6}.\n";
const BOWL: &str = "---\ntitle: Salmon Rice Bowl\nsource: https://www.instagram.com/halfbakedharvest/\n---\n\nTop @rice{1%cup} with @salmon{200%g}.\n";
const ONIONS: &str = "---\ntitle: Pickled Red Onions\n---\n\nPour @white vinegar{1%cup} over @red onions{2}.\n";

async fn setup() -> Option<(Remote, AppService)> {
    let db = db_url()?;
    let remote = Remote::new(&[
        ("instant-pot-pulled-pork.cook", PULLED_PORK),
        ("danish-dough.cook", DANISH),
        ("homemade-bbq-sauce.cook", BBQ),
        ("pizza-sauce.cook", PIZZA),
        ("pickled-red-onions.cook", ONIONS),
        ("sourdough-day-1.cook", DAY1),
        ("plum-galette.cook", GALETTE),
        ("salmon-rice-bowl.cook", BOWL),
    ]);
    let svc = fresh_service(remote.config(&db, "clone")).await;
    Some((remote, svc))
}

async fn preview(svc: &AppService, id: Option<&str>, text: &str) -> Vec<RecipeWarning> {
    let req = PreviewRequest { id: id.map(str::to_string), recipe: cook(text) };
    svc.preview_recipe(req).await.expect("preview").warnings
}

fn dups(ws: &[RecipeWarning]) -> Vec<&RecipeWarning> {
    ws.iter().filter(|w| w.code.starts_with("duplicate_")).collect()
}

#[tokio::test]
async fn preview_of_a_copy_names_the_original() {
    let _g = DB_LOCK.lock().await;
    let Some((_remote, svc)) = setup().await else { return };

    let ws = preview(&svc, None, "---\ntitle: Instant Pot Pulled Pork 2\n---\n\nCook @pork{2%kg}.\n").await;
    let d = dups(&ws);
    assert_eq!(d.len(), 1, "{ws:?}");
    assert_eq!(d[0].code, "duplicate_title");
    assert!(d[0].message.contains("\"Instant Pot Pulled Pork\"") && d[0].message.contains("instant-pot-pulled-pork.cook"), "{}", d[0].message);

    for title in ["Danish Dough (2)", "danish dough copy", "DANISH DOUGH, copy!"] {
        let ws = preview(&svc, None, &format!("---\ntitle: {title}\n---\n\nFold @butter{{}}.\n")).await;
        let d = dups(&ws);
        assert_eq!(d.len(), 1, "{title}: {ws:?}");
        assert!(d[0].message.contains("danish-dough.cook"), "{}", d[0].message);
    }

    // a trailing word "Recipe"
    let ws = preview(&svc, None, "---\ntitle: Homemade BBQ Sauce Recipe\n---\n\nSimmer @ketchup{}.\n").await;
    assert!(dups(&ws).iter().any(|w| w.code == "duplicate_title" && w.message.contains("homemade-bbq-sauce.cook")), "{ws:?}");
}

#[tokio::test]
async fn editing_a_recipe_does_not_warn_about_itself() {
    let _g = DB_LOCK.lock().await;
    let Some((remote, svc)) = setup().await else { return };

    let ws = preview(&svc, Some("instant-pot-pulled-pork"), PULLED_PORK).await;
    assert!(dups(&ws).is_empty(), "{ws:?}");
    let rev = remote.blob("instant-pot-pulled-pork.cook").unwrap();
    let r = svc.update_recipe_opts("instant-pot-pulled-pork", cook(&PULLED_PORK.replace("2%kg", "3%kg")), with_rev(&rev)).await.expect("update");
    assert!(dups(&r.warnings).is_empty(), "{:?}", r.warnings);
}

#[tokio::test]
async fn creating_a_copy_returns_the_warning() {
    let _g = DB_LOCK.lock().await;
    let Some((_remote, svc)) = setup().await else { return };

    let r = svc.create_recipe(cook("---\ntitle: Danish Dough 2\n---\n\nFold @butter{250%g} into @flour{500%g}.\n")).await.expect("create");
    let path = r.path.clone().expect("created path");
    let d = dups(&r.warnings);
    assert_eq!(d.len(), 1, "{:?}", r.warnings);
    assert_eq!(d[0].code, "duplicate_title");
    assert!(d[0].message.contains("danish-dough.cook") && !d[0].message.contains(&path), "{}", d[0].message);

    // the copy, edited, still points at the original and never at itself
    let rev = r.revision.clone().expect("revision");
    let r = svc.update_recipe_opts(&path, cook("---\ntitle: Danish Dough 2\n---\n\nFold @butter{300%g} into @flour{500%g}.\n"), with_rev(&rev)).await.expect("update");
    let d = dups(&r.warnings);
    assert_eq!(d.len(), 1, "{:?}", r.warnings);
    assert!(d[0].message.contains("danish-dough.cook"), "{}", d[0].message);

    // and the original, edited, now sees its copy
    let ws = preview(&svc, Some("danish-dough"), DANISH).await;
    assert!(dups(&ws).iter().any(|w| w.message.contains(&path)), "{ws:?}");
}

#[tokio::test]
async fn same_source_link_warns() {
    let _g = DB_LOCK.lock().await;
    let Some((_remote, svc)) = setup().await else { return };

    for src in [
        "http://example.com/recipes/pulled-pork?utm_source=newsletter&utm_medium=email",
        "https://www.example.com/recipes/pulled-pork#comments",
        "https://example.com/recipes/pulled-pork",
        "From Example (https://www.example.com/recipes/pulled-pork/?fbclid=abc)",
    ] {
        let ws = preview(&svc, None, &format!("---\ntitle: Easy Instant Pot Pulled Pork\nsource: \"{src}\"\n---\n\nCook @pork{{}}.\n")).await;
        let d = dups(&ws);
        assert_eq!(d.len(), 1, "{src}: {ws:?}");
        assert_eq!(d[0].code, "duplicate_source");
        assert!(d[0].message.contains("\"Instant Pot Pulled Pork\"") && d[0].message.contains("instant-pot-pulled-pork.cook"), "{}", d[0].message);
    }

    // the `url` key, against another recipe's `source_url`
    let ws = preview(&svc, None, "---\ntitle: Quick Pizza Sauce\nurl: https://cooking.example.org/recipes/1234-pizza-sauce?utm_campaign=x\n---\n\nBlend @tomatoes{}.\n").await;
    assert!(dups(&ws).iter().any(|w| w.code == "duplicate_source" && w.message.contains("pizza-sauce.cook")), "{ws:?}");

    // a different page or a meaningful query parameter on the same site: silent
    for src in [
        "https://www.example.com/recipes/pulled-pork-sliders/",
        "https://www.example.com/",
        "https://cooking.example.org/recipes/1234-pizza-sauce?variant=2",
        "Grandma",
    ] {
        let ws = preview(&svc, None, &format!("---\ntitle: Easy Instant Pot Pulled Pork\nsource: \"{src}\"\n---\n\nCook @pork{{}}.\n")).await;
        assert!(dups(&ws).is_empty(), "{src}: {ws:?}");
    }
}

#[tokio::test]
async fn similar_but_distinct_titles_stay_silent() {
    let _g = DB_LOCK.lock().await;
    let Some((_remote, svc)) = setup().await else { return };

    for (title, body) in [
        ("Best Pizza Sauce", "Blend @crushed tomatoes{800%g} with @garlic{2%cloves}."),
        ("Pickled Jalapenos", "Pour @white vinegar{1%cup} over @jalapenos{6}."),
        ("Pulled Pork", "Cook @pork shoulder{2%kg} with @bbq sauce{1%cup}."),
        ("Danish Dough Braid", "Fold @butter{250%g} into @flour{500%g}."),
    ] {
        let ws = preview(&svc, None, &format!("---\ntitle: {title}\n---\n\n{body}\n")).await;
        assert!(dups(&ws).is_empty(), "{title}: {ws:?}");
    }
}

#[tokio::test]
async fn renaming_onto_an_existing_title_warns() {
    let _g = DB_LOCK.lock().await;
    let Some((_remote, svc)) = setup().await else { return };

    // editing danish-dough and retitling it: the planned path is the other recipe's file
    let ws = preview(&svc, Some("danish-dough"), "---\ntitle: Instant Pot Pulled Pork\n---\n\nFold @butter{250%g}.\n").await;
    let d = dups(&ws);
    assert_eq!(d.len(), 1, "{ws:?}");
    assert!(d[0].code == "duplicate_title" && d[0].message.contains("instant-pot-pulled-pork.cook"), "{}", d[0].message);
    // and never about the recipe being edited
    assert!(!d[0].message.contains("danish-dough.cook"), "{}", d[0].message);

    // a brand-new recipe whose planned path is taken also names the recipe there
    let ws = preview(&svc, None, "---\ntitle: Danish Dough\n---\n\nFold @butter{}.\n").await;
    assert!(dups(&ws).iter().any(|w| w.code == "duplicate_title" && w.message.contains("danish-dough.cook")), "{ws:?}");
}

#[tokio::test]
async fn numbered_series_stay_silent() {
    let _g = DB_LOCK.lock().await;
    let Some((_remote, svc)) = setup().await else { return };

    for title in ["Sourdough Day 2", "Sourdough Day (3)"] {
        let ws = preview(&svc, None, &format!("---\ntitle: {title}\n---\n\nFeed the @starter{{}}.\n")).await;
        assert!(dups(&ws).is_empty(), "{title}: {ws:?}");
    }
    // a copy of day 1 still warns
    let ws = preview(&svc, None, "---\ntitle: Copy of Sourdough Day 1\n---\n\nFeed the @starter{}.\n").await;
    assert!(dups(&ws).iter().any(|w| w.message.contains("sourdough-day-1.cook")), "{ws:?}");
}

/// One video or page can hold several recipes; each is saved with the same link (a video's
/// picks differ only in `t`), so the same link alone is not a duplicate: the titles must
/// agree too (one contains the other), the rule of the draft flow's `same_recipe`.
#[tokio::test]
async fn several_recipes_from_one_source_stay_silent() {
    let _g = DB_LOCK.lock().await;
    let Some((_remote, svc)) = setup().await else { return };

    // two picks from one video: different titles, same video, different `t`
    let a = svc
        .create_recipe(cook("---\ntitle: Garlic Confit\nsource: https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=45s\n---\n\nCook @garlic{2%heads} in @olive oil{1%cup}.\n"))
        .await
        .expect("create a");
    assert!(dups(&a.warnings).is_empty(), "{:?}", a.warnings);
    let b = svc
        .create_recipe(cook("---\ntitle: Chimichurri\nsource: https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=312s\n---\n\nChop @parsley{1%bunch}.\n"))
        .await
        .expect("create b");
    assert!(dups(&b.warnings).is_empty(), "{:?}", b.warnings);

    // a second recipe from a page that lists several (the same page link): silent
    let ws = preview(&svc, None, "---\ntitle: Slow Cooker Carnitas\nsource: https://www.example.com/recipes/pulled-pork/\n---\n\nCook @pork{}.\n").await;
    assert!(dups(&ws).is_empty(), "{ws:?}");

    // the same recipe saved twice from one link still warns, with or without `t`
    for src in ["https://youtu.be/dQw4w9WgXcQ", "https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=50s"] {
        let ws = preview(&svc, None, &format!("---\ntitle: Easy Garlic Confit\nsource: {src}\n---\n\nCook @garlic{{}}.\n")).await;
        let d = dups(&ws);
        assert_eq!(d.len(), 1, "{src}: {ws:?}");
        assert_eq!(d[0].code, "duplicate_source");
        assert!(d[0].message.contains("\"Garlic Confit\""), "{}", d[0].message);
    }
    let ws = preview(&svc, None, "---\ntitle: Instant Pot Pulled Pork (Easy)\nsource: https://example.com/recipes/pulled-pork\n---\n\nCook @pork{}.\n").await;
    assert!(dups(&ws).iter().any(|w| w.code == "duplicate_source" && w.message.contains("instant-pot-pulled-pork.cook")), "{ws:?}");
}
