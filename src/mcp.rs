//! MCP server (rmcp). Every tool is a thin wrapper over [`AppService`], the same
//! service layer the REST handlers use: write tools run the same flow (revision
//! preconditions, idempotency replay, outcome reporting) and return the same result and
//! error objects as HTTP. Over `/mcp` every request runs as the identity the gate attached
//! to it ([`crate::oidc::McpIdentity`]): `bearer` for the shared token, `oidc:<name>` for a
//! sign-in token, in the lower of the token's grant and the server's mode
//! ([`RecipeMcp::for_request`]). `simmer mcp-stdio` runs as `AppService::stdio_actor()`
//! (`MCP_STDIO_ACTOR`, default `stdio:<unix user>`) in the server's mode.
//!
//! `[mcp] mode` ([`McpMode`]) applies to both transports. `off`: `/mcp` answers 403 `mcp_off`
//! and the stdio command does not start. `read-only`: only the tools whose `read_only_hint`
//! is true are listed and accepted ([`RecipeMcp::tools`] is the list); a call to another tool
//! is a tool error with the code `mcp_read_only`. A tool is marked read-only only if it writes
//! nothing on the server, not even a pending picture; a test checks the marks against a fixed
//! list. One read-only tool has a write behind an argument: `recipes_scale` with `lookup: true`
//! stores the model's answers in the density cache, so in read-only mode that call is refused
//! with `mcp_read_only` before anything runs. `/mcp` also refuses a request whose `Origin` is
//! not this server's ([`origin_allowed`]).
//!
//! The descriptions are written for an assistant: what a tool is for, which neighbour to use
//! instead, and what to do with the answer. Conventions shared by all tools (how a recipe is
//! named, revisions, retries, the preview of multi-file operations) are said once, in the
//! server instructions of the `#[tool_handler]` below. Facts about one parameter go in its doc
//! comment, which becomes the schema's description.
//!
//! The shopping-list tools are in [`shopping`] (a second `#[tool_router]` block, added to this
//! one's in [`RecipeMcp::all_tools`]). They follow the switch `[shopping] enabled` as well as the
//! mode: while it is off they are left out of `tools/list` and a call answers `feature_off` with
//! `feature: "shopping"`. The switch is a live setting, so it is not part of the routers kept per
//! mode: `tools/list` filters the mode's list with the switch as it is at that moment. Over
//! `/mcp` the server follows the live settings ([`Live`]): the switch, and the service a
//! shopping tool runs on, are read per call ([`RecipeMcp::current`]), so a change applies to an
//! open session without a restart. `simmer mcp-stdio` is its own process and keeps the settings
//! it started with.
//!
//! The meal plan's two tools are in [`meal_plan`] (a third `#[tool_router]` block) and follow
//! `[meal_plan] enabled` in the same way, with `feature: "meal_plan"`.


use std::sync::OnceLock;

use axum::extract::{Request, State};
use axum::http::{header, HeaderMap};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Router;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{schemars, tool, tool_handler, tool_router, ErrorData as McpError, ServerHandler};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::config::Config;
use crate::error::{AppError, AppResult};
use crate::features::{mcp_off, McpMode};
use crate::models::*;
use crate::service::live::Live;
use crate::service::AppService;

mod meal_plan;
mod shopping;

#[derive(Clone)]
pub struct RecipeMcp {
    svc: AppService,
    /// The tools this server offers in its mode (`[mcp] mode`): one router per mode for the
    /// whole process ([`RecipeMcp::mode_tools`]).
    tools: &'static ToolRouter<Self>,
    mode: McpMode,
    /// The live settings over `/mcp` ([`RecipeMcp::following`]); `None` for stdio and tests,
    /// which keep the settings of `svc`.
    live: Option<Live>,
    /// Over `/mcp` ([`http_router`]): every list and call must carry the identity the gate
    /// attached, and runs on a copy made for it ([`RecipeMcp::for_request`]). False for stdio
    /// and tests, and for that copy itself.
    needs_identity: bool,
    /// This copy is read-only because of the token's grant, not because of `mcp.mode`: the
    /// refusals then say that this sign-in may only read, not which setting to change.
    limited_by_grant: bool,
}

/// The tools of one MCP mode, built on first use and kept for the life of the process: the
/// router (the tools' JSON schemas are generated when it is built) and the names it offers.
/// Nothing in it depends on a session, a caller or the settings other than the mode: the
/// router holds the tools' descriptions, schemas and handler functions, and a handler gets
/// the server it runs on (its service, caller and settings snapshot) with each call.
struct ModeTools {
    router: ToolRouter<RecipeMcp>,
    /// the names in `router`, sorted
    offered: Vec<String>,
}

impl ModeTools {
    fn new(router: ToolRouter<RecipeMcp>) -> Self {
        let offered = router.list_all().into_iter().map(|t| t.name.to_string()).collect();
        Self { router, offered }
    }
}

fn ok<T: Serialize>(r: AppResult<T>) -> Result<CallToolResult, McpError> {
    Ok(match r {
        Ok(v) => {
            let v = serde_json::to_value(v).unwrap_or(Value::Null);
            let v = if v.is_object() { v } else { json!({ "result": v }) };
            CallToolResult::structured(v)
        }
        Err(e) => CallToolResult::structured_error(e.to_json()),
    })
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ScaleToolParams {
    /// Recipe id (uuid), slug or repository path.
    pub id: String,
    /// `linear` (default) or `ai`.
    #[serde(default)]
    pub mode: ScaleMode,
    /// Ingredient target: the ingredient the cook has an amount of; must match one occurrence with a quantity unless `occurrence` is set.
    #[serde(default)]
    pub ingredient: String,
    /// Ingredient target: the occurrence (the ingredient's recipe-wide `index`), for a name used more than once.
    #[serde(default)]
    pub occurrence: Option<usize>,
    /// Ingredient target: the amount the cook has, e.g. "3" or "400 g".
    #[serde(default)]
    pub quantity: String,
    /// Ingredient target: the unit of `quantity` when it is not written in it.
    #[serde(default)]
    pub unit: Option<String>,
    /// Factor target: multiply the recipe by this number (0.05 to 20).
    #[serde(default)]
    pub factor: Option<f64>,
    /// Servings target: the servings wanted; needs a recipe with numeric servings.
    #[serde(default)]
    pub servings: Option<f64>,
    /// mode=ai only, at most 500 characters: notes from the cook ("I have 3 eggs and one 9x13 pan").
    #[serde(default)]
    pub constraints: Option<String>,
    /// `off` (default), `dry` (volumes of ingredients that are not liquids become grams) or
    /// `all` (liquids too). Applied after scaling; without a target the recipe is converted as it is.
    #[serde(default)]
    pub weights: WeightMode,
    /// With `weights`: ask the AI model about ingredients the density table does not know.
    /// Stores the answers on the server, so it is refused while MCP is read-only.
    #[serde(default)]
    pub lookup: bool,
    /// With `weights`: weigh amounts below a tablespoon too (not a pinch or a dash), shown to
    /// two significant figures below 10 g.
    #[serde(default)]
    pub small_amounts: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RecipeRef {
    /// Recipe id (uuid), slug (file name without .cook) or repository path.
    pub id: String,
}

/// `recipes_draft`: the draft request without the variation fields, which have their own tool.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct DraftToolParams {
    /// `url` (a recipe web page or a video link), `text` (pasted recipe text) or `image`
    /// (pictures of one recipe).
    pub source: String,
    /// source=url: the page or video address (http or https). source=text or image: optional
    /// link to the original recipe, never fetched; it becomes the draft's `source`.
    #[serde(default)]
    pub url: Option<String>,
    /// source=text: the pasted text (at most 60000 characters by default).
    #[serde(default)]
    pub text: Option<String>,
    /// source=image: 1 to 4 (by default) pictures of the same recipe, in reading order, each
    /// {media_type: image/jpeg, image/png or image/webp, data: base64}.
    #[serde(default)]
    pub images: Vec<crate::draft::DraftImage>,
    /// true: when the material holds several separate recipes, the answer may be `kind: choose`
    /// with a list of `choices` instead of a draft. Default false: the first recipe is drafted
    /// and a warning names the others.
    #[serde(default)]
    pub choices: bool,
    /// One entry of a `choose` answer's `choices`, sent back unchanged with the same request:
    /// only that recipe is drafted.
    #[serde(default)]
    pub pick: Option<crate::draft::DraftPick>,
    /// true: draft all of the material as one recipe (parts become sections). Not with `pick`.
    #[serde(default)]
    pub combine: bool,
    // still accepted for callers from before recipes_draft_variation, not listed in the schema
    #[serde(default)]
    #[schemars(skip)]
    pub recipe: Option<String>,
    #[serde(default)]
    #[schemars(skip)]
    pub instruction: Option<String>,
    #[serde(default)]
    #[schemars(skip)]
    pub context: Option<String>,
    #[serde(default)]
    #[schemars(skip)]
    pub copy_image: bool,
}

impl From<DraftToolParams> for crate::draft::DraftRequest {
    fn from(p: DraftToolParams) -> Self {
        Self {
            source: p.source,
            url: p.url,
            text: p.text,
            images: p.images,
            choices: p.choices,
            pick: p.pick,
            combine: p.combine,
            recipe: p.recipe,
            instruction: p.instruction,
            context: p.context,
            copy_image: p.copy_image,
            dish: None,
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VariationToolParams {
    /// The saved recipe to adapt: id (uuid), slug or repository path.
    pub recipe: String,
    /// What to change, in plain words ("make it vegetarian, keeping the texture"); at most
    /// 2000 characters by default.
    pub instruction: String,
    /// Optional: an earlier answer or plan about this recipe that the change should follow,
    /// at most 8000 characters.
    #[serde(default)]
    pub context: Option<String>,
    /// Optional: true gives the draft the original's main picture; otherwise it has none.
    #[serde(default)]
    pub copy_image: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct HistoryParams {
    /// Recipe id (uuid), slug or repository path.
    pub id: String,
    /// Most versions to return: default 50, at most 200.
    #[serde(default)]
    pub limit: Option<usize>,
    /// Paging: only versions older than this commit (the last `commit` of the previous page).
    #[serde(default)]
    pub before: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct HistoryGetParams {
    /// Recipe id (uuid), slug or repository path.
    pub id: String,
    /// A `commit` from recipes_history (full or abbreviated hex).
    pub commit: String,
    /// True: answer the unified diff of the recipe file that commit made, instead of the version.
    #[serde(default)]
    pub diff: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RestoreParams {
    /// Recipe id (uuid), slug or repository path.
    pub id: String,
    /// Optional idempotency key; see recipes_create.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    #[serde(flatten)]
    pub request: RestoreRequest,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct DeletedParams {
    /// Most entries to return: default 50, at most 200.
    #[serde(default)]
    pub limit: Option<usize>,
    /// Paging: the `next_before` of the previous page.
    #[serde(default)]
    pub before: Option<String>,
    /// With `path`: show this deleted recipe (a `commit` from the list) instead of the list.
    #[serde(default)]
    pub commit: Option<String>,
    /// With `commit`: the `path` from the list.
    #[serde(default)]
    pub path: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct UndeleteParams {
    /// Optional idempotency key; see recipes_create.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    #[serde(flatten)]
    pub request: UndeleteRequest,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CreateParams {
    /// Optional idempotency key (1-128 of A-Z a-z 0-9 . _ : -, e.g. a random UUID). Retrying
    /// with the same key returns the original result instead of creating a second recipe.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    #[serde(flatten)]
    pub recipe: RecipeInput,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct UpdateParams {
    /// Recipe id (uuid), slug or repository path.
    pub id: String,
    /// The recipe's `blob_sha` from recipes_get. Required.
    #[serde(default)]
    pub expected_revision: Option<String>,
    /// Optional idempotency key; see recipes_create.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    /// Only when the new content is a variation that replaces this recipe: what was asked for
    /// ("make it vegan"). It labels the commit in the recipe's history.
    #[serde(default)]
    pub variation_instruction: Option<String>,
    /// Only when the new content is this recipe with its amounts converted to weights
    /// (`cook_as_written` from recipes_scale): true labels the commit so. Not together with
    /// `variation_instruction`.
    #[serde(default)]
    pub converted_to_weights: bool,
    /// The new content: either `cook` (the whole file) or structured fields, applied to the
    /// stored file: front matter they do not cover is kept, tags and categories are replaced,
    /// and omitted servings / prep_minutes / cook_minutes / source / author are kept
    /// (`author: ""` removes the author).
    #[serde(flatten)]
    pub recipe: RecipeInput,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct DeleteParams {
    /// Recipe id (uuid), slug or repository path.
    pub id: String,
    /// The recipe's `blob_sha` from recipes_get. Required.
    #[serde(default)]
    pub expected_revision: Option<String>,
    /// Optional idempotency key; see recipes_create.
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct OperationParams {
    /// The `operation_id` returned by a write (or the idempotency key you sent).
    pub id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ExportParams {
    /// Only these recipes (ids, slugs or paths); every recipe when left out.
    #[serde(default)]
    pub recipes: Option<Vec<String>>,
}

/// Preview and retry fields of every multi-file tool (the server instructions say how to use them).
#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct BulkArgs {
    /// Optional idempotency key; see recipes_create.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    #[serde(flatten)]
    pub bulk: BulkParams,
}

impl BulkArgs {
    fn opts(&self) -> BulkOptions {
        BulkOptions::from_params(&self.bulk, self.idempotency_key.clone())
    }
}

/// Which labels a `labels_*` tool works on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum LabelKind {
    /// tags
    Tag,
    /// categories
    Category,
}

impl LabelKind {
    /// The name the service takes.
    fn as_str(self) -> &'static str {
        match self {
            LabelKind::Tag => "tag",
            LabelKind::Category => "category",
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct LabelListParams {
    /// `tag` or `category`.
    pub kind: LabelKind,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct LabelNameParams {
    /// `tag` or `category`.
    pub kind: LabelKind,
    /// The label's name (case-insensitive).
    pub name: String,
    #[serde(flatten)]
    pub args: BulkArgs,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct LabelCreateParams {
    /// `tag` or `category`.
    pub kind: LabelKind,
    /// The new label's name.
    pub name: String,
    /// Recipes (ids, slugs or paths) to add it to, in the same commit.
    #[serde(default)]
    pub recipes: Vec<String>,
    #[serde(flatten)]
    pub args: BulkArgs,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct LabelRenameParams {
    /// `tag` or `category`.
    pub kind: LabelKind,
    /// Current name.
    pub name: String,
    pub new_name: String,
    #[serde(flatten)]
    pub args: BulkArgs,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct LabelMergeParams {
    /// `tag` or `category`.
    pub kind: LabelKind,
    /// The labels to merge away.
    pub sources: Vec<String>,
    /// The label they become.
    pub target: String,
    #[serde(flatten)]
    pub args: BulkArgs,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TagGroupsParams {
    /// The complete new group list, in menu order: `[{"name": "Cuisine", "tags": ["italian"]}]`.
    /// Groups left out are removed; `[]` removes every group.
    pub groups: Vec<crate::taxonomy::TagGroup>,
    #[serde(flatten)]
    pub args: BulkArgs,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct IngredientRenameParams {
    pub from: String,
    pub to: String,
    #[serde(flatten)]
    pub args: BulkArgs,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct IngredientMergeParams {
    /// The names to merge away.
    pub sources: Vec<String>,
    /// The name they become.
    pub target: String,
    #[serde(flatten)]
    pub args: BulkArgs,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct DeleteManyParams {
    /// The recipes to delete: each a recipe id (uuid), slug or repository path.
    pub recipes: Vec<String>,
    #[serde(flatten)]
    pub args: BulkArgs,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ImportToolParams {
    pub files: Vec<ImportFile>,
    #[serde(flatten)]
    pub args: BulkArgs,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct LabelAssignParams {
    /// `tag` or `category`.
    pub kind: LabelKind,
    /// Recipe id (uuid), slug or repository path.
    #[serde(alias = "recipe")]
    pub id: String,
    /// The label's name.
    pub name: String,
    /// Optional: the recipe's `blob_sha`; when given the change is refused if the file changed.
    #[serde(default)]
    pub expected_revision: Option<String>,
    /// Optional idempotency key; see recipes_create.
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

impl LabelAssignParams {
    fn opts(&self) -> WriteOptions {
        WriteOptions { idempotency_key: self.idempotency_key.clone(), expected_revision: self.expected_revision.clone() }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct NoteParams {
    /// Recipe id (uuid), slug or repository path.
    #[serde(alias = "recipe")]
    pub id: String,
    /// The note, plain text, at most 500 characters. Line breaks become spaces.
    pub text: String,
    /// Optional: the date to show in the note (`YYYY-MM-DD`); used when within a day of the
    /// server's date, which is the default.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub date: Option<chrono::NaiveDate>,
    /// Optional: the recipe's `blob_sha`; when given the note is refused if the file changed.
    #[serde(default)]
    pub expected_revision: Option<String>,
    /// Optional idempotency key; see recipes_create.
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

#[tool_router]
impl RecipeMcp {
    /// The server for `svc`'s MCP mode: every tool in `read-write`, the read-only tools in
    /// `read-only`, none in `off` (the transports refuse to serve then, see [`http_router`]
    /// and [`stdio_allowed`]).
    ///
    /// The mode is read from `svc`'s settings for each server (each `/mcp` session), so a
    /// settings change of the mode applies to the next session; the routers themselves are
    /// built once per mode ([`Self::mode_tools`]).
    pub fn new(svc: AppService) -> Self {
        let mode = svc.cfg.mcp.mode;
        Self { svc, tools: &Self::mode_tools(mode).router, mode, live: None, needs_identity: false, limited_by_grant: false }
    }

    /// The server of `/mcp`: it serves no list and no call without the identity the gate
    /// attached to the HTTP request ([`Self::for_request`]).
    fn expecting_identity(mut self) -> Self {
        self.needs_identity = true;
        self
    }

    /// The server one request runs on. Over `/mcp`: a copy as the identity the gate attached
    /// to the HTTP request (rmcp puts the request's `http::request::Parts` into the context's
    /// extensions), with that caller and the lower of its grant and this server's mode (the
    /// mode of the live settings when the request arrived), and that mode's tools. Every
    /// `self.svc`, `self.current()` and `self.mode` of a tool then reads the copy. A request
    /// without an identity is refused, never run as `bearer` in the server's mode. Elsewhere
    /// (stdio, tests): this server itself.
    fn for_request(&self, context: &rmcp::service::RequestContext<rmcp::RoleServer>) -> Result<Self, McpError> {
        if !self.needs_identity {
            return Ok(self.clone());
        }
        let identity = context.extensions.get::<axum::http::request::Parts>().and_then(|p| p.extensions.get::<crate::oidc::McpIdentity>());
        let Some(identity) = identity else {
            tracing::warn!("request to /mcp without an identity refused (it did not pass the gate)");
            return Err(McpError::invalid_request("this request carries no checked token, so it was refused", None));
        };
        let mode = identity.grant.effective(self.mode);
        Ok(Self {
            svc: self.svc.as_caller(identity.caller.clone()),
            tools: &Self::mode_tools(mode).router,
            mode,
            live: self.live.clone(),
            needs_identity: false,
            limited_by_grant: mode != self.mode,
        })
    }

    /// Why this server does not write: `mcp.mode`, or the token's grant.
    fn read_only_reason(&self) -> &'static str {
        if self.limited_by_grant {
            "This sign-in may only read on this server (its token gives no write permission)"
        } else {
            "MCP is read-only on this server (setting mcp.mode)"
        }
    }

    /// The same server, reading the settings that can change while a session is open (today:
    /// the shopping switch) from `live` on each call instead of from the snapshot it was made
    /// with. The mode stays the session's.
    pub fn following(mut self, live: Live) -> Self {
        self.live = Some(live);
        self
    }

    /// The service a tool runs on: the live settings' service as this server's caller when the
    /// server follows them, else the one it was made with.
    fn current(&self) -> AppService {
        match &self.live {
            Some(l) => l.current().as_caller(self.svc.caller.clone()),
            None => self.svc.clone(),
        }
    }

    /// Are shopping lists switched on, now?
    fn shopping_on(&self) -> bool {
        match &self.live {
            Some(l) => l.cfg().shopping.enabled,
            None => self.svc.shopping_enabled(),
        }
    }

    /// Is the meal plan switched on, now?
    fn meal_plan_on(&self) -> bool {
        match &self.live {
            Some(l) => l.cfg().meal_plan.enabled,
            None => self.svc.meal_plan_enabled(),
        }
    }

    /// Why a tool is not offered now although the mode has it: the shopping lists or the meal
    /// plan it belongs to are switched off (403 `feature_off`).
    fn switched_off(&self, name: &str) -> Option<AppError> {
        if Self::is_shopping_tool(name) && !self.shopping_on() {
            Some(crate::features::shopping_off())
        } else if Self::is_meal_plan_tool(name) && !self.meal_plan_on() {
            Some(crate::features::meal_plan_off())
        } else {
            None
        }
    }

    /// Every tool: the recipe tools of this block, the shopping tools of [`shopping`] and the
    /// meal plan's of [`meal_plan`].
    fn all_tools() -> ToolRouter<Self> {
        Self::tool_router() + Self::shopping_tool_router() + Self::meal_plan_tool_router()
    }

    /// The names of the meal plan's tools, which follow `[meal_plan] enabled`, sorted.
    pub fn meal_plan_tool_names() -> &'static [String] {
        static NAMES: OnceLock<Vec<String>> = OnceLock::new();
        NAMES.get_or_init(|| Self::meal_plan_tool_router().list_all().into_iter().map(|t| t.name.to_string()).collect())
    }

    fn is_meal_plan_tool(name: &str) -> bool {
        Self::meal_plan_tool_names().iter().any(|n| n == name)
    }

    /// The names of the shopping tools, which follow `[shopping] enabled`, sorted.
    pub fn shopping_tool_names() -> &'static [String] {
        static NAMES: OnceLock<Vec<String>> = OnceLock::new();
        NAMES.get_or_init(|| Self::shopping_tool_router().list_all().into_iter().map(|t| t.name.to_string()).collect())
    }

    fn is_shopping_tool(name: &str) -> bool {
        Self::shopping_tool_names().iter().any(|n| n == name)
    }

    /// The tools of `mode`: every tool in `read-write`, the read-only ones in `read-only`, none
    /// in `off`. Built once per process and mode.
    fn mode_tools(mode: McpMode) -> &'static ModeTools {
        static READ_WRITE: OnceLock<ModeTools> = OnceLock::new();
        static READ_ONLY: OnceLock<ModeTools> = OnceLock::new();
        static OFF: OnceLock<ModeTools> = OnceLock::new();
        let cell = match mode {
            McpMode::ReadWrite => &READ_WRITE,
            McpMode::ReadOnly => &READ_ONLY,
            McpMode::Off => &OFF,
        };
        cell.get_or_init(|| ModeTools::new(Self::router_of(mode)))
    }

    /// A newly generated router of `mode` (what [`Self::mode_tools`] keeps).
    fn router_of(mode: McpMode) -> ToolRouter<Self> {
        let mut tools = Self::all_tools();
        for (name, read_only) in Self::tools() {
            if mode == McpMode::Off || (mode == McpMode::ReadOnly && !read_only) {
                tools.remove_route(&name);
            }
        }
        tools
    }

    /// Every tool's name, the shopping and meal plan tools included whatever the switches, sorted.
    pub fn tool_names() -> Vec<String> {
        Self::mode_tools(McpMode::ReadWrite).offered.clone()
    }

    /// Every tool with its read-only mark (`annotations.readOnlyHint`), sorted by name.
    pub fn tools() -> Vec<(String, bool)> {
        static TOOLS: OnceLock<Vec<(String, bool)>> = OnceLock::new();
        TOOLS
            .get_or_init(|| {
                Self::all_tools()
                    .list_all()
                    .into_iter()
                    .map(|t| (t.name.to_string(), t.annotations.as_ref().and_then(|a| a.read_only_hint).unwrap_or(false)))
                    .collect()
            })
            .clone()
    }

    /// The tools listed and accepted in this server's mode, with the shopping and meal plan
    /// switches as they are now, sorted by name.
    pub fn offered(&self) -> Vec<String> {
        let mut names = Self::mode_tools(self.mode).offered.clone();
        names.retain(|n| self.switched_off(n).is_none());
        names
    }

    // ----- server -----------------------------------------------------------------

    #[tool(
        description = "Server name, version and the Git repository the recipes are stored in. An answer also shows that the server is up; database, clone and index state are in repo_sync_status.",
        annotations(read_only_hint = true)
    )]
    async fn server_version(&self) -> Result<CallToolResult, McpError> {
        ok(Ok(self.svc.version()))
    }

    // ----- recipes ------------------------------------------------------------------

    #[tool(
        description = "Find recipes: full-text search (`q`: at most 256 characters, 32 terms and 8 alternatives joined with `or`, else a bad_request error) and filters, paginated. Use it for recipes with a tag or in a category, recipes that use an ingredient (`ingredient`), and variations (`variation`, `adapted_from`). Each summary has the recipe's `id`; pass it to recipes_get for the whole recipe.",
        annotations(read_only_hint = true)
    )]
    async fn recipes_search(&self, Parameters(q): Parameters<ListQuery>) -> Result<CallToolResult, McpError> {
        ok(self.svc.list_recipes(q).await)
    }

    #[tool(
        description = "Get one recipe in full: metadata, steps with their ingredients, cookware and timers, pictures, and the stored .cook text (`cook_source`). Its `blob_sha` is what to send as `expected_revision` when you change or delete it. `source_images` are original pictures (a photographed recipe card or page), not pictures of the dish.",
        annotations(read_only_hint = true)
    )]
    async fn recipes_get(&self, Parameters(p): Parameters<RecipeRef>) -> Result<CallToolResult, McpError> {
        ok(self.svc.get_recipe(&p.id).await)
    }

    #[tool(
        description = "Check a recipe without saving: takes recipes_create's fields and returns the parsed ingredients and steps, lint errors with line numbers, whether the file name is taken, and `warnings` (likely mistakes that do not block saving). Use it before recipes_create or recipes_update and fix what it reports. Send `id` when checking an edit of a saved recipe.",
        annotations(read_only_hint = true)
    )]
    async fn recipes_preview(&self, Parameters(p): Parameters<PreviewRequest>) -> Result<CallToolResult, McpError> {
        ok(self.svc.preview_recipe(p).await)
    }

    #[tool(
        description = "Turn a web page, a video link, pasted text or pictures into a recipe draft. Saves no recipe, but keeps the page's or the request's pictures as pending uploads. For a variation of a saved recipe use recipes_draft_variation. The answer's `kind` is `draft` or `choose`. A draft has `draft` (recipes_create's fields), `warnings` (what was guessed or missing: tell the person) and `preview` (as recipes_preview). `draft.suggested_tags` and `draft.suggested_categories` are existing labels that fit; they are saved only if you add them to `tags` / `categories`. When `draft.servings_text` is set, save it as `metadata: {servings: <text>}` instead of `servings`. A draft from pictures returns them as `draft.source_images`: pass them on to recipes_create's `source_images`. Material with several recipes (a video, a roundup page): with `choices: true` the answer can be `kind: choose`; ask the person which one, then send the same request again with `pick`. Review the draft, then save it with recipes_create. Can take a minute or more.",
        annotations(destructive_hint = false, open_world_hint = true)
    )]
    async fn recipes_draft(&self, Parameters(p): Parameters<DraftToolParams>) -> Result<CallToolResult, McpError> {
        ok(self.svc.draft_recipe(p.into()).await)
    }

    #[tool(
        description = "Draft a NEW recipe that is a variation of a saved one, rewritten by the AI model as `instruction` asks (\"make it vegan\", \"half the sugar\"). Saves nothing. The answer is shaped like recipes_draft's: the draft keeps the original's tags and categories, `warnings` starting with \"Changed: \" list each change (tell the person), and `draft.adapted_from` is the original's id. Save it with recipes_create and send `metadata: {adapted_from: <that id>}` to keep the link. To replace the original instead, save the draft with recipes_update on the original, with `variation_instruction`.",
        annotations(destructive_hint = false, open_world_hint = true)
    )]
    async fn recipes_draft_variation(&self, Parameters(p): Parameters<VariationToolParams>) -> Result<CallToolResult, McpError> {
        let req = crate::draft::DraftRequest {
            source: "variation".into(),
            recipe: Some(p.recipe),
            instruction: Some(p.instruction),
            context: p.context,
            copy_image: p.copy_image,
            ..Default::default()
        };
        ok(self.svc.draft_recipe(req).await)
    }

    #[tool(
        description = "Upload a picture for a recipe (`data`: the file in base64). Nothing is committed: the answer's `path` is a pending upload that a later recipes_create or recipes_update must reference, or it is deleted after a while. Reference it as `image` (the main picture), in `images` (more pictures of the dish), in `source_images` (a photographed recipe card or page) or in a step's text as `[- image: <path> -]`. `pending: false` means the repository already has this picture.",
        annotations(destructive_hint = false)
    )]
    async fn images_upload(&self, Parameters(p): Parameters<crate::service::images::ImageUpload>) -> Result<CallToolResult, McpError> {
        ok(self.svc.upload_image(p).await.map(|(_, r)| r))
    }

    #[tool(
        description = "Make a picture of a recipe's finished dish with the AI picture model. Send exactly one of `recipe` (a saved recipe) or `draft` (an unsaved one; `title` is required). Nothing is committed: the answer's `path` is a pending upload. To make it the main picture, save the recipe with `image` set to `path` and the front matter key `image_generated: true` (in `metadata`, or in the `cook` text). Do not replace a picture the person chose without asking. Can take minutes.",
        annotations(destructive_hint = false, open_world_hint = true)
    )]
    async fn images_generate(&self, Parameters(p): Parameters<crate::imagegen::GenerateRequest>) -> Result<CallToolResult, McpError> {
        ok(self.svc.generate_image(p).await)
    }

    #[tool(
        description = "Scale a recipe or show it by weight, to cook from; saves nothing. Send one target: `factor`, `servings`, or an amount the cook has of one ingredient (`ingredient` or `occurrence`, with `quantity`). With `weights`, no target converts the recipe as it is. The answer's `cook` is the scaled recipe text. A name used more than once is an error that lists the occurrences: call again with `occurrence`. `mode: ai` (when smart scaling is on) has the model check the result and give advice (`step_notes`, `practical`, `yield_text`; plain text, never in `cook`), and reads `constraints`: an amount there of a recipe ingredient can lower the factor (`effective_factor`). `weights: dry|all` turns amounts into grams from a density table; each ingredient's `weight` says where the number came from or why it was left as written. Tell the person these are estimates. With `weights` and no target, `cook_as_written` is the stored file with only those amounts changed: to keep the weights, save that text (not `cook`) with recipes_update and `converted_to_weights: true`. `lookup` stores what the model learns, so it is refused while MCP is read-only.",
        annotations(read_only_hint = true)
    )]
    async fn recipes_scale(&self, Parameters(p): Parameters<ScaleToolParams>) -> Result<CallToolResult, McpError> {
        // `lookup` keeps the model's answers in the density cache: a write, which read-only mode does not allow
        if p.lookup && self.mode != McpMode::ReadWrite {
            return ok::<()>(Err(AppError::SwitchedOff {
                code: "mcp_read_only",
                message: format!("{}, and `lookup` stores what it learns on the server, so it is not available; nothing was changed. Call recipes_scale again without `lookup`", self.read_only_reason()),
                feature: None,
            }));
        }
        ok(self.svc.scale_recipe(&p.id, ScaleRequest { mode: p.mode, ingredient: p.ingredient, occurrence: p.occurrence, quantity: p.quantity, unit: p.unit, factor: p.factor, servings: p.servings, constraints: p.constraints, weights: p.weights, lookup: p.lookup, small_amounts: p.small_amounts }, true).await)
    }

    #[tool(
        description = "Save a new recipe: one commit to the Git repository. Give either `cook` (a whole .cook file) or `title` and `steps` (Cooklang markup per step, e.g. \"Boil @pasta{200%g} for ~{10%minutes}.\") with the other fields you have. Picture fields take paths from images_upload, images_generate or a draft. The answer has the recipe's `id`, `revision` and `outcome`. `warnings` are likely mistakes in the saved text: fix them with recipes_update, or check with recipes_preview first to avoid them.",
        annotations(destructive_hint = false)
    )]
    async fn recipes_create(&self, Parameters(p): Parameters<CreateParams>) -> Result<CallToolResult, McpError> {
        ok(self.svc.create_recipe_opts(p.recipe, WriteOptions { idempotency_key: p.idempotency_key, expected_revision: None }).await)
    }

    #[tool(
        description = "Change a saved recipe: one commit. Read it with recipes_get first and send its `blob_sha` as `expected_revision`; after a conflict, reload and apply your change again. Takes recipes_create's fields, as the whole file (`cook`) or as structured fields. Picture fields: absent keeps them; `image: null`, `images: []` or `source_images: []` removes them. Identical content changes nothing. `warnings` as for recipes_create."
    )]
    async fn recipes_update(&self, Parameters(p): Parameters<UpdateParams>) -> Result<CallToolResult, McpError> {
        let opts = WriteOptions { idempotency_key: p.idempotency_key, expected_revision: p.expected_revision };
        ok(self.svc.update_recipe_labelled(&p.id, p.recipe, p.variation_instruction.as_deref(), p.converted_to_weights, opts).await)
    }

    #[tool(
        description = "Delete one recipe: removes its .cook file in a commit (recipes_undelete can bring it back). Needs `expected_revision`, the `blob_sha` from recipes_get. Make sure the person wants it gone. For several recipes use recipes_delete_many.",
        annotations(destructive_hint = true)
    )]
    async fn recipes_delete(&self, Parameters(p): Parameters<DeleteParams>) -> Result<CallToolResult, McpError> {
        let opts = WriteOptions { idempotency_key: p.idempotency_key, expected_revision: p.expected_revision };
        ok(self.svc.delete_recipe_opts(&p.id, opts).await)
    }

    #[tool(
        description = "Delete several recipes in one commit, with the picture files no remaining recipe uses. Multi-file operation (preview first): the preview lists each recipe, the pictures that would go, and warnings about recipes that stay but use a deleted one as an ingredient or are a variation of one. Show these to the person before you confirm. For one recipe use recipes_delete.",
        annotations(destructive_hint = true)
    )]
    async fn recipes_delete_many(&self, Parameters(p): Parameters<DeleteManyParams>) -> Result<CallToolResult, McpError> {
        ok(self.svc.remove_recipes_opts(RecipesRemove { recipes: p.recipes }, p.args.opts()).await)
    }

    #[tool(
        description = "Find out what happened to a write, by its `operation_id` (or the idempotency key you sent): `status` saved, not_saved or unknown, and whether indexing is complete. Use it after an `outcome_unknown` error or a `saved_index_pending` result instead of writing again. After not_saved a retry with the same key is safe.",
        annotations(read_only_hint = true)
    )]
    async fn operations_get(&self, Parameters(p): Parameters<OperationParams>) -> Result<CallToolResult, McpError> {
        ok(self.svc.operation_status_checked(&p.id).await)
    }

    #[tool(
        description = "Add recipes you have as .cook text (`files: [{name, content}]`) in one commit. Never overwrites: a different recipe at the same path is a per-file conflict; identical content is reported as unchanged or duplicate. Multi-file operation (preview first). For one recipe you wrote, recipes_create is simpler.",
        annotations(destructive_hint = false)
    )]
    async fn recipes_import(&self, Parameters(p): Parameters<ImportToolParams>) -> Result<CallToolResult, McpError> {
        ok(self.svc.import_files_opts(p.files, p.args.opts()).await)
    }

    #[tool(
        description = "Get recipes' .cook text as `files: [{path, content}]`. Pass `recipes` for some of them; without it every recipe's text is returned, which can be very large. For one recipe, recipes_get already returns its .cook text (`cook_source`).",
        annotations(read_only_hint = true)
    )]
    async fn recipes_export(&self, Parameters(p): Parameters<ExportParams>) -> Result<CallToolResult, McpError> {
        let files = match &p.recipes {
            Some(refs) => self.svc.export_json_selected(refs).await,
            None => self.svc.export_json().await,
        };
        ok(files.map(|files| json!({ "count": files.len(), "files": files })))
    }

    #[tool(
        description = "Add a dated note to a recipe, for remarks after cooking (\"halved the sugar\", \"needs 10 minutes longer\"), without rewriting it: appends one line to a Notes section at the end of the file and commits. Plain text only. To change or remove a note, edit the recipe with recipes_update.",
        annotations(destructive_hint = false)
    )]
    async fn recipes_add_note(&self, Parameters(p): Parameters<NoteParams>) -> Result<CallToolResult, McpError> {
        let opts = WriteOptions { idempotency_key: p.idempotency_key, expected_revision: p.expected_revision };
        ok(self.svc.add_note_opts(&p.id, &p.text, p.date, opts).await)
    }

    // ----- history and restore -----------------------------------------------------------

    #[tool(
        description = "List the saved versions of one recipe, newest first: the commits that changed its file, following renames. Pass a version's `commit` to recipes_history_get to see it or its diff, or to recipes_restore to bring it back.",
        annotations(read_only_hint = true)
    )]
    async fn recipes_history(&self, Parameters(p): Parameters<HistoryParams>) -> Result<CallToolResult, McpError> {
        ok(self.svc.recipe_history(&p.id, HistoryQuery { limit: p.limit, before: p.before }).await)
    }

    #[tool(
        description = "Show one old version of a recipe (a `commit` from recipes_history), shaped like recipes_get's answer; pictures that are gone are marked `available: false`. With `diff: true` the answer is the change that commit made, as a unified diff.",
        annotations(read_only_hint = true)
    )]
    async fn recipes_history_get(&self, Parameters(p): Parameters<HistoryGetParams>) -> Result<CallToolResult, McpError> {
        if p.diff {
            ok(self.svc.recipe_version_diff(&p.id, &p.commit).await)
        } else {
            ok(self.svc.recipe_version(&p.id, &p.commit).await)
        }
    }

    #[tool(
        description = "Bring back an old version of a recipe (a `commit` from recipes_history) as a new commit; history is never rewritten. Needs `expected_revision`, the current `blob_sha` from recipes_get. Pictures the old version used come back with it. A `missing_pictures` error lists pictures found nowhere: ask the person, then call again with `drop_missing_pictures: true` to drop those references."
    )]
    async fn recipes_restore(&self, Parameters(p): Parameters<RestoreParams>) -> Result<CallToolResult, McpError> {
        let opts = WriteOptions { idempotency_key: p.idempotency_key, expected_revision: p.request.expected_revision.clone() };
        ok(self.svc.restore_recipe_opts(&p.id, p.request, opts).await)
    }

    // ----- recently deleted recipes ---------------------------------------------------------

    #[tool(
        description = "List recipes that were deleted and are still gone, newest first (administration). With an entry's `commit` and `path` it shows that recipe as it was before the deletion instead. Bring one back with recipes_undelete.",
        annotations(read_only_hint = true)
    )]
    async fn recipes_deleted(&self, Parameters(p): Parameters<DeletedParams>) -> Result<CallToolResult, McpError> {
        match (p.commit.as_deref().filter(|c| !c.trim().is_empty()), p.path.as_deref().filter(|c| !c.trim().is_empty())) {
            (Some(c), Some(path)) => ok(self.svc.deleted_recipe_preview(c, path).await),
            (None, None) => ok(self.svc.deleted_recipes(DeletedQuery { limit: p.limit, before: p.before }).await),
            _ => ok::<DeletedList>(Err(AppError::BadRequest("send both `commit` and `path` to show one deleted recipe, or neither for the list".into()))),
        }
    }

    #[tool(
        description = "Bring back a deleted recipe (`commit` and `path` from recipes_deleted) as a new commit (administration). If its old path is taken now, the answer is a conflict with reason `path_taken`: call again with `new_path`. Missing pictures as for recipes_restore (`drop_missing_pictures`). The recipe keeps its old id unless another recipe has it (`id_kept`).",
        annotations(destructive_hint = false)
    )]
    async fn recipes_undelete(&self, Parameters(p): Parameters<UndeleteParams>) -> Result<CallToolResult, McpError> {
        let opts = WriteOptions { idempotency_key: p.idempotency_key, expected_revision: None };
        ok(self.svc.undelete_recipe_opts(p.request, opts).await)
    }

    // ----- labels: tags and categories -------------------------------------------------------

    #[tool(
        description = "List the tags or the categories (`kind`) with the number of recipes using each, and whether each is defined in the repository's definitions file or only used in recipes. For tags it also gives the tag groups. `definitions.revision` is the `expected_revision` for labels_create without recipes and for tag_groups_set.",
        annotations(read_only_hint = true)
    )]
    async fn labels_list(&self, Parameters(p): Parameters<LabelListParams>) -> Result<CallToolResult, McpError> {
        ok(self.svc.tag_listing(p.kind.as_str()).await)
    }

    #[tool(
        description = "Define a tag or category in the repository's definitions file; with `recipes`, also add it to those recipes in the same commit. Multi-file operation (preview first); without `recipes`, `expected_revision` (`definitions.revision` from labels_list) can take the place of the preview.",
        annotations(destructive_hint = false)
    )]
    async fn labels_create(&self, Parameters(p): Parameters<LabelCreateParams>) -> Result<CallToolResult, McpError> {
        ok(self.svc.create_tag_opts(p.kind.as_str(), TagCreate { name: p.name, recipes: p.recipes }, p.args.opts()).await)
    }

    #[tool(
        description = "Rename a tag or category in every recipe that uses it and in the definitions file, in one commit. Multi-file operation (preview first). To change the label of one recipe use labels_unassign and labels_assign."
    )]
    async fn labels_rename(&self, Parameters(p): Parameters<LabelRenameParams>) -> Result<CallToolResult, McpError> {
        ok(self.svc.rename_tag_opts(p.kind.as_str(), &p.name, TagRename { new_name: p.new_name }, p.args.opts()).await)
    }

    #[tool(
        description = "Merge several tags or categories (`sources`) into one (`target`) across all recipes and the definitions file, in one commit. Multi-file operation (preview first)."
    )]
    async fn labels_merge(&self, Parameters(p): Parameters<LabelMergeParams>) -> Result<CallToolResult, McpError> {
        ok(self.svc.merge_tags_opts(p.kind.as_str(), TagMerge { sources: p.sources, target: p.target }, p.args.opts()).await)
    }

    #[tool(
        description = "Remove a tag or category from every recipe that uses it and from the definitions file, in one commit. Multi-file operation (preview first). To take it off one recipe use labels_unassign.",
        annotations(destructive_hint = true)
    )]
    async fn labels_delete(&self, Parameters(p): Parameters<LabelNameParams>) -> Result<CallToolResult, McpError> {
        ok(self.svc.delete_tag_opts(p.kind.as_str(), &p.name, p.args.opts()).await)
    }

    #[tool(
        description = "Add a tag to one recipe, or put it in a category (one commit). The label does not have to be defined: a new name is added to the recipe as written, without defining it (labels_create defines one). Look in labels_list first to reuse an existing spelling.",
        annotations(destructive_hint = false)
    )]
    async fn labels_assign(&self, Parameters(p): Parameters<LabelAssignParams>) -> Result<CallToolResult, McpError> {
        ok(self.svc.assign_tag_opts(&p.id, p.kind.as_str(), &p.name, true, p.opts()).await)
    }

    #[tool(
        description = "Take a tag or category off one recipe (one commit). The label stays defined; to remove it everywhere use labels_delete."
    )]
    async fn labels_unassign(&self, Parameters(p): Parameters<LabelAssignParams>) -> Result<CallToolResult, McpError> {
        ok(self.svc.assign_tag_opts(&p.id, p.kind.as_str(), &p.name, false, p.opts()).await)
    }

    #[tool(
        description = "Replace the whole list of tag groups (the filter menus of the web app's Home screen) in the repository's definitions file, in one commit. Read the current groups with labels_list (`kind: tag`) and send the complete new list. Send `expected_revision` (its `definitions.revision`), or preview first. A tag is in at most one group; recipes are not changed."
    )]
    async fn tag_groups_set(&self, Parameters(p): Parameters<TagGroupsParams>) -> Result<CallToolResult, McpError> {
        ok(self.svc.set_tag_groups_opts(TagGroupsSet { groups: p.groups }, p.args.opts()).await)
    }

    // ----- ingredients --------------------------------------------------------------------------

    #[tool(
        description = "List the distinct ingredient names with how often each is used (occurrences and recipes). `q` keeps the names that contain it; `limit` and `offset` page. Use it to find spelling variants before ingredients_rename or ingredients_merge. For the recipes that use an ingredient, use recipes_search with `ingredient`.",
        annotations(read_only_hint = true)
    )]
    async fn ingredients_list(&self, Parameters(q): Parameters<IngredientListQuery>) -> Result<CallToolResult, McpError> {
        ok(self.svc.list_ingredients(q).await.map(|v| json!({ "items": v })))
    }

    #[tool(
        description = "Rename an ingredient in every recipe that uses it, in one commit; if the new name is already used, the two are merged. Multi-file operation (preview first)."
    )]
    async fn ingredients_rename(&self, Parameters(p): Parameters<IngredientRenameParams>) -> Result<CallToolResult, McpError> {
        ok(self.svc.rename_ingredient_opts(IngredientRename { from: p.from, to: p.to }, p.args.opts()).await)
    }

    #[tool(
        description = "Merge several ingredient names (`sources`) into one (`target`) across all recipes, in one commit. Multi-file operation (preview first)."
    )]
    async fn ingredients_merge(&self, Parameters(p): Parameters<IngredientMergeParams>) -> Result<CallToolResult, McpError> {
        ok(self.svc.merge_ingredients_opts(IngredientMerge { sources: p.sources, target: p.target }, p.args.opts()).await)
    }

    // ----- repo sync -------------------------------------------------------------------------------

    #[tool(
        description = "Fetch the Git repository and re-index what changed. Needed only after the repository was changed outside this server (a push, an edit on the Git host); writes through this server are indexed already. `full: true` re-reads every recipe; it is for administrators (the shared access token, or the local stdio transport; not a personal sign-in), and only one runs at a time.",
        annotations(destructive_hint = false)
    )]
    async fn repo_sync(&self, Parameters(p): Parameters<SyncRequest>) -> Result<CallToolResult, McpError> {
        // the web asks a full sync of the administrator role. Over MCP the shared token is the
        // administrators' credential (only they see it) and stdio is the operator's own
        // process; a personal sign-in is an ordinary user, whatever it may write.
        if p.full && is_signed_in(&self.svc.caller) {
            return ok::<()>(Err(AppError::Forbidden(FULL_SYNC_FORBIDDEN.into())));
        }
        ok(self.svc.sync(p).await)
    }

    #[tool(
        description = "State of the recipe store: the indexed commit, the local and remote heads, the last sync and its errors, and index problems such as duplicate recipe ids. Use it when answers look out of date or a write reports a problem with the repository.",
        annotations(read_only_hint = true)
    )]
    async fn repo_sync_status(&self) -> Result<CallToolResult, McpError> {
        ok(self.svc.sync_status().await)
    }
}

#[tool_handler(
    router = self.tools,
    name = "simmer",
    instructions = "Simmer keeps Cooklang recipes as .cook files in a Git repository; every write is a commit. A recipe is named by `id`: its uuid, slug or repository path.\n\
Read: recipes_search, then recipes_get.\n\
Add: recipes_draft turns a web page, video, text or pictures into a draft (or write the recipe yourself); check it with recipes_preview, save it with recipes_create.\n\
Change: recipes_get gives `blob_sha`; send it as `expected_revision`. A conflict means the recipe changed since: reload it, apply your change again, and retry.\n\
Retries: send an `idempotency_key` with a write and reuse it when you retry. After `outcome_unknown` or `saved_index_pending`, call operations_get; do not write again.\n\
Pictures: images_upload and images_generate return a pending `path`; it is kept only when a save references it.\n\
Multi-file operations (said in their descriptions): call with `preview: true`, show the person the targets it lists, then call again with the same arguments plus the returned `preview_token`. A conflict then lists the files that changed since the preview: preview again.\n\
History: recipes_history, recipes_history_get and recipes_restore for old versions; recipes_deleted and recipes_undelete for deleted recipes.\n\
Labels: tags and categories share the labels_* tools; pass `kind: tag` or `kind: category`.\n\
Shopping lists, when switched on (kept by the server, not in Git): shopping_lists_*, staples_* and aisles_*. Add recipes with shopping_lists_preview_add, ask the person the preview's questions, then call shopping_lists_add_recipes.\n\
Meal plan, when switched on (kept by the server, not in Git): meal_plan_get reads the days, meal_plan_set adds, moves and removes entries. Send dates (YYYY-MM-DD) worked out from the person's today.\n\
The server may be read-only: then only the tools that change nothing are listed, and the others answer mcp_read_only."
)]
impl ServerHandler for RecipeMcp {
    /// The tools of this request's mode (over `/mcp` the lower of the token's grant and the
    /// server's mode), without the shopping tools while shopping lists are switched off and
    /// without the meal plan's while it is (read now: the switches are live).
    async fn list_tools(
        &self,
        _request: Option<rmcp::model::PaginatedRequestParams>,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<rmcp::model::ListToolsResult, McpError> {
        let this = self.for_request(&context)?;
        let mut tools = this.tools.list_all();
        tools.retain(|t| this.switched_off(&t.name).is_none());
        // as the generated method does: newer clients may cache the list, but not for long,
        // since the mode and the switches can change it. Over `/mcp` the list depends
        // on the token as well, so a shared cache must not keep it.
        let scope = if self.needs_identity { rmcp::model::CacheScope::Private } else { rmcp::model::CacheScope::Public };
        let supports_cache_hints = context.protocol_version().is_some_and(|v| v >= rmcp::model::ProtocolVersion::V_2026_07_28);
        Ok(rmcp::model::ListToolsResult {
            result_type: Some(rmcp::model::ResultType::COMPLETE),
            tools,
            meta: None,
            next_cursor: None,
            ttl_ms: supports_cache_hints.then_some(0),
            cache_scope: supports_cache_hints.then_some(scope),
        })
    }

    // rmcp asks this without a request context (to check the request's headers against the
    // tool's schema), so it answers for the server's mode, not for the token's grant. That is
    // harmless: call_tool decides with the request's identity and refuses what it does not allow.
    fn get_tool(&self, name: &str) -> Option<rmcp::model::Tool> {
        if self.switched_off(name).is_some() {
            return None;
        }
        self.tools.get(name).cloned()
    }

    async fn call_tool(
        &self,
        request: rmcp::model::CallToolRequestParams,
        context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<rmcp::model::CallToolResponse, McpError> {
        // the tool runs on the copy for this request: its caller, its mode, its tools
        let this = self.for_request(&context)?;
        // a shopping tool while shopping lists are off, or a meal plan tool while the plan is:
        // not listed, and refused before it runs
        if let Some(e) = this.switched_off(&request.name) {
            return Ok(CallToolResult::structured_error(e.to_json()).into());
        }
        // a tool that exists but is not offered in this mode: say why, do not run it
        if !this.tools.has_route(&request.name) && Self::mode_tools(McpMode::ReadWrite).router.has_route(&request.name) {
            let e = match this.mode {
                McpMode::Off => mcp_off(),
                _ => AppError::SwitchedOff {
                    code: "mcp_read_only",
                    message: format!(
                        "{}, and {} is not a read-only tool; nothing was changed. The tools available are: {}",
                        this.read_only_reason(),
                        request.name,
                        this.offered().join(", ")
                    ),
                    feature: None,
                },
            };
            return Ok(CallToolResult::structured_error(e.to_json()).into());
        }
        let tcc = rmcp::handler::server::tool::ToolCallContext::new(&this, request, context);
        this.tools.call(tcc).await
    }
}

/// May a request with these headers use `/mcp`? The MCP specification requires a Streamable
/// HTTP server to check `Origin`, so that a web page open in someone's browser cannot drive
/// the server (DNS rebinding, cross-site requests).
///
/// * No `Origin`: allowed. MCP clients that are not browsers send none.
/// * `Origin` equal to this server's own address: allowed. That address is `PUBLIC_ORIGIN`
///   when it is set (the `Host` header is then checked for every route by the app's host
///   check); otherwise the host and port of this request's `Host` header, as in the address
///   `GET /api/mcp/connection` shows.
/// * `Origin` listed in `MCP_ALLOWED_ORIGINS`: allowed.
/// * Anything else, `null` and unreadable values included: 403 `origin_not_allowed`.
///
/// Without `PUBLIC_ORIGIN` the server does not know its own name, so a page that reaches it
/// under a name of its own (DNS rebinding) passes this check; it still needs the token.
pub fn origin_allowed(headers: &HeaderMap, host: Option<&str>, cfg: &Config) -> AppResult<()> {
    let refuse = |origin: &str| {
        tracing::warn!(origin, "request to /mcp refused: Origin is not this server's and not in MCP_ALLOWED_ORIGINS");
        AppError::SwitchedOff {
            code: "origin_not_allowed",
            message: "requests to /mcp from a web page of another site are refused; an administrator can allow an origin with the setting mcp.allowed_origins".into(),
            feature: None,
        }
    };
    for raw in headers.get_all(header::ORIGIN) {
        let shown = raw.to_str().unwrap_or("(not text)");
        let origin = raw.to_str().ok().and_then(|o| crate::config::normalize_origin(o).ok()).ok_or_else(|| refuse(shown))?;
        if cfg.mcp.allowed_origins.contains(&origin) {
            continue;
        }
        let own = match cfg.security.public_origin.as_deref() {
            Some(public) => origin == public,
            None => {
                let authority = origin.split_once("://").map(|(_, a)| a).unwrap_or("");
                host.map(|h| h.trim().to_ascii_lowercase()).is_some_and(|h| !h.is_empty() && h == authority)
            }
        };
        if !own {
            return Err(refuse(shown));
        }
    }
    Ok(())
}

/// In front of `/mcp`, after the app's token check: the mode, then the origin.
async fn http_guard(State(live): State<Live>, req: Request, next: Next) -> Response {
    // the settings of this request: a change of the MCP mode applies with the next one
    let cfg = live.cfg();
    if cfg.mcp.mode == McpMode::Off {
        return mcp_off().into_response();
    }
    let host = req.headers().get(header::HOST).and_then(|v| v.to_str().ok().map(str::to_string)).or_else(|| req.uri().authority().map(|a| a.to_string()));
    if let Err(e) = origin_allowed(req.headers(), host.as_deref(), &cfg) {
        return e.into_response();
    }
    next.run(req).await
}

/// `/mcp` Streamable HTTP endpoint. The token is checked by the app-level gate
/// (`mcp_auth` in src/routes.rs), in every mode, which attaches the request's identity;
/// [`http_guard`] then answers 403 `mcp_off` when MCP is switched off and checks the
/// request's `Origin`. The handler refuses every list and call that has no identity, so this
/// router is only of use behind that gate.
///
/// The settings are read per request ([`Live`]): the guard and the tool server of a request
/// each take the current snapshot, so the MCP mode and the allowed origins change live.
pub fn http_router(live: Live) -> Router {
    let config = StreamableHttpServerConfig::default()
        .disable_allowed_hosts() // Host is checked by the app (PUBLIC_ORIGIN / ALLOWED_HOSTS), Origin by http_guard
        // No sessions: a new handler for every request, which reads the identity of that one
        // request. With sessions, a session begun with one person's token could be continued
        // with another's, and run as the first. Keep it off.
        .with_legacy_session_mode(false)
        .with_json_response(true);
    // the caller and the mode of each list and call come from the request's identity
    // (RecipeMcp::for_request), not from this handler
    let current = live.clone();
    let service = StreamableHttpService::new(move || Ok(RecipeMcp::new(current.current()).following(current.clone()).expecting_identity()), LocalSessionManager::default().into(), config);
    // route_layer: the guard is for `/mcp` only. As a plain layer it would also wrap this router's
    // fallback, and an unknown path anywhere on the server would answer 403 `mcp_off` while MCP is off.
    // the body cap (src/overload.rs) inside the guard: a request the guard refuses is not read
    Router::new()
        .route_service("/mcp", service)
        .route_layer(axum::middleware::from_fn_with_state(live.clone(), crate::overload::mcp_body_cap))
        .route_layer(axum::middleware::from_fn_with_state(live, http_guard))
}

/// May `simmer mcp-stdio` start with these settings? Not while MCP is switched off.
pub fn stdio_allowed(cfg: &Config) -> anyhow::Result<()> {
    if cfg.mcp.mode == McpMode::Off {
        anyhow::bail!(
            "MCP is switched off on this server (mcp.mode = \"off\", or SIMMER_MCP_MODE=off), so `simmer mcp-stdio` does not start. \
             Set mcp.mode to \"read-only\" or \"read-write\" to use it"
        );
    }
    Ok(())
}

/// Serve MCP on a byte stream as the stdio caller (`MCP_STDIO_ACTOR`), in the server's MCP
/// mode. Refuses when MCP is switched off.
pub async fn serve_on<R, W>(svc: AppService, read: R, write: W) -> anyhow::Result<()>
where
    R: tokio::io::AsyncRead + Send + Unpin + 'static,
    W: tokio::io::AsyncWrite + Send + Unpin + 'static,
{
    use rmcp::ServiceExt;
    stdio_allowed(&svc.cfg)?;
    let actor = svc.stdio_actor().to_string();
    let server = RecipeMcp::new(svc.as_caller(Caller::stdio(&actor))).serve((read, write)).await?;
    server.waiting().await?;
    Ok(())
}

/// Run over stdin/stdout (for local clients).
pub async fn serve_stdio(svc: AppService) -> anyhow::Result<()> {
    serve_on(svc, tokio::io::stdin(), tokio::io::stdout()).await
}

/// The refusal of `repo_sync` with `full` for a personal sign-in.
const FULL_SYNC_FORBIDDEN: &str = "a full sync is for administrators: over MCP only the shared access token or the local stdio transport may ask for one; sync without `full`, or ask an administrator";

/// Is this MCP caller a person signed in with their own token (OIDC), rather than the shared
/// token or the stdio transport?
fn is_signed_in(caller: &Caller) -> bool {
    caller.principal.starts_with("oidc:")
}


#[cfg(test)]
mod tests {
    use super::*;

    /// The kept routers list exactly what a router generated now lists, byte for byte, in every
    /// mode, and the same router is handed out every time.
    #[test]
    fn the_kept_tool_lists_are_the_ones_generated_now() {
        for mode in [McpMode::ReadWrite, McpMode::ReadOnly, McpMode::Off] {
            let kept = RecipeMcp::mode_tools(mode);
            let fresh = RecipeMcp::router_of(mode);
            assert_eq!(serde_json::to_string(&kept.router.list_all()).unwrap(), serde_json::to_string(&fresh.list_all()).unwrap(), "{mode:?}");
            let names: Vec<String> = fresh.list_all().into_iter().map(|t| t.name.to_string()).collect();
            assert_eq!(kept.offered, names, "{mode:?}");
            for name in &names {
                assert!(kept.router.has_route(name));
                assert_eq!(serde_json::to_value(kept.router.get(name)).unwrap(), serde_json::to_value(fresh.get(name)).unwrap(), "{name}");
            }
            assert!(std::ptr::eq(kept, RecipeMcp::mode_tools(mode)), "built once per mode");
        }
        let all = RecipeMcp::all_tools().list_all();
        let fresh: Vec<(String, bool)> =
            all.iter().map(|t| (t.name.to_string(), t.annotations.as_ref().and_then(|a| a.read_only_hint).unwrap_or(false))).collect();
        assert_eq!(RecipeMcp::tools(), fresh);
        assert_eq!(RecipeMcp::tool_names(), fresh.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>());
        let read_only: Vec<String> = fresh.iter().filter(|(_, ro)| *ro).map(|(n, _)| n.clone()).collect();
        assert_eq!(RecipeMcp::mode_tools(McpMode::ReadOnly).offered, read_only);
        assert!(RecipeMcp::mode_tools(McpMode::Off).offered.is_empty());
        assert!(read_only.len() < fresh.len());
    }
}
