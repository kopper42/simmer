//! The request and response objects of the shopping lists (`docs/SHOPPING_API.md`, which is
//! authoritative for their names and shapes). Inputs derive `JsonSchema`: the MCP tools take the
//! same objects. Field doc comments become the MCP schema's descriptions.

use chrono::{DateTime, Utc};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use super::suggest::{SuggestCache, SuggestTimes};

// ----- inputs -------------------------------------------------------------------------------

/// `POST /api/shopping/lists`.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
pub struct ListCreate {
    /// The new list's name (1 to 100 characters).
    pub name: String,
}

/// `PATCH /api/shopping/lists/{list}`: any of the fields.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
pub struct ListUpdate {
    /// A new name.
    #[serde(default)]
    pub name: Option<String>,
    /// `true` makes this list the default (the old default stops being it). `false` is refused:
    /// make another list the default instead.
    #[serde(default)]
    pub is_default: Option<bool>,
    /// Archive the list, or bring it back. The default list cannot be archived.
    #[serde(default)]
    pub archived: Option<bool>,
    /// The store whose aisles the list is sorted by.
    #[serde(default)]
    pub store_id: Option<String>,
    /// The list's revision as last read; a mismatch is 409 `conflict`.
    #[serde(default)]
    pub expected_revision: Option<i64>,
}

/// `POST /api/shopping/lists/{list}/items`: free text, one item per line.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
pub struct ItemsAdd {
    /// Text with one item per line (a pasted list: bullets and check boxes are removed).
    #[serde(default)]
    pub text: Option<String>,
    /// The lines as a list, instead of `text`.
    #[serde(default)]
    pub lines: Option<Vec<String>>,
}

/// `PATCH /api/shopping/items/{item}`: any of the fields.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
pub struct ItemUpdate {
    /// A new name for the line; sets `override_text`. The line stays the same food.
    #[serde(default)]
    pub name: Option<String>,
    /// A new amount, as text ("4", "2 cups"); sets `override_text`. Empty: no amount.
    #[serde(default)]
    pub amount: Option<String>,
    /// The line's note; empty removes it.
    #[serde(default)]
    pub note: Option<String>,
    /// The aisle to put the line in; the food's aisle for later lists changes too.
    #[serde(default)]
    pub aisle_id: Option<String>,
    /// `true`: go back to the amount the sources add up to (clears `override_text`).
    #[serde(default)]
    pub reset_override: Option<bool>,
    /// The item's revision as last read; a mismatch is 409 `conflict`.
    #[serde(default)]
    pub expected_revision: Option<i64>,
}

/// `POST /api/shopping/items/{item}/answer`.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
pub struct ItemAnswer {
    /// `suggestion` (take the suggested result), `apart` (keep the amounts apart and do not ask
    /// again) or `text` (the line reads `text`).
    #[serde(rename = "use")]
    pub use_: String,
    /// The text for `use: text`, such as "4 onions".
    #[serde(default)]
    pub text: Option<String>,
    /// The item's revision as last read; a mismatch is 409 `conflict`.
    #[serde(default)]
    pub expected_revision: Option<i64>,
}

/// One line to tick or untick, by id.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
pub struct CheckItem {
    /// The item's id.
    pub id: String,
    /// `true`: ticked (in the cart); `false`: not.
    pub checked: bool,
}

/// `POST /api/shopping/lists/{list}/check`: `items`, or `names` with `checked`.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
pub struct CheckRequest {
    /// Lines by id, each with the state to set.
    #[serde(default)]
    pub items: Option<Vec<CheckItem>>,
    /// Lines by name ("milk"): matched by food or by their exact text.
    #[serde(default)]
    pub names: Option<Vec<String>>,
    /// The state to set for `names`.
    #[serde(default)]
    pub checked: Option<bool>,
}

/// `PUT /api/shopping/staples/{name}`.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
pub struct StaplePut {
    /// Other names the staple covers ("salt" for "kosher salt"); replaces the list.
    #[serde(default)]
    pub synonyms: Option<Vec<String>>,
    /// Running low: put on the default list the next time anything is added to it.
    #[serde(default)]
    pub running_low: Option<bool>,
}

/// `POST /api/shopping/staples/dismiss`.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
pub struct StapleDismiss {
    /// The suggested food not to offer again.
    pub name: String,
}

/// `PUT /api/shopping/settings`.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
pub struct SettingsPut {
    /// Leave staples out when a recipe is added.
    pub skip_staples: bool,
}

/// One aisle of `PUT /api/shopping/aisles`.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
pub struct AisleEntry {
    /// The aisle's id; leave it out for a new aisle.
    #[serde(default)]
    pub id: Option<String>,
    /// The aisle's name (a new one for a rename).
    pub name: String,
}

/// `PUT /api/shopping/aisles`: the aisles of one store in their new order.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
pub struct AislesPut {
    /// The store's id.
    pub store_id: String,
    /// Every aisle of the store, in order. An aisle left out is removed (its lines go to
    /// Other); Other must stay, with its name.
    pub aisles: Vec<AisleEntry>,
}

/// `PATCH /api/shopping/stores/{store}`.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
pub struct StorePatch {
    /// The store's new name (1 to 100 characters).
    pub name: String,
}

/// `PUT /api/shopping/foods/{name}/aisle`.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
pub struct FoodAislePut {
    /// The aisle's name, such as "Produce".
    pub aisle: String,
}

// ----- recipes on a list (inputs) ------------------------------------------------------------

/// A recipe reference to expand into its ingredients: the path as the recipe writes it
/// (`./sauces/pesto`) or as the preview names it (`sauces/pesto.cook`), alone or with the
/// servings or factor to expand it at.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
#[serde(untagged)]
pub enum ExpandEntry {
    Path(String),
    With {
        path: String,
        /// The referenced recipe's servings to buy for (it must have numeric servings).
        #[serde(default)]
        servings: Option<f64>,
        /// A scale factor of the referenced recipe, instead of `servings`.
        #[serde(default)]
        factor: Option<f64>,
    },
}

impl ExpandEntry {
    pub fn path(&self) -> &str {
        match self {
            ExpandEntry::Path(p) | ExpandEntry::With { path: p, .. } => p,
        }
    }

    pub fn servings(&self) -> Option<f64> {
        match self {
            ExpandEntry::With { servings, .. } => *servings,
            _ => None,
        }
    }

    pub fn factor(&self) -> Option<f64> {
        match self {
            ExpandEntry::With { factor, .. } => *factor,
            _ => None,
        }
    }
}

/// One recipe of an add.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct AddRecipe {
    /// The recipe: its id, slug or path.
    pub recipe: String,
    /// The servings to buy for (the recipe must have numeric servings). Leave out with `factor`.
    #[serde(default)]
    pub servings: Option<f64>,
    /// A scale factor, instead of `servings`. Neither: the recipe as written.
    #[serde(default)]
    pub factor: Option<f64>,
    /// When the recipe is on the list already: `raise` (the default) adds these servings to
    /// that entry, `again` adds a second entry.
    #[serde(default)]
    pub if_present: Option<String>,
    /// The references to other recipes to expand into their ingredients (one level deep).
    #[serde(default)]
    pub expand: Vec<ExpandEntry>,
}

/// What the AI model proposed in a preview: sent back unchanged with the commit, which checks it
/// as it checks a model's answer and never calls the model itself.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct Learned {
    #[serde(default)]
    pub aisles: Vec<LearnedAisle>,
    #[serde(default)]
    pub conversions: Vec<LearnedConversion>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct LearnedAisle {
    pub food_key: String,
    /// The aisle's name in the list's store.
    pub aisle: String,
}

/// 1 `from_unit` of the food is `factor` `to_unit` (`""` is a count).
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct LearnedConversion {
    pub food_key: String,
    pub from_unit: String,
    pub to_unit: String,
    pub factor: f64,
}

/// An answer to a preview's question.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct AnswerIn {
    /// `suggestion`, `apart` or `text`.
    #[serde(rename = "use")]
    pub use_: String,
    /// The text for `use: text`, such as "4 onions".
    #[serde(default)]
    pub text: Option<String>,
}

/// `POST /api/shopping/lists/{list}/preview` and, with the commit's fields,
/// `POST /api/shopping/lists/{list}/recipes` (`AddRequest`).
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct AddRequest {
    /// The recipes to add (at most 20). Not sent with `plan`.
    #[serde(default)]
    pub recipes: Vec<AddRecipe>,
    /// Build the list from the meal plan instead of `recipes`: the recipe entries of the days
    /// `from` to `to`, and with `shelf` those of the shelf (docs/MEAL_PLAN.md, sections 5 and
    /// 14.5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<PlanRequest>,
    /// Leave the staples out; defaults to the household setting.
    #[serde(default)]
    pub skip_staples: Option<bool>,
    /// Commit only: the `preview_token` of the preview of this same request.
    #[serde(default)]
    pub preview_token: Option<String>,
    /// Commit only: answers by question id (`{"q1": {"use": "suggestion"}}`). A question left
    /// unanswered keeps the amounts apart.
    #[serde(default)]
    pub answers: std::collections::BTreeMap<String, AnswerIn>,
    /// Commit only: line ids of the preview to leave out.
    #[serde(default)]
    pub exclude: Vec<String>,
    /// Commit only: line ids to add although they are not selected (an optional ingredient, a
    /// staple, a line of a food whose line on the list was removed).
    #[serde(default)]
    pub include: Vec<String>,
    /// Commit only: the preview's `learned`, unchanged.
    #[serde(default)]
    pub learned: Option<Learned>,
}

/// The `plan` of an `AddRequest`: build the list from the meal plan.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize, JsonSchema)]
pub struct PlanRequest {
    /// The first day, `YYYY-MM-DD`.
    pub from: String,
    /// The last day, `YYYY-MM-DD`; at most 31 days from `from`, counting both.
    pub to: String,
    /// Plan entries (ids) whose recipe left this list and stays off it (`action: declined` in
    /// the preview), to add again.
    #[serde(default)]
    pub restore: Vec<String>,
    /// Also build the meals on the shelf (planned without a day), after the days. False when
    /// left out.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shelf: bool,
}

/// `PATCH /api/shopping/lists/{list}/recipes/{list_recipe}`: `servings` or `factor`.
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
pub struct RescaleRequest {
    /// The servings to buy for (the recipe must have numeric servings).
    #[serde(default)]
    pub servings: Option<f64>,
    /// A scale factor of the recipe as written (0.05 to 20), instead of `servings`.
    #[serde(default)]
    pub factor: Option<f64>,
    /// The list's revision as last read; a mismatch is 409 `conflict`.
    #[serde(default)]
    pub expected_revision: Option<i64>,
}

/// `POST /api/shopping/lists/{list}/recipes/{list_recipe}/refresh` (the body may be left out).
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
pub struct RefreshRequest {
    /// The list's revision as last read; a mismatch is 409 `conflict`.
    #[serde(default)]
    pub expected_revision: Option<i64>,
}

// ----- outputs ------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Counts {
    /// Lines not ticked (removed ones not counted).
    pub open: i64,
    /// Ticked lines.
    pub checked: i64,
}

/// A list (`ListSummary`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ListSummary {
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub archived: bool,
    pub store_id: Option<String>,
    pub revision: i64,
    /// The newest outbox id of the list (0 when it has none).
    pub change: i64,
    pub counts: Counts,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// Null without a mapped destination.
    pub destination: Option<Value>,
}

/// `total` of an item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Total {
    pub min: f64,
    pub max: f64,
    pub unit: String,
    /// Made with a density or a conversion.
    pub estimate: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SuggestionOut {
    pub text: String,
}

/// A question a line can still answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct QuestionOut {
    /// The question's id: the item's id.
    pub id: String,
    pub amounts: Vec<String>,
    pub suggestion: Option<SuggestionOut>,
}

/// Where a line's amount came from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SourceOut {
    pub id: String,
    /// `recipe`, `plan`, `hand` or `remote`.
    pub kind: String,
    pub list_recipe_id: Option<String>,
    pub recipe_title: Option<String>,
    /// The source's share, scaled (empty when it has no amount).
    pub amount_text: String,
    pub name: String,
    pub note: Option<String>,
    pub raw_text: Option<String>,
    pub fixed: bool,
}

/// A line of a list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Item {
    pub id: String,
    pub list_id: String,
    pub food_key: String,
    pub name: String,
    pub amount_text: String,
    /// The line as shown: `override_text` when set.
    pub display_text: String,
    pub total: Option<Total>,
    pub to_taste: bool,
    /// Why the amounts were kept apart (`no_density`, `not_weighed`, `density_unconfirmed`,
    /// `needs_conversion`, `package`), or null.
    pub apart: Option<String>,
    pub question: Option<QuestionOut>,
    pub override_text: Option<String>,
    /// What the sources add up to, when `override_text` is set.
    pub calculated_text: Option<String>,
    pub note: Option<String>,
    pub aisle_id: Option<String>,
    pub aisle: Option<String>,
    pub checked: bool,
    pub checked_at: Option<DateTime<Utc>>,
    pub checked_by: Option<String>,
    pub bought_text: Option<String>,
    pub bought_note: Option<String>,
    pub extra_of: Option<String>,
    pub changed_remote: bool,
    pub unit_hint: Option<String>,
    pub added_by: String,
    pub added_at: DateTime<Utc>,
    pub revision: i64,
    pub sources: Vec<SourceOut>,
}

/// A recipe on a list (`ListRecipe`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ListRecipeOut {
    pub id: String,
    pub recipe_id: String,
    pub recipe_title: String,
    pub recipe_exists: bool,
    /// The recipe's revision is no longer the one stored.
    pub recipe_changed: bool,
    pub servings: Option<f64>,
    pub base_servings: Option<f64>,
    pub scale_factor: f64,
    pub parent_id: Option<String>,
    /// The meal plan entry it was built from (null when it did not come from the plan).
    pub plan_entry_id: Option<String>,
    /// That entry's day when the list was last built from the plan, `YYYY-MM-DD`; kept when the
    /// plan is switched off or the entry is gone. Null with a `plan_entry_id`: built from the
    /// shelf ("Sometime").
    pub plan_day: Option<String>,
    pub item_ids: Vec<String>,
    pub added_by: String,
    pub added_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct AisleOut {
    pub id: String,
    pub name: String,
    pub position: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SkippedStapleOut {
    pub food_key: String,
    pub name: String,
    pub amount_text: String,
    pub list_recipe_id: String,
}

/// A whole list (`ListDetail`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ListDetail {
    pub list: ListSummary,
    /// The aisles of the list's store, in order.
    pub aisles: Vec<AisleOut>,
    /// Open and ticked lines; never removed ones.
    pub items: Vec<Item>,
    pub recipes: Vec<ListRecipeOut>,
    pub skipped_staples: Vec<SkippedStapleOut>,
}

// ----- recipes on a list (the preview) --------------------------------------------------------

/// The list a preview adds to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PreviewList {
    pub id: String,
    pub name: String,
    pub revision: i64,
}

/// The entry of the same recipe already on the list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Present {
    pub list_recipe_id: String,
    pub servings: Option<f64>,
    pub factor: f64,
}

/// An ingredient that is a reference to another recipe.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PreviewReference {
    /// The referenced recipe's path in the repository (as written when it names none).
    pub path: String,
    /// The referenced recipe's title; null when the reference names no recipe.
    pub title: Option<String>,
    pub expanded: bool,
    /// The amount asked for cannot be compared with what the referenced recipe makes: to
    /// expand it, send `servings` or `factor` with its `expand` entry.
    pub needs_servings: bool,
}

/// A suggested result for a question.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PreviewSuggestion {
    /// The line as it would read ("4 onions").
    pub text: String,
    /// `ai`: made with a conversion the AI model proposed in this preview; `known`: made with
    /// what is stored already (an AI density or conversion nobody has confirmed yet).
    pub source: String,
}

/// A merge the rules will not make on their own; answered in the commit's `answers`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PreviewQuestion {
    /// `q1`, `q2`, ...: stable for the same request.
    pub id: String,
    pub food_key: String,
    pub name: String,
    /// `density` or `conversion`.
    pub kind: String,
    pub amounts: Vec<String>,
    pub suggestion: Option<PreviewSuggestion>,
    /// The preview lines this question is about.
    pub line_ids: Vec<String>,
}

/// One line of a recipe in a preview.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PreviewLine {
    /// `r<entry>-l<n>` (a line of the recipe) or `r<entry>-s<n>` (a line of an entry a raise
    /// rescales); the ids `exclude` and `include` name.
    pub id: String,
    pub name: String,
    pub food_key: String,
    /// This line's own amount, scaled ("" for to taste).
    pub amount_text: String,
    pub note: Option<String>,
    pub aisle: Option<String>,
    /// `list` (the line it joins is there), `user`, `rule` or `ai` (learned before, or `ai`
    /// from this preview's model call), `none` (Other: nothing is known).
    pub aisle_source: String,
    pub optional: bool,
    pub fixed: bool,
    pub staple: bool,
    /// What the commit does with the line unless `exclude` or `include` say otherwise.
    pub selected: bool,
    /// `new`, `merge`, `extra`, `removed` (the food's line was removed from the list: the line
    /// is added only when included, and the removed line comes back with it) or `unchanged`
    /// (a raise that does not change a ticked line).
    pub effect: String,
    /// The line of the list it joins (`merge`), whose extra it holds (`extra`) or that comes
    /// back (`removed`).
    pub item_id: Option<String>,
    pub before_text: Option<String>,
    pub after_text: String,
    pub apart: Option<String>,
    pub question_id: Option<String>,
    /// The other lines of this request that end on the same line of the list.
    pub with: Vec<String>,
    pub reference: Option<PreviewReference>,
}

/// One recipe of a preview (an expanded reference is an entry of its own, with `parent`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PreviewRecipe {
    pub index: usize,
    pub recipe_id: String,
    pub path: String,
    pub title: String,
    pub servings: Option<f64>,
    pub base_servings: Option<f64>,
    pub factor: f64,
    /// `add` (a new entry) or `raise` (the entry that is there is rescaled; its lines are the
    /// lines of that entry).
    pub action: String,
    pub present: Option<Present>,
    /// The index of the entry this one was expanded from.
    pub parent: Option<usize>,
    /// An expanded reference whose amount cannot be compared with the recipe's yield and that
    /// was given no servings or factor: the commit refuses it.
    pub needs_servings: bool,
    pub lines: Vec<PreviewLine>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PreviewSkipped {
    pub line_id: String,
    pub food_key: String,
    pub name: String,
    pub amount_text: String,
}

/// The answer of `POST /api/shopping/lists/{list}/preview` (`Preview`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Preview {
    pub preview_token: String,
    pub expires_at: DateTime<Utc>,
    pub list: PreviewList,
    pub recipes: Vec<PreviewRecipe>,
    pub questions: Vec<PreviewQuestion>,
    pub skipped_staples: Vec<PreviewSkipped>,
    /// What the AI model proposed; send it back unchanged with the commit.
    pub learned: Learned,
    /// A call to the AI model that may still add aisles or conversion suggestions to this
    /// preview is running: ask for the preview again a little later to get them. Not covered
    /// by the token.
    #[serde(default)]
    pub suggesting: bool,
    /// The household's "skip staples" setting (`skip_staples` of `GET /api/shopping/staples`),
    /// whatever the request's own `skip_staples` says. Not covered by the token.
    #[serde(default)]
    pub skip_staples_default: bool,
    /// Only for a request with `plan`: what the build does with each entry, and the lines that
    /// go or change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<PreviewPlan>,
}

/// The `plan` of a preview built from the meal plan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PreviewPlan {
    pub from: String,
    pub to: String,
    /// The recipe entries of the days, in order, then those of the shelf when it is built, then
    /// the recipes on the list whose entry left the days (or the shelf).
    pub entries: Vec<PreviewPlanEntry>,
    /// The lines that the recipes taken off or rescaled change and that no arriving line joins
    /// (an arriving line that joins one shows the whole change in its `after_text`).
    pub removes: Vec<PreviewRemove>,
}

/// One entry of a build from the plan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PreviewPlanEntry {
    /// The plan entry's id.
    pub entry: String,
    /// The entry's day now; null when it is on the shelf or was removed from the plan.
    pub day: Option<String>,
    /// The recipe's id.
    pub recipe: String,
    pub title: String,
    pub servings: Option<f64>,
    pub factor: f64,
    /// `add`, `keep`, `rescale`, `remove`, `declined` or `skipped`.
    pub action: String,
    /// `declined`: `removed` (taken off the list by a person) or `emptied` (bought and
    /// cleared, or its last line deleted); `skipped`: `deleted` (not in the collection),
    /// `bad_factor` (the entry's stored factor is outside 0.05 to 20) or `cooked` (ticked, not
    /// on the list); `remove`: `moved` (out of the days, or of the shelf that is built) or
    /// `not_planned` (removed from the plan); `keep`: `cooked` (ticked, kept as it is), or of a
    /// recipe that left the days: `partly_bought`. Else null.
    pub why: Option<String>,
    /// `add`: the `index` of its recipe in the preview's `recipes`.
    pub index: Option<usize>,
    /// The recipe on the list it is (`keep`, `rescale`, `remove`).
    pub list_recipe_id: Option<String>,
    /// The recipe is no longer in the collection.
    pub recipe_deleted: bool,
    /// The recipe on the list was edited in the collection since it was added.
    pub recipe_changed: bool,
    /// The same recipe is on the list as one added by hand (it is not absorbed).
    pub also_by_hand: bool,
}

/// A line that a build changes without an arriving line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PreviewRemove {
    pub item: String,
    pub name: String,
    pub before: String,
    /// The line after; null when it goes.
    pub after: Option<String>,
}

/// A food with a learned aisle (`GET /api/shopping/foods`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct FoodOut {
    pub food_key: String,
    pub name: String,
    pub aisle: String,
    /// `user`, `rule` or `ai`.
    pub source: String,
}
