//! Access rules: who may use which group of endpoints (docs/ACCESS.md).
//!
//! Every endpoint in [`crate::routes::table`] names a [`Rule`]. Most rules name one
//! [`Group`]; the `[access]` settings give every group a [`Level`], and the gate in
//! `src/routes.rs` compares the level with the [`Visitor`]. Nothing else decides who may call
//! an endpoint.
//!
//! This module also holds the protection of open editing: when a group that changes
//! something is open to `anyone`, a request without a session must pass
//! [`open_write_check`] (it did not come from another web site) and [`OpenWriteLimiter`]
//! (a limit per client address).

use std::sync::Mutex;

use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};

use crate::fixed_window::{Bucket, FixedWindow, WhenFull};

/// A group of endpoints with one access level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Group {
    /// Reading recipes, pictures, tags, the search and the export.
    Read,
    /// Creating a recipe; file import follows it.
    Add,
    /// Changing a recipe; tags, categories, pictures and the bulk edits follow it.
    Modify,
    /// Deleting a recipe.
    Remove,
    /// Adding a note to a recipe.
    Note,
    /// Using the AI features at all (Ask, smart scaling, drafts, pictures made by AI).
    /// Whether a feature is switched on is a separate question, answered by its handler.
    Ai,
    /// Administration: sessions, the MCP connection details, repository maintenance.
    Admin,
    /// Seeing the shopping lists, the staples and the aisles (docs/SHOPPING_LISTS.md).
    /// Whether shopping lists are switched on at all is `[shopping] enabled`, answered by the
    /// handler.
    ShoppingRead,
    /// Changing the shopping lists: their lines, ticks, the recipes on them, the staples, the
    /// aisles and their order.
    ShoppingWrite,
    /// Seeing the meal plan (docs/MEAL_PLAN.md). Whether the plan is switched on at all is
    /// `[meal_plan] enabled`, answered by the handler.
    MealPlanRead,
    /// Changing the meal plan: adding, changing, moving and removing its entries.
    MealPlanWrite,
}

impl Group {
    pub const ALL: [Group; 11] = [
        Group::Read,
        Group::Add,
        Group::Modify,
        Group::Remove,
        Group::Note,
        Group::Ai,
        Group::Admin,
        Group::ShoppingRead,
        Group::ShoppingWrite,
        Group::MealPlanRead,
        Group::MealPlanWrite,
    ];

    /// The key in the `[access]` table and in the `can` object of `GET /api/me`.
    pub fn name(self) -> &'static str {
        match self {
            Group::Read => "read",
            Group::Add => "add",
            Group::Modify => "modify",
            Group::Remove => "remove",
            Group::Note => "note",
            Group::Ai => "ai",
            Group::Admin => "admin",
            Group::ShoppingRead => "shopping_read",
            Group::ShoppingWrite => "shopping_write",
            Group::MealPlanRead => "meal_plan_read",
            Group::MealPlanWrite => "meal_plan_write",
        }
    }

    /// The setting's name (the variable is `SIMMER_<this>`).
    pub fn setting(self) -> &'static str {
        match self {
            Group::Read => "ACCESS_READ",
            Group::Add => "ACCESS_ADD",
            Group::Modify => "ACCESS_MODIFY",
            Group::Remove => "ACCESS_REMOVE",
            Group::Note => "ACCESS_NOTE",
            Group::Ai => "ACCESS_AI",
            Group::Admin => "ACCESS_ADMIN",
            Group::ShoppingRead => "ACCESS_SHOPPING_READ",
            Group::ShoppingWrite => "ACCESS_SHOPPING_WRITE",
            Group::MealPlanRead => "ACCESS_MEAL_PLAN_READ",
            Group::MealPlanWrite => "ACCESS_MEAL_PLAN_WRITE",
        }
    }

    /// What the group lets someone do, for messages ("log in to ...").
    pub fn doing(self) -> &'static str {
        match self {
            Group::Read => "read the recipes",
            Group::Add => "add recipes",
            Group::Modify => "change recipes",
            Group::Remove => "delete recipes",
            Group::Note => "add notes",
            Group::Ai => "use the AI features",
            Group::Admin => "use the administration features",
            Group::ShoppingRead => "see the shopping lists",
            Group::ShoppingWrite => "change the shopping lists",
            Group::MealPlanRead => "see the meal plan",
            Group::MealPlanWrite => "change the meal plan",
        }
    }

    /// The groups whose requests change something: the recipes, the shopping lists or the meal
    /// plan. Open to `anyone`, they need the protection of open editing.
    pub fn changes(self) -> bool {
        matches!(self, Group::Add | Group::Modify | Group::Remove | Group::Note | Group::ShoppingWrite | Group::MealPlanWrite)
    }

    /// The groups of household data: the shopping lists and the meal plan. They never follow
    /// `read`: a list shows what a household buys, a plan what it eats.
    pub fn shopping(self) -> bool {
        matches!(self, Group::ShoppingRead | Group::ShoppingWrite | Group::MealPlanRead | Group::MealPlanWrite)
    }

    fn index(self) -> usize {
        Group::ALL.iter().position(|g| *g == self).unwrap_or(0)
    }
}

/// Who may use a group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// Everyone, logged in or not.
    Anyone,
    /// Everyone who is logged in.
    User,
    /// Administrators.
    Admin,
    /// Nobody: the feature is switched off.
    Off,
}

impl Level {
    pub fn name(self) -> &'static str {
        match self {
            Level::Anyone => "anyone",
            Level::User => "user",
            Level::Admin => "admin",
            Level::Off => "off",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "anyone" => Some(Level::Anyone),
            "user" => Some(Level::User),
            "admin" => Some(Level::Admin),
            "off" => Some(Level::Off),
            _ => None,
        }
    }

    pub fn allows(self, v: Visitor) -> bool {
        match self {
            Level::Anyone => true,
            Level::User => v != Visitor::Anonymous,
            Level::Admin => v == Visitor::Admin,
            Level::Off => false,
        }
    }
}

/// A starting point for the levels. A group's own key overrides it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    /// Reading is open and nobody needs to log in. Changes are off unless a group's key
    /// opens them.
    Kiosk,
    /// Reading is open, changes need a logged-in user. The default, and what the server did
    /// before the levels existed.
    Shared,
    /// Everything needs a login.
    Private,
}

impl Preset {
    pub const ALL: [Preset; 3] = [Preset::Kiosk, Preset::Shared, Preset::Private];

    pub fn name(self) -> &'static str {
        match self {
            Preset::Kiosk => "kiosk",
            Preset::Shared => "shared",
            Preset::Private => "private",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Preset::ALL.into_iter().find(|p| p.name() == s.trim().to_ascii_lowercase())
    }

    /// The level a group has under this preset when its own key is not set. No preset opens
    /// the shopping lists or the meal plan to `anyone`, also where it opens reading.
    pub fn level(self, g: Group) -> Level {
        match (self, g) {
            (_, Group::Admin) => Level::Admin,
            (Preset::Kiosk, g) if g.shopping() => Level::Off,
            (_, g) if g.shopping() => Level::User,
            (Preset::Kiosk, Group::Read) => Level::Anyone,
            (Preset::Kiosk, Group::Ai) => Level::User,
            (Preset::Kiosk, _) => Level::Off,
            (Preset::Shared, Group::Read) => Level::Anyone,
            (Preset::Shared, _) => Level::User,
            (Preset::Private, _) => Level::User,
        }
    }
}

/// Default of `access.open_write_limit`.
pub const DEFAULT_OPEN_WRITE_LIMIT: u32 = 60;
/// Default of `access.open_write_window_secs`.
pub const DEFAULT_OPEN_WRITE_WINDOW_SECS: u64 = 60;

/// The `[access]` settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessConfig {
    pub preset: Preset,
    /// Indexed like [`Group::ALL`].
    levels: [Level; Group::ALL.len()],
    /// Changes one client address may make without a session per window
    /// (`access.open_write_limit`).
    pub open_write_limit: u32,
    /// Length of that window in seconds (`access.open_write_window_secs`).
    pub open_write_window_secs: u64,
}

impl Default for AccessConfig {
    fn default() -> Self {
        Self::preset(Preset::Shared)
    }
}

impl AccessConfig {
    /// The levels of a preset with no group key set.
    pub fn preset(preset: Preset) -> Self {
        Self {
            preset,
            levels: Group::ALL.map(|g| preset.level(g)),
            open_write_limit: DEFAULT_OPEN_WRITE_LIMIT,
            open_write_window_secs: DEFAULT_OPEN_WRITE_WINDOW_SECS,
        }
    }

    /// The same settings with one group's level replaced (checked by [`Self::validate`]).
    pub fn with(mut self, g: Group, level: Level) -> Self {
        self.levels[g.index()] = level;
        self
    }

    pub fn level(&self, g: Group) -> Level {
        self.levels[g.index()]
    }

    /// Read and validate the settings (`get` takes a setting's name without the prefix).
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> anyhow::Result<Self> {
        let preset = match get("ACCESS_PRESET") {
            None => Preset::Shared,
            Some(v) => Preset::parse(&v).ok_or_else(|| anyhow::anyhow!("ACCESS_PRESET={v:?} is not a preset (use kiosk, shared or private)"))?,
        };
        let mut c = Self::preset(preset);
        for g in Group::ALL {
            if let Some(v) = get(g.setting()) {
                let level = Level::parse(&v).ok_or_else(|| anyhow::anyhow!("{}={v:?} is not an access level (use anyone, user, admin or off)", g.setting()))?;
                c = c.with(g, level);
            }
        }
        let number = |name: &str, default: u64| -> anyhow::Result<u64> {
            match get(name) {
                None => Ok(default),
                Some(v) => v.trim().parse::<u64>().map_err(|_| anyhow::anyhow!("{name}={v:?} is not a whole number")),
            }
        };
        c.open_write_limit = u32::try_from(number("ACCESS_OPEN_WRITE_LIMIT", DEFAULT_OPEN_WRITE_LIMIT as u64)?)
            .map_err(|_| anyhow::anyhow!("ACCESS_OPEN_WRITE_LIMIT is too large"))?;
        c.open_write_window_secs = number("ACCESS_OPEN_WRITE_WINDOW_SECS", DEFAULT_OPEN_WRITE_WINDOW_SECS)?;
        c.validate()?;
        Ok(c)
    }

    /// Settings that are refused at start and by `check-config`.
    pub fn validate(&self) -> anyhow::Result<()> {
        if self.level(Group::Admin) == Level::Anyone {
            anyhow::bail!(
                "ACCESS_ADMIN=anyone is refused: the administration features (ending sessions, the MCP token, repository maintenance) \
                 can never be open to people who are not logged in. Use admin, user or off"
            );
        }
        if self.open_write_limit == 0 {
            anyhow::bail!("ACCESS_OPEN_WRITE_LIMIT must be at least 1 (to stop changes by people who are not logged in, set the group to user, admin or off)");
        }
        if self.open_write_window_secs == 0 || self.open_write_window_secs > 86_400 {
            anyhow::bail!("ACCESS_OPEN_WRITE_WINDOW_SECS must be between 1 and 86400");
        }
        Ok(())
    }

    /// The groups that change something (recipes, shopping lists) and are open to everyone.
    pub fn open_editing(&self) -> Vec<Group> {
        Group::ALL.into_iter().filter(|g| g.changes() && self.level(*g) == Level::Anyone).collect()
    }

    /// Settings worth a second look, for the log and `check-config`.
    pub fn warnings(&self, public_origin: Option<&str>) -> Vec<String> {
        let mut w = vec![];
        let open = self.open_editing();
        let names = |v: &[Group]| v.iter().map(|g| g.name()).collect::<Vec<_>>().join(", ");
        if !open.is_empty() {
            w.push(format!(
                "open editing: people who are not logged in may change {} (access: {} = anyone). Their requests are checked against \
                 other web sites and limited to {} per {} seconds for each address (docs/ACCESS.md)",
                what_changes(&open),
                names(&open),
                self.open_write_limit,
                self.open_write_window_secs
            ));
            if public_origin.is_none() {
                w.push(
                    "open editing without PUBLIC_ORIGIN: the server compares a request's Origin with its Host header only, which does not stop \
                     a page that points its own host name at this server (DNS rebinding). Set server.public_origin"
                        .to_string(),
                );
            }
        }
        if self.level(Group::Ai) == Level::Anyone {
            w.push("access: ai = anyone: people who are not logged in may use the AI model".to_string());
        }
        if self.level(Group::ShoppingRead) == Level::Anyone {
            w.push("access: shopping_read = anyone: people who are not logged in may see the shopping lists".to_string());
        }
        if self.level(Group::MealPlanRead) == Level::Anyone {
            w.push("access: meal_plan_read = anyone: people who are not logged in may see the meal plan".to_string());
        }
        // the shopping lists are not recipes: being open to more people than reading is no contradiction
        let read = self.level(Group::Read);
        let wider: Vec<Group> = Group::ALL.into_iter().filter(|g| *g != Group::Read && !g.shopping() && wider_than(self.level(*g), read)).collect();
        if !wider.is_empty() {
            w.push(format!("access: {} is open to more people than read = {}; they can change what they cannot see", names(&wider), read.name()));
        }
        w
    }

    /// What a visitor may do, per group.
    pub fn can(&self, v: Visitor) -> Value {
        let mut o = serde_json::Map::new();
        for g in Group::ALL {
            o.insert(g.name().to_string(), json!(self.level(g).allows(v)));
        }
        Value::Object(o)
    }

    /// The level of every group, by name.
    pub fn levels(&self) -> Value {
        let mut o = serde_json::Map::new();
        for g in Group::ALL {
            o.insert(g.name().to_string(), json!(self.level(g).name()));
        }
        Value::Object(o)
    }

    /// One line per group for `check-config`.
    pub fn summary(&self) -> Vec<(&'static str, &'static str)> {
        Group::ALL.into_iter().map(|g| (g.name(), self.level(g).name())).collect()
    }
}

/// What the groups of open editing change, in words: "recipes", "the shopping lists", "the
/// meal plan", or several of them ("recipes and the shopping lists").
pub fn what_changes(open: &[Group]) -> String {
    let mut parts = vec![];
    if open.iter().any(|g| g.changes() && !g.shopping()) {
        parts.push("recipes");
    }
    if open.contains(&Group::ShoppingWrite) {
        parts.push("the shopping lists");
    }
    if open.contains(&Group::MealPlanWrite) {
        parts.push("the meal plan");
    }
    match parts.as_slice() {
        [] => "recipes".to_string(),
        [one] => one.to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// `a` lets strictly more people in than `b` (`off` lets nobody in).
fn wider_than(a: Level, b: Level) -> bool {
    let rank = |l: Level| match l {
        Level::Off => 0,
        Level::Admin => 1,
        Level::User => 2,
        Level::Anyone => 3,
    };
    rank(a) > rank(b)
}

/// Who is asking, as the session says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visitor {
    /// No valid session.
    Anonymous,
    /// A logged-in user.
    User,
    /// A logged-in administrator.
    Admin,
}

impl Visitor {
    pub const ALL: [Visitor; 3] = [Visitor::Anonymous, Visitor::User, Visitor::Admin];
}

/// What an endpoint needs. Every row of the route table names one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    /// Reachable whatever the settings say: the page and its assets, health and readiness,
    /// login and logout, and what a login page reads (`/api/me`, the version).
    Always,
    /// Not a visitor's request: the caller proves itself with a signature the handler
    /// checks (the git server's push webhook).
    Signed,
    /// Not a visitor's request either: the caller holds a secret token in the address, which the
    /// handler compares (the meal plan's calendar feed, docs/MEAL_PLAN.md 14.7). No access group
    /// applies; a wrong token is the handler's 404.
    Token,
    /// The logged-in user's own account (their password). Needs a session whatever the
    /// levels are, because there is nothing to act on without one.
    Account,
    /// The level of one group.
    Group(Group),
    /// Allowed when any one of the groups allows it.
    AnyOf(&'static [Group]),
    /// Allowed when every one of the groups allows it.
    AllOf(&'static [Group]),
    /// The administrator role, whatever the level of the `admin` group is (also with
    /// `admin = "user"`), and none of the groups switched off. For what hands out accounts,
    /// password hashes or the whole server: an ordinary user must never reach it.
    Administrator(&'static [Group]),
}

/// The four groups that change recipes: whoever may make a change may ask what became of it.
/// The shopping list groups are not here: a list write makes no commit and has no operation.
pub const CHANGES: &[Group] = &[Group::Add, Group::Modify, Group::Remove, Group::Note];

impl Rule {
    /// The groups the rule looks at.
    pub fn groups(&self) -> Vec<Group> {
        match self {
            Rule::Always | Rule::Signed | Rule::Token | Rule::Account => vec![],
            Rule::Group(g) => vec![*g],
            Rule::AnyOf(gs) | Rule::AllOf(gs) | Rule::Administrator(gs) => gs.to_vec(),
        }
    }

    /// May this visitor use an endpoint with this rule?
    pub fn decide(&self, cfg: &AccessConfig, v: Visitor) -> Decision {
        match self {
            Rule::Always | Rule::Signed | Rule::Token => Decision::Allow,
            Rule::Account if v == Visitor::Anonymous => Decision::Login(None),
            Rule::Account => Decision::Allow,
            Rule::Group(g) => decide_group(cfg, *g, v),
            Rule::AllOf(gs) => {
                // refused when one group refuses; "switched off" is reported before "log in",
                // because logging in would not help
                let ds: Vec<Decision> = gs.iter().map(|g| decide_group(cfg, *g, v)).collect();
                ds.iter()
                    .find(|d| matches!(d, Decision::Off(_)))
                    .or_else(|| ds.iter().find(|d| !matches!(d, Decision::Allow)))
                    .copied()
                    .unwrap_or(Decision::Allow)
            }
            Rule::AnyOf(gs) => {
                // "log in" is reported before "not allowed" and "switched off": it is the one
                // refusal the visitor can do something about
                let ds: Vec<Decision> = gs.iter().map(|g| decide_group(cfg, *g, v)).collect();
                ds.iter()
                    .find(|d| matches!(d, Decision::Allow))
                    .or_else(|| ds.iter().find(|d| matches!(d, Decision::Login(_))))
                    .or_else(|| ds.iter().find(|d| matches!(d, Decision::Forbidden(_))))
                    .or_else(|| ds.first())
                    .copied()
                    .unwrap_or(Decision::Allow)
            }
            Rule::Administrator(gs) => {
                // "switched off" first, for the administrator too, as for `AllOf`; then the
                // role alone, not the level of the `admin` group
                if let Some(g) = gs.iter().find(|g| cfg.level(**g) == Level::Off) {
                    Decision::Off(*g)
                } else {
                    match v {
                        Visitor::Admin => Decision::Allow,
                        Visitor::User => Decision::Forbidden(Group::Admin),
                        Visitor::Anonymous => Decision::Login(Some(Group::Admin)),
                    }
                }
            }
        }
    }

    /// The groups that change something (recipes, shopping lists), are open to everyone and
    /// let this rule pass for someone without a session: a request allowed that way needs the protection of open
    /// editing. The AI group counts too, so another web site cannot spend the model's time
    /// through a visitor's browser.
    pub fn open_to_everyone(&self, cfg: &AccessConfig) -> bool {
        // an administrator's rule never lets someone without a session through
        if matches!(self, Rule::Administrator(_)) {
            return false;
        }
        self.groups().iter().any(|g| (g.changes() || *g == Group::Ai) && cfg.level(*g) == Level::Anyone)
    }

    /// Text for the "Access" column of the endpoint table in docs/MCP.md.
    pub fn doc(&self) -> String {
        let join = |gs: &[Group], sep: &str| gs.iter().map(|g| format!("`{}`", g.name())).collect::<Vec<_>>().join(sep);
        match self {
            Rule::Always => "always".into(),
            Rule::Signed => "signature".into(),
            Rule::Token => "the token in the address".into(),
            Rule::Account => "a login".into(),
            Rule::Group(g) => format!("`{}`", g.name()),
            Rule::AnyOf(gs) => join(gs, " or "),
            Rule::AllOf(gs) => join(gs, " and "),
            Rule::Administrator(gs) if gs.is_empty() => "an administrator".into(),
            Rule::Administrator(gs) => format!("an administrator; {} not off", join(gs, ", ")),
        }
    }
}

fn decide_group(cfg: &AccessConfig, g: Group, v: Visitor) -> Decision {
    let level = cfg.level(g);
    if level.allows(v) {
        Decision::Allow
    } else if level == Level::Off {
        Decision::Off(g)
    } else if v == Visitor::Anonymous {
        Decision::Login(Some(g))
    } else {
        Decision::Forbidden(g)
    }
}

/// The gate's answer for one request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Allow,
    /// Not logged in, and logging in would help: 401 `unauthorized`.
    Login(Option<Group>),
    /// Logged in, but the group needs an administrator: 403 `forbidden`.
    Forbidden(Group),
    /// The group is switched off for everyone: 403 `switched_off`.
    Off(Group),
}

impl Decision {
    pub fn allowed(self) -> bool {
        self == Decision::Allow
    }

    /// The HTTP status of a refusal (200 for [`Decision::Allow`]).
    pub fn status(self) -> StatusCode {
        match self {
            Decision::Allow => StatusCode::OK,
            Decision::Login(_) => StatusCode::UNAUTHORIZED,
            Decision::Forbidden(_) | Decision::Off(_) => StatusCode::FORBIDDEN,
        }
    }

    /// The error code of a refusal.
    pub fn code(self) -> &'static str {
        match self {
            Decision::Allow => "",
            Decision::Login(_) => "unauthorized",
            Decision::Forbidden(_) => "forbidden",
            Decision::Off(_) => "switched_off",
        }
    }

    /// The refusal as `{"error": {"code", "message", "group"?}}`. `token_sent`: the request
    /// carried a bearer token, which the web API does not accept; the message says so.
    pub fn refusal(self, token_sent: bool) -> Response {
        let (message, group) = match self {
            Decision::Allow => (String::new(), None),
            Decision::Login(g) => {
                let what = g.map(Group::doing).unwrap_or("use your account");
                let token = if token_sent { " The access token is for /mcp only; the web API needs a login." } else { "" };
                (format!("log in to {what} (missing or invalid credentials).{token}"), g)
            }
            Decision::Forbidden(g) => (format!("only an administrator may {} on this server", g.doing()), Some(g)),
            Decision::Off(g) => (format!("this is switched off on this server: nobody may {} (access.{} = off)", g.doing(), g.name()), Some(g)),
        };
        let mut error = json!({ "code": self.code(), "message": message });
        if let Some(g) = group {
            error["group"] = json!(g.name());
        }
        (self.status(), Json(json!({ "error": error }))).into_response()
    }
}

// ----- protection of open editing ---------------------------------------------------------------

/// Headers a plain HTML form cannot send. One of them (or a JSON content type) must be on a
/// change made without a session.
pub const CUSTOM_HEADERS: [&str; 4] = ["x-requested-with", "idempotency-key", "if-match", "x-csrf-token"];

fn text<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok()).map(str::trim).filter(|v| !v.is_empty())
}

/// `scheme://host[:port]/...` reduced to `host[:port]`, lowercase. `None` when it is not
/// such an address (`null`, for one).
fn host_of(url: &str) -> Option<String> {
    let rest = url.trim().split_once("://")?.1;
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    (!host.is_empty() && !host.contains('@')).then(|| host.to_ascii_lowercase())
}

/// Is this request, sent without a session, safe to treat as the visitor's own?
///
/// 1. A browser's `Sec-Fetch-Site: cross-site` is refused.
/// 2. `Origin`, or `Referer` when there is no `Origin`, must be this server when it is
///    present: `PUBLIC_ORIGIN` when that is set (the check logins use,
///    [`crate::auth::origin_foreign`]), else `own_host`, the host the request was sent to
///    (its `Host` header, or the address line of an HTTP/2 request). A request with neither
///    header is not from a browser's page and passes.
/// 3. The body must be JSON (`Content-Type: application/json`), or the request must carry
///    one of [`CUSTOM_HEADERS`]. A form on another site can send neither without the
///    browser first asking this server, which answers no.
pub fn open_write_check(headers: &HeaderMap, own_host: Option<&str>, public_origin: Option<&str>) -> Result<(), &'static str> {
    const FOREIGN: &str = "this change was sent from another web site and was refused (Origin or Referer is not this server)";
    if text(headers, "sec-fetch-site").is_some_and(|v| v.eq_ignore_ascii_case("cross-site")) {
        return Err(FOREIGN);
    }
    if public_origin.is_some() {
        if crate::auth::origin_foreign(headers, public_origin) {
            return Err(FOREIGN);
        }
    } else if let Some(sender) = text(headers, header::ORIGIN.as_str()).or_else(|| text(headers, header::REFERER.as_str())) {
        match (host_of(sender), own_host.map(|h| h.trim().to_ascii_lowercase())) {
            (Some(s), Some(o)) if s == o => {}
            // no host at all: an in-process or HTTP/1.0 client, not a browser
            (Some(_), None) => {}
            _ => return Err(FOREIGN),
        }
    }
    let json = text(headers, header::CONTENT_TYPE.as_str()).is_some_and(|v| {
        let v = v.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
        v == "application/json" || v.ends_with("+json")
    });
    if !json && !CUSTOM_HEADERS.iter().any(|h| headers.contains_key(*h)) {
        return Err("a change without a login must be sent as JSON or carry an X-Requested-With header (a plain web form is refused)");
    }
    Ok(())
}

/// Most client addresses the limiter remembers.
pub const OPEN_WRITE_MAX_ENTRIES: usize = 10_000;

/// Counts the changes each client address makes without a session, in fixed windows. The
/// key is [`crate::auth::ClientAddr::key`] as a login address key
/// ([`crate::auth::login_addr_key`]): an IPv6 address counts as its /64, so one home line
/// cannot get a fresh count per address. Addresses behind a proxy are told apart only when the
/// proxy is in `TRUSTED_PROXIES` (as for the login limit); otherwise every visitor shares the
/// proxy's count. A full table forgets its oldest entry
/// ([`crate::fixed_window::WhenFull::EvictOldest`]): refusing new addresses would let one
/// sender with many addresses shut everyone else out of open editing.
#[derive(Debug)]
pub struct OpenWriteLimiter {
    bucket: Bucket,
    hits: Mutex<FixedWindow>,
}

impl OpenWriteLimiter {
    pub fn new(cfg: &AccessConfig) -> Self {
        Self {
            bucket: Bucket { limit: cfg.open_write_limit, window: cfg.open_write_window_secs },
            hits: Mutex::new(FixedWindow::new(OPEN_WRITE_MAX_ENTRIES, WhenFull::EvictOldest)),
        }
    }

    /// Count one request from client `addr` at time `now` (seconds). `Err` carries the seconds
    /// until the address may try again.
    pub fn hit(&self, now: u64, addr: &str) -> Result<(), u64> {
        let key = crate::auth::login_addr_key(addr);
        self.hits.lock().unwrap_or_else(|e| e.into_inner()).hit(now, &key, self.bucket)
    }
}

/// 429 for a client address over the open-editing limit.
pub fn too_many(retry_after: u64) -> Response {
    let body = json!({ "error": { "code": "busy", "message": format!("too many changes from this address without a login; try again in {retry_after} seconds, or log in") } });
    let mut r = (StatusCode::TOO_MANY_REQUESTS, Json(body)).into_response();
    if let Ok(v) = retry_after.to_string().parse() {
        r.headers_mut().insert(header::RETRY_AFTER, v);
    }
    r
}

/// 403 for a change without a session that failed [`open_write_check`].
pub fn cross_site(why: &str) -> Response {
    (StatusCode::FORBIDDEN, Json(json!({ "error": { "code": "forbidden", "message": why } }))).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookup<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| pairs.iter().find(|(k, _)| *k == name).map(|(_, v)| v.to_string())
    }

    fn levels(c: &AccessConfig) -> String {
        Group::ALL.iter().map(|g| c.level(*g).name()).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn presets_and_overrides() {
        // read add modify remove note ai admin shopping_read shopping_write meal_plan_read meal_plan_write
        assert_eq!(levels(&AccessConfig::from_lookup(lookup(&[])).unwrap()), "anyone user user user user user admin user user user user");
        assert_eq!(AccessConfig::from_lookup(lookup(&[])).unwrap(), AccessConfig::default());
        assert_eq!(levels(&AccessConfig::preset(Preset::Shared)), "anyone user user user user user admin user user user user");
        assert_eq!(levels(&AccessConfig::preset(Preset::Kiosk)), "anyone off off off off user admin off off off off");
        assert_eq!(levels(&AccessConfig::preset(Preset::Private)), "user user user user user user admin user user user user");
        let c = AccessConfig::from_lookup(lookup(&[("ACCESS_PRESET", "Kiosk"), ("ACCESS_ADD", "anyone"), ("ACCESS_NOTE", " ANYONE "), ("ACCESS_REMOVE", "admin")])).unwrap();
        assert_eq!((c.preset, levels(&c).as_str()), (Preset::Kiosk, "anyone anyone off admin anyone user admin off off off off"));
        assert_eq!(c.open_editing(), vec![Group::Add, Group::Note]);
        // the shopping lists are never open to anyone through a preset, even where reading is
        for p in Preset::ALL {
            for g in [Group::ShoppingRead, Group::ShoppingWrite, Group::MealPlanRead, Group::MealPlanWrite] {
                assert_ne!(p.level(g), Level::Anyone, "{p:?} {g:?}");
            }
        }
        // an administrator may open them explicitly
        let c = AccessConfig::from_lookup(lookup(&[("ACCESS_SHOPPING_READ", "anyone"), ("ACCESS_SHOPPING_WRITE", "anyone")])).unwrap();
        assert_eq!(levels(&c), "anyone user user user user user admin anyone anyone user user");
        assert_eq!(c.open_editing(), vec![Group::ShoppingWrite]);
    }

    #[test]
    fn refused_settings() {
        let err = |pairs: &[(&str, &str)]| AccessConfig::from_lookup(lookup(pairs)).unwrap_err().to_string();
        assert!(err(&[("ACCESS_ADMIN", "anyone")]).contains("ACCESS_ADMIN=anyone is refused"));
        assert!(err(&[("ACCESS_PRESET", "open")]).contains("use kiosk, shared or private"));
        assert!(err(&[("ACCESS_ADD", "everyone")]).contains("use anyone, user, admin or off"));
        assert!(err(&[("ACCESS_OPEN_WRITE_LIMIT", "0")]).contains("at least 1"));
        assert!(err(&[("ACCESS_OPEN_WRITE_WINDOW_SECS", "0")]).contains("between 1 and 86400"));
        // the administration features may be given to every user, or switched off
        assert!(AccessConfig::from_lookup(lookup(&[("ACCESS_ADMIN", "user")])).is_ok());
        assert!(AccessConfig::from_lookup(lookup(&[("ACCESS_ADMIN", "off")])).is_ok());
    }

    #[test]
    fn decisions() {
        use Decision::*;
        let c = AccessConfig::preset(Preset::Shared).with(Group::Remove, Level::Admin).with(Group::Note, Level::Off);
        let d = |r: Rule, v| r.decide(&c, v);
        assert_eq!(d(Rule::Group(Group::Read), Visitor::Anonymous), Allow);
        assert_eq!(d(Rule::Group(Group::Add), Visitor::Anonymous), Login(Some(Group::Add)));
        assert_eq!(d(Rule::Group(Group::Add), Visitor::User), Allow);
        assert_eq!(d(Rule::Group(Group::Remove), Visitor::Anonymous), Login(Some(Group::Remove)));
        assert_eq!(d(Rule::Group(Group::Remove), Visitor::User), Forbidden(Group::Remove));
        assert_eq!(d(Rule::Group(Group::Remove), Visitor::Admin), Allow);
        for v in Visitor::ALL {
            assert_eq!(d(Rule::Group(Group::Note), v), Off(Group::Note), "off is off for an administrator too");
            assert_eq!(d(Rule::Always, v), Allow);
            assert_eq!(d(Rule::Signed, v), Allow);
            assert_eq!(d(Rule::Token, v), Allow);
            assert_eq!(d(Rule::AllOf(&[Group::Add, Group::Note]), v), Off(Group::Note));
        }
        assert_eq!(d(Rule::Account, Visitor::Anonymous), Login(None));
        assert_eq!(d(Rule::Account, Visitor::User), Allow);
        assert_eq!(d(Rule::AllOf(&[Group::Add, Group::Remove]), Visitor::User), Forbidden(Group::Remove));
        assert_eq!(d(Rule::AllOf(&[Group::Read, Group::Ai]), Visitor::Anonymous), Login(Some(Group::Ai)));
        assert_eq!(d(Rule::AnyOf(&[Group::Note, Group::Remove]), Visitor::User), Forbidden(Group::Remove));
        assert_eq!(d(Rule::AnyOf(&[Group::Note, Group::Remove]), Visitor::Anonymous), Login(Some(Group::Remove)));
        assert_eq!(d(Rule::AnyOf(&[Group::Note, Group::Add]), Visitor::User), Allow);
        assert_eq!(d(Rule::AnyOf(&[Group::Note]), Visitor::Admin), Off(Group::Note));
        // the administrator role, whatever `admin` says; off is off for everyone
        let full = Rule::Administrator(&[Group::Read, Group::Admin]);
        for admin_level in [Level::Admin, Level::User] {
            let c = AccessConfig::preset(Preset::Shared).with(Group::Admin, admin_level);
            assert_eq!(full.decide(&c, Visitor::Anonymous), Login(Some(Group::Admin)), "{admin_level:?}");
            assert_eq!(full.decide(&c, Visitor::User), Forbidden(Group::Admin), "{admin_level:?}: a user is no administrator");
            assert_eq!(full.decide(&c, Visitor::Admin), Allow, "{admin_level:?}");
            assert_eq!(Rule::AllOf(&[Group::Read, Group::Admin]).decide(&c, Visitor::User).allowed(), admin_level == Level::User, "the group's level is not the role");
        }
        for off in [Group::Read, Group::Admin] {
            let c = AccessConfig::preset(Preset::Shared).with(Group::Admin, Level::User).with(off, Level::Off);
            for v in Visitor::ALL {
                assert_eq!(full.decide(&c, v), Off(off), "{off:?} off, {v:?}");
            }
        }
        let c = AccessConfig::preset(Preset::Private).with(Group::Read, Level::Off).with(Group::Admin, Level::Off);
        assert_eq!(full.decide(&c, Visitor::Admin), Off(Group::Read), "the first group switched off is named");
        assert_eq!(full.groups(), vec![Group::Read, Group::Admin]);
        assert_eq!(full.doc(), "an administrator; `read`, `admin` not off");
        assert!(!Rule::Administrator(&[Group::Add]).open_to_everyone(&AccessConfig::preset(Preset::Shared).with(Group::Add, Level::Anyone)));
        assert_eq!((Login(None).status(), Forbidden(Group::Add).status(), Off(Group::Add).status()), (StatusCode::UNAUTHORIZED, StatusCode::FORBIDDEN, StatusCode::FORBIDDEN));
        assert_eq!((Login(None).code(), Forbidden(Group::Add).code(), Off(Group::Add).code()), ("unauthorized", "forbidden", "switched_off"));
    }

    #[test]
    fn can_and_warnings() {
        let c = AccessConfig::preset(Preset::Kiosk).with(Group::Add, Level::Anyone);
        assert_eq!(
            c.can(Visitor::Anonymous),
            json!({"read": true, "add": true, "modify": false, "remove": false, "note": false, "ai": false, "admin": false, "shopping_read": false, "shopping_write": false, "meal_plan_read": false, "meal_plan_write": false})
        );
        assert_eq!(
            c.can(Visitor::Admin),
            json!({"read": true, "add": true, "modify": false, "remove": false, "note": false, "ai": true, "admin": true, "shopping_read": false, "shopping_write": false, "meal_plan_read": false, "meal_plan_write": false})
        );
        assert_eq!(AccessConfig::default().can(Visitor::User)["shopping_write"], true);
        assert_eq!(AccessConfig::default().can(Visitor::Anonymous)["shopping_read"], false);
        let w = c.warnings(None).join("\n");
        assert!(w.contains("open editing: people who are not logged in may change recipes (access: add = anyone)") && w.contains("without PUBLIC_ORIGIN"), "{w}");
        assert_eq!(c.warnings(Some("https://recipes.example")).len(), 1);
        assert!(AccessConfig::default().warnings(None).is_empty(), "the default settings need no warning");
        let w = AccessConfig::preset(Preset::Private).with(Group::Ai, Level::Anyone).warnings(None).join("\n");
        assert!(w.contains("ai = anyone") && w.contains("ai is open to more people than read = user"), "{w}");
        // a kitchen tablet: the lists open to anyone get the open-editing warning, worded for lists
        let c = AccessConfig::preset(Preset::Private).with(Group::ShoppingRead, Level::Anyone).with(Group::ShoppingWrite, Level::Anyone);
        let w = c.warnings(Some("https://recipes.example")).join("\n");
        assert!(w.contains("may change the shopping lists (access: shopping_write = anyone)") && w.contains("may see the shopping lists"), "{w}");
        assert!(!w.contains("more people than read"), "the lists are not recipes: {w}");
        let w = AccessConfig::preset(Preset::Shared).with(Group::Add, Level::Anyone).with(Group::ShoppingWrite, Level::Anyone).warnings(None).join("\n");
        assert!(w.contains("may change recipes and the shopping lists (access: add, shopping_write = anyone)"), "{w}");
        // the open-editing protection covers a rule of the shopping lists open to anyone
        assert!(Rule::Group(Group::ShoppingWrite).open_to_everyone(&c));
        assert!(!Rule::Group(Group::ShoppingRead).open_to_everyone(&c));
        assert!(!CHANGES.contains(&Group::ShoppingWrite));
        // the meal plan is household data like the lists, worded for itself
        let c = AccessConfig::preset(Preset::Private).with(Group::MealPlanRead, Level::Anyone).with(Group::MealPlanWrite, Level::Anyone);
        let w = c.warnings(Some("https://recipes.example")).join("\n");
        assert!(w.contains("may change the meal plan (access: meal_plan_write = anyone)") && w.contains("may see the meal plan"), "{w}");
        assert!(!w.contains("more people than read"), "the plan is not recipes: {w}");
        assert!(Rule::Group(Group::MealPlanWrite).open_to_everyone(&c));
        let c = c.with(Group::Add, Level::Anyone).with(Group::ShoppingWrite, Level::Anyone);
        assert_eq!(what_changes(&c.open_editing()), "recipes, the shopping lists and the meal plan");
    }

    fn hdrs(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.append(axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(), v.parse().unwrap());
        }
        h
    }

    /// The check with the request's `host` header as the server's own host.
    fn check(h: &HeaderMap, public_origin: Option<&str>) -> Result<(), &'static str> {
        open_write_check(h, h.get("host").and_then(|v| v.to_str().ok()), public_origin)
    }

    #[test]
    fn open_write_check_rules() {
        const J: (&str, &str) = ("content-type", "application/json");
        let o = Some("https://recipes.example");
        // a script or a command-line client: no Origin, JSON body
        assert!(check(&hdrs(&[J]), None).is_ok());
        assert!(check(&hdrs(&[J]), o).is_ok());
        assert!(check(&hdrs(&[("content-type", "application/json; charset=utf-8")]), o).is_ok());
        // a plain form: no JSON, no custom header
        for ct in ["application/x-www-form-urlencoded", "multipart/form-data; boundary=x", "text/plain"] {
            assert!(check(&hdrs(&[("content-type", ct)]), None).is_err(), "{ct}");
        }
        assert!(check(&HeaderMap::new(), None).is_err(), "a DELETE with no body and no header");
        for h in CUSTOM_HEADERS {
            assert!(check(&hdrs(&[(h, "1")]), None).is_ok(), "{h}");
        }
        // with PUBLIC_ORIGIN: Origin, else Referer, must be it when present
        assert!(check(&hdrs(&[J, ("origin", "https://recipes.example")]), o).is_ok());
        assert!(check(&hdrs(&[J, ("origin", "https://evil.example")]), o).is_err());
        assert!(check(&hdrs(&[J, ("origin", "null")]), o).is_err());
        assert!(check(&hdrs(&[J, ("origin", "http://recipes.example")]), o).is_err(), "the scheme matters");
        assert!(check(&hdrs(&[J, ("referer", "https://recipes.example/#/new")]), o).is_ok());
        assert!(check(&hdrs(&[J, ("referer", "https://evil.example/x")]), o).is_err());
        // without it: the request's own Host
        assert!(check(&hdrs(&[J, ("host", "kitchen.local:8080"), ("origin", "http://kitchen.local:8080")]), None).is_ok());
        assert!(check(&hdrs(&[J, ("host", "Kitchen.local:8080"), ("origin", "http://kitchen.LOCAL:8080")]), None).is_ok());
        assert!(check(&hdrs(&[J, ("host", "kitchen.local:8080"), ("origin", "http://evil.example")]), None).is_err());
        assert!(check(&hdrs(&[J, ("host", "kitchen.local:8080"), ("origin", "http://kitchen.local")]), None).is_err(), "another port is another site");
        assert!(check(&hdrs(&[J, ("host", "kitchen.local"), ("origin", "null")]), None).is_err());
        assert!(check(&hdrs(&[J, ("host", "kitchen.local"), ("referer", "http://kitchen.local/#/r/x")]), None).is_ok());
        assert!(check(&hdrs(&[J, ("host", "kitchen.local"), ("referer", "http://evil.example/kitchen.local")]), None).is_err());
        assert!(check(&hdrs(&[J, ("host", "kitchen.local"), ("origin", "http://user@kitchen.local")]), None).is_err());
        // the browser's own statement
        assert!(check(&hdrs(&[J, ("sec-fetch-site", "cross-site")]), None).is_err());
        assert!(check(&hdrs(&[J, ("sec-fetch-site", "same-origin")]), None).is_ok());
    }

    #[test]
    fn open_write_limit_per_address_and_window() {
        let mut c = AccessConfig::default();
        c.open_write_limit = 3;
        c.open_write_window_secs = 60;
        let l = OpenWriteLimiter::new(&c);
        for _ in 0..3 {
            assert!(l.hit(1000, "192.0.2.1").is_ok());
        }
        assert_eq!(l.hit(1010, "192.0.2.1"), Err(50), "the fourth change waits for the rest of the window");
        assert!(l.hit(1010, "192.0.2.2").is_ok(), "another address has its own count");
        assert!(l.hit(1060, "192.0.2.1").is_ok(), "a new window");
        // an IPv6 address counts as its /64, an IPv4-mapped address as IPv4
        for i in 1..=3 {
            assert!(l.hit(1010, &format!("2001:db8:1:2::{i}")).is_ok());
        }
        assert!(l.hit(1010, "2001:db8:1:2::99").is_err(), "a fresh address of the same /64 shares its count");
        assert!(l.hit(1010, "2001:db8:1:3::1").is_ok(), "another /64 is another address");
        assert!(l.hit(1010, "::ffff:192.0.2.2").is_ok());
        assert!(l.hit(1010, "::ffff:192.0.2.2").is_ok());
        assert!(l.hit(1010, "192.0.2.2").is_err(), "the mapped and the plain address share one count");
        // the map is bounded: full of live entries, a new address is still counted and the
        // oldest entry is forgotten
        let l = OpenWriteLimiter::new(&c);
        for i in 0..OPEN_WRITE_MAX_ENTRIES {
            let addr = format!("10.{}.{}.{}", i >> 16, (i >> 8) & 0xff, i & 0xff);
            // 10.0.0.0 is the oldest; the rest come later
            let at = if i == 0 { 990 } else { 1000 + (i / 1000) as u64 };
            for _ in 0..3 {
                assert!(l.hit(at, &addr).is_ok());
            }
        }
        assert!(l.hit(1011, "192.0.2.200").is_ok(), "a new address is counted in a full table");
        assert!(l.hit(1011, "10.0.0.0").is_ok(), "the oldest entry was forgotten, so its count starts over");
        assert!(l.hit(1011, "10.0.39.15").is_err(), "the newest entry keeps its count");
    }
}
