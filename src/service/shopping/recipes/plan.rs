//! Building a shopping list from the meal plan (`docs/MEAL_PLAN.md`, section 5; the web API is
//! `docs/SHOPPING_API.md`, "From the meal plan"). The preview and the commit of an add take
//! `plan: {from, to, restore, shelf}` in place of `recipes`; both compute the same net change,
//! the preview in memory, the commit in its transaction.
//!
//! # Which recipe on the list belongs to which entry
//!
//! A recipe on the list is *managed* when it is a top-level entry with a `plan_entry_id`. One
//! with a `plan_entry_id` and no `plan_day` was built from the shelf (section 14.5: no column of
//! its own). An Update works on two sets: *wanted*, the recipe entries of the range (not
//! removed, by day, position, the time they were added and id), and with `shelf` after them
//! the entries of the shelf (by position, the time they were added and id); *present*, the
//! managed recipes whose entry is wanted (whatever their `plan_day`), the managed recipes whose
//! `plan_day` is in the range, and with `shelf` the managed recipes without a `plan_day`.
//! Matching is by entry first; the stored day (or its absence) only finds what has left what is
//! built. So a recipe built from the shelf is never touched by a build without `shelf`, unless
//! its entry has moved onto a day of the range (then it is kept and gets that day); and a
//! recipe of a day whose entry went to the shelf is kept (its `plan_day` cleared) by a build
//! with `shelf`, and treated as moved out by one without.
//!
//! # What an Update does
//!
//! Per wanted entry, in order:
//!
//! * ticked (cooked, `done_at`; docs/MEAL_PLAN.md section 14.5): never added and never rescaled.
//!   On the list: `keep`, `why: "cooked"`, lines and amounts untouched (only a person takes it
//!   off); not on the list: `skipped`, `why: "cooked"`. A ticked entry that was removed from the
//!   plan or moved out of what is built is treated as an unticked one (below). Ticked entries
//!   do not count towards [`MAX_PLAN_RECIPES`]; the shelf's entries do;
//! * on the list, its factor (`scale_factor` of the entry) equal to `plan_factor`: `keep`; the
//!   stored day follows the entry's day;
//! * on the list, its factor changed: `rescale`. The recipe on the list changes by the
//!   difference, `list factor + (entry factor - plan_factor)`, so a raise or a "Change
//!   servings" made on the list survives; kept between 0.05 and 20;
//! * not on the list, declined by this list (`shopping_list_plan_declined`) and not in
//!   `restore`: `declined`, `why` the reason stored (`removed` or `emptied`);
//! * not on the list, its recipe no longer in the collection: `skipped`, `why: "deleted"`;
//! * its factor outside 0.05 to 20, or not a finite number (only an entry stored by an import
//!   before these were checked can have one): `skipped`, `why: "bad_factor"`, whether or not it
//!   is on the list; nothing of it is added, rescaled or removed, and the preview shows it, so
//!   no absurd amount reaches the list or a linked Home Assistant or CalDAV list. Changing the
//!   entry's servings or factor on the plan fixes it;
//! * else `add`: a new recipe on the list (`if_present: again`, nothing expanded), with
//!   `plan_entry_id`, `plan_day` (none for a shelf entry) and `plan_factor`; a declined entry
//!   in `restore` loses its declined row.
//!
//! Per present recipe whose entry is not wanted (its `plan_day` is in the range, or it has none
//! and the shelf is built), the days' first, then the shelf's:
//!
//! * the entry was moved out of the range and a line of the recipe (or of its sub-recipes) is
//!   ticked: `keep`, `why: "partly_bought"`; lines untouched, `plan_day` follows the entry;
//! * the entry was moved out of the range, nothing ticked: `remove`, `why: "moved"`;
//! * the entry was removed from the plan or is gone: `remove`, `why: "not_planned"`.
//!
//! A removed recipe is taken off as "Remove recipe" takes it off (section 4.4 of the design: a
//! ticked line stays bought). Recipes that did not come from the plan, lines added by hand and
//! plan recipes of other ranges are never touched.
//!
//! # One net change, settled once
//!
//! The sources of the recipes that leave go, the factors of the recipes that are rescaled
//! change, the sources of the recipes that arrive are added, and only then is every touched line
//! settled, once: a line that loses one recipe and gains another stays the same line. One
//! transaction, one list revision, one outbox row `plan_applied`. An Update that changes
//! nothing writes nothing (no revision, no outbox row, no idempotency record) and answers the
//! list as it is.
//!
//! # The preview and its token
//!
//! The preview is the preview of an add of the recipes that arrive (`recipes`, `questions`,
//! `skipped_staples`, `learned`), computed on the list as it is after the removals and rescales,
//! plus `plan`: every entry with its `action`, and `removes`, the lines that the removals and
//! rescales change (go, shrink or grow) and no arriving line joins. The token covers what the
//! token of an add covers, plus the request's `plan` (`shelf` included), the wanted entries (id,
//! revision, day or none, recipe, factor, ticked or not), the present recipes (id, `plan_day`, `plan_factor`, factor, whether a line
//! is ticked), the declined entries, whether each wanted recipe is in the collection, and every
//! line the removals and rescales touch (id, revision, removed or not).

use chrono::NaiveDate;

use super::*;
use crate::db::meal_plan::{self as mp, day_text, EntryRow};

/// Most days one build from the plan covers.
pub const MAX_PLAN_DAYS: i64 = 31;
/// Most recipe entries one build from the plan counts.
pub const MAX_PLAN_RECIPES: usize = 60;

/// The checked `plan` of a request.
pub(super) struct Range {
    from: NaiveDate,
    to: NaiveDate,
    restore: HashSet<String>,
    /// Also the shelf (the entries without a day).
    shelf: bool,
}

fn too_many(reason: &str, what: &str, n: i64, limit: i64, message: String) -> AppError {
    let mut details = Map::new();
    details.insert("reason".into(), json!(reason));
    details.insert(what.into(), json!(n));
    details.insert("limit".into(), json!(limit));
    AppError::BadRequestWith { message, details: Box::new(details) }
}

/// The range of a request's `plan`, or `None` when it has none.
pub(super) fn plan_range(req: &AddRequest) -> AppResult<Option<Range>> {
    let Some(p) = &req.plan else { return Ok(None) };
    if !req.recipes.is_empty() {
        return Err(bad("send `plan` or `recipes`, not both"));
    }
    let from = crate::service::meal_plan::parse_day("plan.from", &p.from)?;
    let to = crate::service::meal_plan::parse_day("plan.to", &p.to)?;
    if to < from {
        return Err(bad("`plan.to` is before `plan.from`"));
    }
    let days = (to - from).num_days() + 1;
    if days > MAX_PLAN_DAYS {
        return Err(too_many("too_many_days", "days", days, MAX_PLAN_DAYS, format!("a shopping list is built from at most {MAX_PLAN_DAYS} days of the plan; this range has {days}")));
    }
    if p.restore.len() > MAX_IDS {
        return Err(bad(format!("at most {MAX_IDS} ids in `plan.restore`")));
    }
    Ok(Some(Range { from, to, restore: p.restore.iter().map(|s| s.trim().to_string()).collect(), shelf: p.shelf }))
}

/// What is read for a build before the list: the wanted entries and their recipes.
pub(super) struct PlanInput {
    /// The recipe entries of the range, in order, then those of the shelf when it is built.
    wanted: Vec<EntryRow>,
    /// Per wanted entry whose recipe is in the collection: the recipe, as an entry of an add
    /// (its `index` is set when it is added).
    recipes: HashMap<Uuid, Entry>,
}

impl PlanInput {
    /// Every recipe read, for what the list state loads about their foods.
    fn all_entries(&self) -> Vec<Entry> {
        self.wanted.iter().filter_map(|e| self.recipes.get(&e.id).cloned()).collect()
    }
}

/// The list as a build sees it: the list state, the entries of present recipes that are not
/// wanted, the declined entries and the collection's revisions of the recipes on the list.
struct PlanCtx {
    state: ListState,
    others: HashMap<Uuid, EntryRow>,
    declined: HashMap<String, String>,
    index: HashMap<String, (String, String)>,
}

/// The net change of an Update.
#[derive(Default)]
struct Net {
    rows: Vec<PreviewPlanEntry>,
    /// Managed recipes that leave the list (top-level ids).
    removes: Vec<Uuid>,
    /// `(list recipe, new factor on the list, the plan's factor)`.
    rescales: Vec<(Uuid, f64, f64)>,
    /// `plan_day` and `plan_factor` to store on recipes that stay (kept or rescaled); a day of
    /// `None` is an entry that went to the shelf.
    marks: Vec<(Uuid, Option<NaiveDate>, f64)>,
    /// The entries that arrive, in order.
    adds: Vec<EntryRow>,
    /// Declined entries that are added again (their rows go).
    restored: Vec<String>,
}

impl Net {
    fn is_empty(&self) -> bool {
        self.removes.is_empty() && self.rescales.is_empty() && self.marks.is_empty() && self.adds.is_empty() && self.restored.is_empty()
    }
}

/// A build computed: the plan of the add (its preview with `plan` and the whole digest), the
/// net change, and the entries of the add.
struct Built {
    plan: Plan,
    net: Net,
    entries: Vec<Entry>,
}

/// Does a live line (open or ticked) of this entry or its sub-recipes stand ticked?
fn has_ticked(state: &ListState, id: Uuid) -> bool {
    let family = family_of(&state.recipe_rows(), id);
    state.items.iter().any(|i| {
        i.checked_at.is_some() && i.removed_at.is_none() && state.sources.get(&i.id).is_some_and(|v| v.iter().any(|s| s.list_recipe_id.is_some_and(|r| family.contains(&r))))
    })
}

/// The managed recipes of the list: top-level with a `plan_entry_id`, in the order added.
fn managed(state: &ListState) -> Vec<ListRecipeRow> {
    state.recipe_rows().into_iter().filter(|r| r.parent_id.is_none() && r.plan_entry_id.is_some()).collect()
}

fn same_factor(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1.0)
}

/// The net change of an Update (see the module documentation). Pure.
fn net_change(ctx: &PlanCtx, input: &PlanInput, range: &Range) -> Net {
    let state = &ctx.state;
    let mut net = Net::default();
    let managed = managed(state);
    let by_entry: HashMap<&str, &ListRecipeRow> = managed.iter().map(|r| (r.plan_entry_id.as_deref().unwrap_or(""), r)).collect();
    let by_hand: HashSet<&str> = state.recipes.values().filter(|r| r.parent_id.is_none() && r.plan_entry_id.is_none()).map(|r| r.recipe_id.as_str()).collect();
    let wanted_ids: HashSet<String> = input.wanted.iter().map(|e| e.id.to_string()).collect();
    for e in &input.wanted {
        let key = e.id.to_string();
        let read = input.recipes.get(&e.id);
        if e.done_at.is_some() {
            // cooked: kept as it is when on the list, never added
            let lr = by_entry.get(key.as_str());
            if let Some(lr) = lr.filter(|lr| lr.plan_day != e.day) {
                net.marks.push((lr.id, e.day, lr.plan_factor.unwrap_or(lr.scale_factor)));
            }
            net.rows.push(PreviewPlanEntry {
                entry: key.clone(),
                day: e.day.map(day_text),
                recipe: e.recipe_id.clone(),
                title: lr.map(|lr| lr.recipe_title.clone()).or_else(|| read.map(|r| r.read.title.clone())).unwrap_or_else(|| e.recipe_title.clone()),
                servings: e.servings.filter(|s| s.is_finite()),
                factor: if e.scale_factor.is_finite() { e.scale_factor } else { 0.0 },
                action: if lr.is_some() { "keep".into() } else { "skipped".into() },
                why: Some("cooked".into()),
                index: None,
                list_recipe_id: lr.map(|lr| lr.id.to_string()),
                recipe_deleted: lr.map_or(read.is_none(), |lr| !ctx.index.contains_key(&lr.recipe_id)),
                recipe_changed: lr.is_some_and(|lr| ctx.index.get(&lr.recipe_id).is_some_and(|(_, sha)| *sha != lr.recipe_revision)),
                also_by_hand: by_hand.contains(e.recipe_id.as_str()),
            });
            continue;
        }
        if !crate::scale::factor_in_range(e.scale_factor) {
            net.rows.push(PreviewPlanEntry {
                entry: key.clone(),
                day: e.day.map(day_text),
                recipe: e.recipe_id.clone(),
                title: read.map(|r| r.read.title.clone()).unwrap_or_else(|| e.recipe_title.clone()),
                servings: e.servings.filter(|s| s.is_finite()),
                // a number JSON can carry (NaN and infinity cannot)
                factor: if e.scale_factor.is_finite() { e.scale_factor } else { 0.0 },
                action: "skipped".into(),
                why: Some("bad_factor".into()),
                index: None,
                list_recipe_id: by_entry.get(key.as_str()).map(|lr| lr.id.to_string()),
                recipe_deleted: read.is_none(),
                recipe_changed: false,
                also_by_hand: by_hand.contains(e.recipe_id.as_str()),
            });
            continue;
        }
        let mut row = PreviewPlanEntry {
            entry: key.clone(),
            day: e.day.map(day_text),
            recipe: e.recipe_id.clone(),
            title: read.map(|r| r.read.title.clone()).unwrap_or_else(|| e.recipe_title.clone()),
            servings: e.servings,
            factor: e.scale_factor,
            action: String::new(),
            why: None,
            index: None,
            list_recipe_id: None,
            recipe_deleted: read.is_none(),
            recipe_changed: false,
            also_by_hand: by_hand.contains(e.recipe_id.as_str()),
        };
        if let Some(lr) = by_entry.get(key.as_str()) {
            row.list_recipe_id = Some(lr.id.to_string());
            row.title = lr.recipe_title.clone();
            let found = ctx.index.get(&lr.recipe_id);
            row.recipe_deleted = found.is_none();
            row.recipe_changed = found.is_some_and(|(_, sha)| *sha != lr.recipe_revision);
            let last = lr.plan_factor.unwrap_or(lr.scale_factor);
            if same_factor(e.scale_factor, last) {
                row.action = "keep".into();
                if lr.plan_day != e.day || lr.plan_factor.is_none_or(|f| !same_factor(f, e.scale_factor)) {
                    net.marks.push((lr.id, e.day, e.scale_factor));
                }
            } else {
                let f = (lr.scale_factor + (e.scale_factor - last)).clamp(crate::scale::MIN_FACTOR, crate::scale::MAX_FACTOR);
                row.action = "rescale".into();
                net.rescales.push((lr.id, f, e.scale_factor));
                net.marks.push((lr.id, e.day, e.scale_factor));
            }
        } else if let Some(why) = ctx.declined.get(&key).filter(|_| !range.restore.contains(&key)) {
            row.action = "declined".into();
            row.why = Some(why.clone());
        } else if read.is_none() {
            row.action = "skipped".into();
            row.why = Some("deleted".into());
        } else {
            row.action = "add".into();
            row.index = Some(net.adds.len());
            net.adds.push(e.clone());
            if ctx.declined.contains_key(&key) {
                net.restored.push(key.clone());
            }
        }
        net.rows.push(row);
    }
    // the recipes whose entry left the range (or the shelf, when it is built): the days' first
    let built = |d: Option<NaiveDate>| match d {
        Some(d) => d >= range.from && d <= range.to,
        None => range.shelf,
    };
    let mut left: Vec<&ListRecipeRow> = managed.iter().filter(|r| !wanted_ids.contains(r.plan_entry_id.as_deref().unwrap_or("")) && built(r.plan_day)).collect();
    left.sort_by(|a, b| a.plan_day.is_none().cmp(&b.plan_day.is_none()).then(a.plan_day.cmp(&b.plan_day)).then(a.added_at.cmp(&b.added_at)).then(a.id.cmp(&b.id)));
    for lr in left {
        let entry = lr.plan_entry_id.clone().unwrap_or_default();
        let other = Uuid::parse_str(&entry).ok().and_then(|id| ctx.others.get(&id)).filter(|o| o.removed_at.is_none() && o.kind == "recipe");
        let found = ctx.index.get(&lr.recipe_id);
        let mut row = PreviewPlanEntry {
            entry,
            day: other.and_then(|o| o.day).map(day_text),
            recipe: lr.recipe_id.clone(),
            title: lr.recipe_title.clone(),
            servings: lr.servings,
            factor: lr.scale_factor,
            action: "remove".into(),
            why: None,
            index: None,
            list_recipe_id: Some(lr.id.to_string()),
            recipe_deleted: found.is_none(),
            recipe_changed: found.is_some_and(|(_, sha)| *sha != lr.recipe_revision),
            also_by_hand: false,
        };
        match other {
            Some(o) if has_ticked(state, lr.id) => {
                row.action = "keep".into();
                row.why = Some("partly_bought".into());
                net.marks.push((lr.id, o.day, lr.plan_factor.unwrap_or(lr.scale_factor)));
            }
            Some(_) => {
                row.why = Some("moved".into());
                net.removes.push(lr.id);
            }
            None => {
                row.why = Some("not_planned".into());
                net.removes.push(lr.id);
            }
        }
        net.rows.push(row);
    }
    net
}

/// Compute a build: the net change, the add of the arriving recipes on the list as it is after
/// the removals and rescales, and the digest of everything.
fn build(ctx: &PlanCtx, input: &PlanInput, range: &Range, req: &AddRequest, learned: &Learned) -> Built {
    let net = net_change(ctx, input, range);
    let mut after = ctx.state.clone();
    let mut touched: Vec<Uuid> = vec![];
    for id in &net.removes {
        touched.extend(after.take_sources(*id).0);
    }
    for (id, f, _) in &net.rescales {
        touched.extend(after.change_factor(*id, *f));
    }
    let entries: Vec<Entry> = net
        .adds
        .iter()
        .enumerate()
        .filter_map(|(k, e)| {
            input.recipes.get(&e.id).cloned().map(|mut x| {
                x.index = k;
                x
            })
        })
        .collect();
    let mut p = plan(&after, &entries, req, learned);
    // the lines an arriving line joins show the whole change there
    let joined: HashSet<String> = p.preview.recipes.iter().flat_map(|r| r.lines.iter()).filter(|l| l.selected && l.effect == "merge").filter_map(|l| l.item_id.clone()).collect();
    let removes: Vec<PreviewRemove> = after
        .settled(&touched)
        .into_iter()
        .filter(|s| !joined.contains(&s.item.to_string()))
        .map(|s| PreviewRemove { item: s.item.to_string(), name: s.name, before: s.before, after: s.after })
        .collect();
    // the digest: the add's, and what the plan part was computed from
    let state = &ctx.state;
    let mut lines: Vec<Value> = touched
        .iter()
        .filter_map(|id| state.item(*id))
        .map(|i| json!([i.id.to_string(), i.revision, i.removed_at.is_some()]))
        .collect();
    lines.sort_by_key(|v| v.to_string());
    lines.dedup();
    let mut present: Vec<Value> = managed(state)
        .iter()
        .filter(|r| net.rows.iter().any(|x| x.list_recipe_id.as_deref() == Some(r.id.to_string().as_str())))
        .map(|r| json!([r.id.to_string(), r.plan_day.map(day_text), r.plan_factor, r.scale_factor, has_ticked(state, r.id)]))
        .collect();
    present.sort_by_key(|v| v.to_string());
    let declined: std::collections::BTreeMap<&String, &String> = ctx.declined.iter().collect();
    let wanted: Vec<Value> = input
        .wanted
        .iter()
        .map(|e| json!([e.id.to_string(), e.revision, e.day.map(day_text), e.recipe_id, e.scale_factor, e.done_at.is_some(), input.recipes.get(&e.id).map(|x| x.read.revision.clone())]))
        .collect();
    let digest_input = json!({
        "add": p.digest,
        "plan": req.plan,
        "wanted": wanted,
        "present": present,
        "declined": declined,
        "lines": lines,
    });
    p.digest = hex::encode(Sha256::digest(digest_input.to_string().as_bytes()));
    p.preview.plan = Some(PreviewPlan { from: day_text(range.from), to: day_text(range.to), entries: net.rows.clone(), removes });
    Built { plan: p, net, entries }
}

impl AppService {
    /// Read the wanted entries of a range and their recipes (outside any transaction: the
    /// recipes are read from the index).
    async fn plan_input(&self, range: &Range) -> AppResult<PlanInput> {
        let wanted = {
            let mut c = db::acquire(&self.pool).await?;
            wanted_entries(&mut c, range).await?
        };
        let mut recipes = HashMap::new();
        let mut cache: HashMap<String, Option<(ReadRecipe, HashMap<usize, RefInfo>)>> = HashMap::new();
        for e in &wanted {
            if !crate::scale::factor_in_range(e.scale_factor) {
                // skipped by the build with `why: "bad_factor"` (net_change): not read
                continue;
            }
            if !cache.contains_key(&e.recipe_id) {
                let got = match read_recipe(&self.pool, &e.recipe_id).await {
                    Ok(r) => {
                        let refs = self.refs_unexpanded(&r).await;
                        Some((r, refs))
                    }
                    Err(AppError::NotFound(_)) => None,
                    Err(err) => return Err(err),
                };
                cache.insert(e.recipe_id.clone(), got);
            }
            if let Some(Some((read, refs))) = cache.get(&e.recipe_id) {
                let f = e.scale_factor;
                recipes.insert(
                    e.id,
                    Entry { index: 0, parent: None, read: read.clone(), servings: read.servings.map(|b| b * f), factor: f, needs_servings: false, again: true, refs: refs.clone() },
                );
            }
        }
        Ok(PlanInput { wanted, recipes })
    }

    /// The list as a build sees it, read on `conn`.
    async fn plan_ctx(&self, conn: &mut Conn, row: ListRow, input: &PlanInput, skip: Option<bool>) -> AppResult<PlanCtx> {
        let state = ListState::load(conn, row, &input.all_entries(), skip).await?;
        let wanted: HashSet<Uuid> = input.wanted.iter().map(|e| e.id).collect();
        let managed = managed(&state);
        let other_ids: Vec<Uuid> = managed.iter().filter_map(|r| r.plan_entry_id.as_deref().and_then(|s| Uuid::parse_str(s).ok())).filter(|id| !wanted.contains(id)).collect();
        let others = mp::entries_by_ids(conn, &other_ids).await?;
        let declined = q::plan_declined(conn, state.list.id).await?;
        let ids: Vec<String> = managed.iter().map(|r| r.recipe_id.clone()).collect();
        let index = q::recipe_revisions(conn, &ids).await?;
        Ok(PlanCtx { state, others, declined, index })
    }

    /// `POST .../preview` with `plan`. `ask` lets the preview ask the AI model (not for the
    /// fresh preview of a 409, which reuses the request's `learned`).
    pub(super) async fn plan_preview(&self, list: &str, req: &AddRequest, range: &Range, ask: bool) -> AppResult<Preview> {
        let input = self.plan_input(range).await?;
        let (built, ctx) = {
            let mut c = db::acquire(&self.pool).await?;
            let row = self.shopping_list_row(&mut c, list, false).await?;
            let ctx = self.plan_ctx(&mut c, row, &input, req.skip_staples).await?;
            let learned = if ask { Learned::default() } else { req.learned.clone().unwrap_or_default() };
            let first = build(&ctx, &input, range, req, &learned);
            let learned = suggest::validate(&first.plan.asks, &ctx.state.aisles, &learned);
            (if ask || first.plan.asks.is_empty() { first } else { build(&ctx, &input, range, req, &learned) }, ctx)
        };
        let p = if ask && !built.plan.asks.is_empty() {
            let got = self.shopping_suggest(&built.plan.asks, &ctx.state.aisles).await;
            let mut b = build(&ctx, &input, range, req, &got.learned);
            b.plan.preview.suggesting = got.suggesting;
            b.plan
        } else {
            built.plan
        };
        Ok(self.sealed(p).0)
    }

    /// The 409 `preview_expired` of a build, with a fresh preview.
    async fn plan_expired(&self, list: &str, req: &AddRequest, range: &Range, expired: bool) -> AppError {
        let fresh = match self.plan_preview(list, req, range, false).await {
            Ok(p) => p,
            Err(e) => return e,
        };
        let mut details = Map::new();
        details.insert("reason".into(), json!(if expired { "expired" } else { "changed" }));
        details.insert("preview".into(), serde_json::to_value(fresh).unwrap_or(Value::Null));
        let message = if expired {
            "the preview is older than 15 minutes; check the fresh preview and commit again".to_string()
        } else {
            "the plan, the list, a recipe or the staples changed since the preview; check the fresh preview and commit again".to_string()
        };
        AppError::PreviewExpired { message, details: Box::new(details) }
    }

    /// `POST .../recipes` with `plan`: commit the net change of the preview (see the module
    /// documentation). `{"detail", "added", "raised": [], "removed", "rescaled", "skipped",
    /// "change"}`.
    pub(super) async fn plan_commit(&self, list: &str, req: &AddRequest, range: &Range, idem: &super::super::Idem, token: (i64, String), answers: &[(String, Answer)]) -> AppResult<Value> {
        let (expires, mac) = token;
        let input = self.plan_input(range).await?;
        let by = self.shopping_by();
        let mut tx = db::begin(&self.pool).await?;
        let row = self.shopping_list_row(&mut tx, list, true).await?;
        // the plan as the transaction reads it must be the plan the recipes were read for
        let now = wanted_entries(&mut tx, range).await?;
        let key = |v: &[EntryRow]| v.iter().map(|e| (e.id, e.revision)).collect::<Vec<_>>();
        if key(&now) != key(&input.wanted) {
            drop(tx);
            return Err(self.plan_expired(list, req, range, false).await);
        }
        let ctx = self.plan_ctx(&mut tx, row.clone(), &input, req.skip_staples).await?;
        let first = build(&ctx, &input, range, req, &Learned::default());
        let learned = suggest::validate(&first.plan.asks, &ctx.state.aisles, req.learned.as_ref().unwrap_or(&Learned::default()));
        let b = if first.plan.asks.is_empty() { first } else { build(&ctx, &input, range, req, &learned) };
        let expired = expires < Utc::now().timestamp();
        if expired || !crate::auth::ct_eq(token_mac(&self.preview_key(), expires, &b.plan.digest).as_bytes(), mac.as_bytes()) {
            drop(tx);
            return Err(self.plan_expired(list, req, range, expired).await);
        }
        let p = &b.plan;
        let known: HashSet<&str> = p.lines.iter().map(|l| l.id.as_str()).collect();
        for id in req.exclude.iter().chain(req.include.iter()) {
            if !known.contains(id.trim()) {
                return Err(bad(format!("{id:?} is not a line of the preview")));
            }
        }
        for (k, _) in answers {
            if !p.questions.contains_key(k) {
                return Err(bad(format!("{k:?} is not a question of the preview")));
            }
        }
        if b.net.is_empty() {
            // nothing changes: no revision, no outbox row
            let change = q::outbox_latest_on(&mut tx, row.id).await?;
            let detail = self.detail_now(&mut tx, row.id).await?;
            drop(tx);
            return Ok(json!({"detail": detail, "added": [], "raised": [], "removed": [], "rescaled": [], "skipped": [], "change": change}));
        }
        let exclude: HashSet<&str> = req.exclude.iter().map(|s| s.trim()).collect();
        let include: HashSet<&str> = req.include.iter().map(|s| s.trim()).collect();

        // 1. the sources of the recipes that leave
        let mut touched: Vec<Uuid> = vec![];
        let mut removed: Vec<String> = vec![];
        for id in &b.net.removes {
            let (t, family) = take_sources(&mut tx, row.id, *id).await?;
            touched.extend(t);
            removed.extend(family.iter().map(Uuid::to_string));
        }
        // 2. the factors of the recipes that are rescaled
        let mut rescaled: Vec<String> = vec![];
        for (id, f, _) in &b.net.rescales {
            if let Some(lr) = ctx.state.recipes.get(id) {
                touched.extend(change_factor(&mut tx, row.id, lr, *f).await?);
                rescaled.push(id.to_string());
            }
        }
        for (id, day, f) in &b.net.marks {
            q::set_plan_mark(&mut tx, *id, *day, Some(*f)).await?;
        }
        // 3. the sources of the recipes that arrive
        let mut ids: HashMap<usize, Uuid> = HashMap::new();
        let mut added: Vec<String> = vec![];
        let at = Utc::now();
        for (k, e) in b.net.adds.iter().enumerate() {
            let Some(x) = b.entries.iter().find(|x| x.index == k) else { continue };
            let id = Uuid::new_v4();
            let lr = ListRecipeRow {
                id,
                list_id: row.id,
                recipe_id: x.read.id.clone(),
                recipe_title: x.read.title.clone(),
                recipe_revision: x.read.revision.clone(),
                servings: x.servings,
                base_servings: x.read.servings,
                scale_factor: x.factor,
                parent_id: None,
                plan_entry_id: Some(e.id.to_string()),
                plan_day: e.day,
                plan_factor: Some(e.scale_factor),
                added_by: by.clone(),
                added_at: at + chrono::Duration::microseconds(k as i64),
            };
            q::insert_list_recipe_at(&mut tx, &lr).await?;
            ids.insert(k, id);
            added.push(id.to_string());
        }
        for c in &learned.conversions {
            q::upsert_conversion(&mut tx, &q::ConversionRow { food_key: c.food_key.clone(), from_unit: c.from_unit.clone(), to_unit: c.to_unit.clone(), factor: c.factor, source: "ai".into() }).await?;
        }
        let chosen = |l: &PLine| (l.selected && !exclude.contains(l.id.as_str())) || include.contains(l.id.as_str());
        let wlines: Vec<WLine> = p
            .lines
            .iter()
            .filter(|l| chosen(l) && ids.contains_key(&l.entry))
            .map(|l| WLine { list_recipe_id: ids[&l.entry], line: l, bring_back: include.contains(l.id.as_str()) })
            .collect();
        let ai: HashMap<String, String> = learned.aisles.iter().map(|a| (a.food_key.clone(), a.aisle.clone())).collect();
        let w = self.write_lines(&mut tx, &row, &wlines, &ai, &by).await?;
        touched.extend(w.touched.iter().copied());
        // 4. every touched line, once
        let mut changed = self.settle(&mut tx, &row, &touched, &w.created, &by).await?;
        for (qid, a) in answers {
            if let Some(item) = p.questions.get(qid).and_then(|food| w.by_food.get(food)) {
                self.answer_line(&mut tx, *item, a, &by).await?;
            }
        }
        for (k, id) in &ids {
            let skipped: Vec<SkippedStaple> = p
                .lines
                .iter()
                .filter(|l| l.entry == *k && l.staple && ctx.state.skip && !chosen(l))
                .map(|l| SkippedStaple { food_key: l.food_key.clone(), name: l.name.clone(), amount_text: l.amount_text(b.entries.iter().find(|x| x.index == *k).map(|x| x.factor).unwrap_or(1.0)) })
                .collect();
            q::set_skipped_staples(&mut tx, *id, &skipped).await?;
        }
        if !ids.is_empty() {
            changed.extend(running_low(&mut tx, &row, &by).await?);
        }
        q::undecline_plan_entries(&mut tx, row.id, &b.net.restored).await?;
        q::bump_list(&mut tx, row.id).await?;
        let mut seen = HashSet::new();
        changed.retain(|id| seen.insert(*id));
        let change = outbox(&mut tx, row.id, "plan_applied", &changed, &by).await?;
        let detail = self.detail_now(&mut tx, row.id).await?;
        let mut skipped: Vec<Value> = w.skipped.iter().map(|(l, i)| json!({"line_id": l, "item_id": i.to_string(), "reason": "removed"})).collect();
        for l in p.lines.iter().filter(|l| ids.contains_key(&l.entry) && !include.contains(l.id.as_str()) && !exclude.contains(l.id.as_str())) {
            if let Some(i) = l.held_back {
                skipped.push(json!({"line_id": l.id, "item_id": i.to_string(), "reason": "removed"}));
            }
        }
        let result = json!({"detail": detail, "added": added, "raised": [], "removed": removed, "rescaled": rescaled, "skipped": skipped, "change": change});
        self.shopping_finish(tx, idem, result).await
    }
}

impl AppService {
    /// What the question after a tick needs (docs/MEAL_PLAN.md section 14.5; the answer of
    /// `PATCH /api/meal-plan/entries/{id}` with `done: true`): the lists, not archived, on which
    /// the recipe built from this entry still has lines to buy, `[{list, name, recipe,
    /// revision, open_lines}]`. `recipe` is the recipe on the list (for "Remove recipe" with
    /// the list's `revision`); `open_lines` counts the lines that are neither ticked nor removed
    /// and have a source of it or of its sub-recipes. A list whose lines of it are all bought is
    /// left out. Empty with shopping off or for a caller who may not change lists (`may_change`,
    /// decided by the route), and for an entry that is not a plan entry of any list.
    pub async fn meal_plan_on_lists(&self, entry: &str, may_change: bool) -> AppResult<Value> {
        if !self.shopping_enabled() || !may_change {
            return Ok(json!([]));
        }
        let Ok(id) = Uuid::parse_str(entry.trim()) else { return Ok(json!([])) };
        let key = id.to_string();
        let mut c = db::acquire(&self.pool).await?;
        let mut out = vec![];
        for list in q::lists_with_plan_entry(&mut c, &key).await? {
            let all = q::list_recipes(&mut c, list.id).await?;
            let Some(top) = all.iter().find(|r| r.parent_id.is_none() && r.plan_entry_id.as_deref() == Some(key.as_str())) else { continue };
            let family: HashSet<Uuid> = family_of(&all, top.id).into_iter().collect();
            let items = q::items_of_list(&mut c, list.id, false).await?;
            let sources = q::sources_of_list(&mut c, list.id).await?;
            let open = items
                .iter()
                .filter(|i| i.checked_at.is_none() && i.removed_at.is_none())
                .filter(|i| sources.get(&i.id).is_some_and(|v| v.iter().any(|s| s.list_recipe_id.is_some_and(|r| family.contains(&r)))))
                .count();
            if open > 0 {
                out.push(json!({"list": list.id.to_string(), "name": list.name, "recipe": top.id.to_string(), "revision": list.revision, "open_lines": open}));
            }
        }
        Ok(Value::Array(out))
    }
}

/// The recipe entries of a range, in order, ticked ones too (they keep what is on the list),
/// then with `shelf` the shelf's in its order; 400 over [`MAX_PLAN_RECIPES`] entries that are
/// not ticked (the shelf's count; the answer says whether it was built, as `shelf`).
async fn wanted_entries(conn: &mut Conn, range: &Range) -> AppResult<Vec<EntryRow>> {
    let mut wanted: Vec<EntryRow> = mp::entries_between(conn, range.from, range.to).await?.into_iter().filter(|e| e.kind == "recipe").collect();
    if range.shelf {
        wanted.extend(mp::shelf(conn).await?.into_iter().filter(|e| e.kind == "recipe"));
    }
    let open = wanted.iter().filter(|e| e.done_at.is_none()).count();
    if open > MAX_PLAN_RECIPES {
        let n = open as i64;
        let message = if range.shelf {
            format!("a shopping list is built from at most {MAX_PLAN_RECIPES} planned recipes; these days and the shelf hold {n}: leave the shelf out or choose fewer days")
        } else {
            format!("a shopping list is built from at most {MAX_PLAN_RECIPES} planned recipes; these days hold {n}")
        };
        let mut e = too_many("too_many_recipes", "recipes", n, MAX_PLAN_RECIPES as i64, message);
        if let AppError::BadRequestWith { details, .. } = &mut e {
            details.insert("shelf".into(), json!(range.shelf));
        }
        return Err(e);
    }
    Ok(wanted)
}
