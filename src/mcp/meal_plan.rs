//! The MCP tools of the meal plan (`docs/MEAL_PLAN.md` section 7, `docs/MCP.md` "Meal plan"):
//! `meal_plan_get` reads a range of days, `meal_plan_set` adds, changes and removes entries in
//! one call. Thin wrappers over the service (`src/service/meal_plan.rs` and its `mcp` part), so
//! the rules and the error codes are those of the web API.
//!
//! # Switch, modes and who
//!
//! `[meal_plan] enabled` off: the two tools are not listed and a call answers `feature_off`
//! with `feature: "meal_plan"` (`RecipeMcp::list_tools` and `call_tool` in `src/mcp.rs`, which
//! read the live setting on every request over `/mcp`). `[mcp] mode = read-only`: only
//! `meal_plan_get` is listed. `[access]` does not apply, as for every tool: the token decides
//! who may call, and a new entry is attributed to the MCP caller in `added_by`.
//!
//! # Days
//!
//! The plan's days are calendar dates. Without dates `meal_plan_get` reads the server's today
//! and the 6 days after, and the server's day may not be the person's (a container runs in UTC
//! unless `TZ` is set); so the descriptions ask the assistant to send dates, and the answer
//! says which days it read and what the server's today is.

use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::{schemars, tool, tool_router, ErrorData as McpError};
use schemars::JsonSchema;
use serde::Deserialize;

use super::{ok, RecipeMcp};
use crate::service::meal_plan::PlanSet;

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct PlanGetParams {
    /// The first day, YYYY-MM-DD. Send it: left out, it is the server's today, which may not
    /// be the person's.
    #[serde(default)]
    pub from: Option<String>,
    /// The last day, YYYY-MM-DD (at most 92 days from `from`). Left out: 6 days after `from`.
    #[serde(default)]
    pub to: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PlanSetParams {
    /// Optional idempotency key (1-128 of A-Z a-z 0-9 . _ : -, e.g. a random UUID). A retry with
    /// the same key answers the first result, with the same ids and `replayed: true`, and plans
    /// nothing twice.
    #[serde(default)]
    pub idempotency_key: Option<String>,
    /// `add`, `update` and `remove`: at most 100 rows together.
    #[serde(flatten)]
    pub request: PlanSet,
}

#[tool_router(router = meal_plan_tool_router, vis = "pub(crate)")]
impl RecipeMcp {
    #[tool(
        description = "Read the household's meal plan: what is cooked on which day. Send `from` and `to` as dates (YYYY-MM-DD) for the days the person means; work them out from today's date as the person sees it, since the server's day may differ. Answers every day of the range with its entries in order: a recipe entry (`recipe` id, `title`, `servings`, `factor`), leftovers (`leftover_of`: the meal they reuse, and that meal's day) or a note. An entry's `id` and `revision` are what meal_plan_set needs; `from`, `to` and the server's `today` say which days were read.",
        annotations(read_only_hint = true)
    )]
    async fn meal_plan_get(&self, Parameters(p): Parameters<PlanGetParams>) -> Result<CallToolResult, McpError> {
        ok(self.current().meal_plan_get(p.from.as_deref(), p.to.as_deref()).await)
    }

    #[tool(
        description = "Change the meal plan in one call: `remove` entries, `update` them (move to another `day` or next to another entry with `before`/`after`, change `servings`, `factor` or a note) and `add` new ones (a recipe found with recipes_search, leftovers of a meal, or a note). Applied in the order remove, update, add, all or nothing. Leftovers are never on a day before their meal: to plan a meal and its leftovers at once, give the meal a `ref` and name it in the leftovers' `leftover_of`; to move both later, move both in the same call. Read meal_plan_get first for the ids, and tell the person what was planned. Answers the entries made (`added`, with your `ref`) and changed (`updated`) with their ids, the `removed` ids and the plan's `change`.",
        annotations(destructive_hint = true)
    )]
    async fn meal_plan_set(&self, Parameters(p): Parameters<PlanSetParams>) -> Result<CallToolResult, McpError> {
        ok(self.current().meal_plan_set(&p.request, p.idempotency_key.as_deref()).await)
    }
}
