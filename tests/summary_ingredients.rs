//! `RecipeSummary::ingredient_names`: the first six ingredient names of a recipe, each once, in
//! the order the recipe uses them; what a list shows for a recipe without a description. On both
//! backends (`TEST_DATABASE_URL`; skipped when it is unset).

mod common;

use common::{Fx, DB_LOCK};
use simmer::models::ListQuery;

const FILES: &[(&str, &str)] = &[
    (
        "stew.cook",
        "---\ntitle: Stew\n---\n\nBrown @beef{500%g} in @oil{}. Add @Onion{1}, @carrots{2} and @onion{1}.\n\nPour in @stock{1%l}, season with @salt{} and @pepper{}, then more @oil{}.\n",
    ),
    ("water.cook", "---\ntitle: Water\n---\n\nBoil it.\n"),
];

#[tokio::test]
async fn a_summary_names_the_first_six_ingredients_once_each() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = Fx::new(FILES).await else { return };
    let list = fx.svc.list_recipes(ListQuery::default()).await.unwrap();
    let names = |title: &str| list.recipes.iter().find(|r| r.title == title).unwrap().ingredient_names.clone();
    // "onion" a second time and "pepper", the seventh, are left out
    assert_eq!(names("Stew"), ["beef", "oil", "Onion", "carrots", "stock", "salt"]);
    assert!(names("Water").is_empty());
    // a recipe without ingredients has no such key
    let json = serde_json::to_value(&list.recipes).unwrap();
    let water = json.as_array().unwrap().iter().find(|r| r["title"] == "Water").unwrap();
    assert!(water.get("ingredient_names").is_none(), "{water}");
}
