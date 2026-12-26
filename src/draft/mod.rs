//! Recipe drafts (`POST /api/recipes/draft`, MCP `recipes_draft`): turn a web page, pasted
//! text or pictures into the fields of the "New recipe" form, or rewrite a saved recipe as the
//! user asks (a variation). Nothing is saved; the user
//! reviews the draft and saves it through the normal create path. See docs/DRAFTS.md.
//!
//! * [`fetch`]: fetching a page safely (address checks, redirects, limits).
//! * [`html`]: the small HTML scanner (JSON-LD scripts, readable text, entities).
//! * [`jsonld`]: schema.org `Recipe` extraction (durations, yields, instructions).
//! * [`ingredients`]: the ingredient-line parser ("2 cups flour" -> quantity, unit, name).
//! * [`convert`]: structured data -> Cooklang body, without AI.
//! * [`ai`]: the prompt contract for text, pictures and variations, and the repair of the model's answer.
//! * [`video`]: video links (YouTube, Facebook, Instagram, TikTok, Vimeo, Dailymotion) read with yt-dlp (info, captions, chapters) and the material text.
//!
//! The orchestration (validation against the create rules, preview) is in
//! `service/draft.rs`.

pub mod ai;
pub mod convert;
pub mod fetch;
pub mod html;
pub mod ingredients;
pub mod jsonld;
pub mod video;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::models::RecipePreview;

/// Longest `author` a draft keeps (characters).
pub const AUTHOR_MAX: usize = 200;
/// Longest `servings_text` a draft keeps (characters).
pub const SERVINGS_TEXT_MAX: usize = 100;
/// The front matter key that names the recipe a variation was adapted from (its id).
pub const ADAPTED_FROM_KEY: &str = "adapted_from";

/// The original a recipe names with [`ADAPTED_FROM_KEY`]: the key's trimmed value when it is
/// a UUID other than `own_id` (the recipe's own id), else `None`. The indexer writes this into
/// `recipes.adapted_from`, and everything that says whether a recipe is a variation reads that
/// column, so there is one rule. Whether a recipe with that id exists is not checked here.
pub fn adapted_from_id(metadata: &serde_json::Map<String, serde_json::Value>, own_id: uuid::Uuid) -> Option<uuid::Uuid> {
    let raw = crate::cooklang::meta_value(metadata, &[ADAPTED_FROM_KEY])?;
    let id = uuid::Uuid::parse_str(raw.trim()).ok()?;
    (id != own_id).then_some(id)
}
/// Longest `context` of a variation request (characters): one answer of the Ask panel.
pub const VARIATION_CONTEXT_MAX: usize = 8000;

/// One picture of a recipe.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
pub struct DraftImage {
    /// `image/jpeg`, `image/png` or `image/webp`.
    pub media_type: String,
    /// The picture's bytes in base64 (standard alphabet, no `data:` prefix).
    pub data: String,
}

/// Body of `POST /api/recipes/draft`: `source` is `url`, `text`, `image`, `variation` or `dish`,
/// with the matching fields.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct DraftRequest {
    /// `url` (a recipe web page), `text` (pasted recipe text), `image` (pictures of a recipe) or
    /// `variation` (a saved recipe rewritten as `instruction` asks; needs the Drafts and Ask
    /// features).
    pub source: String,
    /// source=url: the page address, http or https, at most 2000 characters.
    /// source=text and source=image: optional link to the original recipe (same rules); it
    /// becomes the draft's `source` and is never fetched.
    #[serde(default)]
    pub url: Option<String>,
    /// source=text: the pasted text, at most DRAFT_MAX_TEXT_CHARS (default 60000) characters.
    #[serde(default)]
    pub text: Option<String>,
    /// source=image: 1 to DRAFT_MAX_IMAGES (default 4) pictures of the same recipe, in reading order.
    #[serde(default)]
    pub images: Vec<DraftImage>,
    /// true: when the material holds two or more separate recipes, the answer may be
    /// `kind: "choose"` with a list of `choices` instead of a draft. false (default): never
    /// `choose`; the first recipe is drafted and a warning names the others.
    #[serde(default)]
    pub choices: bool,
    /// One entry of a `choose` answer's `choices`, sent back unchanged: only that recipe is
    /// drafted (never answered with `choose`). With `url` set, that page is drafted instead of
    /// the request's own material.
    #[serde(default)]
    pub pick: Option<DraftPick>,
    /// true: treat all of the material as one recipe (separate parts become sections); never
    /// `choose`. Not allowed together with `pick`.
    #[serde(default)]
    pub combine: bool,
    /// source=variation: the saved recipe to adapt (id, slug or path, as for
    /// `GET /api/recipes/{id}`). Only with source=variation, which allows none of `url`,
    /// `text`, `images`, `choices`, `pick` or `combine`.
    #[serde(default)]
    pub recipe: Option<String>,
    /// source=variation: what to change, in plain words ("make it vegetarian, keeping the
    /// texture"), 1 to LLM_MAX_QUESTION_CHARS (default 2000) characters.
    #[serde(default)]
    pub instruction: Option<String>,
    /// source=variation, optional: an earlier AI answer about this recipe (from Ask) that the
    /// change should follow as its plan, at most 8000 characters.
    #[serde(default)]
    pub context: Option<String>,
    /// source=variation, optional: when true, the draft's main picture is the original's
    /// (the same repository path; the file is stored once). Absent or false leaves the draft
    /// without a picture, as before. A variation of a recipe with no main picture of its own
    /// still has none, and says so in `warnings`.
    #[serde(default)]
    pub copy_image: bool,
    /// source=dish: a dish that is not in the collection, as a meal plan suggestion named it
    /// (docs/MEAL_PLAN.md 14.6); the AI writes a new recipe for it. Only with source=dish, which
    /// allows none of the other material fields. Needs the Drafts feature.
    #[serde(default)]
    pub dish: Option<DraftDish>,
}

/// Longest title of a dish (`source: "dish"`), in characters.
pub const DISH_TITLE_MAX: usize = 120;
/// Longest description of a dish, in characters.
pub const DISH_DESCRIPTION_MAX: usize = 400;
/// Longest wishes sent with a dish, in characters (the suggestions' "What are you after?").
pub const DISH_WISHES_MAX: usize = 2000;
/// Most servings of a dish.
pub const DISH_SERVINGS_MAX: i64 = 100;

/// The dish of `source: "dish"`.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DraftDish {
    /// The dish's name, 1 to 120 characters; it becomes the draft's title.
    pub title: String,
    /// What the dish is: its main ingredients and how it is cooked, at most 400 characters.
    #[serde(default)]
    pub description: Option<String>,
    /// The servings to write it for, 1 to 100; without it the usual number for the dish.
    #[serde(default)]
    pub servings: Option<i64>,
    /// The household's wishes for its meals (the suggestions' "What are you after?"), at most
    /// 2000 characters.
    #[serde(default)]
    pub wishes: Option<String>,
}

/// The recipe to draft from material that holds several (one `choose` entry; other fields
/// of the entry, such as `hint` and `existing`, are ignored).
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
pub struct DraftPick {
    /// The choice's title (1 to 200 characters).
    pub title: String,
    /// Video only: where the recipe starts, in seconds.
    #[serde(default)]
    pub start_secs: Option<u32>,
    /// Video only: where the recipe ends, in seconds.
    #[serde(default)]
    pub end_secs: Option<u32>,
    /// A linked recipe page: it is drafted as `source: "url"` would draft it.
    #[serde(default)]
    pub url: Option<String>,
}

/// The draft: the fields (and meaning) of the create request ([`crate::models::RecipeInput`]),
/// plus `servings_text` and the label suggestions.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Draft {
    pub title: String,
    pub description: Option<String>,
    /// The person and/or site or book the recipe is credited to.
    pub author: Option<String>,
    /// Only when the material gives one plain number of servings.
    pub servings: Option<i32>,
    /// The yield as the material states it when it is not one plain number of servings
    /// ("5-6", "15 rolls", "about 2 cups"); wins over `servings` when saving.
    pub servings_text: Option<String>,
    pub prep_minutes: Option<i32>,
    pub cook_minutes: Option<i32>,
    /// The http(s) link to the original when known, else a book or magazine title, else null.
    pub source: Option<String>,
    /// Named by the material.
    pub tags: Vec<String>,
    pub categories: Vec<String>,
    /// Existing tags (existing spelling) that fit the recipe, at most 6; never saved unless
    /// the person adds them.
    pub suggested_tags: Vec<String>,
    /// At most one existing category.
    pub suggested_categories: Vec<String>,
    /// Cooklang step text only (no front matter).
    pub body: String,
    /// source=url: the page's recipe picture, fetched and kept as a pending upload
    /// (docs/IMAGES.md); the create request's `image`. A variation with `copy_image`: the
    /// original's main picture path (already in the repository). Absent when there is none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// The main picture was made by AI (`image_generated: true` on save). Set when a variation
    /// copies an original that marks its picture that way. Absent when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub image_generated: bool,
    /// source=image: the request's pictures (the photographed recipe card or cookbook page),
    /// re-encoded and kept as pending uploads, in the request's order (docs/DRAFTS.md); the
    /// create request's `source_images`. Absent for the other sources and when none was kept.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_images: Vec<String>,
    /// source=variation: the id of the recipe this one was adapted from, saved as front
    /// matter `adapted_from:`. Absent for the other sources.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adapted_from: Option<uuid::Uuid>,
}

impl Draft {
    /// The create request this draft stands for: `servings_text`, when present, is written
    /// as the `servings` metadata text instead of the number, and `adapted_from` as the
    /// metadata key of that name; `source_images` (when there are any) as the request's
    /// field of that name; suggestions are not included.
    pub fn to_input(&self) -> crate::models::RecipeInput {
        let mut metadata = serde_json::Map::new();
        let text = self.servings_text.as_deref().map(str::trim).filter(|s| !s.is_empty());
        if let Some(t) = text {
            metadata.insert("servings".into(), serde_json::Value::String(t.to_string()));
        }
        if let Some(id) = self.adapted_from {
            metadata.insert(ADAPTED_FROM_KEY.into(), serde_json::Value::String(id.to_string()));
        }
        if self.image_generated && self.image.as_deref().is_some_and(|s| !s.trim().is_empty()) {
            metadata.insert(crate::images::GENERATED_KEY.into(), serde_json::Value::Bool(true));
        }
        crate::models::RecipeInput {
            title: Some(self.title.clone()),
            description: self.description.clone(),
            servings: if text.is_some() { None } else { self.servings },
            prep_minutes: self.prep_minutes,
            cook_minutes: self.cook_minutes,
            source: self.source.clone(),
            author: self.author.clone(),
            tags: self.tags.clone(),
            categories: self.categories.clone(),
            metadata,
            body: Some(self.body.clone()),
            image: self.image.clone().map(Some),
            source_images: (!self.source_images.is_empty()).then(|| self.source_images.clone()),
            ..Default::default()
        }
    }
}

/// 200 answer of `POST /api/recipes/draft`.
#[derive(Debug, Clone, Serialize)]
pub struct DraftResponse {
    pub draft: Draft,
    /// `structured_data` (schema.org Recipe in the page, no AI used) or `ai`.
    pub method: &'static str,
    /// The model name when `method` is `ai`.
    pub model: Option<String>,
    pub warnings: Vec<String>,
    /// What `POST /api/recipes/preview` returns for this draft.
    pub preview: RecipePreview,
}

/// A saved recipe that probably is the same as a choice.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ExistingRecipe {
    pub id: String,
    pub title: String,
}

/// One recipe found in material that holds several.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DraftChoice {
    pub title: String,
    /// A short human hint: times for a video ("0:45 to 6:10"), the host for a linked page, else null.
    pub hint: Option<String>,
    /// Video only.
    pub start_secs: Option<u32>,
    /// Video only.
    pub end_secs: Option<u32>,
    /// Set when the choice is a linked recipe page (`method: "links"`).
    pub url: Option<String>,
    /// A saved recipe that probably is this one (best effort), else null.
    pub existing: Option<ExistingRecipe>,
}

/// 200 answer when the material holds several recipes and the request allowed `choices`.
#[derive(Debug, Clone, Serialize)]
pub struct ChooseResponse {
    /// `ai` (the model listed the recipes) or `links` (recipe pages linked from a video).
    pub method: &'static str,
    pub model: Option<String>,
    pub warnings: Vec<String>,
    /// 2 to 12 choices, in the order of the material.
    pub choices: Vec<DraftChoice>,
}

/// Every 200 answer of `POST /api/recipes/draft`: `kind` is `draft` or `choose`.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum DraftAnswer {
    Draft(DraftResponse),
    Choose(ChooseResponse),
}

impl DraftAnswer {
    /// The draft, when this answer is one.
    pub fn into_draft(self) -> Option<DraftResponse> {
        match self {
            DraftAnswer::Draft(d) => Some(d),
            DraftAnswer::Choose(_) => None,
        }
    }
}

/// `Some(n)` for a whole number given as a JSON number or a string of digits.
pub(crate) fn json_int(v: &serde_json::Value) -> Option<i64> {
    match v {
        serde_json::Value::Number(n) => n.as_i64().or_else(|| n.as_f64().filter(|f| f.fract() == 0.0 && f.abs() < 1e12).map(|f| f as i64)),
        serde_json::Value::String(s) => {
            let t = s.trim();
            (!t.is_empty() && t.len() < 12 && t.bytes().all(|b| b.is_ascii_digit())).then(|| t.parse().ok()).flatten()
        }
        _ => None,
    }
}

/// At most `n` characters of `s` (on a char boundary), with `…` when cut.
pub(crate) fn cap_chars(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_string();
    }
    let mut t: String = s.chars().take(n.saturating_sub(1)).collect();
    t.push('…');
    t
}

/// Collapse every run of whitespace to one space and trim.
pub(crate) fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}
