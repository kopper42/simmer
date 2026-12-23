//! From stored rows to what the rules and the pages see: what is known about a food, the
//! engine's sources of a line, the computed columns a write stores, and the `Item`, `ListSummary`
//! and `ListDetail` objects.

use std::collections::{HashMap, HashSet};

use uuid::Uuid;

use super::models::*;
use crate::db::shopping::{self as q, AisleRow, ItemRow, ListRecipeRow, ListRow, ListStats, SourceRow};
use crate::db::Conn;
use crate::density::{self, Verdict};
use crate::error::AppResult;
use crate::features::UnitHint;
use crate::shopping::{self, Amount, Bought, Conversion, ConversionSource, FoodKnowledge, HintSetting, LineAmount, Source};

/// What is known about the foods of some lines: the density cache by name, the accepted
/// densities and the conversions by food key.
#[derive(Debug, Default, Clone)]
pub struct Knowledge {
    /// `density::name_key(name)` → (verdict, the cache row's source `ai` or `admin`).
    cache: HashMap<String, (Verdict, String)>,
    confirmed: HashSet<String>,
    conversions: HashMap<String, Vec<Conversion>>,
}

impl Knowledge {
    /// Load what is known about these foods, `(name, food key)`. Everything is read on `conn`
    /// (the density cache too, though it is not shopping state), so a transaction sees its own
    /// writes and no second connection is taken from the pool while `conn` is held.
    pub async fn load(conn: &mut Conn, foods: &[(String, String)]) -> AppResult<Knowledge> {
        let mut names: Vec<String> = foods.iter().map(|(n, _)| density::name_key(n)).filter(|k| !k.is_empty()).collect();
        names.sort();
        names.dedup();
        let mut keys: Vec<String> = foods.iter().map(|(_, k)| k.clone()).collect();
        keys.sort();
        keys.dedup();
        let cache = crate::db::densities::get_many_on(conn, &names).await?.into_iter().filter_map(|r| r.verdict().map(|v| (r.name_key.clone(), (v, r.source.clone())))).collect();
        let confirmed = q::density_confirmed(conn, &keys).await?;
        let conversions = q::conversions(conn, &keys)
            .await?
            .into_iter()
            .map(|(k, rows)| {
                let convs = rows
                    .into_iter()
                    .map(|r| Conversion {
                        food_key: r.food_key,
                        from_unit: r.from_unit,
                        to_unit: r.to_unit,
                        factor: r.factor,
                        source: if r.source == "user" { ConversionSource::User } else { ConversionSource::Ai },
                    })
                    .collect();
                (k, convs)
            })
            .collect();
        Ok(Knowledge { cache, confirmed, conversions })
    }

    /// Take in what another load knew (foods loaded later in the same write). Both were read
    /// on the same connection, so an entry of `other` is never older than one of `self`.
    pub fn extend(&mut self, other: Knowledge) {
        self.cache.extend(other.cache);
        self.confirmed.extend(other.confirmed);
        self.conversions.extend(other.conversions);
    }

    /// Add conversions that are not stored (proposed by the AI model in a preview): the rules
    /// treat them as stored AI conversions, offered as suggestions only.
    pub fn add_conversions(&mut self, food_key: &str, convs: Vec<Conversion>) {
        let v = self.conversions.entry(food_key.to_string()).or_default();
        for c in convs {
            if !v.iter().any(|x| x.from_unit == c.from_unit && x.to_unit == c.to_unit) {
                v.push(c);
            }
        }
    }

    /// What the rules get for a line: the density by the line's name, the rest by its food key.
    pub fn of(&self, name: &str, food_key: &str) -> FoodKnowledge {
        let cached = self.cache.get(&density::name_key(name));
        let known = density::resolve(name, cached.map(|(v, _)| v));
        FoodKnowledge::new(food_key, &known, cached.map(|(_, s)| s.as_str()), self.confirmed.contains(food_key), self.conversions.get(food_key).cloned().unwrap_or_default())
    }
}

/// The engine's sources of a line: each row's unscaled amount and the scale factor of its
/// recipe on the list (1 when it has none).
pub fn engine_sources(rows: &[SourceRow], recipes: &HashMap<Uuid, ListRecipeRow>) -> Vec<Source> {
    rows.iter()
        .map(|r| {
            let base = r.base_min.map(|min| Amount::range(min, r.base_max.unwrap_or(min), r.unit.as_deref().unwrap_or("")));
            let factor = r.list_recipe_id.and_then(|id| recipes.get(&id)).map(|lr| lr.scale_factor).unwrap_or(1.0);
            let mut s = match r.kind.as_str() {
                "recipe" | "plan" => Source::recipe(base, r.fixed, factor, r.note.clone()),
                _ => Source::hand(base, r.note.clone(), r.raw_text.as_deref().unwrap_or(&r.name)),
            };
            if s.raw_text.is_none() {
                s.raw_text = r.raw_text.clone();
            }
            s
        })
        .collect()
}

/// The line a line's sources make.
pub fn line_of(item: &ItemRow, rows: &[SourceRow], recipes: &HashMap<Uuid, ListRecipeRow>, know: &Knowledge) -> LineAmount {
    shopping::combine(&engine_sources(rows, recipes), &know.of(&item.name, &item.food_key))
}

/// Store the computed columns of a line in its row: `display_text` (the override when set),
/// the total and its flags.
pub fn apply_line(item: &mut ItemRow, line: &LineAmount) {
    item.display_text = match item.override_text.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => t.to_string(),
        None => line.display_text(&item.name),
    };
    match &line.total {
        Some(g) => {
            item.total_min = Some(g.amount.min);
            item.total_max = Some(g.amount.max);
            item.total_unit = Some(g.amount.unit.clone());
            item.estimate = g.estimate;
        }
        None => {
            item.total_min = None;
            item.total_max = None;
            item.total_unit = None;
            item.estimate = false;
        }
    }
    item.to_taste = line.to_taste;
}

/// What a ticked line said, as the rules compare it.
pub fn bought_of(item: &ItemRow) -> Bought {
    Bought {
        amount: item.bought_min.map(|min| Amount::range(min, item.bought_max.unwrap_or(min), item.bought_unit.as_deref().unwrap_or(""))),
        text: item.bought_text.clone().unwrap_or_default(),
    }
}

pub fn hint_setting(h: UnitHint) -> HintSetting {
    match h {
        UnitHint::Off => HintSetting::Off,
        UnitHint::Metric => HintSetting::Metric,
        UnitHint::Us => HintSetting::Us,
    }
}

/// The aisles a list is sorted by: those of its store, else of the first store.
pub fn store_aisles(list: &ListRow, all: &[AisleRow]) -> Vec<AisleRow> {
    let store = list.store_id.or_else(|| all.first().map(|a| a.store_id));
    all.iter().filter(|a| Some(a.store_id) == store).cloned().collect()
}

/// The Other aisle of a store's aisles.
pub fn other_of(aisles: &[AisleRow]) -> Option<&AisleRow> {
    aisles.iter().find(|a| a.name == shopping::DEFAULT_AISLES[shopping::DEFAULT_AISLES.len() - 1]).or_else(|| aisles.last())
}

/// An aisle of the store by name (case ignored).
pub fn aisle_named<'a>(aisles: &'a [AisleRow], name: &str) -> Option<&'a AisleRow> {
    aisles.iter().find(|a| a.name.eq_ignore_ascii_case(name.trim()))
}

/// Everything needed to show the lines of one list.
pub struct Render {
    pub list: ListRow,
    pub aisles: Vec<AisleRow>,
    all_aisles: HashMap<Uuid, AisleRow>,
    pub recipes: HashMap<Uuid, ListRecipeRow>,
    pub know: Knowledge,
    kept_apart: HashSet<Uuid>,
    hint: HintSetting,
}

impl Render {
    /// Load it for these lines of `list` (sources in `sources`).
    pub async fn load(conn: &mut Conn, list: &ListRow, items: &[ItemRow], hint: UnitHint) -> AppResult<Render> {
        let all = q::aisles(conn).await?;
        let aisles = store_aisles(list, &all);
        let recipes = q::list_recipes(conn, list.id).await?.into_iter().map(|r| (r.id, r)).collect();
        let foods: Vec<(String, String)> = items.iter().map(|i| (i.name.clone(), i.food_key.clone())).collect();
        let know = Knowledge::load(conn, &foods).await?;
        let ids: Vec<Uuid> = items.iter().map(|i| i.id).collect();
        let kept_apart = q::kept_apart(conn, &ids).await?;
        Ok(Render { list: list.clone(), aisles, all_aisles: all.into_iter().map(|a| (a.id, a)).collect(), recipes, know, kept_apart, hint: hint_setting(hint) })
    }

    /// [`Render::load`] with the list's recipes and the knowledge of `items` read already (a
    /// write that read them once for all its lines): only the aisles and the "keep apart" marks
    /// are read.
    pub async fn load_with(conn: &mut Conn, list: &ListRow, items: &[ItemRow], recipes: HashMap<Uuid, ListRecipeRow>, know: Knowledge, hint: UnitHint) -> AppResult<Render> {
        let all = q::aisles(conn).await?;
        let aisles = store_aisles(list, &all);
        let ids: Vec<Uuid> = items.iter().map(|i| i.id).collect();
        let kept_apart = q::kept_apart(conn, &ids).await?;
        Ok(Render { list: list.clone(), aisles, all_aisles: all.into_iter().map(|a| (a.id, a)).collect(), recipes, know, kept_apart, hint: hint_setting(hint) })
    }

    /// The aisle a line is shown in, in the list's store: its own, the one of the same name when
    /// it is in another store, else Other.
    pub fn aisle_of(&self, item: &ItemRow) -> Option<&AisleRow> {
        let own = item.aisle_id.and_then(|id| self.all_aisles.get(&id));
        match own {
            Some(a) if self.aisles.iter().any(|x| x.id == a.id) => Some(a),
            Some(a) => aisle_named(&self.aisles, &a.name).or_else(|| other_of(&self.aisles)),
            None => other_of(&self.aisles),
        }
    }

    pub fn line(&self, item: &ItemRow, rows: &[SourceRow]) -> LineAmount {
        line_of(item, rows, &self.recipes, &self.know)
    }

    /// One line as the API shows it.
    pub fn item(&self, item: &ItemRow, rows: &[SourceRow]) -> Item {
        let know = self.know.of(&item.name, &item.food_key);
        let line = shopping::combine(&engine_sources(rows, &self.recipes), &know);
        let computed = line.display_text(&item.name);
        let override_text = item.override_text.clone().filter(|t| !t.trim().is_empty());
        let checked = item.checked_at.is_some();
        let question = match &line.question {
            Some(qn) if override_text.is_none() && !checked && !self.kept_apart.contains(&item.id) => Some(QuestionOut {
                id: item.id.to_string(),
                amounts: qn.amounts.iter().map(|g| g.text()).collect(),
                suggestion: qn.suggestion.as_ref().map(|s| SuggestionOut { text: format!("{} {}", s.text, item.name.trim()) }),
            }),
            _ => None,
        };
        let apart = line.apart.first().and_then(|r| serde_json::to_value(r).ok()).and_then(|v| v.as_str().map(str::to_string));
        let bought_note = if checked { shopping::ticked_state(&bought_of(item), &line, &know).message() } else { None };
        let aisle = self.aisle_of(item);
        let sources = rows
            .iter()
            .zip(engine_sources(rows, &self.recipes))
            .map(|(r, s)| {
                let lr = r.list_recipe_id.and_then(|id| self.recipes.get(&id));
                SourceOut {
                    id: r.id.to_string(),
                    kind: r.kind.clone(),
                    list_recipe_id: r.list_recipe_id.map(|u| u.to_string()),
                    recipe_title: lr.map(|l| l.recipe_title.clone()),
                    amount_text: s.share().map(|a| a.text(false)).unwrap_or_default(),
                    name: r.name.clone(),
                    note: r.note.clone(),
                    raw_text: r.raw_text.clone(),
                    fixed: r.fixed,
                }
            })
            .collect();
        Item {
            id: item.id.to_string(),
            list_id: item.list_id.to_string(),
            food_key: item.food_key.clone(),
            name: item.name.clone(),
            amount_text: line.amount_text(),
            display_text: override_text.clone().unwrap_or_else(|| computed.clone()),
            total: line.total.as_ref().map(|g| Total { min: g.amount.min, max: g.amount.max, unit: g.amount.unit.clone(), estimate: g.estimate }),
            to_taste: line.to_taste,
            apart,
            question,
            calculated_text: override_text.as_ref().map(|_| computed),
            override_text,
            note: item.note.clone(),
            aisle_id: aisle.map(|a| a.id.to_string()),
            aisle: aisle.map(|a| a.name.clone()),
            checked,
            checked_at: item.checked_at,
            checked_by: item.checked_by.clone(),
            bought_text: if checked { item.bought_text.clone().filter(|t| !t.is_empty()) } else { None },
            bought_note,
            extra_of: item.extra_of.map(|u| u.to_string()),
            changed_remote: item.changed_remote,
            unit_hint: line.total.as_ref().and_then(|g| shopping::unit_hint(&g.amount, self.hint)),
            added_by: item.added_by.clone(),
            added_at: item.added_at,
            revision: item.revision,
            sources,
        }
    }
}

/// A list as the API shows it.
pub fn summary(list: &ListRow, stats: ListStats) -> ListSummary {
    ListSummary {
        id: list.id.to_string(),
        name: list.name.clone(),
        is_default: list.is_default,
        archived: list.archived_at.is_some(),
        store_id: list.store_id.map(|u| u.to_string()),
        revision: list.revision,
        change: stats.change,
        counts: Counts { open: stats.open, checked: stats.checked },
        created_at: list.created_at,
        updated_at: list.updated_at,
        destination: None,
    }
}

/// The summary of one list, read on `conn`, with its destination.
pub async fn summary_of(conn: &mut Conn, list: &ListRow) -> AppResult<ListSummary> {
    let stats = q::list_stats(conn, &[list.id]).await?.remove(&list.id).unwrap_or_default();
    let mut s = summary(list, stats);
    s.destination = super::destination::summaries(conn, &[list.id]).await?.remove(&list.id);
    Ok(s)
}

/// Render these lines of a list (their sources are read on `conn`).
pub async fn render_items(conn: &mut Conn, list: &ListRow, items: &[ItemRow], hint: UnitHint) -> AppResult<Vec<Item>> {
    let r = Render::load(conn, list, items, hint).await?;
    let ids: Vec<Uuid> = items.iter().map(|i| i.id).collect();
    let sources = q::sources_of_items(conn, &ids).await?;
    Ok(items.iter().map(|i| r.item(i, sources.get(&i.id).map(Vec::as_slice).unwrap_or(&[]))).collect())
}

/// [`render_items`] with the sources, the list's recipes and the knowledge of `items` read
/// already (see [`Render::load_with`]): two statements whatever the number of lines. Every line
/// of `items` must have its sources in `sources` (a line missing there shows none) and its food
/// in `know`.
pub async fn render_items_with(
    conn: &mut Conn,
    list: &ListRow,
    items: &[ItemRow],
    sources: &HashMap<Uuid, Vec<SourceRow>>,
    recipes: HashMap<Uuid, ListRecipeRow>,
    know: Knowledge,
    hint: UnitHint,
) -> AppResult<Vec<Item>> {
    let r = Render::load_with(conn, list, items, recipes, know, hint).await?;
    Ok(items.iter().map(|i| r.item(i, sources.get(&i.id).map(Vec::as_slice).unwrap_or(&[]))).collect())
}

/// The whole list: about seven statements whatever its size.
pub async fn detail(conn: &mut Conn, list: &ListRow, hint: UnitHint) -> AppResult<ListDetail> {
    let items = q::items_of_list(conn, list.id, false).await?;
    let r = Render::load(conn, list, &items, hint).await?;
    let sources = q::sources_of_list(conn, list.id).await?;
    let out_items: Vec<Item> = items.iter().map(|i| r.item(i, sources.get(&i.id).map(Vec::as_slice).unwrap_or(&[]))).collect();
    // recipes, in the order added, with the lines they feed and whether the recipe is still there
    let mut recipes: Vec<&ListRecipeRow> = r.recipes.values().collect();
    recipes.sort_by(|a, b| a.added_at.cmp(&b.added_at).then(a.id.cmp(&b.id)));
    let ids: Vec<String> = recipes.iter().map(|lr| lr.recipe_id.clone()).collect();
    let index = q::recipe_revisions(conn, &ids).await?;
    let open: HashSet<Uuid> = items.iter().map(|i| i.id).collect();
    let mut feeds: HashMap<Uuid, Vec<String>> = HashMap::new();
    for i in &items {
        for s in sources.get(&i.id).into_iter().flatten() {
            if let Some(lr) = s.list_recipe_id {
                let v = feeds.entry(lr).or_default();
                if open.contains(&i.id) && !v.contains(&i.id.to_string()) {
                    v.push(i.id.to_string());
                }
            }
        }
    }
    let out_recipes = recipes
        .iter()
        .map(|lr| {
            let found = index.get(&lr.recipe_id);
            ListRecipeOut {
                id: lr.id.to_string(),
                recipe_id: lr.recipe_id.clone(),
                recipe_title: lr.recipe_title.clone(),
                recipe_exists: found.is_some(),
                recipe_changed: found.is_some_and(|(_, sha)| *sha != lr.recipe_revision),
                servings: lr.servings,
                base_servings: lr.base_servings,
                scale_factor: lr.scale_factor,
                parent_id: lr.parent_id.map(|u| u.to_string()),
                plan_entry_id: lr.plan_entry_id.clone(),
                plan_day: lr.plan_day.map(|d| d.format("%Y-%m-%d").to_string()),
                item_ids: feeds.remove(&lr.id).unwrap_or_default(),
                added_by: lr.added_by.clone(),
                added_at: lr.added_at,
            }
        })
        .collect();
    let lr_ids: Vec<Uuid> = recipes.iter().map(|lr| lr.id).collect();
    let skipped = q::skipped_staples(conn, &lr_ids).await?;
    let skipped_staples = recipes
        .iter()
        .flat_map(|lr| {
            skipped.get(&lr.id).into_iter().flatten().map(move |s| SkippedStapleOut {
                food_key: s.food_key.clone(),
                name: s.name.clone(),
                amount_text: s.amount_text.clone(),
                list_recipe_id: lr.id.to_string(),
            })
        })
        .collect();
    Ok(ListDetail {
        list: summary_of(conn, list).await?,
        aisles: r.aisles.iter().map(|a| AisleOut { id: a.id.to_string(), name: a.name.clone(), position: a.position }).collect(),
        items: out_items,
        recipes: out_recipes,
        skipped_staples,
    })
}
