//! A generated corpus of recipes for the search and facet tests (`tests/search_parity.rs`):
//! the same files every run (a fixed seed), with what the list and facet queries must get
//! right: recipes with no tag and no category, titles that tie when lowercased (the path
//! breaks the tie), stemmed and inflected words, words inside longer words ("berry" in
//! "strawberry"), accents, a non-Latin script, words with punctuation, labels in tag groups
//! and outside them, and persistent ids that two files claim.
#![allow(dead_code)]

/// The definitions file of the corpus: two tag groups; `spicy`, `épicé` and `make-ahead` stay
/// outside any group.
pub const DEFINITIONS: &str = "{\"version\": 2, \"tags\": [], \"categories\": [\"Dinner\", \"Lunch\"], \"tag_groups\": [\
{\"name\": \"Cuisine\", \"tags\": [\"american\", \"italian\", \"thai\", \"japanese\"]}, \
{\"name\": \"Diet\", \"tags\": [\"vegetarian\", \"gluten-free\", \"quick\"]}]}\n";

pub const TAGS: &[&str] = &["quick", "vegetarian", "italian", "american", "thai", "japanese", "spicy", "Épicé", "gluten-free", "make-ahead"];
pub const CATEGORIES: &[&str] = &["Dinner", "Lunch", "Dessert", "Breakfast", "Side Dish"];
const ADJ: &[&str] = &["Roasted", "Crispy", "Creamy", "Quick", "Slow-Cooked", "Spicy", "Grilled", "Baked", "Simmering", "Rustic", "Golden"];
const MAIN: &[&str] =
    &["Tomato", "Garlic", "Chicken", "Mushroom", "Strawberry", "Lentil", "Potato", "Salmon", "Crème Brûlée", "Walnut", "Leek", "寿司", "Jalapeño"];
const DISH: &[&str] = &["Soup", "Stew", "Pasta", "Cheesecake", "Salad", "Tart", "Curry", "Risotto", "Pie", "Bread", "Bowl"];
const INGREDIENTS: &[&str] = &[
    "tomatoes", "garlic", "olive oil", "onion", "butter", "flour", "sugar", "cream", "crème fraîche", "strawberries", "blueberries", "potatoes",
    "salmon", "lentils", "leek", "walnuts", "rice", "soy sauce", "ginger", "chili", "basil", "parmesan", "eggs", "milk", "salt", "pepper",
];
const STEPS: &[&str] = &[
    "Boil the water and add salt.",
    "Roast everything until golden and crispy.",
    "Simmer gently, stirring now and then.",
    "Whisk until smooth and creamy.",
    "Chop the herbs finely.",
    "Bake for twenty minutes.",
    "Fry quickly over a high heat.",
    "Season generously and serve.",
    "Let it rest; the flavours deepen overnight.",
    "Marinate for an hour in the fridge.",
];

/// A small deterministic generator (an LCG), so the corpus is the same on every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) as usize
    }
    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.next() % from.len()]
    }
}

/// `n` recipes as (path, source), in subdirectories of 100.
pub fn recipes(n: usize) -> Vec<(String, String)> {
    let mut rng = Rng(0x5eed);
    let mut out: Vec<(String, String)> = Vec::with_capacity(n);
    let mut last_title = String::new();
    for i in 0..n {
        // every 9th recipe repeats the title before it in another case: a tie on lower(title)
        let title = if i % 9 == 8 {
            if i % 2 == 0 { last_title.to_uppercase() } else { last_title.to_lowercase() }
        } else {
            format!("{} {} {}", rng.pick(ADJ), rng.pick(MAIN), rng.pick(DISH))
        };
        last_title = title.clone();
        // every 7th recipe has no label at all; others 0 to 4 tags and maybe a category
        let unlabelled = i % 7 == 3;
        let mut tags: Vec<&str> = vec![];
        let mut category: Option<&str> = None;
        if !unlabelled {
            for _ in 0..rng.next() % 5 {
                let t = rng.pick(TAGS);
                if !tags.iter().any(|x| x.to_lowercase() == t.to_lowercase()) {
                    tags.push(t);
                }
            }
            if rng.next() % 4 != 0 {
                category = Some(rng.pick(CATEGORIES));
            }
        }
        let mut ings: Vec<&str> = vec![];
        for _ in 0..3 + rng.next() % 8 {
            let x = rng.pick(INGREDIENTS);
            if !ings.contains(&x) {
                ings.push(x);
            }
        }
        let mut src = format!("---\ntitle: {title}\n");
        // every 11th recipe has a persistent id, and each such id is claimed by two files:
        // id conflicts (`id_conflict_paths`, states other than `unique`)
        if i % 11 == 5 {
            src.push_str(&format!("id: 00000000-0000-4000-8000-{:012x}\n", i / 22));
        }
        if i % 3 == 0 {
            src.push_str(&format!("description: A {} dish for {} people\n", rng.pick(ADJ).to_lowercase(), 2 + i % 5));
        }
        if !tags.is_empty() {
            src.push_str(&format!("tags: [{}]\n", tags.join(", ")));
        }
        if let Some(c) = category {
            src.push_str(&format!("category: {c}\n"));
        }
        src.push_str("---\n\n");
        for (k, ing) in ings.iter().enumerate() {
            src.push_str(&format!("{} Add @{ing}{{{}%g}}.\n\n", rng.pick(STEPS), 10 * (k + 1)));
        }
        out.push((format!("set{:02}/r{i:05}.cook", i / 100), src));
    }
    out
}
