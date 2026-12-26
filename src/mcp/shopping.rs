//! The MCP tools of the shopping lists (`docs/SHOPPING_LISTS.md` section 7, `docs/MCP.md`
//! "Shopping lists"). Like every other tool they are thin wrappers over the service methods the
//! web API calls (`src/service/shopping*.rs`), so they answer the same JSON objects
//! (`docs/SHOPPING_API.md`) and the same error codes.
//!
//! # How they differ from the web API
//!
//! * **A list by name.** Every tool that works on one list takes `list`: an id, a name (exact,
//!   case ignored) or `default`; left out, the default list. The web API takes ids and
//!   `default` only; [`AppService::shopping_list_ref`] turns a name into the id, and an unknown
//!   or ambiguous name is an error that names the lists. `shopping_lists_update` and
//!   `shopping_lists_delete` need `list`: those tools should never act on "the default" by
//!   accident.
//! * **Item tools** (update, delete, restore, answer) take the item's id; when they are also
//!   given `list`, the item must be on that list.
//! * **One tool for several routes.** `staples_update` covers making or changing a staple,
//!   removing one, dismissing a suggestion and the household setting `skip_staples` (an
//!   `action`, an enum in the schema); `aisles_list` answers the stores, aisles and the foods with
//!   a learned aisle in one object; `aisles_update` covers the order of a store's aisles and a
//!   food's aisle. `shopping_lists_update` is `PATCH /api/shopping/lists/{list}` without
//!   `store_id`: rename, make default, archive and bring back, several in one call if wanted. The
//!   route table (`src/routes/shopping.rs`) names the tools of each route.
//! * **Who.** `[access]` does not apply: the token decides who may call a tool, and a write is
//!   attributed to the MCP caller (`bearer` over `/mcp`, the stdio actor over
//!   `simmer mcp-stdio`), in `added_by`, `checked_by` and the outbox row's `by`.
//!
//! # Switch and modes
//!
//! `[shopping] enabled` off: these tools are not listed and a call answers `feature_off` with
//! `feature: "shopping"` (`RecipeMcp::list_tools` and `call_tool` in `src/mcp.rs`, which read the
//! live setting on every request over `/mcp`). `[mcp] mode = read-only`: only the tools marked
//! `read_only_hint` are listed (the lists, a list, a preview, the text, the staples, the aisles);
//! the others answer `mcp_read_only`. A preview writes nothing. Like every shopping call, the
//! first call of any of these tools makes the household's defaults (a store with its aisles,
//! the default list, the default staples) when they are not there yet, as the web pages do.
//!
//! Every write tool takes an optional `idempotency_key` (a repeat answers the first result with
//! `replayed: true`), and those whose route takes one an optional `expected_revision` (a list's
//! or an item's counter; a mismatch is a `conflict` with the id and the current revision).
//!
//! # Descriptions and annotations
//!
//! A tool's description is written for the assistant that calls it: what the tool is for, when
//! to use it rather than a neighbour, what to do with the person ("ask the person", "never
//! commit without a preview"), and only the result fields it must pass on to another tool. A
//! fact about one parameter goes in that parameter's doc comment (the schema's description), not
//! in the tool's. No file or setting names: the assistant cannot read them. The MCP
//! specification counts a tool that is not read-only as destructive unless it says otherwise, so
//! the writes that only add or change (create, update, add, tick, restore, rescale, refresh,
//! answer) say `destructive_hint = false`, the ones that delete say `true`, and the rest
//! (`shopping_lists_update_item`, `staples_update`, `aisles_update`) carry no mark.

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::{schemars, tool, tool_router, ErrorData as McpError};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;

use super::{ok, RecipeMcp};
use crate::error::{AppError, AppResult};
use crate::service::shopping::*;
use crate::service::AppService;

// ----- parameters ------------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ListsListParams {
    /// Also list the archived lists.
    #[serde(default)]
    pub archived: bool,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ListParams {
    /// The list: its id, its name (exact, case ignored) or `default`. Left out: the default list.
    #[serde(default)]
    pub list: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListCreateParams {
    /// The new list's name (1 to 100 characters).
    pub name: String,
    /// Optional idempotency key (1-128 of A-Z a-z 0-9 . _ : -, e.g. a random UUID). A retry with
    /// the same key answers the first result with `replayed: true` instead of writing again.
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListUpdateParams {
    /// The list: its id or its exact name (case ignored). Required: this tool never acts on the
    /// default list unless it is named.
    pub list: String,
    /// A new name (1 to 100 characters).
    #[serde(default)]
    pub name: Option<String>,
    /// `true` makes this the default list: the one used when a tool's `list` is left out, and where
    /// staples running low go. The old default stops being it. `false` is refused: make another
    /// list the default instead.
    #[serde(default)]
    pub is_default: Option<bool>,
    /// `true` archives the list: it keeps its lines and is left out of shopping_lists_list unless
    /// asked for. `false` brings it back. The default list cannot be archived.
    #[serde(default)]
    pub archived: Option<bool>,
    /// Optional: the list's `revision` as last read; a mismatch is a conflict error with the
    /// current revision.
    #[serde(default)]
    pub expected_revision: Option<i64>,
    /// Optional idempotency key; see shopping_lists_create.
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListDeleteParams {
    /// The list: its id or its exact name (case ignored). Required: this tool never acts on the
    /// default list unless it is named.
    pub list: String,
    /// Optional idempotency key; see shopping_lists_create.
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PreviewAddParams {
    /// The list: its id, its name (exact, case ignored) or `default`. Left out: the default list.
    #[serde(default)]
    pub list: Option<String>,
    /// The recipes to add, at most 20. Leave out with `plan`.
    #[serde(default)]
    pub recipes: Vec<AddRecipe>,
    /// Build the list from the meal plan instead of `recipes`: `{from, to}` (dates, YYYY-MM-DD, at
    /// most 31 days), `restore`, entry ids the preview answered as `declined` to add again, and
    /// `shelf: true` to build the meals planned without a day ("Sometime") as well.
    #[serde(default)]
    pub plan: Option<PlanRequest>,
    /// Leave the staples (salt, oil, ...) out. Left out: the household's `skip_staples` (staples_list).
    #[serde(default)]
    pub skip_staples: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AddRecipesParams {
    /// The list: its id, its name (exact, case ignored) or `default`. Left out: the default list.
    /// The same list as the preview.
    #[serde(default)]
    pub list: Option<String>,
    /// Optional idempotency key; see shopping_lists_create.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    /// The preview's request (`recipes` or `plan`, `skip_staples`) unchanged, plus `preview_token`,
    /// `learned` (as the preview answered it), and the choices: `answers`, `exclude`, `include`.
    #[serde(flatten)]
    pub request: AddRequest,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AddItemsParams {
    /// The list: its id, its name (exact, case ignored) or `default`. Left out: the default list.
    #[serde(default)]
    pub list: Option<String>,
    /// Optional idempotency key; see shopping_lists_create.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    #[serde(flatten)]
    pub request: ItemsAdd,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CheckParams {
    /// The list: its id, its name (exact, case ignored) or `default`. Left out: the default list.
    #[serde(default)]
    pub list: Option<String>,
    /// Optional idempotency key; see shopping_lists_create.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    #[serde(flatten)]
    pub request: CheckRequest,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct UpdateItemParams {
    /// Optional: the list the item is on (id, name or `default`); when given, an item of another
    /// list is not_found.
    #[serde(default)]
    pub list: Option<String>,
    /// The item's `id` (from shopping_lists_get).
    pub item: String,
    /// Optional idempotency key; see shopping_lists_create.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    #[serde(flatten)]
    pub request: ItemUpdate,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ItemParams {
    /// Optional: the list the item is on (id, name or `default`); when given, an item of another
    /// list is not_found.
    #[serde(default)]
    pub list: Option<String>,
    /// The item's `id` (from shopping_lists_get, or the `removed` of shopping_lists_delete_item).
    pub item: String,
    /// Optional idempotency key; see shopping_lists_create.
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AnswerItemParams {
    /// Optional: the list the item is on (id, name or `default`); when given, an item of another
    /// list is not_found.
    #[serde(default)]
    pub list: Option<String>,
    /// The item's `id`: the `question.id` of the line (from shopping_lists_get).
    pub item: String,
    /// Optional idempotency key; see shopping_lists_create.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    #[serde(flatten)]
    pub request: ItemAnswer,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RescaleParams {
    /// The list: its id, its name (exact, case ignored) or `default`. Left out: the default list.
    #[serde(default)]
    pub list: Option<String>,
    /// The recipe on the list: the `id` of an entry in the `recipes` of shopping_lists_get (not
    /// the recipe's own id).
    pub list_recipe: String,
    /// Optional idempotency key; see shopping_lists_create.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    #[serde(flatten)]
    pub request: RescaleRequest,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListRecipeParams {
    /// The list: its id, its name (exact, case ignored) or `default`. Left out: the default list.
    #[serde(default)]
    pub list: Option<String>,
    /// The recipe on the list: the `id` of an entry in the `recipes` of shopping_lists_get (not
    /// the recipe's own id).
    pub list_recipe: String,
    /// Optional: the list's `revision` as last read; a mismatch is a conflict.
    #[serde(default)]
    pub expected_revision: Option<i64>,
    /// Optional idempotency key; see shopping_lists_create.
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListWriteParams {
    /// The list: its id, its name (exact, case ignored) or `default`. Left out: the default list.
    #[serde(default)]
    pub list: Option<String>,
    /// Optional idempotency key; see shopping_lists_create.
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

/// What staples_update does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StapleAction {
    Set,
    Remove,
    Dismiss,
    SkipStaples,
}

impl StapleAction {
    fn name(self) -> &'static str {
        match self {
            StapleAction::Set => "set",
            StapleAction::Remove => "remove",
            StapleAction::Dismiss => "dismiss",
            StapleAction::SkipStaples => "skip_staples",
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct StaplesUpdateParams {
    /// `set`: make `name` a staple, or change its `synonyms` or `running_low`. `remove`: `name` is
    /// no longer a staple (a default staple does not come back). `dismiss`: do not suggest `name`
    /// as a staple again. `skip_staples`: the household setting, with `skip_staples`.
    pub action: StapleAction,
    /// The food, for `set`, `remove` and `dismiss` ("salt", "olive oil").
    #[serde(default)]
    pub name: Option<String>,
    /// `set` only: other names the staple covers ("kosher salt"); replaces the list. Left out:
    /// kept.
    #[serde(default)]
    pub synonyms: Option<Vec<String>>,
    /// `set` only: running low, so it goes on the default list the next time anything is added
    /// to it. Left out: kept.
    #[serde(default)]
    pub running_low: Option<bool>,
    /// `skip_staples` only: true leaves the staples out when a recipe is added to a list.
    #[serde(default)]
    pub skip_staples: Option<bool>,
    /// Optional idempotency key; see shopping_lists_create.
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AislesUpdateParams {
    /// With `aisles`: the store whose aisles these are; may be left out while there is one store.
    #[serde(default)]
    pub store_id: Option<String>,
    /// Every aisle of the store, in the new order, each `{id, name}` as aisles_list gave it; no
    /// `id`: a new aisle; an aisle left out is removed and its lines go to Other. Other must stay,
    /// with its name.
    #[serde(default)]
    pub aisles: Option<Vec<AisleEntry>>,
    /// With `aisle`, instead of `aisles`: the food whose aisle to set ("cumin").
    #[serde(default)]
    pub food: Option<String>,
    /// With `food`: the aisle's name ("Spices"). The food's open lines move there, and later lines
    /// of it go there.
    #[serde(default)]
    pub aisle: Option<String>,
    /// Optional idempotency key; see shopping_lists_create.
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

// ----- helpers ---------------------------------------------------------------------------------

/// The `{list}` of a tool's `list` argument (see [`AppService::shopping_list_ref`]).
async fn list_of(svc: &AppService, list: Option<&str>) -> AppResult<String> {
    svc.shopping_list_ref(list).await
}

/// For an item tool: when it names a list, the item must be on it.
async fn item_check(svc: &AppService, list: Option<&str>, item: &str) -> AppResult<()> {
    if list.map(str::trim).is_some_and(|l| !l.is_empty()) {
        let l = list_of(svc, list).await?;
        svc.shopping_item_on_list(&l, item).await?;
    }
    Ok(())
}

/// A field an action needs.
fn needs<T>(v: Option<T>, what: &str, action: &str) -> AppResult<T> {
    v.ok_or_else(|| AppError::BadRequest(format!("action {action:?} needs `{what}`")))
}

// ----- the tools -------------------------------------------------------------------------------

#[tool_router(router = shopping_tool_router, vis = "pub(crate)")]
impl RecipeMcp {
    // ----- lists

    #[tool(
        description = "Start here: the household's shopping lists, each with its `id`, `name`, `revision` and counts; `default_id` names the default list. `archived: true` adds the archived ones. Every other shopping tool takes `list`: an id, a list's exact name (case ignored) or `default`; left out, the default list. The first shopping call makes the default list (\"Groceries\"), a store with its aisles and the default staples.",
        annotations(read_only_hint = true)
    )]
    async fn shopping_lists_list(&self, Parameters(p): Parameters<ListsListParams>) -> Result<CallToolResult, McpError> {
        ok(self.current().shopping_lists(p.archived).await)
    }

    #[tool(
        description = "Read one shopping list in full: its store's `aisles` in order, its `items` (open and ticked lines; group them by `aisle` to read the list as a shop would) and the `recipes` on it. Use it to find the ids the other tools need: an item's `id` for the item tools; a line whose `question` is not null has a merge to answer with shopping_lists_answer_item; a recipe entry's `id` (not the recipe's own id) is the `list_recipe` of the recipe tools, and `recipe_changed` true means shopping_lists_refresh_recipe would read the edited recipe. To read the list out, shopping_lists_text is shorter.",
        annotations(read_only_hint = true)
    )]
    async fn shopping_lists_get(&self, Parameters(p): Parameters<ListParams>) -> Result<CallToolResult, McpError> {
        let svc = self.current();
        ok(async {
            let l = list_of(&svc, p.list.as_deref()).await?;
            svc.shopping_list_detail(&l).await
        }
        .await)
    }

    #[tool(
        description = "The open lines of a shopping list as plain text, grouped by aisle in the store's order, one Markdown task per line (`- [ ] 2 lemons`). Use it to read the list out or paste it elsewhere; shopping_lists_get has the ids and details.",
        annotations(read_only_hint = true)
    )]
    async fn shopping_lists_text(&self, Parameters(p): Parameters<ListParams>) -> Result<CallToolResult, McpError> {
        let svc = self.current();
        ok(async {
            let l = list_of(&svc, p.list.as_deref()).await?;
            svc.shopping_list_text(&l).await
        }
        .await)
    }

    #[tool(
        description = "Create a new shopping list. It is not the default list; shopping_lists_update with `is_default: true` makes it so.",
        annotations(destructive_hint = false)
    )]
    async fn shopping_lists_create(&self, Parameters(p): Parameters<ListCreateParams>) -> Result<CallToolResult, McpError> {
        ok(self.current().shopping_list_create(&ListCreate { name: p.name }, p.idempotency_key.as_deref()).await)
    }

    #[tool(
        description = "Change a shopping list: rename it (`name`), make it the default (`is_default: true`), archive it or bring it back (`archived`). `list` is required: name the list the person means, never assume the default. Send at least one change; several may go in one call (bring a list back and make it the default). The default list cannot be archived, and an archived one cannot be the default: make another list the default first, or bring the list back. Answers the list with its new `revision`.",
        annotations(destructive_hint = false)
    )]
    async fn shopping_lists_update(&self, Parameters(p): Parameters<ListUpdateParams>) -> Result<CallToolResult, McpError> {
        let svc = self.current();
        ok(async {
            if p.name.is_none() && p.is_default.is_none() && p.archived.is_none() {
                return Err(AppError::BadRequest("nothing to change: send `name`, `is_default` or `archived`".into()));
            }
            let l = list_of(&svc, Some(&p.list)).await?;
            let req = ListUpdate { name: p.name, is_default: p.is_default, archived: p.archived, expected_revision: p.expected_revision, ..Default::default() };
            svc.shopping_list_update(&l, &req, p.idempotency_key.as_deref()).await
        }
        .await)
    }

    #[tool(
        description = "Delete a shopping list with all its lines and recipes. Cannot be undone; to put a list aside, archive it with shopping_lists_update instead. The default list cannot be deleted: make another list the default first.",
        annotations(destructive_hint = true)
    )]
    async fn shopping_lists_delete(&self, Parameters(p): Parameters<ListDeleteParams>) -> Result<CallToolResult, McpError> {
        let svc = self.current();
        ok(async {
            let l = list_of(&svc, Some(&p.list)).await?;
            svc.shopping_list_delete(&l, p.idempotency_key.as_deref()).await
        }
        .await)
    }

    // ----- recipes on a list

    #[tool(
        description = "Step 1 of adding recipes to a shopping list: shows what would be added, merged, skipped as a staple and asked, and writes nothing. Never commit without a preview. Show the person what will be merged, skipped and asked, and ask the `questions`; then call shopping_lists_add_recipes with the same request, the `preview_token` (good for 15 minutes) and `learned` unchanged. Each line has an `id` (`r0-l3`), an `effect` and `selected`: what the commit adds unless told otherwise (false for optional ingredients, skipped staples and foods removed from the list); line ids go in the commit's `exclude` or `include`. Each question has an `id` (`q1`) for the commit's `answers`. With `plan` (dates) instead of `recipes`, it builds the list from the meal plan: `plan.entries` says per planned recipe what happens (add, keep, rescale, remove, declined, skipped) and why; meals already cooked are left out (`why: cooked`); `plan.shelf: true` also builds the meals planned without a day. Tell the person, and offer the declined ones (taken off the list by hand, or bought and cleared) for `plan.restore`.",
        annotations(read_only_hint = true)
    )]
    async fn shopping_lists_preview_add(&self, Parameters(p): Parameters<PreviewAddParams>) -> Result<CallToolResult, McpError> {
        let svc = self.current();
        ok(async {
            let l = list_of(&svc, p.list.as_deref()).await?;
            svc.shopping_preview(&l, &AddRequest { recipes: p.recipes, plan: p.plan, skip_staples: p.skip_staples, ..Default::default() }).await
        }
        .await)
    }

    #[tool(
        description = "Step 2 of adding recipes: commit a preview of shopping_lists_preview_add once the person has seen it. Send the same `list`, `recipes` and `skip_staples`, the `preview_token`, `learned` exactly as the preview answered it, and the person's choices: `answers` by question id, each {\"use\": \"suggestion\"}, {\"use\": \"apart\"} (keep the amounts apart, do not ask again) or {\"use\": \"text\", \"text\": \"4 onions\"}; `exclude` and `include` (line ids of the preview). Ask the person; do not pick answers for them. A question left unanswered keeps the amounts apart and stays on the line for shopping_lists_answer_item. Nothing is guessed: an id or answer the preview does not have is bad_request. When the preview went stale the error is preview_expired with a fresh `preview`: show what changed and commit that one.",
        annotations(destructive_hint = false)
    )]
    async fn shopping_lists_add_recipes(&self, Parameters(p): Parameters<AddRecipesParams>) -> Result<CallToolResult, McpError> {
        let svc = self.current();
        ok(async {
            let l = list_of(&svc, p.list.as_deref()).await?;
            svc.shopping_recipes_add(&l, &p.request, p.idempotency_key.as_deref()).await
        }
        .await)
    }

    #[tool(
        description = "Change the servings or the scale of a recipe already on a shopping list (`list_recipe`). Its lines follow, and so do its expanded sub-recipes; a ticked line stays ticked, with any more needed on an extra line, and a line changed by hand keeps its text.",
        annotations(destructive_hint = false)
    )]
    async fn shopping_lists_rescale_recipe(&self, Parameters(p): Parameters<RescaleParams>) -> Result<CallToolResult, McpError> {
        let svc = self.current();
        ok(async {
            let l = list_of(&svc, p.list.as_deref()).await?;
            svc.shopping_recipe_rescale(&l, &p.list_recipe, &p.request, p.idempotency_key.as_deref()).await
        }
        .await)
    }

    #[tool(
        description = "Take a recipe off a shopping list (`list_recipe`), with its expanded sub-recipes and their share of every line. A line left with no source goes, unless it was ticked or changed by hand.",
        annotations(destructive_hint = true)
    )]
    async fn shopping_lists_remove_recipe(&self, Parameters(p): Parameters<ListRecipeParams>) -> Result<CallToolResult, McpError> {
        let svc = self.current();
        ok(async {
            let l = list_of(&svc, p.list.as_deref()).await?;
            svc.shopping_recipe_remove(&l, &p.list_recipe, p.expected_revision, p.idempotency_key.as_deref()).await
        }
        .await)
    }

    #[tool(
        description = "Read a recipe on a shopping list again after the recipe was edited (`recipe_changed` in shopping_lists_get), at the same servings. Its sub-recipes are not read again. not_found when the recipe is gone.",
        annotations(destructive_hint = false)
    )]
    async fn shopping_lists_refresh_recipe(&self, Parameters(p): Parameters<ListRecipeParams>) -> Result<CallToolResult, McpError> {
        let svc = self.current();
        ok(async {
            let l = list_of(&svc, p.list.as_deref()).await?;
            svc.shopping_recipe_refresh(&l, &p.list_recipe, &RefreshRequest { expected_revision: p.expected_revision }, p.idempotency_key.as_deref()).await
        }
        .await)
    }

    // ----- items

    #[tool(
        description = "Add things to a shopping list by hand, as text (`lines` or a pasted `text`); for recipes use shopping_lists_preview_add. A line that reads as an amount and a food joins the open line of that food (\"2 lemons\" + \"1 lemon\" = 3 lemons); other text is kept as typed. A food whose line was removed comes back.",
        annotations(destructive_hint = false)
    )]
    async fn shopping_lists_add_items(&self, Parameters(p): Parameters<AddItemsParams>) -> Result<CallToolResult, McpError> {
        let svc = self.current();
        ok(async {
            let l = list_of(&svc, p.list.as_deref()).await?;
            svc.shopping_items_add(&l, &p.request, p.idempotency_key.as_deref()).await
        }
        .await)
    }

    #[tool(
        description = "Tick or untick lines of a shopping list (in the cart or not): by id (`items`), or by name (`names` with `checked`). Sets a state, never toggles. A name is applied only when it matches exactly one line (its food or its exact text); nothing is guessed, and the rest come back as `ambiguous` (with `candidates` and their ids) or `not_found`. Ask the person about the ambiguous ones and tick them by id. Unticking joins a line with its extra line.",
        annotations(destructive_hint = false)
    )]
    async fn shopping_lists_check(&self, Parameters(p): Parameters<CheckParams>) -> Result<CallToolResult, McpError> {
        let svc = self.current();
        ok(async {
            let l = list_of(&svc, p.list.as_deref()).await?;
            svc.shopping_check(&l, &p.request, p.idempotency_key.as_deref()).await
        }
        .await)
    }

    #[tool(description = "Change one line of a shopping list (`item`: its id): its name, amount, note or aisle, or back to the amount its sources add up to (`reset_override`). A new name or amount is kept when the recipes on the list change; the line stays the same food. To tick a line use shopping_lists_check; to answer its `question`, shopping_lists_answer_item.")]
    async fn shopping_lists_update_item(&self, Parameters(p): Parameters<UpdateItemParams>) -> Result<CallToolResult, McpError> {
        let svc = self.current();
        ok(async {
            item_check(&svc, p.list.as_deref(), &p.item).await?;
            svc.shopping_item_update(&p.item, &p.request, p.idempotency_key.as_deref()).await
        }
        .await)
    }

    #[tool(
        description = "Answer the open `question` of a line on a shopping list: amounts the rules would not add up on their own (\"2 onions\" and \"1 cup chopped onions\"). `item` is the line's id, which is also its `question.id`. `use`: `suggestion` takes `question.suggestion.text` (its conversion is remembered for later), `apart` keeps the amounts apart and stops asking, `text` sets the line's text. Ask the person; do not pick for them.",
        annotations(destructive_hint = false)
    )]
    async fn shopping_lists_answer_item(&self, Parameters(p): Parameters<AnswerItemParams>) -> Result<CallToolResult, McpError> {
        let svc = self.current();
        ok(async {
            item_check(&svc, p.list.as_deref(), &p.item).await?;
            svc.shopping_item_answer(&p.item, &p.request, p.idempotency_key.as_deref()).await
        }
        .await)
    }

    #[tool(
        description = "Remove one line from a shopping list (`item`: its id); to mark it bought, use shopping_lists_check instead. A recipe rescaled or added later does not bring the food back (a preview shows it as `removed`); adding the food by hand does, and shopping_lists_restore_item brings back the line itself. When the line was the last one of a recipe on the list (none open or ticked), the recipe leaves the list too and the answer names it in `recipes_removed`; then the line cannot be restored, and adding the recipe again offers all its lines.",
        annotations(destructive_hint = true)
    )]
    async fn shopping_lists_delete_item(&self, Parameters(p): Parameters<ItemParams>) -> Result<CallToolResult, McpError> {
        let svc = self.current();
        ok(async {
            item_check(&svc, p.list.as_deref(), &p.item).await?;
            svc.shopping_item_remove(&p.item, p.idempotency_key.as_deref()).await
        }
        .await)
    }

    #[tool(
        description = "Bring back a line removed with shopping_lists_delete_item (`item`: its id), with its sources. An unticked one joins the open line of the same food if there is one, and the answer is that line. not_found unless the line is removed.",
        annotations(destructive_hint = false)
    )]
    async fn shopping_lists_restore_item(&self, Parameters(p): Parameters<ItemParams>) -> Result<CallToolResult, McpError> {
        let svc = self.current();
        ok(async {
            item_check(&svc, p.list.as_deref(), &p.item).await?;
            svc.shopping_item_restore(&p.item, p.idempotency_key.as_deref()).await
        }
        .await)
    }

    #[tool(
        description = "Clear the cart after shopping: delete every ticked line of a shopping list, with its sources. A recipe on the list with no line left open or ticked leaves the list too (`recipes_removed` in the answer), so adding it again later adds it anew. To remove a single line use shopping_lists_delete_item.",
        annotations(destructive_hint = true)
    )]
    async fn shopping_lists_clear_checked(&self, Parameters(p): Parameters<ListWriteParams>) -> Result<CallToolResult, McpError> {
        let svc = self.current();
        ok(async {
            let l = list_of(&svc, p.list.as_deref()).await?;
            svc.shopping_clear_checked(&l, p.idempotency_key.as_deref()).await
        }
        .await)
    }

    // ----- staples and aisles

    #[tool(
        description = "The household's staples: foods it always has (salt, oil), left out when a recipe is added while `skip_staples` is on. Also `suggestions`: foods many recipes use that could be staples. Change them with staples_update.",
        annotations(read_only_hint = true)
    )]
    async fn staples_list(&self) -> Result<CallToolResult, McpError> {
        ok(self.current().shopping_staples().await)
    }

    #[tool(description = "Change the staples, one `action` per call: make a food a staple or change it (`set`), stop it being one (`remove`), stop suggesting it (`dismiss`), or turn the household setting `skip_staples` on or off. Read staples_list first to see what is there.")]
    async fn staples_update(&self, Parameters(p): Parameters<StaplesUpdateParams>) -> Result<CallToolResult, McpError> {
        let svc = self.current();
        let key = p.idempotency_key.as_deref();
        ok(async {
            let action = p.action.name();
            match p.action {
                StapleAction::Set => {
                    let name = needs(p.name.as_deref(), "name", action)?;
                    svc.shopping_staple_put(name, &StaplePut { synonyms: p.synonyms.clone(), running_low: p.running_low }, key).await
                }
                StapleAction::Remove => svc.shopping_staple_delete(needs(p.name.as_deref(), "name", action)?, key).await,
                StapleAction::Dismiss => svc.shopping_staple_dismiss(&StapleDismiss { name: needs(p.name.clone(), "name", action)? }, key).await,
                StapleAction::SkipStaples => svc.shopping_settings_put(&SettingsPut { skip_staples: needs(p.skip_staples, "skip_staples", action)? }, key).await,
            }
        }
        .await)
    }

    #[tool(
        description = "The stores and their aisles in order, and `foods`: the aisle the household has learned for each food (`source` user, rule or ai). Read it before aisles_update, which takes the aisles' ids.",
        annotations(read_only_hint = true)
    )]
    async fn aisles_list(&self) -> Result<CallToolResult, McpError> {
        let svc = self.current();
        ok(async {
            let mut v = svc.shopping_aisles().await?;
            let foods = svc.shopping_foods().await?;
            if let (Value::Object(m), Some(f)) = (&mut v, foods.get("foods")) {
                m.insert("foods".into(), f.clone());
            }
            Ok::<Value, AppError>(v)
        }
        .await)
    }

    #[tool(description = "Change the aisles, one of two ways. `aisles`: the store's whole aisle list in the new order, as aisles_list gave it; this also adds, renames and removes aisles. Or `food` with `aisle`: where that food is from now on; its open lines move there.")]
    async fn aisles_update(&self, Parameters(p): Parameters<AislesUpdateParams>) -> Result<CallToolResult, McpError> {
        let svc = self.current();
        let key = p.idempotency_key.as_deref();
        ok(async {
            match (p.aisles, p.food) {
                (Some(aisles), None) => {
                    let store_id = match p.store_id.filter(|s| !s.trim().is_empty()) {
                        Some(s) => s,
                        None => {
                            let all = svc.shopping_aisles().await?;
                            let stores = all["stores"].as_array().cloned().unwrap_or_default();
                            match stores.as_slice() {
                                [one] => one["id"].as_str().unwrap_or_default().to_string(),
                                _ => return Err(AppError::BadRequest(format!("there are {} stores: send `store_id`", stores.len()))),
                            }
                        }
                    };
                    svc.shopping_aisles_put(&AislesPut { store_id, aisles }, key).await
                }
                (None, Some(food)) => {
                    let aisle = needs(p.aisle, "aisle", "food")?;
                    svc.shopping_food_aisle_put(&food, &FoodAislePut { aisle }, key).await
                }
                _ => Err(AppError::BadRequest("send either `aisles` (the order of a store's aisles) or `food` with `aisle`".into())),
            }
        }
        .await)
    }
}
