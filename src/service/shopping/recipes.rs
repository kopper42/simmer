//! Recipes on a list (`docs/SHOPPING_API.md`, "Recipes on a list"; the design's sections 3.1,
//! 3.3, 4.3 and 4.4): the preview of an add, its commit, rescaling, removing and refreshing a
//! recipe entry, bringing a removed line back, and the foods with a learned aisle.
//!
//! # Reading a recipe
//!
//! A recipe is named as every recipe endpoint names one (id, slug or path) and read as the index
//! holds it (the indexed commit). Its lines are [`shopping::offered_lines`], scaled **linearly**
//! by the factor of the request: `servings` over the recipe's numeric servings (a recipe without
//! them answers 400, as `POST /api/recipes/{id}/scale` does), or `factor`, or 1. Smart (AI)
//! scaling is never used: the list needs amounts it can recompute from the base.
//!
//! A reference to another recipe (`@./sauces/pesto{2%tbsp}`) is a line of its own, named after
//! the referenced recipe and added like a food unless the request expands it. An expanded
//! reference is an entry of its own (`parent`), one level deep: references inside it stay lines.
//! Its factor is the request's `servings` or `factor` for it, else the amount asked over what the
//! referenced recipe makes ([`shopping::reference_factor`]) times the parent's factor (a fixed
//! amount is not multiplied). When the two cannot be compared and nothing was given, the preview
//! says `needs_servings` and the commit refuses the add (400).
//!
//! # What the add would do (the plan)
//!
//! The preview and the commit compute the same plan, from the recipes, the list's lines (removed
//! ones too), the staples and what is known about the foods:
//!
//! * A line is **selected** unless it is optional, a staple that is skipped (the household's
//!   `skip_staples`, or the request's), an expanded reference, or a line of a food whose line on
//!   the list was removed.
//! * Lines of one food, from every recipe of the request, end on one line of the list: the food's
//!   first open line (`merge`), else a new line that holds extra demand for its ticked line
//!   (`extra`), else, when the food has only a removed line, nothing (`removed`: a removed line
//!   comes back only when the caller includes the line, section 4.4), else a new line (`new`).
//! * `after_text` is the line after the add as the merge rules make it (an overridden line keeps
//!   its text); a line that is not selected shows the line as it would be with it included.
//! * A line that would ask (section 4.3) gives a question per food, `q1`, `q2`, ... in the order
//!   the foods first appear, so the ids are stable for the same request. A line changed by hand,
//!   a line answered "apart" and a ticked line do not ask.
//! * The aisle of a new line: the learned aisle, else the rules' guess ([`shopping::aisle_for`]),
//!   else the AI model's (`suggest.rs`, which remembers the model's answers in memory), else
//!   Other. The preview stores none of them in the database.
//!
//! **A recipe that is on the list already** (`present`) is raised by default (`if_present:
//! "raise"`): the entry there is rescaled to its factor plus the request's, and the preview's
//! lines for it are the lines of that entry (`r<i>-s<n>`); `exclude`, `include` and `expand` do
//! not apply to them, and its expanded sub-recipes follow by the same ratio. `again` adds a
//! second entry. Naming one recipe twice in a request without `again` is a 400.
//!
//! # The preview token
//!
//! Stateless: `sp1.<expiry, unix seconds>.<HMAC-SHA256>` over the expiry and a SHA-256 digest of
//! what the preview showed: the list's id, the request (recipes, servings, factors, `if_present`,
//! `expand`, `skip_staples`), the id and revision of every recipe read (blob sha) and of every
//! entry a raise rescales (its factor), the staples and the skip setting in force, the id,
//! revision and removed state of every line of a food of the request (and of each line a raise
//! touches), and what the model proposed (`learned`). `suggesting` and `skip_staples_default` are
//! not covered. A tick changes none of these, so it does
//! not spoil a token; a change to a touched line, a recipe or the staples does. The key is the
//! server's session secret (`auth.session_secret`, which `simmer serve` always has when a login
//! method is on); without one a fixed key is used, which makes the token forgeable but not
//! harmful: the commit always computes the plan again and compares the digest, so a forged
//! token can only stretch the 15 minutes.
//!
//! The commit (`POST .../recipes`) sends the same request with `preview_token`, `answers`,
//! `exclude`, `include` and `learned`. It computes the plan again inside its transaction, after
//! locking the list's row; an expired token or another digest answers 409 `preview_expired`
//! with a fresh `preview` (made without calling the model; the `learned` sent is reused). A
//! malformed or missing token is 400. The list's revision is checked through the token, not
//! through `expected_revision`.
//!
//! # What the commit writes
//!
//! In one transaction: a `shopping_list_recipe` row per recipe and per expanded reference
//! (`parent_id`), with the recipe's revision, title, servings, base servings and factor; one
//! source per line added, with the **unscaled** amount, `fixed`, `optional`, note and name;
//! lines created, merged, put on an extra line, or brought back (an included line of a removed
//! food); answers applied ([`shopping::apply_answer`]: a suggestion stores its confirmations, a
//! text becomes the line's `override_text`, "apart" is remembered as the core remembers it);
//! the staples skipped, per entry ([`q::set_skipped_staples`]); the aisles learned by rule or by
//! the model (source `rule` or `ai`); the conversions the model proposed (source `ai`; a taken
//! suggestion makes them `user`); the staples running low on the default list
//! ([`running_low`]); one outbox row `recipes_added`. Lines of a removed food that were not
//! included are answered in `skipped`. The list's revision goes up.
//!
//! # Rescale, remove, refresh: the lines they touch
//!
//! Every source keeps its base; a rescale changes the entry's factor (and its sub-recipes' by the
//! same ratio). Then each line that has a source of the entries is settled ([`settle`]):
//!
//! * a removed line stays removed and is not changed;
//! * an open line is computed again ([`store_line`]); an overridden line keeps its text;
//! * an open line left with no source goes, unless it has `override_text` (it stays as a line
//!   added by hand);
//! * a ticked line is never changed or unticked ([`fix_extra`]): when its sources need more than
//!   was bought ([`shopping::ticked_state`]), the difference is put on one open line with
//!   `extra_of` (made when there is none, updated when there is). That difference is a source of
//!   its own: kind `recipe` with no recipe entry and `fixed`, so its amount is what it says; it
//!   is the only source of that shape, and unticking the line drops it before the extra lines
//!   join (their sources would otherwise count twice). When less is needed, or nothing, the
//!   difference goes (and an extra line left empty with it); the ticked line says "bought 4 cups,
//!   now needed 3 cups" or "no longer needed" through `bought_note`.
//!
//! Removing an entry removes its sub-recipes, all their sources (the foreign keys cascade), then
//! settles the lines they were on. Refreshing an entry reads the recipe again at its current
//! revision, keeps the servings (the factor follows a changed base), replaces the entry's own
//! sources by the recipe's current lines by the rules of an add with nothing excluded or included
//! (what was excluded or included at the first add is not remembered), and settles the lines
//! the old and the new sources are on. Its sub-recipes are not refreshed; a reference the entry
//! has a sub-recipe of is not added as a line. Outbox rows: `recipe_rescaled`,
//! `recipe_removed`, `recipe_refreshed`.
//!
//! # A recipe with no line left
//!
//! An entry leaves the list by itself once no **live** line (open or ticked; not removed) has a
//! source of it or of its expanded sub-recipes ([`prune_empty_recipes`]): a top-level entry and
//! its sub-recipes go together, never a sub-recipe alone. The writes that end a line check it in
//! their transaction: clearing the cart, removing a line by hand (`items.rs`), and a line
//! removed in the linked app (`destination.rs`). An add, a rescale or a refresh never does, so
//! an entry added with every line left out stays until the next of those writes. The entry goes
//! as [`q::delete_list_recipe`] removes it; then its removed lines that have no source left are
//! deleted for good. Left there, such a line would hold its food back at the next add
//! (`removed` above), and the entry itself would turn the next add into a raise of an entry
//! with no lines. A removed line another entry still has a source of stays. An extra line holds
//! no source of an entry (its source has no `list_recipe_id`), so it keeps none on the list and
//! stays as a line of its own. The write's own outbox row (`cleared`, `item_removed`) covers
//! the change; its answer names the entries in `recipes_removed`.
//!
//! # Restoring a line, and the foods
//!
//! `POST /api/shopping/items/{item}/restore` brings a removed line back with its sources; when the
//! list has another open line of that food meanwhile, the removed line's sources join it and the
//! removed line goes. Outbox `item_restored`. `GET /api/shopping/foods` lists every food with a
//! learned aisle, ordered by name.
//!
//! A recipe of the meal plan (a top-level entry with a `plan_entry_id`) that leaves this way is
//! remembered in `shopping_list_plan_declined` with `why = emptied`, in the same transaction,
//! and one a person removes ("Remove recipe") with `why = removed`: the next build from the plan
//! leaves it off (`recipes/plan.rs`).
//!
//! # Building from the meal plan
//!
//! A request with `plan` in place of `recipes` is the build of section 5 of
//! `docs/MEAL_PLAN.md`; it is in `recipes/plan.rs`. It uses the two parts every write here is
//! made of: changing the sources (taking an entry's off, changing an entry's factor, adding
//! sources) and settling the touched lines once, each also in a form that works on a
//! [`ListState`] in memory, which is how its preview computes what the commit will write.
//!
//! # Locks
//!
//! As every write: the list's row first, then its lines.

use std::collections::{HashMap, HashSet};

use chrono::{Duration, TimeZone, Utc};
use hmac::{Hmac, KeyInit, Mac};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::items::{running_low, store_line, Loaded};
use super::suggest::{self, Asks};
use super::view::{self, Knowledge};
use super::*;
use crate::db::shopping::{AisleRow, FoodAisleRow, ItemRow, ListRecipeRow, SkippedStaple, SourceRow};
use crate::db::{Conn, Pool};
use crate::service::ref_check::{is_recipe_reference, reference_target};
use crate::shopping::{Amount, Answer, Confirm, Conversion, ConversionSource, Offered, Source, Staple, TickedState};

mod plan;
use plan::plan_range;

/// Most recipes in one add.
pub const MAX_RECIPES: usize = 20;
/// Most `expand` entries of one recipe.
pub const MAX_EXPAND: usize = 20;
/// Most ids in `exclude` or `include`, and answers.
pub const MAX_IDS: usize = 1000;
/// A preview token is good for this many minutes.
pub const PREVIEW_MINUTES: i64 = 15;
/// The version prefix of a preview token.
const TOKEN_PREFIX: &str = "sp1";
/// The key of a preview token when the server has no session secret (see the module docs).
const FALLBACK_KEY: &str = "simmer shopping preview";

// ----- reading recipes ------------------------------------------------------------------------

/// A recipe as the index holds it, read for an add.
#[derive(Debug, Clone)]
struct ReadRecipe {
    path: String,
    id: String,
    title: String,
    /// The blob sha (`recipe_revision`).
    revision: String,
    offered: Vec<Offered>,
    /// The numeric servings.
    servings: Option<f64>,
    /// The servings or yield text as written.
    yield_text: Option<String>,
}

async fn read_recipe(pool: &Pool, reference: &str) -> AppResult<ReadRecipe> {
    let path = db::resolve(pool, reference).await?;
    let stored = db::get_stored(pool, &path).await?;
    let recipe = crate::cooklang::parse(&stored.source_text);
    let derived = recipe.derive(&stored.path);
    Ok(ReadRecipe {
        offered: shopping::offered_lines(&recipe),
        servings: derived.servings.filter(|n| *n > 0).map(f64::from),
        yield_text: derived.servings_text,
        path: stored.path,
        id: stored.id.to_string(),
        title: stored.title,
        revision: stored.blob_sha,
    })
}

/// What a reference line of a recipe is.
#[derive(Debug, Clone)]
struct RefInfo {
    path: String,
    title: Option<String>,
    expanded: bool,
    needs_servings: bool,
}

/// One entry of an add: a recipe of the request or an expanded reference.
#[derive(Debug, Clone)]
struct Entry {
    index: usize,
    parent: Option<usize>,
    read: ReadRecipe,
    servings: Option<f64>,
    factor: f64,
    needs_servings: bool,
    again: bool,
    /// Per offered line (by its position in `read.offered`): what a reference is.
    refs: HashMap<usize, RefInfo>,
}

fn bad(msg: impl Into<String>) -> AppError {
    AppError::BadRequest(msg.into())
}

fn check_factor(f: f64, what: &str) -> AppResult<()> {
    if !f.is_finite() || !(crate::scale::MIN_FACTOR..=crate::scale::MAX_FACTOR).contains(&f) {
        return Err(bad(format!("{what} must be between {} and {}", crate::scale::MIN_FACTOR, crate::scale::MAX_FACTOR)));
    }
    Ok(())
}

/// The servings and factor of `servings` or `factor` for a recipe with `base` servings.
fn scale_of(servings: Option<f64>, factor: Option<f64>, base: Option<f64>, title: &str) -> AppResult<(Option<f64>, f64)> {
    match (servings, factor) {
        (Some(_), Some(_)) => Err(bad("send `servings` or `factor`, not both")),
        (Some(s), None) => {
            if !s.is_finite() || s <= 0.0 {
                return Err(bad("`servings` must be a positive number"));
            }
            let Some(b) = base else {
                return Err(bad(format!("{title} has no numeric servings, so it cannot be added for a number of servings; send `factor` instead")));
            };
            let f = s / b;
            check_factor(f, "the servings asked over the recipe's servings")?;
            Ok((Some(s), f))
        }
        (None, Some(f)) => {
            check_factor(f, "`factor`")?;
            Ok((base.map(|b| b * f), f))
        }
        (None, None) => Ok((base, 1.0)),
    }
}

/// Check an add's request before anything is read.
fn validate_request(req: &AddRequest) -> AppResult<()> {
    if req.exclude.len() > MAX_IDS || req.include.len() > MAX_IDS || req.answers.len() > MAX_IDS {
        return Err(bad(format!("at most {MAX_IDS} ids in `exclude`, `include` and `answers`")));
    }
    if req.plan.is_some() {
        // checked by `plan_range`
        return Ok(());
    }
    if req.recipes.is_empty() {
        return Err(bad("name at least one recipe in `recipes`"));
    }
    if req.recipes.len() > MAX_RECIPES {
        return Err(bad(format!("at most {MAX_RECIPES} recipes at a time")));
    }
    for r in &req.recipes {
        if r.recipe.trim().is_empty() {
            return Err(bad("every entry of `recipes` needs `recipe` (an id, slug or path)"));
        }
        match r.if_present.as_deref().map(str::trim) {
            None | Some("raise") | Some("again") => {}
            Some(o) => return Err(bad(format!("`if_present` must be raise or again, not {o:?}"))),
        }
        if r.expand.len() > MAX_EXPAND {
            return Err(bad(format!("at most {MAX_EXPAND} references to expand per recipe")));
        }
        for e in &r.expand {
            if e.servings().is_some() && e.factor().is_some() {
                return Err(bad("an `expand` entry takes `servings` or `factor`, not both"));
            }
        }
    }
    if req.exclude.len() > MAX_IDS || req.include.len() > MAX_IDS || req.answers.len() > MAX_IDS {
        return Err(bad(format!("at most {MAX_IDS} ids in `exclude`, `include` and `answers`")));
    }
    Ok(())
}

/// The repository path an `expand` entry names, for the recipe at `referrer`.
fn expand_target(referrer: &str, e: &str) -> Option<String> {
    let e = e.trim();
    if is_recipe_reference(e) {
        return reference_target(referrer, e).ok();
    }
    let mut p = e.trim_start_matches('/').to_string();
    if p.is_empty() {
        return None;
    }
    if !p.ends_with(".cook") {
        p.push_str(".cook");
    }
    Some(p)
}

impl AppService {
    /// Read the recipes of a request and the references they expand (no list state).
    async fn read_entries(&self, req: &AddRequest) -> AppResult<Vec<Entry>> {
        let mut entries: Vec<Entry> = vec![];
        for r in req.recipes.iter() {
            let read = read_recipe(&self.pool, &r.recipe).await?;
            let (servings, factor) = scale_of(r.servings, r.factor, read.servings, &read.title)?;
            let top = entries.len();
            let mut refs = HashMap::new();
            let mut children: Vec<Entry> = vec![];
            let mut used = vec![false; r.expand.len()];
            for (oi, off) in read.offered.iter().enumerate() {
                let Offered::Recipe(rr) = off else { continue };
                let target = reference_target(&read.path, &rr.path).ok();
                let child = match &target {
                    Some(t) => read_recipe(&self.pool, t).await.ok(),
                    None => None,
                };
                let comparable = child.as_ref().and_then(|c| shopping::reference_factor(rr.asked.as_ref(), c.servings, c.yield_text.as_deref()));
                let pos = r.expand.iter().position(|e| target.is_some() && expand_target(&read.path, e.path()) == target);
                let mut info = RefInfo {
                    path: target.clone().unwrap_or_else(|| rr.path.clone()),
                    title: child.as_ref().map(|c| c.title.clone()),
                    expanded: false,
                    needs_servings: comparable.is_none(),
                };
                if let Some(p) = pos {
                    used[p] = true;
                    let e = &r.expand[p];
                    let Some(c) = child else {
                        return Err(bad(format!("the reference {} of {} names no recipe, so it cannot be expanded", rr.path, read.title)));
                    };
                    let (cs, cf, needs) = if e.servings().is_some() || e.factor().is_some() {
                        let (s, f) = scale_of(e.servings(), e.factor(), c.servings, &c.title)?;
                        (s, f, false)
                    } else if let Some(f) = comparable {
                        let f = if rr.fixed { f } else { f * factor };
                        check_factor(f, &format!("the factor of {}", c.title))?;
                        (c.servings.map(|b| b * f), f, false)
                    } else {
                        (c.servings, 1.0, true)
                    };
                    info.expanded = true;
                    children.push(Entry {
                        index: 0,
                        parent: Some(top),
                        servings: cs,
                        factor: cf,
                        needs_servings: needs,
                        again: true,
                        refs: HashMap::new(),
                        read: c,
                    });
                }
                refs.insert(oi, info);
            }
            if let Some(p) = used.iter().position(|u| !u) {
                return Err(bad(format!("{:?} is not a reference to another recipe in {}", r.expand[p].path(), read.title)));
            }
            let again = r.if_present.as_deref().map(str::trim) == Some("again");
            entries.push(Entry { index: top, parent: None, read, servings, factor, needs_servings: false, again, refs });
            for mut c in children {
                c.index = entries.len();
                c.refs = self.refs_unexpanded(&c.read).await;
                entries.push(c);
            }
        }
        // one recipe twice without `again`: which entry would the second raise?
        let mut seen = HashSet::new();
        for e in entries.iter().filter(|e| e.parent.is_none() && !e.again) {
            if !seen.insert(e.read.id.clone()) {
                return Err(bad(format!("{} is named twice; send it once with the sum, or use if_present: again", e.read.title)));
            }
        }
        Ok(entries)
    }

    /// The references of an expanded recipe: lines, never expanded (one level deep).
    async fn refs_unexpanded(&self, read: &ReadRecipe) -> HashMap<usize, RefInfo> {
        let mut refs = HashMap::new();
        for (oi, off) in read.offered.iter().enumerate() {
            let Offered::Recipe(rr) = off else { continue };
            let target = reference_target(&read.path, &rr.path).ok();
            let child = match &target {
                Some(t) => read_recipe(&self.pool, t).await.ok(),
                None => None,
            };
            let comparable = child.as_ref().and_then(|c| shopping::reference_factor(rr.asked.as_ref(), c.servings, c.yield_text.as_deref()));
            refs.insert(oi, RefInfo { path: target.unwrap_or_else(|| rr.path.clone()), title: child.map(|c| c.title), expanded: false, needs_servings: comparable.is_none() });
        }
        refs
    }
}

// ----- the list as the plan sees it -----------------------------------------------------------

/// Everything the plan reads about the list, in one transaction or connection.
#[derive(Clone)]
struct ListState {
    list: ListRow,
    aisles: Vec<AisleRow>,
    /// Every line, removed ones too, in order.
    items: Vec<ItemRow>,
    sources: HashMap<Uuid, Vec<SourceRow>>,
    recipes: HashMap<Uuid, ListRecipeRow>,
    staples: Vec<Staple>,
    staple_rows: Vec<(String, Vec<String>)>,
    /// The skip in force: the request's, else the household's.
    skip: bool,
    /// The household's setting, whatever the request says.
    skip_default: bool,
    learned: HashMap<String, FoodAisleRow>,
    kept_apart: HashSet<Uuid>,
    know: Knowledge,
}

impl ListState {
    async fn load(conn: &mut Conn, list: ListRow, entries: &[Entry], skip: Option<bool>) -> AppResult<ListState> {
        let aisles = view::store_aisles(&list, &q::aisles(conn).await?);
        let items = q::items_of_list(conn, list.id, true).await?;
        let sources = q::sources_of_list(conn, list.id).await?;
        let recipes: HashMap<Uuid, ListRecipeRow> = q::list_recipes(conn, list.id).await?.into_iter().map(|r| (r.id, r)).collect();
        let rows: Vec<q::StapleRow> = q::staples(conn).await?.into_iter().filter(|s| s.state == "staple").collect();
        let staples = rows.iter().map(|s| Staple { food_key: s.food_key.clone(), name: s.name.clone(), synonyms: s.synonyms.clone() }).collect();
        let staple_rows = rows.iter().map(|s| (s.food_key.clone(), s.synonyms.clone())).collect();
        let skip_default = q::setting_get(conn, "skip_staples").await?.as_deref() != Some("false");
        let skip = skip.unwrap_or(skip_default);
        let mut foods: Vec<(String, String)> = items.iter().map(|i| (i.name.clone(), i.food_key.clone())).collect();
        for e in entries {
            for off in &e.read.offered {
                match off {
                    Offered::Food(f) => foods.push((f.name.clone(), f.food_key.clone())),
                    Offered::Recipe(r) => foods.push((r.name.clone(), shopping::food_key(&r.name))),
                }
            }
        }
        let mut keys: Vec<String> = foods.iter().map(|(_, k)| k.clone()).collect();
        keys.sort();
        keys.dedup();
        let learned = q::food_aisles(conn, &keys).await?;
        let ids: Vec<Uuid> = items.iter().map(|i| i.id).collect();
        let kept_apart = q::kept_apart(conn, &ids).await?;
        let know = Knowledge::load(conn, &foods).await?;
        Ok(ListState { list, aisles, items, sources, recipes, staples, staple_rows, skip, skip_default, learned, kept_apart, know })
    }

    fn item(&self, id: Uuid) -> Option<&ItemRow> {
        self.items.iter().find(|i| i.id == id)
    }

    fn aisle_name(&self, id: Option<Uuid>) -> Option<String> {
        let a = id.and_then(|id| self.aisles.iter().find(|a| a.id == id)).or_else(|| view::other_of(&self.aisles));
        a.map(|a| a.name.clone())
    }
}

/// Where the lines of one food go.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Target {
    Merge(Uuid),
    Extra(Uuid),
    Removed(Uuid),
    New,
}

/// The food's line on the list: its first open line, else a ticked one, else a removed one.
fn target_of<'a>(items: impl Iterator<Item = &'a ItemRow> + Clone, food: &str) -> Target {
    let mine = items.filter(|i| i.food_key == food);
    if let Some(i) = mine.clone().find(|i| i.is_open()) {
        return Target::Merge(i.id);
    }
    if let Some(i) = mine.clone().find(|i| i.checked_at.is_some() && i.removed_at.is_none()) {
        return Target::Extra(i.id);
    }
    if let Some(i) = mine.clone().find(|i| i.removed_at.is_some()) {
        return Target::Removed(i.id);
    }
    Target::New
}

/// A line of the plan.
#[derive(Debug, Clone)]
struct PLine {
    id: String,
    entry: usize,
    name: String,
    food_key: String,
    base: Option<Amount>,
    fixed: bool,
    optional: bool,
    note: Option<String>,
    raw_text: String,
    staple: bool,
    selected: bool,
    /// The removed line of the food, when that alone keeps this line from being selected: the
    /// commit answers it in `skipped` unless it is included.
    held_back: Option<Uuid>,
    reference: Option<PreviewReference>,
}

impl PLine {
    fn source(&self, factor: f64) -> Source {
        let mut s = Source::recipe(self.base.clone(), self.fixed, factor, self.note.clone());
        s.raw_text = Some(self.raw_text.clone());
        s
    }

    fn amount_text(&self, factor: f64) -> String {
        self.source(factor).share().map(|a| a.text(false)).unwrap_or_default()
    }
}

/// A raise: the entry there and its new factor.
#[derive(Debug, Clone)]
struct Raise {
    row: ListRecipeRow,
    factor: f64,
}

/// The plan of an add (see the module documentation).
struct Plan {
    preview: Preview,
    /// The preview without its token, as the digest covers it.
    digest: String,
    lines: Vec<PLine>,
    raises: HashMap<usize, Raise>,
    /// Question id → food key.
    questions: HashMap<String, String>,
    asks: Asks,
}

/// A suggestion's text for a line named `name`.
fn suggestion_text(s: &shopping::Suggestion, name: &str) -> String {
    format!("{} {}", s.text, name.trim())
}

fn apart_word(line: &shopping::LineAmount) -> Option<String> {
    line.apart.first().and_then(|r| serde_json::to_value(r).ok()).and_then(|v| v.as_str().map(str::to_string))
}

/// Compute the plan. `learned` (checked) is what the model proposed; its conversions are known
/// to the rules as unconfirmed AI conversions.
fn plan(state: &ListState, entries: &[Entry], req: &AddRequest, learned: &Learned) -> Plan {
    let mut know = state.know.clone();
    for c in &learned.conversions {
        know.add_conversions(
            &c.food_key,
            vec![Conversion { food_key: c.food_key.clone(), from_unit: c.from_unit.clone(), to_unit: c.to_unit.clone(), factor: c.factor, source: ConversionSource::Ai }],
        );
    }
    let ai_aisles: HashMap<&str, &str> = learned.aisles.iter().map(|a| (a.food_key.as_str(), a.aisle.as_str())).collect();
    let factor_of = |e: usize| entries[e].factor;

    // raises: a top-level recipe that is there already, unless `again`
    let mut raises: HashMap<usize, Raise> = HashMap::new();
    let mut present: HashMap<usize, ListRecipeRow> = HashMap::new();
    let mut tops: Vec<&ListRecipeRow> = state.recipes.values().filter(|r| r.parent_id.is_none()).collect();
    tops.sort_by(|a, b| a.added_at.cmp(&b.added_at).then(a.id.cmp(&b.id)));
    for e in entries.iter().filter(|e| e.parent.is_none()) {
        if let Some(p) = tops.iter().find(|r| r.recipe_id == e.read.id) {
            present.insert(e.index, (*p).clone());
            if !e.again {
                raises.insert(e.index, Raise { row: (*p).clone(), factor: p.scale_factor + e.factor });
            }
        }
    }
    let raised = |e: &Entry| raises.contains_key(&e.index) || e.parent.is_some_and(|p| raises.contains_key(&p));

    // the lines
    let mut lines: Vec<PLine> = vec![];
    for e in entries {
        if raised(e) {
            continue;
        }
        let mut n = 0;
        for (oi, off) in e.read.offered.iter().enumerate() {
            n += 1;
            let id = format!("r{}-l{}", e.index, n);
            let l = match off {
                Offered::Food(f) => PLine {
                    id,
                    entry: e.index,
                    name: f.name.clone(),
                    food_key: f.food_key.clone(),
                    base: f.base.clone(),
                    fixed: f.fixed,
                    optional: f.optional,
                    note: f.note.clone(),
                    raw_text: f.raw_text.clone(),
                    staple: false,
                    selected: false,
                    held_back: None,
                    reference: None,
                },
                Offered::Recipe(r) => {
                    let info = e.refs.get(&oi).cloned().unwrap_or(RefInfo { path: r.path.clone(), title: None, expanded: false, needs_servings: true });
                    let raw = match &r.asked {
                        Some(a) => format!("{} {}", a.text(false), r.name),
                        None => r.name.clone(),
                    };
                    PLine {
                        id,
                        entry: e.index,
                        name: r.name.clone(),
                        food_key: shopping::food_key(&r.name),
                        base: r.asked.clone(),
                        fixed: r.fixed,
                        optional: r.optional,
                        note: r.note.clone(),
                        raw_text: raw,
                        staple: false,
                        selected: false,
                        held_back: None,
                        reference: Some(PreviewReference { path: info.path, title: info.title, expanded: info.expanded, needs_servings: info.needs_servings }),
                        }
                }
            };
            lines.push(l);
        }
    }
    let targets: HashMap<String, Target> = {
        let mut m = HashMap::new();
        for l in &lines {
            m.entry(l.food_key.clone()).or_insert_with(|| target_of(state.items.iter(), &l.food_key));
        }
        m
    };
    for l in lines.iter_mut() {
        l.staple = shopping::staple_for(&state.staples, &l.food_key).is_some();
        let expanded = l.reference.as_ref().is_some_and(|r| r.expanded);
        let removed = match targets.get(&l.food_key) {
            Some(Target::Removed(id)) => Some(*id),
            _ => None,
        };
        let wanted = !l.optional && !(l.staple && state.skip) && !expanded;
        l.selected = wanted && removed.is_none();
        l.held_back = removed.filter(|_| wanted);
    }

    // what a set of lines does to its food's line
    let simulate = |food: &str, target: Target, set: &[&PLine], know: &Knowledge| -> (String, shopping::LineAmount, String, Option<String>) {
        let mut sources: Vec<Source> = vec![];
        let mut name = set.first().map(|l| l.name.clone()).unwrap_or_default();
        let mut override_text = None;
        if let Target::Merge(id) | Target::Removed(id) = target {
            if let Some(item) = state.item(id) {
                sources.extend(view::engine_sources(state.sources.get(&id).map(Vec::as_slice).unwrap_or(&[]), &state.recipes));
                name = item.name.clone();
                override_text = item.override_text.clone().filter(|t| !t.trim().is_empty());
            }
        }
        for l in set {
            sources.push(l.source(factor_of(l.entry)));
        }
        let fk = know.of(&name, food);
        let line = shopping::combine(&sources, &fk);
        let after = override_text.clone().unwrap_or_else(|| line.display_text(&name));
        (name, line, after, override_text)
    };

    // foods in the order they first appear
    let mut foods: Vec<String> = vec![];
    for l in &lines {
        if !foods.contains(&l.food_key) {
            foods.push(l.food_key.clone());
        }
    }
    let mut out_lines: HashMap<String, PreviewLine> = HashMap::new();
    let mut questions: Vec<PreviewQuestion> = vec![];
    let mut question_of: HashMap<String, String> = HashMap::new();
    let mut asks = Asks::default();
    for food in &foods {
        let target = targets[food];
        let all: Vec<&PLine> = lines.iter().filter(|l| &l.food_key == food).collect();
        let chosen: Vec<&PLine> = all.iter().copied().filter(|l| l.selected).collect();
        let first_name = all[0].name.clone();
        // the aisle
        let (aisle, aisle_source) = match target {
            Target::Merge(id) | Target::Extra(id) | Target::Removed(id) => (state.item(id).and_then(|i| state.aisle_name(i.aisle_id)), "list".to_string()),
            Target::New => match state.learned.get(food).and_then(|l| view::aisle_named(&state.aisles, &l.aisle_name).map(|a| (a, l))) {
                Some((a, l)) => (Some(a.name.clone()), l.source.clone()),
                None => match shopping::aisle_for(food).and_then(|n| view::aisle_named(&state.aisles, n)) {
                    Some(a) => (Some(a.name.clone()), "rule".to_string()),
                    None => match ai_aisles.get(food.as_str()).and_then(|n| view::aisle_named(&state.aisles, n)) {
                        Some(a) => (Some(a.name.clone()), "ai".to_string()),
                        None => {
                            asks.aisles.push((food.clone(), first_name.clone()));
                            (view::other_of(&state.aisles).map(|a| a.name.clone()), "none".to_string())
                        }
                    },
                },
            },
        };
        // the line the chosen lines make, and its question
        let (name, line, after, override_text) = simulate(food, target, &chosen, &know);
        let mut qid = None;
        let can_ask = !chosen.is_empty()
            && override_text.is_none()
            && !matches!(target, Target::Merge(id) if state.kept_apart.contains(&id))
            && !matches!(target, Target::Removed(_));
        if let (true, Some(qn)) = (can_ask, &line.question) {
            let id = format!("q{}", questions.len() + 1);
            // did the model's proposal make the suggestion? (`state.know` has none of it)
            let (_, base_line, _, _) = simulate(food, target, &chosen, &state.know);
            let base_has = base_line.question.as_ref().is_some_and(|b| b.suggestion.is_some());
            if let Some(bq) = base_line.question.as_ref().filter(|b| b.kind == shopping::QuestionKind::Conversion && b.suggestion.is_none()) {
                let units: Vec<String> = bq.amounts.iter().map(|g| g.amount.unit.clone()).collect();
                asks.conversions.push(suggest::ConversionAsk { food_key: food.clone(), name: name.clone(), units });
            }
            questions.push(PreviewQuestion {
                id: id.clone(),
                food_key: food.clone(),
                name: name.clone(),
                kind: serde_json::to_value(qn.kind).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default(),
                amounts: qn.amounts.iter().map(|g| g.text()).collect(),
                suggestion: qn.suggestion.as_ref().map(|s| PreviewSuggestion { text: suggestion_text(s, &name), source: if base_has { "known".into() } else { "ai".into() } }),
                line_ids: chosen.iter().map(|l| l.id.clone()).collect(),
            });
            question_of.insert(id.clone(), food.clone());
            qid = Some(id);
        }
        let before = match target {
            Target::Merge(id) | Target::Removed(id) => state.item(id).map(|i| i.display_text.clone()),
            Target::Extra(id) => state.item(id).map(|i| i.display_text.clone()),
            Target::New => None,
        };
        let (effect, item_id) = match target {
            Target::Merge(id) => ("merge", Some(id)),
            Target::Extra(id) => ("extra", Some(id)),
            Target::Removed(id) => ("removed", Some(id)),
            Target::New => ("new", None),
        };
        for l in &all {
            let (after_l, apart) = if l.selected {
                (after.clone(), apart_word(&line))
            } else {
                let mut set = chosen.clone();
                set.push(l);
                let (_, ln, a, _) = simulate(food, target, &set, &know);
                (a, apart_word(&ln))
            };
            let with: Vec<String> = all.iter().filter(|o| o.id != l.id && (o.selected || !l.selected)).map(|o| o.id.clone()).collect();
            out_lines.insert(
                l.id.clone(),
                PreviewLine {
                    id: l.id.clone(),
                    name: l.name.clone(),
                    food_key: food.clone(),
                    amount_text: l.amount_text(factor_of(l.entry)),
                    note: l.note.clone(),
                    aisle: aisle.clone(),
                    aisle_source: aisle_source.clone(),
                    optional: l.optional,
                    fixed: l.fixed,
                    staple: l.staple,
                    selected: l.selected,
                    effect: effect.to_string(),
                    item_id: item_id.map(|u| u.to_string()),
                    before_text: before.clone(),
                    after_text: after_l,
                    apart,
                    question_id: if l.selected { qid.clone() } else { None },
                    with: if l.selected { with } else { vec![] },
                    reference: l.reference.clone(),
                },
            );
        }
    }

    // a raise's lines: the lines of the entry there, at the new factor
    let mut raise_lines: HashMap<usize, Vec<PreviewLine>> = HashMap::new();
    let mut raise_items: Vec<Uuid> = vec![];
    for (ei, r) in &raises {
        let mut recipes = state.recipes.clone();
        let ratio = r.factor / r.row.scale_factor;
        for lr in recipes.values_mut() {
            if lr.id == r.row.id || lr.parent_id == Some(r.row.id) {
                lr.scale_factor *= ratio;
            }
        }
        let mut k = 0;
        let mut out = vec![];
        for (iid, rows) in state.sources.iter().filter(|(_, rows)| rows.iter().any(|s| s.list_recipe_id == Some(r.row.id))).collect::<std::collections::BTreeMap<_, _>>() {
            let Some(item) = state.item(*iid) else { continue };
            raise_items.push(*iid);
            let fk = know.of(&item.name, &item.food_key);
            let now = shopping::combine(&view::engine_sources(rows, &recipes), &fk);
            for s in rows.iter().filter(|s| s.list_recipe_id == Some(r.row.id)) {
                k += 1;
                let base = s.base_min.map(|min| Amount::range(min, s.base_max.unwrap_or(min), s.unit.as_deref().unwrap_or("")));
                let delta = if s.fixed { String::new() } else { base.as_ref().map(|b| b.times(r.factor - r.row.scale_factor).text(false)).unwrap_or_default() };
                let (effect, after) = if item.removed_at.is_some() {
                    ("removed", item.display_text.clone())
                } else if item.checked_at.is_some() {
                    match shopping::ticked_state(&view::bought_of(item), &now, &fk) {
                        TickedState::Extra { text, .. } => ("extra", text),
                        _ => ("unchanged", item.display_text.clone()),
                    }
                } else {
                    ("merge", item.override_text.clone().filter(|t| !t.trim().is_empty()).unwrap_or_else(|| now.display_text(&item.name)))
                };
                out.push(PreviewLine {
                    id: format!("r{ei}-s{k}"),
                    name: s.name.clone(),
                    food_key: item.food_key.clone(),
                    amount_text: delta,
                    note: s.note.clone(),
                    aisle: state.aisle_name(item.aisle_id),
                    aisle_source: "list".into(),
                    optional: s.optional,
                    fixed: s.fixed,
                    staple: false,
                    selected: item.removed_at.is_none(),
                    effect: effect.into(),
                    item_id: Some(item.id.to_string()),
                    before_text: Some(item.display_text.clone()),
                    after_text: after,
                    apart: apart_word(&now),
                    question_id: None,
                    with: vec![],
                    reference: None,
                });
            }
        }
        raise_lines.insert(*ei, out);
    }

    // the preview
    let recipes_out: Vec<PreviewRecipe> = entries
        .iter()
        .filter(|e| !e.parent.is_some_and(|p| raises.contains_key(&p)))
        .map(|e| {
            let p = present.get(&e.index).map(|p| Present { list_recipe_id: p.id.to_string(), servings: p.servings, factor: p.scale_factor });
            match raises.get(&e.index) {
                Some(r) => PreviewRecipe {
                    index: e.index,
                    recipe_id: e.read.id.clone(),
                    path: e.read.path.clone(),
                    title: e.read.title.clone(),
                    servings: r.row.base_servings.map(|b| b * r.factor),
                    base_servings: r.row.base_servings,
                    factor: r.factor,
                    action: "raise".into(),
                    present: p,
                    parent: None,
                    needs_servings: false,
                    lines: raise_lines.remove(&e.index).unwrap_or_default(),
                },
                None => PreviewRecipe {
                    index: e.index,
                    recipe_id: e.read.id.clone(),
                    path: e.read.path.clone(),
                    title: e.read.title.clone(),
                    servings: e.servings,
                    base_servings: e.read.servings,
                    factor: e.factor,
                    action: "add".into(),
                    present: p,
                    parent: e.parent,
                    needs_servings: e.needs_servings,
                    lines: lines.iter().filter(|l| l.entry == e.index).filter_map(|l| out_lines.get(&l.id).cloned()).collect(),
                },
            }
        })
        .collect();
    let skipped_staples: Vec<PreviewSkipped> = lines
        .iter()
        .filter(|l| l.staple && state.skip)
        .map(|l| PreviewSkipped { line_id: l.id.clone(), food_key: l.food_key.clone(), name: l.name.clone(), amount_text: l.amount_text(factor_of(l.entry)) })
        .collect();

    // the digest
    let mut touched: Vec<Value> = state
        .items
        .iter()
        .filter(|i| foods.contains(&i.food_key) || raise_items.contains(&i.id))
        .map(|i| json!([i.id.to_string(), i.revision, i.removed_at.is_some()]))
        .collect();
    touched.sort_by_key(|v| v.to_string());
    let mut staples = state.staple_rows.clone();
    staples.sort();
    let mut raise_keys: Vec<Value> = raises.values().map(|r| json!([r.row.id.to_string(), r.row.scale_factor, r.row.servings])).collect();
    raise_keys.sort_by_key(|v| v.to_string());
    let digest_input = json!({
        "list": state.list.id.to_string(),
        "request": {"recipes": req.recipes, "skip_staples": req.skip_staples},
        "recipes": entries.iter().map(|e| json!([e.read.id, e.read.revision])).collect::<Vec<_>>(),
        "raises": raise_keys,
        "staples": staples,
        "skip": state.skip,
        "lines": touched,
        "learned": learned,
    });
    let digest = hex::encode(Sha256::digest(digest_input.to_string().as_bytes()));
    let preview = Preview {
        preview_token: String::new(),
        expires_at: Utc::now(),
        list: PreviewList { id: state.list.id.to_string(), name: state.list.name.clone(), revision: state.list.revision },
        recipes: recipes_out,
        questions,
        skipped_staples,
        learned: learned.clone(),
        suggesting: false,
        skip_staples_default: state.skip_default,
        plan: None,
    };
    Plan { preview, digest, lines, raises, questions: question_of, asks }
}

// ----- the token ------------------------------------------------------------------------------

fn token_mac(key: &str, expires: i64, digest: &str) -> String {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key.as_bytes()).expect("an hmac key of any length");
    mac.update(format!("{TOKEN_PREFIX}.{expires}.{digest}").as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

/// `(expires, mac)` of a token; 400 when it is not one.
fn parse_token(t: &str) -> AppResult<(i64, String)> {
    let badt = || bad("malformed preview_token; send the `preview_token` of a preview unchanged");
    let mut it = t.trim().split('.');
    let (p, e, m) = (it.next().ok_or_else(badt)?, it.next().ok_or_else(badt)?, it.next().ok_or_else(badt)?);
    if p != TOKEN_PREFIX || it.next().is_some() || m.len() != 64 || !m.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(badt());
    }
    Ok((e.parse::<i64>().map_err(|_| badt())?, m.to_ascii_lowercase()))
}

// ----- writing lines --------------------------------------------------------------------------

/// A line to write: the entry its source belongs to, and whether a removed line of its food may
/// come back for it (the caller included it).
struct WLine<'a> {
    list_recipe_id: Uuid,
    line: &'a PLine,
    bring_back: bool,
}

/// What writing lines did.
#[derive(Default)]
struct Written {
    /// Lines changed or made, in order.
    touched: Vec<Uuid>,
    /// Lines made.
    created: HashSet<Uuid>,
    /// Food key → the line its sources went on.
    by_food: HashMap<String, Uuid>,
    /// Lines not added because the food's line was removed: `(line id, item id)`.
    skipped: Vec<(String, Uuid)>,
}

/// The source a plan line makes on `item`.
fn recipe_source(item: Uuid, list_recipe_id: Uuid, l: &PLine, position: i64) -> SourceRow {
    SourceRow {
        id: Uuid::new_v4(),
        item_id: item,
        kind: "recipe".into(),
        list_recipe_id: Some(list_recipe_id),
        base_min: l.base.as_ref().map(|a| a.min),
        base_max: l.base.as_ref().map(|a| a.max),
        unit: l.base.as_ref().map(|a| a.unit.clone()).filter(|u| !u.is_empty()),
        fixed: l.fixed,
        optional: l.optional,
        note: l.note.clone(),
        raw_text: Some(l.raw_text.clone()),
        name: l.name.clone(),
        position,
    }
}

impl AppService {
    /// The aisle of a new line of `food`: learned (`learned` holds the learned rows of the foods
    /// of the write, read once), else the rule's (stored as learned, `rule`), else the model's
    /// from `ai` (stored, `ai`), else Other. Each food of a write is asked for once, so what this
    /// stores is never asked for again in it.
    async fn aisle_of_new(&self, conn: &mut Conn, aisles: &[AisleRow], food: &str, ai: &HashMap<String, String>, learned: &HashMap<String, FoodAisleRow>) -> AppResult<Option<Uuid>> {
        if let Some(a) = learned.get(food).and_then(|l| view::aisle_named(aisles, &l.aisle_name)) {
            return Ok(Some(a.id));
        }
        if let Some(a) = shopping::aisle_for(food).and_then(|n| view::aisle_named(aisles, n)) {
            q::set_food_aisle(conn, food, &a.name, "rule").await?;
            return Ok(Some(a.id));
        }
        if let Some(a) = ai.get(food).and_then(|n| view::aisle_named(aisles, n)) {
            q::set_food_aisle(conn, food, &a.name, "ai").await?;
            return Ok(Some(a.id));
        }
        Ok(view::other_of(aisles).map(|a| a.id))
    }

    /// Write lines by the rules of an add, food by food (see the module documentation). Lines
    /// are computed again by the caller ([`settle`] or [`store_line`]).
    async fn write_lines(&self, conn: &mut Conn, list: &ListRow, lines: &[WLine<'_>], ai: &HashMap<String, String>, by: &str) -> AppResult<Written> {
        let aisles = view::store_aisles(list, &q::aisles(conn).await?);
        let mut w = Written::default();
        let mut foods: Vec<&str> = vec![];
        for l in lines {
            if !foods.contains(&l.line.food_key.as_str()) {
                foods.push(&l.line.food_key);
            }
        }
        // read once for every food: its lines (each food's target is found among them; writing
        // one food's lines never changes another food's), the learned aisles of the foods that
        // get a new line, and where the sources of an existing target go next
        let keys: Vec<String> = foods.iter().map(|f| f.to_string()).collect();
        let items = q::items_of_foods(conn, list.id, &keys).await?;
        let targets: Vec<Target> = foods.iter().map(|f| target_of(items.iter(), f)).collect();
        let new_foods: Vec<String> = foods.iter().zip(&targets).filter(|(_, t)| matches!(t, Target::New)).map(|(f, _)| f.to_string()).collect();
        let learned = q::food_aisles(conn, &new_foods).await?;
        let existing: Vec<Uuid> = targets
            .iter()
            .filter_map(|t| match t {
                Target::Merge(id) | Target::Removed(id) => Some(*id),
                _ => None,
            })
            .collect();
        let mut next_source = q::next_source_positions(conn, &existing).await?;
        // the position of the next new line, read when the first is made
        let mut next_pos: Option<f64> = None;
        for (food, target) in foods.into_iter().zip(targets) {
            let mine: Vec<&WLine> = lines.iter().filter(|l| l.line.food_key == food).collect();
            let item = match target {
                Target::Merge(id) => id,
                Target::Removed(id) => {
                    if !mine.iter().any(|l| l.bring_back) {
                        w.skipped.extend(mine.iter().map(|l| (l.line.id.clone(), id)));
                        continue;
                    }
                    q::unremove_item(conn, id).await?;
                    q::insert_history(conn, id, list.id, by, "local", "removed", Some("true"), Some("false")).await?;
                    id
                }
                Target::Extra(of) => {
                    let ticked = items.iter().find(|i| i.id == of).expect("the target is one of the lines");
                    let pos = match next_pos {
                        Some(p) => p,
                        None => q::next_position(conn, list.id).await?,
                    };
                    next_pos = Some(pos.floor() + 1.0);
                    let mut row = ItemRow::new(list.id, food, &mine[0].line.name, ticked.aisle_id, pos, by);
                    row.extra_of = Some(of);
                    q::insert_item(conn, &row).await?;
                    w.created.insert(row.id);
                    row.id
                }
                Target::New => {
                    let aisle = self.aisle_of_new(conn, &aisles, food, ai, &learned).await?;
                    let pos = match next_pos {
                        Some(p) => p,
                        None => q::next_position(conn, list.id).await?,
                    };
                    next_pos = Some(pos.floor() + 1.0);
                    let row = ItemRow::new(list.id, food, &mine[0].line.name, aisle, pos, by);
                    q::insert_item(conn, &row).await?;
                    w.created.insert(row.id);
                    row.id
                }
            };
            // a new line has no sources yet
            let mut pos = next_source.remove(&item).unwrap_or(0);
            for l in &mine {
                q::insert_source(conn, &recipe_source(item, l.list_recipe_id, l.line, pos)).await?;
                pos += 1;
            }
            w.by_food.insert(food.to_string(), item);
            if !w.touched.contains(&item) {
                w.touched.push(item);
            }
        }
        Ok(w)
    }

    /// Settle the lines whose sources changed (see the module documentation). The ids of the
    /// lines changed, made or deleted.
    async fn settle(&self, conn: &mut Conn, list: &ListRow, touched: &[Uuid], created: &HashSet<Uuid>, by: &str) -> AppResult<Vec<Uuid>> {
        let mut changed: Vec<Uuid> = vec![];
        let mut ticked: Vec<ItemRow> = vec![];
        let mut seen = HashSet::new();
        let ids: Vec<Uuid> = touched.iter().copied().filter(|id| seen.insert(*id)).collect();
        // every line, locked, with its sources, the list's recipes and what is known of the
        // foods, read once (after the write that touched them, so as the tables hold them now)
        let mut rows: HashMap<Uuid, ItemRow> = q::items_by_ids(conn, &ids, true).await?.into_iter().map(|r| (r.id, r)).collect();
        let present: Vec<ItemRow> = ids.iter().filter_map(|id| rows.get(id)).filter(|r| r.removed_at.is_none()).cloned().collect();
        let mut ld = Loaded::load(conn, list.id, &present, &[]).await?;
        for id in &ids {
            // the line as it is now: settling an earlier one may have deleted the line it was
            // extra for (`delete_items` clears `extra_of`)
            let Some(row) = rows.get(id).cloned() else { continue };
            if row.removed_at.is_some() {
                continue;
            }
            if row.checked_at.is_some() {
                ticked.push(row);
                continue;
            }
            if self.settle_open_with(conn, row, !created.contains(id), &mut ld).await? {
                rows.remove(id);
                for r in rows.values_mut() {
                    if r.extra_of == Some(*id) {
                        r.extra_of = None;
                    }
                }
            }
            changed.push(*id);
        }
        for l in ticked {
            for id in self.fix_extra(conn, list, &l, by, &mut ld).await? {
                if !changed.contains(&id) {
                    changed.push(id);
                }
            }
        }
        Ok(changed)
    }

    /// Settle one open line: it goes when it has no source left and no `override_text`, else it
    /// is computed again.
    async fn settle_open(&self, conn: &mut Conn, row: ItemRow, bump: bool) -> AppResult<()> {
        let mut ld = Loaded::load(conn, row.list_id, std::slice::from_ref(&row), &[]).await?;
        self.settle_open_with(conn, row, bump, &mut ld).await.map(|_| ())
    }

    /// [`settle_open`] with what `ld` holds (the line's sources read when it does not hold
    /// them). True when the line was deleted.
    async fn settle_open_with(&self, conn: &mut Conn, row: ItemRow, bump: bool, ld: &mut Loaded) -> AppResult<bool> {
        ld.sources_for(conn, &[row.id]).await?;
        let has_sources = !ld.sources_of(row.id).is_empty();
        if !has_sources && row.override_text.as_deref().map(str::trim).filter(|t| !t.is_empty()).is_none() {
            q::delete_items(conn, &[row.id]).await?;
            ld.forget(&[row.id]);
            Ok(true)
        } else {
            ld.store(conn, row, bump).await?;
            Ok(false)
        }
    }

    /// Put the extra demand of a ticked line on its open extra line, or take it away (see the
    /// module documentation). The ids of the lines changed. The ticked line's sources, the
    /// list's recipes and its food are taken from `ld`; the extra lines, whose sources this
    /// changes, are read here.
    async fn fix_extra(&self, conn: &mut Conn, list: &ListRow, ticked: &ItemRow, by: &str, ld: &mut Loaded) -> AppResult<Vec<Uuid>> {
        ld.sources_for(conn, &[ticked.id]).await?;
        ld.know_foods(conn, &[(ticked.name.clone(), ticked.food_key.clone())]).await?;
        let line = view::line_of(ticked, ld.sources_of(ticked.id), &ld.recipes, &ld.know);
        let state = shopping::ticked_state(&view::bought_of(ticked), &line, &ld.know.of(&ticked.name, &ticked.food_key));
        let want = match state {
            TickedState::Extra { extra, .. } => Some(extra.amount),
            _ => None,
        };
        let extras: Vec<ItemRow> = q::extra_items(conn, ticked.id).await?.into_iter().filter(|e| e.is_open()).collect();
        let ids: Vec<Uuid> = extras.iter().map(|e| e.id).collect();
        let ext_sources = q::sources_of_items(conn, &ids).await?;
        let is_extra_source = |s: &SourceRow| s.kind == "recipe" && s.list_recipe_id.is_none();
        let holder = extras.iter().find(|e| ext_sources.get(&e.id).is_some_and(|v| v.iter().any(is_extra_source)));
        let mut changed = vec![];
        match want {
            Some(a) => {
                let (item, created) = match holder.or(extras.first()) {
                    Some(e) => (e.clone(), false),
                    None => {
                        let pos = q::next_position(conn, list.id).await?;
                        let mut row = ItemRow::new(list.id, &ticked.food_key, &ticked.name, ticked.aisle_id, pos, by);
                        row.extra_of = Some(ticked.id);
                        q::insert_item(conn, &row).await?;
                        (row, true)
                    }
                };
                // one extra source, on one line
                q::delete_extra_sources(conn, &ids).await?;
                ld.forget(&ids);
                let pos = q::next_source_position(conn, item.id).await?;
                let s = SourceRow {
                    id: Uuid::new_v4(),
                    item_id: item.id,
                    kind: "recipe".into(),
                    list_recipe_id: None,
                    base_min: Some(a.min),
                    base_max: Some(a.max),
                    unit: Some(a.unit.clone()).filter(|u| !u.is_empty()),
                    fixed: true,
                    optional: false,
                    note: None,
                    raw_text: None,
                    name: ticked.name.clone(),
                    position: pos,
                };
                q::insert_source(conn, &s).await?;
                let fresh = q::item_get(conn, item.id, true).await?.unwrap_or(item);
                store_line(conn, fresh, !created).await?;
                changed.push(s.item_id);
                // another line that held it before
                for e in extras.iter().filter(|e| e.id != s.item_id && ext_sources.get(&e.id).is_some_and(|v| v.iter().any(is_extra_source))) {
                    if let Some(r) = q::item_get(conn, e.id, true).await? {
                        self.settle_open(conn, r, true).await?;
                        changed.push(e.id);
                    }
                }
            }
            None => {
                let holders: Vec<Uuid> = extras.iter().filter(|e| ext_sources.get(&e.id).is_some_and(|v| v.iter().any(is_extra_source))).map(|e| e.id).collect();
                if !holders.is_empty() {
                    q::delete_extra_sources(conn, &holders).await?;
                    ld.forget(&holders);
                    for h in holders {
                        if let Some(r) = q::item_get(conn, h, true).await? {
                            self.settle_open(conn, r, true).await?;
                            changed.push(h);
                        }
                    }
                }
            }
        }
        Ok(changed)
    }

    /// Apply an answer to the line `item` (see [`shopping::apply_answer`]).
    async fn answer_line(&self, conn: &mut Conn, item: Uuid, answer: &Answer, by: &str) -> AppResult<()> {
        let Some(row) = q::item_get(conn, item, true).await? else { return Ok(()) };
        let sources = q::sources_of_items(conn, &[row.id]).await?.remove(&row.id).unwrap_or_default();
        let recipes: HashMap<Uuid, ListRecipeRow> = q::list_recipes(conn, row.list_id).await?.into_iter().map(|r| (r.id, r)).collect();
        let know = Knowledge::load(conn, &[(row.name.clone(), row.food_key.clone())]).await?;
        let fk = know.of(&row.name, &row.food_key);
        let engine = view::engine_sources(&sources, &recipes);
        let done = shopping::apply_answer(&engine, &fk, answer);
        for c in &done.confirms {
            match c {
                Confirm::Density { food_key } => q::confirm_density(conn, food_key, by).await?,
                Confirm::Conversion(conv) => {
                    let r = q::ConversionRow { food_key: conv.food_key.clone(), from_unit: conv.from_unit.clone(), to_unit: conv.to_unit.clone(), factor: conv.factor, source: "user".into() };
                    q::upsert_conversion(conn, &r).await?;
                }
            }
        }
        let mut new = row.clone();
        if let Some(t) = &done.override_text {
            new.override_text = Some(t.clone());
            q::insert_history(conn, row.id, row.list_id, by, "local", "override_text", row.override_text.as_deref(), Some(t)).await?;
        }
        q::set_kept_apart(conn, row.id, done.keep_apart).await?;
        let word = match answer {
            Answer::Suggestion => "suggestion",
            Answer::Apart => "apart",
            Answer::Text { .. } => "text",
        };
        q::insert_history(conn, row.id, row.list_id, by, "local", "answer", None, Some(word)).await?;
        store_line(conn, new, false).await?;
        Ok(())
    }

    /// Change an entry's factor (and its sub-recipes' by the same ratio) and settle its lines.
    async fn rescale_entry(&self, conn: &mut Conn, list: &ListRow, entry: &ListRecipeRow, factor: f64, by: &str) -> AppResult<Vec<Uuid>> {
        let touched = change_factor(conn, list.id, entry, factor).await?;
        self.settle(conn, list, &touched, &HashSet::new(), by).await
    }
}

// ----- changing the sources, then settling ----------------------------------------------------
//
// A write that changes recipes on a list does it in two parts: it changes the sources (takes an
// entry's sources off, changes an entry's factor, adds sources by `write_lines`), and then it
// settles every line it touched, once ([`AppService::settle`]). Each part has a form that works on
// the tables, in a transaction, and one that works on a [`ListState`] in memory, so a preview can
// compute what a write will do without writing.

/// The lines that have a source of one of these entries, each once, in the order found.
async fn lines_of_entries(conn: &mut Conn, family: &[Uuid]) -> AppResult<Vec<Uuid>> {
    let mut touched = vec![];
    for id in family {
        for s in q::sources_of_list_recipe(conn, *id).await? {
            if !touched.contains(&s.item_id) {
                touched.push(s.item_id);
            }
        }
    }
    Ok(touched)
}

/// Take an entry and its expanded sub-recipes off the list: the entries and all their sources go
/// (the foreign keys cascade). The lines the sources were on, to settle; and the family.
async fn take_sources(conn: &mut Conn, list_id: Uuid, entry: Uuid) -> AppResult<(Vec<Uuid>, Vec<Uuid>)> {
    let all = q::list_recipes(conn, list_id).await?;
    let family = family_of(&all, entry);
    let touched = lines_of_entries(conn, &family).await?;
    q::delete_list_recipe(conn, entry).await?;
    Ok((touched, family))
}

/// Change an entry's factor, and its sub-recipes' by the same ratio. The lines its sources are
/// on, to settle.
async fn change_factor(conn: &mut Conn, list_id: Uuid, entry: &ListRecipeRow, factor: f64) -> AppResult<Vec<Uuid>> {
    let ratio = factor / entry.scale_factor;
    let all = q::list_recipes(conn, list_id).await?;
    let family = family_of(&all, entry.id);
    for lr in all.iter().filter(|r| family.contains(&r.id)) {
        let mut u = lr.clone();
        rescaled(&mut u, entry.id, factor, ratio);
        q::update_list_recipe(conn, &u).await?;
    }
    lines_of_entries(conn, &family).await
}

/// A member of a family after its head `head` goes to `factor` (`ratio` of the old one).
fn rescaled(lr: &mut ListRecipeRow, head: Uuid, factor: f64, ratio: f64) {
    let old = lr.clone();
    lr.scale_factor = if old.id == head { factor } else { old.scale_factor * ratio };
    lr.servings = old.base_servings.map(|b| b * lr.scale_factor).or(old.servings.map(|s| s * ratio));
}

/// What settling would do to one line, computed in memory ([`ListState::settled`]).
#[derive(Debug, Clone)]
struct Settled {
    item: Uuid,
    name: String,
    before: String,
    /// The line's text after; `None` when the line goes.
    after: Option<String>,
}

impl ListState {
    /// The recipes on the list, in the order added.
    fn recipe_rows(&self) -> Vec<ListRecipeRow> {
        let mut v: Vec<ListRecipeRow> = self.recipes.values().cloned().collect();
        v.sort_by(|a, b| a.added_at.cmp(&b.added_at).then(a.id.cmp(&b.id)));
        v
    }

    /// The lines that have a source of one of these entries, each once.
    fn lines_of_entries(&self, family: &[Uuid]) -> Vec<Uuid> {
        let mut touched: Vec<Uuid> = vec![];
        for i in &self.items {
            if self.sources.get(&i.id).is_some_and(|v| v.iter().any(|s| s.list_recipe_id.is_some_and(|r| family.contains(&r)))) {
                touched.push(i.id);
            }
        }
        touched
    }

    /// [`take_sources`] in memory. The lines touched, and the family.
    fn take_sources(&mut self, entry: Uuid) -> (Vec<Uuid>, Vec<Uuid>) {
        let family = family_of(&self.recipe_rows(), entry);
        let touched = self.lines_of_entries(&family);
        for id in &family {
            self.recipes.remove(id);
        }
        for v in self.sources.values_mut() {
            v.retain(|s| !s.list_recipe_id.is_some_and(|r| family.contains(&r)));
        }
        (touched, family)
    }

    /// [`change_factor`] in memory. The lines touched.
    fn change_factor(&mut self, entry: Uuid, factor: f64) -> Vec<Uuid> {
        let Some(head) = self.recipes.get(&entry).cloned() else { return vec![] };
        let ratio = factor / head.scale_factor;
        let family = family_of(&self.recipe_rows(), entry);
        for id in &family {
            if let Some(lr) = self.recipes.get_mut(id) {
                rescaled(lr, entry, factor, ratio);
            }
        }
        self.lines_of_entries(&family)
    }

    /// What [`AppService::settle`] would do to these lines, as the state holds them now: an open
    /// line is computed again, or goes when it has no source and no `override_text`; a ticked
    /// line stays as it is, and its extra line takes the difference (or goes). A removed line
    /// is not changed. Only lines whose text changes are answered.
    fn settled(&self, touched: &[Uuid]) -> Vec<Settled> {
        let mut out: Vec<Settled> = vec![];
        let mut seen = HashSet::new();
        for id in touched.iter().filter(|id| seen.insert(**id)) {
            let Some(item) = self.item(*id) else { continue };
            if item.removed_at.is_some() {
                continue;
            }
            let rows = self.sources.get(id).map(Vec::as_slice).unwrap_or(&[]);
            let line = view::line_of(item, rows, &self.recipes, &self.know);
            if item.checked_at.is_none() {
                let overridden = item.override_text.as_deref().map(str::trim).is_some_and(|t| !t.is_empty());
                let after = if rows.is_empty() && !overridden {
                    None
                } else {
                    let mut i = item.clone();
                    view::apply_line(&mut i, &line);
                    Some(i.display_text)
                };
                if after.as_deref() != Some(item.display_text.as_str()) {
                    out.push(Settled { item: item.id, name: item.name.clone(), before: item.display_text.clone(), after });
                }
                continue;
            }
            // a ticked line: its extra line (open, holding the one extra source) follows
            let state = shopping::ticked_state(&view::bought_of(item), &line, &self.know.of(&item.name, &item.food_key));
            let want = match state {
                TickedState::Extra { extra, .. } => Some(extra.amount),
                _ => None,
            };
            let is_extra = |s: &SourceRow| s.kind == "recipe" && s.list_recipe_id.is_none();
            let holder = self.items.iter().find(|e| e.extra_of == Some(item.id) && e.is_open() && self.sources.get(&e.id).is_some_and(|v| v.iter().any(is_extra)));
            let holder = holder.or_else(|| if want.is_some() { self.items.iter().find(|e| e.extra_of == Some(item.id) && e.is_open()) } else { None });
            let mut rows: Vec<SourceRow> = holder.and_then(|h| self.sources.get(&h.id)).into_iter().flatten().filter(|s| !is_extra(s)).cloned().collect();
            if let Some(a) = &want {
                rows.push(SourceRow {
                    id: Uuid::nil(),
                    item_id: holder.map(|h| h.id).unwrap_or(item.id),
                    kind: "recipe".into(),
                    list_recipe_id: None,
                    base_min: Some(a.min),
                    base_max: Some(a.max),
                    unit: Some(a.unit.clone()).filter(|u| !u.is_empty()),
                    fixed: true,
                    optional: false,
                    note: None,
                    raw_text: None,
                    name: item.name.clone(),
                    position: 0,
                });
            }
            let base = holder.cloned().unwrap_or_else(|| ItemRow::new(item.list_id, &item.food_key, &item.name, item.aisle_id, 0.0, ""));
            let overridden = base.override_text.as_deref().map(str::trim).is_some_and(|t| !t.is_empty());
            let after = if rows.is_empty() && !overridden {
                None
            } else {
                let mut i = base.clone();
                view::apply_line(&mut i, &view::line_of(&base, &rows, &self.recipes, &self.know));
                Some(i.display_text)
            };
            match holder {
                Some(h) if after.as_deref() != Some(h.display_text.as_str()) => out.push(Settled { item: h.id, name: h.name.clone(), before: h.display_text.clone(), after }),
                Some(_) => {}
                // a new extra line: answered under the ticked line, with its text before as it is
                None if after.is_some() => out.push(Settled { item: item.id, name: item.name.clone(), before: item.display_text.clone(), after: after.map(|a| format!("{} + {a}", item.display_text)) }),
                None => {}
            }
        }
        out
    }
}

/// An entry and every entry expanded from it (and from those).
fn family_of(all: &[ListRecipeRow], id: Uuid) -> Vec<Uuid> {
    let mut out = vec![id];
    let mut i = 0;
    while i < out.len() {
        let cur = out[i];
        for r in all.iter().filter(|r| r.parent_id == Some(cur)) {
            if !out.contains(&r.id) {
                out.push(r.id);
            }
        }
        i += 1;
    }
    out
}

/// What [`prune_empty_recipes`] took off a list.
#[derive(Debug, Default)]
pub(super) struct Pruned {
    /// The recipe entries removed, sub-recipes included, in the order they were added.
    pub recipes: Vec<Uuid>,
    /// The removed lines deleted for good because they had no source left.
    pub items: Vec<Uuid>,
}

/// Take off the list every recipe entry that no live line (open or ticked) has a source of,
/// with its expanded sub-recipes: a top-level entry and its sub-recipes go together, and only
/// when no entry of the family has a live line. What [`q::delete_list_recipe`] cleans up goes
/// with them; then the removed lines that had a source of them and have no source left are
/// deleted for good, so the next add of the recipe offers those lines again (a removed line
/// would hold back its food: `removed` in the module documentation). A removed line that
/// still has another source stays.
///
/// Called in the transaction of the write that ended a line (clearing the cart, removing a
/// line, a line removed in the other app), after that write; never by an add, a rescale or a
/// refresh. It looks at the whole list, so an entry left empty by an older version goes too.
pub(super) async fn prune_empty_recipes(conn: &mut Conn, list_id: Uuid) -> AppResult<Pruned> {
    let mut out = Pruned::default();
    let all = q::list_recipes(conn, list_id).await?;
    if all.is_empty() {
        return Ok(out);
    }
    let live = q::live_list_recipe_ids(conn, list_id).await?;
    let ids: HashSet<Uuid> = all.iter().map(|r| r.id).collect();
    let mut roots: Vec<Uuid> = vec![];
    for r in all.iter().filter(|r| r.parent_id.is_none_or(|p| !ids.contains(&p))) {
        let family = family_of(&all, r.id);
        if family.iter().any(|id| live.contains(id)) {
            continue;
        }
        // a recipe of the meal plan stays off the list at the next build from the plan
        if let (None, Some(entry)) = (r.parent_id, r.plan_entry_id.as_deref()) {
            q::decline_plan_entry(conn, list_id, entry, "emptied").await?;
        }
        roots.push(r.id);
        out.recipes.extend(family);
    }
    if roots.is_empty() {
        return Ok(out);
    }
    let removed = q::removed_items_of_list_recipes(conn, &out.recipes).await?;
    for id in &roots {
        q::delete_list_recipe(conn, *id).await?;
    }
    out.items = q::sourceless_removed_items(conn, &removed).await?;
    q::delete_items(conn, &out.items).await?;
    Ok(out)
}

fn answer_of(a: &AnswerIn) -> AppResult<Answer> {
    Ok(match a.use_.trim() {
        "suggestion" => Answer::Suggestion,
        "apart" => Answer::Apart,
        "text" => Answer::Text { text: clean_text("the text", a.text.as_deref().unwrap_or(""), MAX_TEXT_CHARS)? },
        other => return Err(bad(format!("an answer's \"use\" must be suggestion, apart or text, not {other:?}"))),
    })
}

impl AppService {
    /// The key of preview tokens.
    fn preview_key(&self) -> String {
        self.cfg.session_secret.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| FALLBACK_KEY.to_string())
    }

    /// The preview of a plan, with its token.
    fn sealed(&self, mut p: Plan) -> (Preview, Plan) {
        let expires = Utc::now() + Duration::minutes(PREVIEW_MINUTES);
        let exp = expires.timestamp();
        p.preview.preview_token = format!("{TOKEN_PREFIX}.{exp}.{}", token_mac(&self.preview_key(), exp, &p.digest));
        p.preview.expires_at = Utc.timestamp_opt(exp, 0).single().unwrap_or(expires);
        (p.preview.clone(), p)
    }

    /// `POST /api/shopping/lists/{list}/preview`: what an add would do. Writes nothing.
    pub async fn shopping_preview(&self, list: &str, req: &AddRequest) -> AppResult<Preview> {
        self.shopping_ready().await?;
        validate_request(req)?;
        if let Some(range) = plan_range(req)? {
            self.require_meal_plan()?;
            return self.plan_preview(list, req, &range, true).await;
        }
        let entries = self.read_entries(req).await?;
        let (first, aisles) = {
            let mut c = db::acquire(&self.pool).await?;
            let row = self.shopping_list_row(&mut c, list, false).await?;
            let state = ListState::load(&mut c, row, &entries, req.skip_staples).await?;
            let p = plan(&state, &entries, req, &Learned::default());
            let aisles = state.aisles.clone();
            (if p.asks.is_empty() { Ok(p) } else { Err((p.asks, state)) }, aisles)
        };
        let p = match first {
            Ok(p) => p,
            Err((asks, state)) => {
                // what the model said before, and at most one short wait for it, with no
                // connection held
                let got = self.shopping_suggest(&asks, &aisles).await;
                let mut p = plan(&state, &entries, req, &got.learned);
                p.preview.suggesting = got.suggesting;
                p
            }
        };
        Ok(self.sealed(p).0)
    }

    /// `POST /api/shopping/lists/{list}/recipes`: commit a preview. `{"detail", "added",
    /// "raised", "skipped", "change"}`.
    pub async fn shopping_recipes_add(&self, list: &str, req: &AddRequest, key: Option<&str>) -> AppResult<Value> {
        self.shopping_ready().await?;
        if req.plan.is_some() {
            self.require_meal_plan()?;
        }
        let (idem, replay) = self.shopping_idem(key, "recipes_add", list, req).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        validate_request(req)?;
        let range = plan_range(req)?;
        let token = req.preview_token.as_deref().map(str::trim).filter(|t| !t.is_empty()).ok_or_else(|| bad("send the `preview_token` of a preview of this request"))?;
        let (expires, mac) = parse_token(token)?;
        let mut answers: Vec<(String, Answer)> = vec![];
        for (k, a) in &req.answers {
            answers.push((k.clone(), answer_of(a)?));
        }
        if let Some(range) = range {
            return self.plan_commit(list, req, &range, &idem, (expires, mac), &answers).await;
        }
        let entries = self.read_entries(req).await?;
        let by = self.shopping_by();
        let mut tx = db::begin(&self.pool).await?;
        let row = self.shopping_list_row(&mut tx, list, true).await?;
        let state = ListState::load(&mut tx, row.clone(), &entries, req.skip_staples).await?;
        let first = plan(&state, &entries, req, &Learned::default());
        let learned = suggest::validate(&first.asks, &state.aisles, req.learned.as_ref().unwrap_or(&Learned::default()));
        let p = if first.asks.is_empty() { first } else { plan(&state, &entries, req, &learned) };
        let expired = expires < Utc::now().timestamp();
        if expired || !crate::auth::ct_eq(token_mac(&self.preview_key(), expires, &p.digest).as_bytes(), mac.as_bytes()) {
            drop(tx);
            let (fresh, _) = self.sealed(p);
            let mut details = Map::new();
            details.insert("reason".into(), json!(if expired { "expired" } else { "changed" }));
            details.insert("preview".into(), serde_json::to_value(fresh).unwrap_or(Value::Null));
            let message = if expired {
                "the preview is older than 15 minutes; check the fresh preview and commit again".to_string()
            } else {
                "the list, a recipe or the staples changed since the preview; check the fresh preview and commit again".to_string()
            };
            return Err(AppError::PreviewExpired { message, details: Box::new(details) });
        }
        // the ids the caller names must be the preview's
        let known: HashSet<&str> = p.lines.iter().map(|l| l.id.as_str()).collect();
        for id in req.exclude.iter().chain(req.include.iter()) {
            if !known.contains(id.trim()) {
                return Err(bad(format!("{id:?} is not a line of the preview (lines of a raise cannot be excluded or included)")));
            }
        }
        for (k, _) in &answers {
            if !p.questions.contains_key(k) {
                return Err(bad(format!("{k:?} is not a question of the preview")));
            }
        }
        if let Some(e) = entries.iter().find(|e| e.needs_servings && !p.raises.contains_key(&e.parent.unwrap_or(usize::MAX))) {
            return Err(bad(format!("say how much of {} to expand: send `servings` or `factor` with its `expand` entry", e.read.title)));
        }
        let exclude: HashSet<&str> = req.exclude.iter().map(|s| s.trim()).collect();
        let include: HashSet<&str> = req.include.iter().map(|s| s.trim()).collect();

        // the entries
        let mut ids: HashMap<usize, Uuid> = HashMap::new();
        let mut added: Vec<String> = vec![];
        for e in &entries {
            if p.raises.contains_key(&e.index) || e.parent.is_some_and(|x| p.raises.contains_key(&x)) {
                continue;
            }
            let id = Uuid::new_v4();
            let lr = ListRecipeRow {
                id,
                list_id: row.id,
                recipe_id: e.read.id.clone(),
                recipe_title: e.read.title.clone(),
                recipe_revision: e.read.revision.clone(),
                servings: e.servings,
                base_servings: e.read.servings,
                scale_factor: e.factor,
                parent_id: e.parent.and_then(|x| ids.get(&x).copied()),
                plan_entry_id: None,
                plan_day: None,
                plan_factor: None,
                added_by: by.clone(),
                added_at: Utc::now(),
            };
            q::insert_list_recipe(&mut tx, &lr).await?;
            ids.insert(e.index, id);
            added.push(id.to_string());
        }
        // conversions the model proposed are stored as its suggestions (a taken one becomes `user`)
        for c in &learned.conversions {
            q::upsert_conversion(&mut tx, &q::ConversionRow { food_key: c.food_key.clone(), from_unit: c.from_unit.clone(), to_unit: c.to_unit.clone(), factor: c.factor, source: "ai".into() }).await?;
        }
        // the lines
        let chosen = |l: &PLine| (l.selected && !exclude.contains(l.id.as_str())) || include.contains(l.id.as_str());
        let wlines: Vec<WLine> = p
            .lines
            .iter()
            .filter(|l| chosen(l) && ids.contains_key(&l.entry))
            .map(|l| WLine { list_recipe_id: ids[&l.entry], line: l, bring_back: include.contains(l.id.as_str()) })
            .collect();
        let ai: HashMap<String, String> = learned.aisles.iter().map(|a| (a.food_key.clone(), a.aisle.clone())).collect();
        let w = self.write_lines(&mut tx, &row, &wlines, &ai, &by).await?;
        let mut touched = self.settle(&mut tx, &row, &w.touched, &w.created, &by).await?;
        // answers
        for (qid, a) in &answers {
            if let Some(item) = p.questions.get(qid).and_then(|food| w.by_food.get(food)) {
                self.answer_line(&mut tx, *item, a, &by).await?;
            }
        }
        // raises
        let mut raised = vec![];
        for r in p.raises.values() {
            touched.extend(self.rescale_entry(&mut tx, &row, &r.row, r.factor, &by).await?);
            raised.push(r.row.id.to_string());
        }
        // skipped staples, per new entry
        for (ei, id) in &ids {
            let skipped: Vec<SkippedStaple> = p
                .lines
                .iter()
                .filter(|l| l.entry == *ei && l.staple && state.skip && !chosen(l))
                .map(|l| SkippedStaple { food_key: l.food_key.clone(), name: l.name.clone(), amount_text: l.amount_text(entries[*ei].factor) })
                .collect();
            q::set_skipped_staples(&mut tx, *id, &skipped).await?;
        }
        touched.extend(running_low(&mut tx, &row, &by).await?);
        q::bump_list(&mut tx, row.id).await?;
        let mut seen = HashSet::new();
        touched.retain(|id| seen.insert(*id));
        let change = outbox(&mut tx, row.id, "recipes_added", &touched, &by).await?;
        let fresh = q::list_get(&mut tx, row.id, false).await?.ok_or_else(|| AppError::Internal("the list is not there".into()))?;
        let detail = view::detail(&mut tx, &fresh, self.cfg.shopping.unit_hint).await?;
        let mut skipped: Vec<Value> = w.skipped.iter().map(|(l, i)| json!({"line_id": l, "item_id": i.to_string(), "reason": "removed"})).collect();
        for l in p.lines.iter().filter(|l| ids.contains_key(&l.entry) && !include.contains(l.id.as_str()) && !exclude.contains(l.id.as_str())) {
            if let Some(i) = l.held_back {
                skipped.push(json!({"line_id": l.id, "item_id": i.to_string(), "reason": "removed"}));
            }
        }
        let result = json!({"detail": detail, "added": added, "raised": raised, "skipped": skipped, "change": change});
        self.shopping_finish(tx, &idem, result).await
    }

    /// The entry `{list_recipe}` of the list, with the list locked.
    async fn entry_for_write(&self, conn: &mut Conn, list: &str, entry: &str) -> AppResult<(ListRow, ListRecipeRow)> {
        let row = self.shopping_list_row(conn, list, true).await?;
        let id = parse_id("recipe on the list", entry)?;
        let lr = q::list_recipe_get(conn, id).await?.filter(|r| r.list_id == row.id).ok_or_else(|| AppError::NotFound(format!("no recipe {entry:?} on this list")))?;
        Ok((row, lr))
    }

    async fn detail_now(&self, conn: &mut Conn, list: Uuid) -> AppResult<ListDetail> {
        let fresh = q::list_get(conn, list, false).await?.ok_or_else(|| AppError::Internal("the list is not there".into()))?;
        view::detail(conn, &fresh, self.cfg.shopping.unit_hint).await
    }

    /// `PATCH /api/shopping/lists/{list}/recipes/{list_recipe}`: `{"detail", "rescaled", "change"}`.
    pub async fn shopping_recipe_rescale(&self, list: &str, entry: &str, req: &RescaleRequest, key: Option<&str>) -> AppResult<Value> {
        self.shopping_ready().await?;
        let (idem, replay) = self.shopping_idem(key, "recipe_rescale", &format!("{list}/{entry}"), req).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        if req.servings.is_none() && req.factor.is_none() {
            return Err(bad("send `servings` or `factor`"));
        }
        let by = self.shopping_by();
        let mut tx = db::begin(&self.pool).await?;
        let (row, lr) = self.entry_for_write(&mut tx, list, entry).await?;
        check_revision("list", row.id, row.revision, req.expected_revision)?;
        let (_, factor) = scale_of(req.servings, req.factor, lr.base_servings, &lr.recipe_title)?;
        let all = q::list_recipes(&mut tx, row.id).await?;
        let family = family_of(&all, lr.id);
        let touched = self.rescale_entry(&mut tx, &row, &lr, factor, &by).await?;
        q::bump_list(&mut tx, row.id).await?;
        let change = outbox(&mut tx, row.id, "recipe_rescaled", &touched, &by).await?;
        let detail = self.detail_now(&mut tx, row.id).await?;
        let rescaled: Vec<String> = family.iter().map(Uuid::to_string).collect();
        self.shopping_finish(tx, &idem, json!({"detail": detail, "rescaled": rescaled, "change": change})).await
    }

    /// `DELETE /api/shopping/lists/{list}/recipes/{list_recipe}`: `{"detail", "removed", "change"}`.
    pub async fn shopping_recipe_remove(&self, list: &str, entry: &str, expected_revision: Option<i64>, key: Option<&str>) -> AppResult<Value> {
        self.shopping_ready().await?;
        let (idem, replay) = self.shopping_idem(key, "recipe_remove", &format!("{list}/{entry}"), &json!({"expected_revision": expected_revision})).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        let by = self.shopping_by();
        let mut tx = db::begin(&self.pool).await?;
        let (row, lr) = self.entry_for_write(&mut tx, list, entry).await?;
        check_revision("list", row.id, row.revision, expected_revision)?;
        let (touched, family) = take_sources(&mut tx, row.id, lr.id).await?;
        // a recipe of the meal plan stays off the list at the next build from the plan
        if let (None, Some(entry)) = (lr.parent_id, lr.plan_entry_id.as_deref()) {
            q::decline_plan_entry(&mut tx, row.id, entry, "removed").await?;
        }
        let changed = self.settle(&mut tx, &row, &touched, &HashSet::new(), &by).await?;
        q::bump_list(&mut tx, row.id).await?;
        let change = outbox(&mut tx, row.id, "recipe_removed", &changed, &by).await?;
        let detail = self.detail_now(&mut tx, row.id).await?;
        let removed: Vec<String> = family.iter().map(Uuid::to_string).collect();
        self.shopping_finish(tx, &idem, json!({"detail": detail, "removed": removed, "change": change})).await
    }

    /// `POST /api/shopping/lists/{list}/recipes/{list_recipe}/refresh`: `{"detail", "skipped",
    /// "change"}`.
    pub async fn shopping_recipe_refresh(&self, list: &str, entry: &str, req: &RefreshRequest, key: Option<&str>) -> AppResult<Value> {
        self.shopping_ready().await?;
        let (idem, replay) = self.shopping_idem(key, "recipe_refresh", &format!("{list}/{entry}"), req).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        // the recipe, read before the transaction (the index is not list state)
        let lr0 = {
            let mut c = db::acquire(&self.pool).await?;
            let (_, lr) = self.entry_for_write(&mut c, list, entry).await?;
            lr
        };
        let read = match read_recipe(&self.pool, &lr0.recipe_id).await {
            Ok(r) => r,
            Err(AppError::NotFound(_)) => return Err(AppError::NotFound(format!("{} is no longer in the collection; it cannot be refreshed", lr0.recipe_title))),
            Err(e) => return Err(e),
        };
        let child_ids: HashSet<String> = {
            let mut c = db::acquire(&self.pool).await?;
            q::list_recipes(&mut c, lr0.list_id).await?.into_iter().filter(|r| r.parent_id == Some(lr0.id)).map(|r| r.recipe_id).collect()
        };
        let mut expanded: HashSet<usize> = HashSet::new();
        for (oi, off) in read.offered.iter().enumerate() {
            let Offered::Recipe(rr) = off else { continue };
            if let Ok(t) = reference_target(&read.path, &rr.path) {
                if let Ok(c) = read_recipe(&self.pool, &t).await {
                    if child_ids.contains(&c.id) {
                        expanded.insert(oi);
                    }
                }
            }
        }
        let by = self.shopping_by();
        let mut tx = db::begin(&self.pool).await?;
        let (row, lr) = self.entry_for_write(&mut tx, list, entry).await?;
        check_revision("list", row.id, row.revision, req.expected_revision)?;
        // the entry's own sources go, and the lines they were on are settled with the new ones
        let old = q::sources_of_list_recipe(&mut tx, lr.id).await?;
        let mut touched: Vec<Uuid> = vec![];
        for s in &old {
            if !touched.contains(&s.item_id) {
                touched.push(s.item_id);
            }
        }
        q::delete_sources(&mut tx, &old.iter().map(|s| s.id).collect::<Vec<_>>()).await?;
        let factor = match (lr.servings, read.servings) {
            (Some(s), Some(b)) => s / b,
            _ => lr.scale_factor,
        };
        let servings = read.servings.map(|b| b * factor);
        let mut u = lr.clone();
        u.recipe_title = read.title.clone();
        u.recipe_revision = read.revision.clone();
        u.base_servings = read.servings;
        u.servings = servings;
        u.scale_factor = factor;
        q::update_list_recipe(&mut tx, &u).await?;
        // the recipe's lines, as an add with nothing excluded or included
        let staples: Vec<Staple> = q::staples(&mut tx)
            .await?
            .into_iter()
            .filter(|s| s.state == "staple")
            .map(|s| Staple { food_key: s.food_key, name: s.name, synonyms: s.synonyms })
            .collect();
        let skip = q::setting_get(&mut tx, "skip_staples").await?.as_deref() != Some("false");
        let mut plines: Vec<PLine> = vec![];
        for (oi, off) in read.offered.iter().enumerate() {
            let id = format!("r0-l{}", oi + 1);
            let l = match off {
                Offered::Food(f) => PLine {
                    id,
                    entry: 0,
                    name: f.name.clone(),
                    food_key: f.food_key.clone(),
                    base: f.base.clone(),
                    fixed: f.fixed,
                    optional: f.optional,
                    note: f.note.clone(),
                    raw_text: f.raw_text.clone(),
                    staple: false,
                    selected: !f.optional,
                    held_back: None,
                    reference: None,
                },
                Offered::Recipe(r) => PLine {
                    id,
                    entry: 0,
                    name: r.name.clone(),
                    food_key: shopping::food_key(&r.name),
                    base: r.asked.clone(),
                    fixed: r.fixed,
                    optional: r.optional,
                    note: r.note.clone(),
                    raw_text: r.name.clone(),
                    staple: false,
                    selected: !r.optional && !expanded.contains(&oi),
                    held_back: None,
                    reference: None,
                },
            };
            plines.push(l);
        }
        for l in plines.iter_mut() {
            l.staple = shopping::staple_for(&staples, &l.food_key).is_some();
            if l.staple && skip {
                l.selected = false;
            }
        }
        let wlines: Vec<WLine> = plines.iter().filter(|l| l.selected).map(|l| WLine { list_recipe_id: lr.id, line: l, bring_back: false }).collect();
        let w = self.write_lines(&mut tx, &row, &wlines, &HashMap::new(), &by).await?;
        touched.extend(w.touched.iter().copied());
        let changed = self.settle(&mut tx, &row, &touched, &w.created, &by).await?;
        let skipped_staples: Vec<SkippedStaple> = plines
            .iter()
            .filter(|l| l.staple && skip)
            .map(|l| SkippedStaple { food_key: l.food_key.clone(), name: l.name.clone(), amount_text: l.amount_text(factor) })
            .collect();
        q::set_skipped_staples(&mut tx, lr.id, &skipped_staples).await?;
        q::bump_list(&mut tx, row.id).await?;
        let change = outbox(&mut tx, row.id, "recipe_refreshed", &changed, &by).await?;
        let detail = self.detail_now(&mut tx, row.id).await?;
        let skipped: Vec<Value> = w.skipped.iter().map(|(l, i)| json!({"line_id": l, "item_id": i.to_string(), "reason": "removed"})).collect();
        self.shopping_finish(tx, &idem, json!({"detail": detail, "skipped": skipped, "change": change})).await
    }

    /// `POST /api/shopping/items/{item}/restore`: `{"item": Item, "change"}`. 404 unless the
    /// line is removed.
    pub async fn shopping_item_restore(&self, item: &str, key: Option<&str>) -> AppResult<Value> {
        self.shopping_ready().await?;
        let (idem, replay) = self.shopping_idem(key, "item_restore", item, &Value::Null).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        let by = self.shopping_by();
        let id = parse_id("item", item)?;
        let missing = || AppError::NotFound(format!("no removed item {item:?}"));
        let mut tx = db::begin(&self.pool).await?;
        let first = q::item_get(&mut tx, id, false).await?.ok_or_else(missing)?;
        let list = q::list_get(&mut tx, first.list_id, true).await?.ok_or_else(missing)?;
        let row = q::item_get(&mut tx, id, true).await?.filter(|r| r.removed_at.is_some()).ok_or_else(missing)?;
        // a ticked line comes back ticked, on its own; an open one joins the open line of its food
        let open = if row.checked_at.is_some() { None } else { q::items_of_food(&mut tx, list.id, &row.food_key).await?.into_iter().find(|i| i.is_open()) };
        let target = match open {
            Some(o) => {
                // the food is on the list again: the removed line joins it
                q::move_sources(&mut tx, row.id, o.id).await?;
                q::delete_items(&mut tx, &[row.id]).await?;
                q::item_get(&mut tx, o.id, true).await?.ok_or_else(|| AppError::Internal("the line is not there".into()))?
            }
            None => {
                q::unremove_item(&mut tx, row.id).await?;
                q::insert_history(&mut tx, row.id, list.id, &by, "local", "removed", Some("true"), Some("false")).await?;
                let mut r = row.clone();
                r.removed_at = None;
                r.removed_by = None;
                r
            }
        };
        let stored = store_line(&mut tx, target, true).await?;
        q::bump_list(&mut tx, list.id).await?;
        let mut ids = vec![stored.id];
        if stored.id != row.id {
            ids.push(row.id);
        }
        let change = outbox(&mut tx, list.id, "item_restored", &ids, &by).await?;
        let fresh = q::item_get(&mut tx, stored.id, false).await?.ok_or_else(|| AppError::Internal("the line is not there".into()))?;
        let out = view::render_items(&mut tx, &list, &[fresh], self.cfg.shopping.unit_hint).await?.remove(0);
        self.shopping_finish(tx, &idem, json!({"item": out, "change": change})).await
    }

    /// `GET /api/shopping/foods`: every food with a learned aisle, by name.
    pub async fn shopping_foods(&self) -> AppResult<Value> {
        self.shopping_ready().await?;
        let mut c = db::acquire(&self.pool).await?;
        let foods: Vec<FoodOut> = q::all_food_aisles(&mut c)
            .await?
            .into_iter()
            .map(|(r, name)| FoodOut { food_key: r.food_key, name, aisle: r.aisle_name, source: r.source })
            .collect();
        Ok(json!({"foods": foods}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_is_read_back_and_a_forged_one_is_refused() {
        let mac = token_mac("k", 100, "abc");
        let t = format!("{TOKEN_PREFIX}.100.{mac}");
        let (e, m) = parse_token(&t).unwrap();
        assert_eq!(e, 100);
        assert!(crate::auth::ct_eq(m.as_bytes(), token_mac("k", 100, "abc").as_bytes()));
        assert!(!crate::auth::ct_eq(m.as_bytes(), token_mac("k", 101, "abc").as_bytes()), "another expiry is another mac");
        assert!(!crate::auth::ct_eq(m.as_bytes(), token_mac("other", 100, "abc").as_bytes()), "another key is another mac");
        assert!(parse_token("sp1.100.xyz").is_err());
        assert!(parse_token("v1.100.00").is_err());
        assert!(parse_token("").is_err());
    }

    #[test]
    fn an_expand_entry_names_a_reference_as_written_or_by_its_path() {
        assert_eq!(expand_target("mains/pasta.cook", "./sauces/pesto").as_deref(), Some("mains/sauces/pesto.cook"));
        assert_eq!(expand_target("mains/pasta.cook", "sauces/pesto.cook").as_deref(), Some("sauces/pesto.cook"));
        assert_eq!(expand_target("mains/pasta.cook", "sauces/pesto").as_deref(), Some("sauces/pesto.cook"));
        assert_eq!(expand_target("pasta.cook", ""), None);
    }
}
