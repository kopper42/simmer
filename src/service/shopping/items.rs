//! The lines of a list: adding free text, changing a line, answering its question, removing it,
//! ticks and clearing the cart (`docs/SHOPPING_API.md`, "Items"; the design's sections 3.2,
//! 3.5 and 4.4).
//!
//! # Adding free text
//!
//! Each line is read by [`shopping::parse_free_text`]:
//!
//! * **An amount and a food** ("2 lemons") joins the open line of that food on the list (a new
//!   `hand` source; the line's revision goes up). When the food's line is ticked, the amount goes
//!   on a new line with `extra_of` naming the ticked one. When the food has only a removed line,
//!   that line comes back: a person added the food again, so its recipe sources count again and
//!   its earlier hand-added sources are dropped. Otherwise it makes a new line.
//! * **Text without an amount** ("paper towels") is a line of its own, kept as typed, unless an
//!   open line with the same text exists (then nothing is added and that line is answered).
//!   A removed line with the same text comes back instead of a new one.
//!
//! A new line's aisle is the food's learned aisle, else [`shopping::aisle_for`] (stored as
//! learned with source `rule`), else Other. When anything is added to the default list, the
//! staples marked running low that have no open or removed line there are put on it as lines of
//! their own ([`running_low`]); the mark clears when such a line is ticked.
//!
//! # Removing a line, clearing the cart
//!
//! Removing a line marks it removed (`removed_at`): its sources stay, so a rescale does not
//! bring it back. Clearing the cart deletes the ticked lines with their sources. After either,
//! a recipe on the list that has no open or ticked line left leaves the list
//! ([`prune_empty_recipes`], `recipes.rs`, "A recipe with no line left"); the answer names it
//! in `recipes_removed`.
//!
//! # Ticks
//!
//! A tick sets a state and never fails on a revision. Ticking stores who and when and the bought
//! snapshot ([`shopping::Bought::of`]); unticking clears them and joins the line with its extra
//! lines (their sources move to it, they are deleted). A tick request holds the list's row and
//! then each line's while it changes them, so ticks from several phones wait for each other and
//! none is lost.
//!
//! # Locks
//!
//! Every write that changes lines locks the list's row first and the lines after it
//! (`SELECT ... FOR UPDATE` on Postgres; a SQLite transaction holds the file), so two writes
//! never wait for each other in a circle.

use std::collections::{HashMap, HashSet};

use serde_json::{json, Value};
use uuid::Uuid;

use super::recipes::prune_empty_recipes;
use super::view::{self, Knowledge};
use super::*;
use crate::db::shopping::{AisleRow, FoodAisleRow, ItemRow, ListRecipeRow, SourceRow, StapleRow};
use crate::db::Conn;
use crate::shopping::{Answer, Bought, Confirm};

/// The aisle a new line of this food goes in, in the store whose aisles are `aisles`: the
/// learned aisle, else the rules' guess (stored as learned, source `rule`), else Other.
pub async fn aisle_for_new(conn: &mut Conn, aisles: &[AisleRow], food_key: &str) -> AppResult<Option<Uuid>> {
    let mut learned = q::food_aisles(conn, &[food_key.to_string()]).await?;
    aisle_for_new_with(conn, aisles, food_key, &mut learned).await
}

/// [`aisle_for_new`] with the learned aisles read already (`learned` holds every learned row of
/// the foods the write adds; a row the rules' guess stores is put in it too, so it stays what
/// the table holds).
async fn aisle_for_new_with(conn: &mut Conn, aisles: &[AisleRow], food_key: &str, learned: &mut HashMap<String, FoodAisleRow>) -> AppResult<Option<Uuid>> {
    if let Some(a) = learned.get(food_key).and_then(|l| view::aisle_named(aisles, &l.aisle_name)) {
        return Ok(Some(a.id));
    }
    if let Some(name) = shopping::aisle_for(food_key) {
        if let Some(a) = view::aisle_named(aisles, name) {
            if q::set_food_aisle(conn, food_key, &a.name, "rule").await? {
                learned.insert(food_key.to_string(), FoodAisleRow { food_key: food_key.to_string(), aisle_name: a.name.clone(), source: "rule".into() });
            }
            return Ok(Some(a.id));
        }
    }
    Ok(view::other_of(aisles).map(|a| a.id))
}

/// Recompute a line from its sources (read on `conn`) and store it with the given revision
/// bump. Returns the stored row. For one line; a write of many lines reads once with
/// [`Loaded`] and stores with [`Loaded::store`].
pub async fn store_line(conn: &mut Conn, item: ItemRow, bump: bool) -> AppResult<ItemRow> {
    let sources = q::sources_of_items(conn, &[item.id]).await?.remove(&item.id).unwrap_or_default();
    let recipes = q::list_recipes(conn, item.list_id).await?.into_iter().map(|r| (r.id, r)).collect();
    let know = Knowledge::load(conn, &[(item.name.clone(), item.food_key.clone())]).await?;
    store_line_with(conn, item, bump, &sources, &recipes, &know).await
}

/// [`store_line`] with the line's sources, its list's recipes and the knowledge of its food read
/// already: one statement.
pub async fn store_line_with(
    conn: &mut Conn,
    mut item: ItemRow,
    bump: bool,
    sources: &[SourceRow],
    recipes: &HashMap<Uuid, ListRecipeRow>,
    know: &Knowledge,
) -> AppResult<ItemRow> {
    let line = view::line_of(&item, sources, recipes, know);
    view::apply_line(&mut item, &line);
    if bump {
        item.revision += 1;
    }
    q::save_item(conn, &item).await?;
    Ok(item)
}

/// What a write of many lines of one list reads once instead of once per line: the list's
/// recipes, what is known about the foods, and the sources of the lines, kept as the write
/// changes them (every source the write inserts or deletes goes through here too), so they are
/// always what the tables hold. A food or a line not read yet is read when first asked for.
///
/// Nothing a write that uses it does changes the recipes of the list or what is known about a
/// food (the density cache, the accepted densities, the conversions); a write that does reads
/// a fresh one after.
pub(super) struct Loaded {
    pub recipes: HashMap<Uuid, ListRecipeRow>,
    pub know: Knowledge,
    /// The `density::name_key`s and food keys `know` was read for.
    names: HashSet<String>,
    keys: HashSet<String>,
    /// The sources of the lines read, each line's in order (`position, id`).
    pub sources: HashMap<Uuid, Vec<SourceRow>>,
}

impl Loaded {
    /// Read it for `items` of list `list_id` (their sources and foods) and for the foods
    /// `foods` (`(name, food key)`) the write will add: three to five statements.
    pub async fn load(conn: &mut Conn, list_id: Uuid, items: &[ItemRow], foods: &[(String, String)]) -> AppResult<Loaded> {
        let recipes = q::list_recipes(conn, list_id).await?.into_iter().map(|r| (r.id, r)).collect();
        let mut l = Loaded { recipes, know: Knowledge::default(), names: HashSet::new(), keys: HashSet::new(), sources: HashMap::new() };
        let ids: Vec<Uuid> = items.iter().map(|i| i.id).collect();
        l.sources_for(conn, &ids).await?;
        let mut all: Vec<(String, String)> = items.iter().map(|i| (i.name.clone(), i.food_key.clone())).collect();
        all.extend(foods.iter().cloned());
        l.know_foods(conn, &all).await?;
        Ok(l)
    }

    /// Make sure `know` covers these foods: reads only what it lacks, in one load.
    pub async fn know_foods(&mut self, conn: &mut Conn, foods: &[(String, String)]) -> AppResult<()> {
        let missing: Vec<(String, String)> = foods
            .iter()
            .filter(|(n, k)| {
                let nk = crate::density::name_key(n);
                (!nk.is_empty() && !self.names.contains(&nk)) || !self.keys.contains(k)
            })
            .cloned()
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        let more = Knowledge::load(conn, &missing).await?;
        self.know.extend(more);
        for (n, k) in missing {
            self.names.insert(crate::density::name_key(&n));
            self.keys.insert(k);
        }
        Ok(())
    }

    /// Make sure the sources of these lines are read: reads those not read yet, in one statement.
    pub async fn sources_for(&mut self, conn: &mut Conn, ids: &[Uuid]) -> AppResult<()> {
        let mut missing: Vec<Uuid> = ids.iter().copied().filter(|i| !self.sources.contains_key(i)).collect();
        missing.sort();
        missing.dedup();
        if !missing.is_empty() {
            self.sources.extend(q::sources_of_items(conn, &missing).await?);
        }
        Ok(())
    }

    /// The sources of a line read already (none when it has none).
    pub fn sources_of(&self, id: Uuid) -> &[SourceRow] {
        self.sources.get(&id).map(Vec::as_slice).unwrap_or(&[])
    }

    /// The position after a line's last source ([`q::next_source_position`] without a statement
    /// once its sources are read).
    pub async fn next_source_position(&mut self, conn: &mut Conn, id: Uuid) -> AppResult<i64> {
        self.sources_for(conn, &[id]).await?;
        Ok(self.sources_of(id).iter().map(|s| s.position).max().map(|p| p + 1).unwrap_or(0))
    }

    /// Insert a source, and keep it here.
    pub async fn insert_source(&mut self, conn: &mut Conn, s: SourceRow) -> AppResult<()> {
        self.sources_for(conn, &[s.item_id]).await?;
        q::insert_source(conn, &s).await?;
        let v = self.sources.entry(s.item_id).or_default();
        v.push(s);
        v.sort_by(|a, b| a.position.cmp(&b.position).then(a.id.cmp(&b.id)));
        Ok(())
    }

    /// Forget what is kept of these lines' sources (a statement changed them here unseen): they
    /// are read again when next asked for.
    pub fn forget(&mut self, ids: &[Uuid]) {
        for i in ids {
            self.sources.remove(i);
        }
    }

    /// [`store_line`] with what is read here (the line's sources and food read first when they
    /// are not): one statement when they are.
    pub async fn store(&mut self, conn: &mut Conn, item: ItemRow, bump: bool) -> AppResult<ItemRow> {
        self.sources_for(conn, &[item.id]).await?;
        self.know_foods(conn, &[(item.name.clone(), item.food_key.clone())]).await?;
        let sources = self.sources.get(&item.id).map(Vec::as_slice).unwrap_or(&[]);
        store_line_with(conn, item, bump, sources, &self.recipes, &self.know).await
    }

    /// Render these lines with what is read here (the missing sources and foods read first):
    /// two statements more when nothing is missing. Consumes it.
    pub async fn render(mut self, conn: &mut Conn, list: &ListRow, rows: &[ItemRow], hint: crate::features::UnitHint) -> AppResult<Vec<Item>> {
        let ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
        self.sources_for(conn, &ids).await?;
        let foods: Vec<(String, String)> = rows.iter().map(|r| (r.name.clone(), r.food_key.clone())).collect();
        self.know_foods(conn, &foods).await?;
        view::render_items_with(conn, list, rows, &self.sources, self.recipes, self.know, hint).await
    }
}

/// The lines `ids` read again (unlocked) in one statement, in the order of `ids`, as reading
/// them one by one would give them (an id that names no line is left out).
async fn rows_in_order(conn: &mut Conn, ids: &[Uuid]) -> AppResult<Vec<ItemRow>> {
    let by_id: HashMap<Uuid, ItemRow> = q::items_by_ids(conn, ids, false).await?.into_iter().map(|r| (r.id, r)).collect();
    Ok(ids.iter().filter_map(|id| by_id.get(id).cloned()).collect())
}

/// A hand-added source on `item`.
fn hand_source(item: Uuid, ft: &shopping::FreeText, position: i64) -> SourceRow {
    SourceRow {
        id: Uuid::new_v4(),
        item_id: item,
        kind: "hand".into(),
        list_recipe_id: None,
        base_min: ft.amount.as_ref().map(|a| a.min),
        base_max: ft.amount.as_ref().map(|a| a.max),
        unit: ft.amount.as_ref().map(|a| a.unit.clone()).filter(|u| !u.is_empty()),
        fixed: false,
        optional: false,
        note: ft.note.clone(),
        raw_text: Some(ft.text.clone()),
        name: ft.name.clone(),
        position,
    }
}

/// True when a line shows plain text equal to `text` (case ignored): no amount, and its name
/// or shown text is the text.
fn same_plain_text(item: &ItemRow, text: &str) -> bool {
    item.total_min.is_none() && (item.name.eq_ignore_ascii_case(text) || item.display_text.eq_ignore_ascii_case(text))
}

/// Make a new line of `ft` on the list with one hand source.
async fn new_line(conn: &mut Conn, list: &ListRow, aisles: &[AisleRow], ft: &shopping::FreeText, extra_of: Option<Uuid>, by: &str) -> AppResult<ItemRow> {
    let aisle = aisle_for_new(conn, aisles, &ft.food_key).await?;
    let pos = q::next_position(conn, list.id).await?;
    let mut item = ItemRow::new(list.id, &ft.food_key, &ft.name, aisle, pos, by);
    item.extra_of = extra_of;
    q::insert_item(conn, &item).await?;
    q::insert_source(conn, &hand_source(item.id, ft, 0)).await?;
    Ok(item)
}

/// What an add of free text reads once for all its lines: the lines of its foods on the list
/// (removed ones included, in their order, kept as the add changes them), their learned
/// aisles, the position of the next new line, and [`Loaded`].
struct AddState {
    items: Vec<ItemRow>,
    learned: HashMap<String, FoodAisleRow>,
    /// The position the next new line takes, once read ([`q::next_position`]).
    next_pos: Option<f64>,
    ld: Loaded,
}

impl AddState {
    /// Put the stored row in place of the one of its id (or after the others: a new line has
    /// the highest position, so it is last in the order).
    fn keep(&mut self, row: ItemRow) {
        match self.items.iter_mut().find(|i| i.id == row.id) {
            Some(i) => *i = row,
            None => self.items.push(row),
        }
    }

    /// [`new_line`] with what is read here, the line stored and kept. Its id.
    async fn new_line(&mut self, conn: &mut Conn, list: &ListRow, aisles: &[AisleRow], ft: &shopping::FreeText, extra_of: Option<Uuid>, by: &str) -> AppResult<Uuid> {
        let aisle = aisle_for_new_with(conn, aisles, &ft.food_key, &mut self.learned).await?;
        let pos = match self.next_pos {
            Some(p) => p,
            None => q::next_position(conn, list.id).await?,
        };
        // the next new line goes after this one, as `next_position` would read it
        self.next_pos = Some(pos.floor() + 1.0);
        let mut item = ItemRow::new(list.id, &ft.food_key, &ft.name, aisle, pos, by);
        item.extra_of = extra_of;
        q::insert_item(conn, &item).await?;
        self.ld.sources.insert(item.id, vec![]);
        self.ld.insert_source(conn, hand_source(item.id, ft, 0)).await?;
        let stored = self.ld.store(conn, item, false).await?;
        let id = stored.id;
        self.keep(stored);
        Ok(id)
    }
}

/// Put the staples marked running low on the default list (see the module documentation).
/// The ids of the lines made. Does nothing for another list.
pub async fn running_low(conn: &mut Conn, list: &ListRow, by: &str) -> AppResult<Vec<Uuid>> {
    if !list.is_default {
        return Ok(vec![]);
    }
    let low: Vec<q::StapleRow> = q::staples(conn).await?.into_iter().filter(|s| s.running_low && s.state == "staple").collect();
    if low.is_empty() {
        return Ok(vec![]);
    }
    let aisles = view::store_aisles(list, &q::aisles(conn).await?);
    let mut made = vec![];
    for s in low {
        let lines = q::items_of_food(conn, list.id, &s.food_key).await?;
        if lines.iter().any(|i| i.checked_at.is_none()) {
            continue; // an open line, or a removed one that nothing but a person brings back
        }
        let ft = shopping::FreeText { text: s.name.clone(), name: s.name.clone(), food_key: s.food_key.clone(), amount: None, note: None };
        let item = new_line(conn, list, &aisles, &ft, None, by).await?;
        let item = store_line(conn, item, false).await?;
        made.push(item.id);
    }
    Ok(made)
}

impl AppService {
    /// `POST /api/shopping/lists/{list}/items`: `{"added": [Item], "change"}`.
    pub async fn shopping_items_add(&self, list: &str, req: &ItemsAdd, key: Option<&str>) -> AppResult<Value> {
        self.shopping_ready().await?;
        let (idem, replay) = self.shopping_idem(key, "items_add", list, req).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        let mut lines: Vec<String> = vec![];
        if let Some(t) = &req.text {
            lines.extend(shopping::split_pasted(t));
        }
        for l in req.lines.iter().flatten() {
            lines.extend(shopping::split_pasted(l));
        }
        if lines.is_empty() {
            return Err(AppError::BadRequest("send the items as \"text\" (one per line) or \"lines\"".into()));
        }
        if lines.len() > MAX_LINES {
            return Err(AppError::BadRequest(format!("at most {MAX_LINES} lines at a time")));
        }
        for l in &lines {
            if l.chars().count() > MAX_TEXT_CHARS {
                return Err(AppError::BadRequest(format!("a line may have at most {MAX_TEXT_CHARS} characters")));
            }
        }
        let by = self.shopping_by();
        let mut tx = db::begin(&self.pool).await?;
        let list = self.shopping_list_row(&mut tx, list, true).await?;
        let aisles = view::store_aisles(&list, &q::aisles(&mut tx).await?);
        let parsed: Vec<shopping::FreeText> = lines.iter().map(|t| shopping::parse_free_text(t)).collect();
        // everything the lines need, read once: the lines of their foods, the learned aisles,
        // the recipes of the list, the sources of those lines and what is known of the foods
        let mut keys: Vec<String> = parsed.iter().map(|f| f.food_key.clone()).collect();
        keys.sort();
        keys.dedup();
        let items = q::items_of_foods(&mut tx, list.id, &keys).await?;
        let learned = q::food_aisles(&mut tx, &keys).await?;
        let foods: Vec<(String, String)> = parsed.iter().map(|f| (f.name.clone(), f.food_key.clone())).collect();
        let ld = Loaded::load(&mut tx, list.id, &items, &foods).await?;
        let mut st = AddState { items, learned, next_pos: None, ld };
        let mut touched: Vec<Uuid> = vec![];
        let mut answer: Vec<Uuid> = vec![];
        for ft in &parsed {
            // the lines of the food as they are now (this add's own changes included)
            let lines_of_food: Vec<ItemRow> = st.items.iter().filter(|i| i.food_key == ft.food_key).cloned().collect();
            let id = if ft.amount.is_some() {
                if let Some(open) = lines_of_food.iter().find(|i| i.is_open()) {
                    let pos = st.ld.next_source_position(&mut tx, open.id).await?;
                    st.ld.insert_source(&mut tx, hand_source(open.id, ft, pos)).await?;
                    let stored = st.ld.store(&mut tx, open.clone(), true).await?;
                    let id = stored.id;
                    st.keep(stored);
                    id
                } else if let Some(ticked) = lines_of_food.iter().find(|i| i.checked_at.is_some() && i.removed_at.is_none()) {
                    st.new_line(&mut tx, &list, &aisles, ft, Some(ticked.id), &by).await?
                } else if let Some(removed) = lines_of_food.iter().find(|i| i.removed_at.is_some()) {
                    self.revive(&mut tx, &mut st, removed, ft).await?
                } else {
                    st.new_line(&mut tx, &list, &aisles, ft, None, &by).await?
                }
            } else if let Some(same) = lines_of_food.iter().find(|i| i.is_open() && same_plain_text(i, &ft.text)) {
                same.id
            } else if let Some(removed) = lines_of_food.iter().find(|i| i.removed_at.is_some() && same_plain_text(i, &ft.text)) {
                self.revive(&mut tx, &mut st, removed, ft).await?
            } else {
                st.new_line(&mut tx, &list, &aisles, ft, None, &by).await?
            };
            if !answer.contains(&id) {
                answer.push(id);
            }
            if !touched.contains(&id) {
                touched.push(id);
            }
        }
        for id in running_low(&mut tx, &list, &by).await? {
            touched.push(id);
            answer.push(id);
        }
        q::bump_list(&mut tx, list.id).await?;
        let change = outbox(&mut tx, list.id, "items_added", &touched, &by).await?;
        // the lines as stored (times set by the database), in one statement
        let rows = rows_in_order(&mut tx, &answer).await?;
        let added = st.ld.render(&mut tx, &list, &rows, self.cfg.shopping.unit_hint).await?;
        self.shopping_finish(tx, &idem, json!({"added": added, "change": change})).await
    }

    /// Bring a removed line back with a new hand source (its earlier hand sources dropped).
    async fn revive(&self, conn: &mut Conn, st: &mut AddState, removed: &ItemRow, ft: &shopping::FreeText) -> AppResult<Uuid> {
        st.ld.sources_for(conn, &[removed.id]).await?;
        q::delete_sources_of_kind(conn, removed.id, "hand").await?;
        if let Some(v) = st.ld.sources.get_mut(&removed.id) {
            v.retain(|s| s.kind != "hand");
        }
        q::unremove_item(conn, removed.id).await?;
        let pos = st.ld.next_source_position(conn, removed.id).await?;
        st.ld.insert_source(conn, hand_source(removed.id, ft, pos)).await?;
        q::insert_history(conn, removed.id, removed.list_id, &self.shopping_by(), "local", "removed", Some("true"), Some("false")).await?;
        let mut row = removed.clone();
        row.removed_at = None;
        row.removed_by = None;
        if row.override_text.is_none() {
            row.name = ft.name.clone();
        }
        let stored = st.ld.store(conn, row, true).await?;
        let id = stored.id;
        st.keep(stored);
        Ok(id)
    }

    /// Read a line for a change with its list, both locked: the list first, as every write
    /// locks them, so two writes never wait for each other in a circle.
    async fn item_for_write(&self, conn: &mut Conn, item: &str) -> AppResult<(ItemRow, ListRow)> {
        let id = parse_id("item", item)?;
        let missing = || AppError::NotFound(format!("no item {item:?}"));
        let first = q::item_get(conn, id, false).await?.ok_or_else(missing)?;
        let list = q::list_get(conn, first.list_id, true).await?.ok_or_else(missing)?;
        let row = q::item_get(conn, id, true).await?.filter(|r| r.removed_at.is_none()).ok_or_else(missing)?;
        Ok((row, list))
    }

    /// One line rendered, read on `conn`.
    async fn one_item(&self, conn: &mut Conn, list: &ListRow, id: Uuid) -> AppResult<Item> {
        let row = q::item_get(conn, id, false).await?.ok_or_else(|| AppError::Internal("the line is not there".into()))?;
        Ok(view::render_items(conn, list, &[row], self.cfg.shopping.unit_hint).await?.remove(0))
    }

    /// `PATCH /api/shopping/items/{item}`: `{"item": Item, "change"}`.
    pub async fn shopping_item_update(&self, item: &str, req: &ItemUpdate, key: Option<&str>) -> AppResult<Value> {
        self.shopping_ready().await?;
        let (idem, replay) = self.shopping_idem(key, "item_update", item, req).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        let by = self.shopping_by();
        let mut tx = db::begin(&self.pool).await?;
        let (row, list) = self.item_for_write(&mut tx, item).await?;
        check_revision("item", row.id, row.revision, req.expected_revision)?;
        let mut new = row.clone();
        let mut history: Vec<(&str, Option<String>, Option<String>)> = vec![];
        if let Some(n) = &req.note {
            let n = n.split_whitespace().collect::<Vec<_>>().join(" ");
            if n.chars().count() > MAX_TEXT_CHARS {
                return Err(AppError::BadRequest(format!("a note may have at most {MAX_TEXT_CHARS} characters")));
            }
            new.note = Some(n).filter(|n| !n.is_empty());
            if new.note != row.note {
                history.push(("note", row.note.clone(), new.note.clone()));
            }
        }
        if let Some(a) = &req.aisle_id {
            let aid = Uuid::parse_str(a.trim()).map_err(|_| AppError::BadRequest(format!("no aisle {a:?}")))?;
            let aisle = q::aisles(&mut tx).await?.into_iter().find(|x| x.id == aid).ok_or_else(|| AppError::BadRequest(format!("no aisle {a:?}")))?;
            new.aisle_id = Some(aid);
            q::set_food_aisle(&mut tx, &row.food_key, &aisle.name, "user").await?;
            if new.aisle_id != row.aisle_id {
                history.push(("aisle", row.aisle_id.map(|u| u.to_string()), Some(aid.to_string())));
            }
        }
        if req.reset_override == Some(true) {
            if req.name.is_some() || req.amount.is_some() {
                return Err(AppError::BadRequest("send reset_override without name or amount".into()));
            }
            let first = q::sources_of_items(&mut tx, &[row.id]).await?.remove(&row.id).unwrap_or_default().into_iter().next();
            new.override_text = None;
            if let Some(f) = first.filter(|f| !f.name.trim().is_empty()) {
                new.name = f.name;
            }
            history.push(("override_text", row.override_text.clone(), None));
        } else if req.name.is_some() || req.amount.is_some() {
            let name = match &req.name {
                Some(n) => clean_text("a name", n, MAX_NAME_CHARS)?,
                None => row.name.clone(),
            };
            let amount = match &req.amount {
                Some(a) => {
                    let a = a.split_whitespace().collect::<Vec<_>>().join(" ");
                    if a.chars().count() > MAX_TEXT_CHARS {
                        return Err(AppError::BadRequest(format!("an amount may have at most {MAX_TEXT_CHARS} characters")));
                    }
                    a
                }
                None => current_amount(&mut tx, &row).await?,
            };
            new.name = name;
            new.override_text = Some(if amount.is_empty() { new.name.clone() } else { format!("{amount} {}", new.name) });
            if new.override_text != row.override_text {
                history.push(("override_text", row.override_text.clone(), new.override_text.clone()));
            }
        }
        if new.name != row.name {
            history.push(("name", Some(row.name.clone()), Some(new.name.clone())));
        }
        let new = store_line(&mut tx, new, true).await?;
        for (field, old, newv) in &history {
            q::insert_history(&mut tx, row.id, row.list_id, &by, "local", field, old.as_deref(), newv.as_deref()).await?;
        }
        let change = outbox(&mut tx, list.id, "item_changed", &[row.id], &by).await?;
        let out = self.one_item(&mut tx, &list, new.id).await?;
        self.shopping_finish(tx, &idem, json!({"item": out, "change": change})).await
    }

    /// `POST /api/shopping/items/{item}/answer`: `{"item": Item, "change"}`.
    pub async fn shopping_item_answer(&self, item: &str, req: &ItemAnswer, key: Option<&str>) -> AppResult<Value> {
        self.shopping_ready().await?;
        let (idem, replay) = self.shopping_idem(key, "item_answer", item, req).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        let answer = match req.use_.trim() {
            "suggestion" => Answer::Suggestion,
            "apart" => Answer::Apart,
            "text" => Answer::Text { text: clean_text("the text", req.text.as_deref().unwrap_or(""), MAX_TEXT_CHARS)? },
            other => return Err(AppError::BadRequest(format!("\"use\" must be suggestion, apart or text, not {other:?}"))),
        };
        let by = self.shopping_by();
        let mut tx = db::begin(&self.pool).await?;
        let (row, list) = self.item_for_write(&mut tx, item).await?;
        check_revision("item", row.id, row.revision, req.expected_revision)?;
        let sources = q::sources_of_items(&mut tx, &[row.id]).await?.remove(&row.id).unwrap_or_default();
        let recipes = q::list_recipes(&mut tx, list.id).await?.into_iter().map(|r| (r.id, r)).collect();
        let know = Knowledge::load(&mut tx, &[(row.name.clone(), row.food_key.clone())]).await?;
        let fk = know.of(&row.name, &row.food_key);
        let engine = view::engine_sources(&sources, &recipes);
        let question = shopping::combine(&engine, &fk).question;
        match (&answer, &question) {
            (Answer::Text { .. }, _) => {}
            (_, None) => return Err(AppError::BadRequest("this line has no question to answer".into())),
            (Answer::Suggestion, Some(qn)) if qn.suggestion.is_none() => return Err(AppError::BadRequest("this line has no suggestion to take".into())),
            _ => {}
        }
        let done = shopping::apply_answer(&engine, &fk, &answer);
        for c in &done.confirms {
            match c {
                Confirm::Density { food_key } => q::confirm_density(&mut tx, food_key, &by).await?,
                Confirm::Conversion(conv) => {
                    let row = q::ConversionRow { food_key: conv.food_key.clone(), from_unit: conv.from_unit.clone(), to_unit: conv.to_unit.clone(), factor: conv.factor, source: "user".into() };
                    q::upsert_conversion(&mut tx, &row).await?;
                }
            }
        }
        let mut new = row.clone();
        if let Some(t) = &done.override_text {
            new.override_text = Some(t.clone());
            q::insert_history(&mut tx, row.id, row.list_id, &by, "local", "override_text", row.override_text.as_deref(), Some(t)).await?;
        }
        q::set_kept_apart(&mut tx, row.id, done.keep_apart).await?;
        q::insert_history(&mut tx, row.id, row.list_id, &by, "local", "answer", None, Some(req.use_.trim())).await?;
        let new = store_line(&mut tx, new, true).await?;
        let change = outbox(&mut tx, list.id, "item_changed", &[row.id], &by).await?;
        let out = self.one_item(&mut tx, &list, new.id).await?;
        self.shopping_finish(tx, &idem, json!({"item": out, "change": change})).await
    }

    /// `DELETE /api/shopping/items/{item}`: `{"removed": id, "recipes_removed", "change"}`. A
    /// line removed already answers the same without a new change (and no recipe). When the
    /// line was the last live line of a recipe on the list, the recipe goes with it
    /// ([`prune_empty_recipes`]); `recipes_removed` names it.
    pub async fn shopping_item_remove(&self, item: &str, key: Option<&str>) -> AppResult<Value> {
        self.shopping_ready().await?;
        let (idem, replay) = self.shopping_idem(key, "item_remove", item, &Value::Null).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        let by = self.shopping_by();
        let id = parse_id("item", item)?;
        let mut tx = db::begin(&self.pool).await?;
        let missing = || AppError::NotFound(format!("no item {item:?}"));
        let first = q::item_get(&mut tx, id, false).await?.ok_or_else(missing)?;
        q::list_get(&mut tx, first.list_id, true).await?.ok_or_else(missing)?;
        let row = q::item_get(&mut tx, id, true).await?.ok_or_else(missing)?;
        if row.removed_at.is_some() {
            let change = q::outbox_latest_on(&mut tx, row.list_id).await?;
            return self.shopping_finish(tx, &idem, json!({"removed": id.to_string(), "recipes_removed": [], "change": change})).await;
        }
        q::remove_item(&mut tx, id, &by).await?;
        q::insert_history(&mut tx, id, row.list_id, &by, "local", "removed", Some("false"), Some("true")).await?;
        let pruned = prune_empty_recipes(&mut tx, row.list_id).await?;
        q::bump_list(&mut tx, row.list_id).await?;
        let change = outbox(&mut tx, row.list_id, "item_removed", &[id], &by).await?;
        let recipes: Vec<String> = pruned.recipes.iter().map(Uuid::to_string).collect();
        self.shopping_finish(tx, &idem, json!({"removed": id.to_string(), "recipes_removed": recipes, "change": change})).await
    }

    /// `POST /api/shopping/lists/{list}/check`: `{"applied": [Item], "ambiguous", "not_found",
    /// "change"}`. No revision; the list's revision does not go up.
    pub async fn shopping_check(&self, list: &str, req: &CheckRequest, key: Option<&str>) -> AppResult<Value> {
        self.shopping_ready().await?;
        let (idem, replay) = self.shopping_idem(key, "check", list, req).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        let mut wanted: Vec<(String, bool)> = req.items.iter().flatten().map(|c| (c.id.clone(), c.checked)).collect();
        let names: Vec<String> = req.names.iter().flatten().map(|n| n.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|n| !n.is_empty()).collect();
        if !names.is_empty() && req.checked.is_none() {
            return Err(AppError::BadRequest("names need \"checked\": true or false".into()));
        }
        if wanted.is_empty() && names.is_empty() {
            return Err(AppError::BadRequest("send \"items\" [{id, checked}] or \"names\" with \"checked\"".into()));
        }
        if wanted.len() + names.len() > MAX_LINES {
            return Err(AppError::BadRequest(format!("at most {MAX_LINES} lines at a time")));
        }
        let by = self.shopping_by();
        let mut tx = db::begin(&self.pool).await?;
        // the list's row first (as every write), then each line's
        let list = self.shopping_list_row(&mut tx, list, true).await?;
        let mut not_found: Vec<String> = vec![];
        let mut ambiguous: Vec<Value> = vec![];
        if !names.is_empty() {
            let state = req.checked.unwrap_or(true);
            let lines = q::items_of_list(&mut tx, list.id, false).await?;
            for n in &names {
                let key = shopping::parse_free_text(n).food_key;
                let matches = |i: &&ItemRow| i.food_key == key || i.display_text.eq_ignore_ascii_case(n) || i.name.eq_ignore_ascii_case(n);
                // the lines a tick would change; else those already in that state
                let mut found: Vec<&ItemRow> = lines.iter().filter(|i| i.checked_at.is_some() != state).filter(matches).collect();
                if found.is_empty() {
                    found = lines.iter().filter(|i| i.checked_at.is_some() == state).filter(matches).collect();
                }
                match found.len() {
                    0 => not_found.push(n.clone()),
                    1 => wanted.push((found[0].id.to_string(), state)),
                    _ => ambiguous.push(json!({"name": n, "candidates": found.iter().map(|i| json!({"id": i.id.to_string(), "display_text": i.display_text})).collect::<Vec<_>>()})),
                }
            }
        }
        // every line named, locked, in one statement (the list's row is held already, so the
        // order the lines are locked in cannot make two writes wait for each other); then their
        // sources, the list's recipes and what is known of their foods, once
        let ids: Vec<Uuid> = wanted.iter().filter_map(|(t, _)| Uuid::parse_str(t.trim()).ok()).collect::<HashSet<_>>().into_iter().collect();
        let mut current: HashMap<Uuid, ItemRow> = q::items_by_ids(&mut tx, &ids, true).await?.into_iter().filter(|r| r.list_id == list.id).map(|r| (r.id, r)).collect();
        let rows: Vec<ItemRow> = current.values().filter(|r| r.removed_at.is_none()).cloned().collect();
        let mut ld = Loaded::load(&mut tx, list.id, &rows, &[]).await?;
        let mut staples: Option<Vec<StapleRow>> = None;
        let mut applied: Vec<Uuid> = vec![];
        let mut changed: Vec<Uuid> = vec![];
        for (id_text, state) in &wanted {
            let Ok(id) = Uuid::parse_str(id_text.trim()) else {
                not_found.push(id_text.clone());
                continue;
            };
            // the line as it is now: an earlier entry of this request may have ticked it, or
            // deleted it (an extra line joined into the line it was extra for)
            let Some(row) = current.get(&id).filter(|r| r.removed_at.is_none()).cloned() else {
                not_found.push(id_text.clone());
                continue;
            };
            if row.checked_at.is_some() != *state {
                if *state {
                    self.tick_line(&mut tx, &row, &by, &mut ld, &mut staples, &mut current).await?;
                } else {
                    self.untick_line(&mut tx, &row, &mut ld, &mut current).await?;
                }
                changed.push(id);
            }
            if !applied.contains(&id) {
                applied.push(id);
            }
        }
        let change = if changed.is_empty() {
            q::outbox_latest_on(&mut tx, list.id).await?
        } else {
            q::touch_list(&mut tx, list.id).await?;
            outbox(&mut tx, list.id, "checked", &changed, &by).await?
        };
        // the lines as stored (tick times set by the database), in one statement
        let rows = rows_in_order(&mut tx, &applied).await?;
        let applied = ld.render(&mut tx, &list, &rows, self.cfg.shopping.unit_hint).await?;
        self.shopping_finish(tx, &idem, json!({"applied": applied, "ambiguous": ambiguous, "not_found": not_found, "change": change})).await
    }

    /// Tick a line: who, when, what it said; a staple running low is no longer. The staples are
    /// read on the first tick of the request and kept as the ticks change them; `current`
    /// gets the line's new state.
    async fn tick_line(
        &self,
        conn: &mut Conn,
        row: &ItemRow,
        by: &str,
        ld: &mut Loaded,
        staples: &mut Option<Vec<StapleRow>>,
        current: &mut HashMap<Uuid, ItemRow>,
    ) -> AppResult<()> {
        ld.sources_for(conn, &[row.id]).await?;
        ld.know_foods(conn, &[(row.name.clone(), row.food_key.clone())]).await?;
        let line = view::line_of(row, ld.sources_of(row.id), &ld.recipes, &ld.know);
        let bought = Bought::of(&line);
        let a = bought.amount.as_ref();
        q::tick(conn, row.id, by, &bought.text, a.map(|a| a.min), a.map(|a| a.max), a.map(|a| a.unit.as_str())).await?;
        if staples.is_none() {
            *staples = Some(q::staples(conn).await?);
        }
        for s in staples.iter_mut().flatten().filter(|s| s.running_low && s.state == "staple") {
            let st = shopping::Staple { food_key: s.food_key.clone(), name: s.name.clone(), synonyms: s.synonyms.clone() };
            if st.covers(&row.food_key) {
                q::clear_running_low(conn, &s.food_key).await?;
                s.running_low = false;
            }
        }
        if let Some(r) = current.get_mut(&row.id) {
            r.checked_at = Some(chrono::Utc::now());
            r.checked_by = Some(by.to_string());
            r.bought_text = Some(bought.text.clone());
            r.bought_min = a.map(|a| a.min);
            r.bought_max = a.map(|a| a.max);
            r.bought_unit = a.map(|a| a.unit.clone());
        }
        Ok(())
    }

    /// Untick a line and join its extra lines into it. The extra sources a rescale made
    /// (`recipes.rs`, "Ticked lines") are dropped first: the line's own sources hold that demand.
    /// `current` gets the line's new state and loses the lines deleted.
    async fn untick_line(&self, conn: &mut Conn, row: &ItemRow, ld: &mut Loaded, current: &mut HashMap<Uuid, ItemRow>) -> AppResult<()> {
        q::untick(conn, row.id).await?;
        let extras = q::extra_items(conn, row.id).await?;
        if extras.is_empty() {
            if let Some(r) = current.get_mut(&row.id) {
                r.checked_at = None;
                r.checked_by = None;
                r.bought_text = None;
                r.bought_min = None;
                r.bought_max = None;
                r.bought_unit = None;
            }
            return Ok(());
        }
        let mut fresh = q::item_get(conn, row.id, false).await?.unwrap_or_else(|| row.clone());
        // the extra a rescale put there is part of the line's own sources again: drop it
        // before the sources move, or it would count twice
        let ids: Vec<Uuid> = extras.iter().map(|e| e.id).collect();
        q::delete_extra_sources(conn, &ids).await?;
        for e in &extras {
            q::move_sources(conn, e.id, row.id).await?;
        }
        q::delete_items(conn, &ids).await?;
        // the sources moved: read them again
        ld.forget(&ids);
        ld.forget(&[row.id]);
        fresh.checked_at = None;
        let stored = ld.store(conn, fresh, true).await?;
        // as `delete_items` did: the extras are gone, and a line extra for one of them is not
        for id in &ids {
            current.remove(id);
        }
        for r in current.values_mut() {
            if r.extra_of.is_some_and(|o| ids.contains(&o)) {
                r.extra_of = None;
            }
        }
        current.insert(stored.id, stored);
        Ok(())
    }

    /// `POST /api/shopping/lists/{list}/clear-checked`: `{"removed": n, "recipes_removed",
    /// "change"}`. The ticked lines are deleted with their sources, then the recipes left with
    /// no live line ([`prune_empty_recipes`]); `recipes_removed` names them.
    pub async fn shopping_clear_checked(&self, list: &str, key: Option<&str>) -> AppResult<Value> {
        self.shopping_ready().await?;
        let (idem, replay) = self.shopping_idem(key, "clear_checked", list, &Value::Null).await?;
        if let Some(r) = replay {
            return Ok(r);
        }
        let by = self.shopping_by();
        let mut tx = db::begin(&self.pool).await?;
        let list = self.shopping_list_row(&mut tx, list, true).await?;
        let ids = q::delete_checked(&mut tx, list.id).await?;
        let mut recipes: Vec<String> = vec![];
        let change = if ids.is_empty() {
            q::outbox_latest_on(&mut tx, list.id).await?
        } else {
            recipes = prune_empty_recipes(&mut tx, list.id).await?.recipes.iter().map(Uuid::to_string).collect();
            q::bump_list(&mut tx, list.id).await?;
            outbox(&mut tx, list.id, "cleared", &ids, &by).await?
        };
        self.shopping_finish(tx, &idem, json!({"removed": ids.len(), "recipes_removed": recipes, "change": change})).await
    }
}

/// The amount part a line shows: of its override when it has one that ends with its name,
/// else what its sources add up to.
async fn current_amount(conn: &mut Conn, row: &ItemRow) -> AppResult<String> {
    if let Some(o) = row.override_text.as_deref() {
        let cut = o.len().checked_sub(row.name.len()).filter(|c| o.is_char_boundary(*c));
        if let Some(c) = cut.filter(|c| o[*c..].eq_ignore_ascii_case(&row.name)) {
            return Ok(o[..c].trim().to_string());
        }
    }
    let sources = q::sources_of_items(conn, &[row.id]).await?.remove(&row.id).unwrap_or_default();
    let recipes: HashMap<Uuid, q::ListRecipeRow> = q::list_recipes(conn, row.list_id).await?.into_iter().map(|r| (r.id, r)).collect();
    let know = Knowledge::load(conn, &[(row.name.clone(), row.food_key.clone())]).await?;
    Ok(view::line_of(row, &sources, &recipes, &know).amount_text())
}
