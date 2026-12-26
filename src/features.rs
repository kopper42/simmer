//! Feature switches: which AI features this server offers, the MCP mode, and whether shopping
//! lists and the meal plan are on.
//!
//! [`Config::feature`] is the one answer to "is this AI feature available": the master switch
//! (`[ai] enabled`) is on, the feature's own switch (`[ai.features]`) is on, and the endpoint
//! and model it needs are configured. Every AI endpoint and every AI MCP tool asks it (through
//! [`AppService::require_feature`] or [`AppService::feature_ready`]) before anything is sent to
//! the AI host, and `GET /api/me` reports it to the web UI ([`AppService::ai_features`]).
//!
//! Error codes (docs/MCP.md, "Feature switches"), all HTTP 403:
//! * `feature_off`: the feature is switched off by the administrator. Different from
//!   `unavailable` (503), which is what a feature that is on answers when its model is not
//!   configured or cannot be reached. Its `feature` names the feature: an AI feature's key, or
//!   `shopping` for the shopping lists (`[shopping] enabled`, [`AppService::require_shopping`]),
//!   `meal_plan` for the meal plan (`[meal_plan] enabled`, [`AppService::require_meal_plan`]).
//! * `mcp_off`: `[mcp] mode = "off"`.
//! * `mcp_read_only`: a tool that changes something, called while the mode is `read-only`.
//! * `origin_not_allowed`: a request to `/mcp` from a web page of another site.

use serde_json::{json, Value};

use crate::config::Config;
use crate::error::{AppError, AppResult};
use crate::service::AppService;

/// The AI features that can be switched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feature {
    /// Questions about one recipe (`POST /api/recipes/{id}/ask`; not an MCP tool) and general
    /// cooking questions (`POST /api/ask`).
    Ask,
    /// "Smart (AI)" scaling (`mode: "ai"` of `POST /api/recipes/{id}/scale`, `recipes_scale`).
    SmartScale,
    /// Recipe drafts that need the model: pasted text, pictures, videos, and web pages
    /// without structured recipe data. A page that carries schema.org Recipe data is drafted
    /// without AI and is not affected.
    Drafts,
    /// "Create a picture with AI" (`POST /api/images/generate`, `images_generate`).
    PictureGen,
    /// Shopping list suggestions: the aisle of a new food, and a result for amounts that cannot
    /// simply be added (docs/SHOPPING_LISTS.md, section 5). The caller of an add needs
    /// `shopping_write`, not `ai`; an add goes on with rules alone when this is not available.
    Shopping,
    /// Suggestions for the free days of the meal plan (`POST /api/meal-plan/suggest`,
    /// docs/MEAL_PLAN.md section 14.6; not an MCP tool). Needs the meal plan on as well.
    PlanSuggest,
}

impl Feature {
    pub const ALL: [Feature; 6] = [Feature::Ask, Feature::SmartScale, Feature::Drafts, Feature::PictureGen, Feature::Shopping, Feature::PlanSuggest];

    /// The key in `[ai.features]`, in `GET /api/me` (`ai`) and in a `feature_off` error.
    pub fn key(self) -> &'static str {
        match self {
            Feature::Ask => "ask",
            Feature::SmartScale => "smart_scale",
            Feature::Drafts => "drafts",
            Feature::PictureGen => "picture_gen",
            Feature::Shopping => "shopping",
            Feature::PlanSuggest => "plan_suggest",
        }
    }

    /// What the feature is called in a message.
    pub fn label(self) -> &'static str {
        match self {
            Feature::Ask => "Ask (AI answers)",
            Feature::SmartScale => "Smart (AI) scaling",
            Feature::Drafts => "AI recipe drafts",
            Feature::PictureGen => "Pictures made by AI",
            Feature::Shopping => "Shopping list suggestions",
            Feature::PlanSuggest => "Meal plan suggestions",
        }
    }

    /// 503 message of a feature that is on but whose endpoint or model is not configured.
    fn not_configured(self) -> &'static str {
        match self {
            Feature::PictureGen => crate::service::imagegen::UNCONFIGURED,
            _ => "the AI features are not set up on this server (no AI endpoint or model is configured)",
        }
    }
}

/// `[ai] enabled` and `[ai.features]`. A switch that is not set is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiSwitches {
    /// The master switch: off turns every AI feature off, whatever its own switch says.
    pub enabled: bool,
    pub ask: bool,
    pub smart_scale: bool,
    pub drafts: bool,
    pub picture_gen: bool,
    pub shopping: bool,
    /// `[ai.features] plan_suggest`: suggestions for the free days of the meal plan.
    pub plan_suggest: bool,
    /// Not a setting: the draft route and the import from web addresses set it for one request
    /// (one batch) of a visitor who may not use the AI (the access group `ai`). Such a draft is
    /// made as far as it needs no model, and where
    /// it does, the answer is [`Availability::Withheld`]. It is looked at last: drafts that are
    /// switched off or not set up answer that, to this visitor as to everybody.
    pub drafts_withheld: bool,
}

impl Default for AiSwitches {
    fn default() -> Self {
        Self { enabled: true, ask: true, smart_scale: true, drafts: true, picture_gen: true, shopping: true, plan_suggest: true, drafts_withheld: false }
    }
}

impl AiSwitches {
    /// Every switch off (tests).
    pub fn all_off() -> Self {
        Self { enabled: false, ask: false, smart_scale: false, drafts: false, picture_gen: false, shopping: false, plan_suggest: false, drafts_withheld: false }
    }

    fn own(&self, f: Feature) -> bool {
        match f {
            Feature::Ask => self.ask,
            Feature::SmartScale => self.smart_scale,
            Feature::Drafts => self.drafts,
            Feature::PictureGen => self.picture_gen,
            Feature::Shopping => self.shopping,
            Feature::PlanSuggest => self.plan_suggest,
        }
    }

    /// Master switch and the feature's own switch.
    pub fn on(&self, f: Feature) -> bool {
        self.enabled && self.own(f)
    }
}

/// The code of [`Config::drafts_withheld`].
pub const WITHHELD: &str = "ai_withheld";

/// The answer of [`Config::feature`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Availability {
    Available,
    /// The master switch or the feature's own switch is off.
    SwitchedOff,
    /// Switched on, but the endpoint or the model it needs is not configured.
    NotConfigured,
    /// AI drafts only: on and configured, but this request's visitor may not use the AI
    /// ([`AiSwitches::drafts_withheld`]).
    Withheld,
}

impl Availability {
    pub fn is_available(self) -> bool {
        self == Availability::Available
    }
}

impl Config {
    /// Is this AI feature available? Master switch on, its own switch on, and the endpoint
    /// and model it needs configured: the text model (`ai.base_url`, `ai.model`) for Ask,
    /// smart scaling, drafts and shopping list suggestions, the picture model (`ai.picture_gen.base_url`, `.model`) for
    /// pictures. Draft sources have further needs of their own (a vision model for pictures,
    /// yt-dlp for videos); those are reported in `drafts` of `GET /api/me`.
    pub fn feature(&self, f: Feature) -> Availability {
        if !self.ai.on(f) {
            return Availability::SwitchedOff;
        }
        let configured = match f {
            Feature::Ask | Feature::SmartScale | Feature::Drafts | Feature::Shopping | Feature::PlanSuggest => self.ai_configured(),
            Feature::PictureGen => self.image_gen.enabled(),
        };
        match configured {
            false => Availability::NotConfigured,
            true if f == Feature::Drafts && self.ai.drafts_withheld => Availability::Withheld,
            true => Availability::Available,
        }
    }

    /// The error of a draft that needs the model, for a visitor who may not use the AI
    /// ([`AiSwitches::drafts_withheld`]). The draft route answers the refusal of the access
    /// group `ai` in its place (401 or 403), and a batch of web addresses gives the address its
    /// own reason, so nobody is sent this one.
    pub fn drafts_withheld(&self) -> AppError {
        AppError::SwitchedOff { code: WITHHELD, message: "this draft needs the AI model, which this visitor may not use (access group ai)".into(), feature: Some(Feature::Drafts.key()) }
    }

    /// The `feature_off` error of a feature that is switched off.
    pub fn feature_off(&self, f: Feature) -> AppError {
        let by = if self.ai.enabled { format!("ai.features.{}", f.key()) } else { "ai.enabled".to_string() };
        AppError::SwitchedOff {
            code: "feature_off",
            message: format!("this feature is switched off on this server: {} (setting {by})", f.label()),
            feature: Some(f.key()),
        }
    }
}

impl AppService {
    /// `Ok(true)`: the feature is available. `Ok(false)`: it is on but not configured (the
    /// caller answers as it did before the switches existed). `Err`: it is switched off
    /// (403 `feature_off`), or it is a draft for a visitor who may not use the AI
    /// ([`Config::drafts_withheld`]).
    pub fn feature_ready(&self, f: Feature) -> AppResult<bool> {
        match self.cfg.feature(f) {
            Availability::Available => Ok(true),
            Availability::NotConfigured => Ok(false),
            Availability::SwitchedOff => Err(self.cfg.feature_off(f)),
            Availability::Withheld => Err(self.cfg.drafts_withheld()),
        }
    }

    /// The feature must be available: 403 `feature_off` when it is switched off, 503
    /// `unavailable` when it is on but not configured. Called before anything is sent to the
    /// AI host.
    pub fn require_feature(&self, f: Feature) -> AppResult<()> {
        match self.feature_ready(f)? {
            true => Ok(()),
            false => Err(AppError::Unavailable(f.not_configured().into())),
        }
    }

    /// The `ai` object of `GET /api/me`: for each feature, whether it is available.
    pub fn ai_features(&self) -> Value {
        let mut o = serde_json::Map::new();
        for f in Feature::ALL {
            o.insert(f.key().into(), json!(self.cfg.feature(f).is_available()));
        }
        Value::Object(o)
    }

    /// Are shopping lists switched on (`[shopping] enabled`)? Read from the settings of this
    /// request's snapshot, so a change on the settings page applies to the next request.
    pub fn shopping_enabled(&self) -> bool {
        self.cfg.shopping.enabled
    }

    /// Shopping lists must be switched on: else 403 `feature_off` with `feature: "shopping"`.
    /// Every endpoint and MCP tool of the lists asks this first. Who may use them is a separate
    /// question, answered by the access groups `shopping_read` and `shopping_write`.
    pub fn require_shopping(&self) -> AppResult<()> {
        if self.shopping_enabled() { Ok(()) } else { Err(shopping_off()) }
    }

    /// May browsers keep the page and the shopping lists for use without a connection
    /// (`[shopping] offline`, and the lists themselves are on)? `GET /sw.js` and `GET /api/me`
    /// answer by this.
    pub fn shopping_offline(&self) -> bool {
        self.cfg.shopping.enabled && self.cfg.shopping.offline
    }

    /// The `shopping` object of `GET /api/me`: `{"enabled": bool, "unit_hint": "off"|"metric"|"us",
    /// "offline": bool}`. `offline` is [`Self::shopping_offline`]: never true while the lists are off.
    pub fn shopping_features(&self) -> Value {
        json!({ "enabled": self.cfg.shopping.enabled, "unit_hint": self.cfg.shopping.unit_hint.as_str(), "offline": self.shopping_offline() })
    }

    /// Is the meal plan switched on (`[meal_plan] enabled`)? Read from this request's snapshot.
    pub fn meal_plan_enabled(&self) -> bool {
        self.cfg.meal_plan.enabled
    }

    /// The meal plan must be switched on: else 403 `feature_off` with `feature: "meal_plan"`.
    /// Every endpoint of the plan asks this first; who may use it is answered by the access
    /// groups `meal_plan_read` and `meal_plan_write`.
    pub fn require_meal_plan(&self) -> AppResult<()> {
        if self.meal_plan_enabled() { Ok(()) } else { Err(meal_plan_off()) }
    }

    /// The `meal_plan` object of `GET /api/me`: `{"enabled": bool, "week_start": "monday" |
    /// "sunday" | "saturday", "home_today": bool, "feed_enabled": bool}` (`home_today`: the Today
    /// line on Home; `feed_enabled`: the calendar feed, never true while the plan is off).
    pub fn meal_plan_features(&self) -> Value {
        json!({ "enabled": self.cfg.meal_plan.enabled, "week_start": self.cfg.meal_plan.week_start.as_str(), "home_today": self.cfg.meal_plan.home_today, "feed_enabled": self.cfg.meal_plan.enabled && self.cfg.meal_plan.feed_enabled })
    }
}

// ----- shopping lists --------------------------------------------------------------------------

/// The key of the shopping lists in a `feature_off` error.
pub const SHOPPING: &str = "shopping";

/// The 403 `feature_off` error of shopping lists that are switched off.
pub fn shopping_off() -> AppError {
    AppError::SwitchedOff {
        code: "feature_off",
        message: "shopping lists are switched off on this server (setting shopping.enabled); an administrator can switch them on in Settings".into(),
        feature: Some(SHOPPING),
    }
}

/// `[shopping] unit_hint`: the units a list prefers when it shows a total.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitHint {
    /// As the recipes say.
    Off,
    Metric,
    Us,
}

impl UnitHint {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "" => Ok(UnitHint::Off),
            "metric" => Ok(UnitHint::Metric),
            "us" => Ok(UnitHint::Us),
            other => Err(format!("SHOPPING_UNIT_HINT={other:?} is not one of off, metric, us")),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            UnitHint::Off => "off",
            UnitHint::Metric => "metric",
            UnitHint::Us => "us",
        }
    }
}

/// `[shopping]`. Off by default: an upgrade never turns shopping lists on; the setup screen
/// offers them as a tick box.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShoppingSettings {
    pub enabled: bool,
    pub unit_hint: UnitHint,
    /// `[shopping] offline`: browsers may keep the page and the lists (docs/SHOPPING_LISTS.md
    /// section 8a). Off by default; it has no effect while `enabled` is false.
    pub offline: bool,
}

impl Default for ShoppingSettings {
    fn default() -> Self {
        Self { enabled: false, unit_hint: UnitHint::Off, offline: false }
    }
}

// ----- the meal plan ---------------------------------------------------------------------------

/// The key of the meal plan in a `feature_off` error.
pub const MEAL_PLAN: &str = "meal_plan";

/// The 403 `feature_off` error of a meal plan that is switched off.
pub fn meal_plan_off() -> AppError {
    AppError::SwitchedOff {
        code: "feature_off",
        message: "the meal plan is switched off on this server (setting meal_plan.enabled); an administrator can switch it on in Settings".into(),
        feature: Some(MEAL_PLAN),
    }
}

/// `[meal_plan] week_start`: the first day of a week on the plan's page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeekStart {
    Monday,
    Sunday,
    Saturday,
}

impl WeekStart {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "monday" | "" => Ok(WeekStart::Monday),
            "sunday" => Ok(WeekStart::Sunday),
            "saturday" => Ok(WeekStart::Saturday),
            other => Err(format!("MEAL_PLAN_WEEK_START={other:?} is not one of monday, sunday, saturday")),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            WeekStart::Monday => "monday",
            WeekStart::Sunday => "sunday",
            WeekStart::Saturday => "saturday",
        }
    }
}

/// `[meal_plan]`. Off by default: an upgrade never turns the plan on; the setup screen offers
/// it as a tick box.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MealPlanSettings {
    pub enabled: bool,
    pub week_start: WeekStart,
    /// `[meal_plan] home_today`: the Today line on Home (docs/MEAL_PLAN.md 14.10).
    pub home_today: bool,
    /// `[meal_plan] feed_enabled`: the calendar feed (docs/MEAL_PLAN.md 14.7).
    pub feed_enabled: bool,
    /// `[meal_plan] feed_past_days`: how many past days the feed keeps (0 to 366).
    pub feed_past_days: u32,
}

impl Default for MealPlanSettings {
    fn default() -> Self {
        Self { enabled: false, week_start: WeekStart::Monday, home_today: false, feed_enabled: false, feed_past_days: crate::service::meal_plan::feed::DEFAULT_PAST_DAYS }
    }
}

// ----- MCP -------------------------------------------------------------------------------------

/// `[mcp] mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpMode {
    /// `/mcp` answers 403 `mcp_off` and `simmer mcp-stdio` refuses to start.
    Off,
    /// Only the tools marked read-only are listed and accepted.
    ReadOnly,
    /// Every tool.
    ReadWrite,
}

impl McpMode {
    /// The default when `mcp.mode` is not set. `read-write` is what the server did before the
    /// setting existed (every tool, over HTTP whenever a token is set, and over stdio), so a
    /// server that was set up earlier keeps working unchanged. A new install gets `off`
    /// written by the setup screen.
    pub const DEFAULT: McpMode = McpMode::ReadWrite;

    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().replace('_', "-").as_str() {
            "off" => Ok(McpMode::Off),
            "read-only" | "readonly" => Ok(McpMode::ReadOnly),
            "read-write" | "readwrite" => Ok(McpMode::ReadWrite),
            other => Err(format!("MCP_MODE={other:?} is not one of off, read-only, read-write")),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            McpMode::Off => "off",
            McpMode::ReadOnly => "read-only",
            McpMode::ReadWrite => "read-write",
        }
    }
}

/// `[mcp] mode` and `allowed_origins`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpSettings {
    pub mode: McpMode,
    /// Origins (`scheme://host[:port]`, normalised) besides the server's own from which a
    /// web page may call `/mcp`.
    pub allowed_origins: Vec<String>,
}

impl Default for McpSettings {
    fn default() -> Self {
        Self { mode: McpMode::DEFAULT, allowed_origins: vec![] }
    }
}

/// The 403 `mcp_off` error.
pub fn mcp_off() -> AppError {
    AppError::SwitchedOff {
        code: "mcp_off",
        message: "MCP is switched off on this server (setting mcp.mode); an administrator can set it to read-only or read-write".into(),
        feature: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_feature_needs_the_master_switch_its_own_switch_and_its_model() {
        let mut c = Config::for_tests("postgres://x");
        // for_tests: a text model is configured, no picture model
        assert_eq!(c.feature(Feature::Ask), Availability::Available);
        assert_eq!(c.feature(Feature::SmartScale), Availability::Available);
        assert_eq!(c.feature(Feature::Drafts), Availability::Available);
        assert_eq!(c.feature(Feature::PictureGen), Availability::NotConfigured);
        c.ai.ask = false;
        assert_eq!(c.feature(Feature::Ask), Availability::SwitchedOff);
        assert_eq!(c.feature(Feature::SmartScale), Availability::Available);
        c.ai = AiSwitches { enabled: false, ..Default::default() };
        for f in Feature::ALL {
            assert_eq!(c.feature(f), Availability::SwitchedOff, "{f:?}");
        }
        // a fresh install: every switch on, nothing configured
        c.ai = AiSwitches::default();
        c.llm_base_url.clear();
        c.llm_model.clear();
        for f in Feature::ALL {
            assert_eq!(c.feature(f), Availability::NotConfigured, "{f:?}");
        }
        // the error names the switch that is off
        c.ai.drafts = false;
        assert!(c.feature_off(Feature::Drafts).to_string().contains("ai.features.drafts"));
        c.ai.enabled = false;
        let e = c.feature_off(Feature::Drafts);
        assert!(e.to_string().contains("ai.enabled") && e.code() == "feature_off", "{e}");
    }

    #[test]
    fn shopping_settings() {
        assert_eq!(ShoppingSettings::default(), ShoppingSettings { enabled: false, unit_hint: UnitHint::Off, offline: false });
        for h in [UnitHint::Off, UnitHint::Metric, UnitHint::Us] {
            assert_eq!(UnitHint::parse(h.as_str()), Ok(h));
        }
        assert_eq!(UnitHint::parse(" US "), Ok(UnitHint::Us));
        assert!(UnitHint::parse("imperial").unwrap_err().contains("SHOPPING_UNIT_HINT"));
        let e = shopping_off();
        assert_eq!(e.code(), "feature_off");
        assert!(matches!(e, AppError::SwitchedOff { feature: Some("shopping"), .. }));
        // the AI suggestions are a fifth AI feature, under the master switch
        let mut c = Config::for_tests("postgres://x");
        assert_eq!(c.feature(Feature::Shopping), Availability::Available);
        c.ai.shopping = false;
        assert_eq!(c.feature(Feature::Shopping), Availability::SwitchedOff);
        assert!(c.feature_off(Feature::Shopping).to_string().contains("ai.features.shopping"));
    }

    #[test]
    fn mcp_modes() {
        assert_eq!(McpMode::parse("off"), Ok(McpMode::Off));
        assert_eq!(McpMode::parse(" Read-Only "), Ok(McpMode::ReadOnly));
        assert_eq!(McpMode::parse("read_write"), Ok(McpMode::ReadWrite));
        assert!(McpMode::parse("on").is_err());
        assert_eq!(McpSettings::default().mode, McpMode::ReadWrite);
        for m in [McpMode::Off, McpMode::ReadOnly, McpMode::ReadWrite] {
            assert_eq!(McpMode::parse(m.as_str()), Ok(m));
        }
    }
}
