//! `POST /api/recipes/draft` and `recipes_draft`: orchestration of the draft sources (web
//! pages, video links, pasted text, pictures, variations of a saved recipe), the choices when the material holds several
//! recipes, the checks every draft must pass (the same as a create), and the preview. See
//! docs/DRAFTS.md.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use url::Url;

use super::{validate_tag_name, write, AppService};
use crate::draft::ai::{self, Answer, ListedRecipe, Material, Mode};
use crate::draft::fetch::{self, FetchSettings};
use crate::draft::video::{self, Video, VideoRef};
use crate::draft::{
    convert, html, jsonld, ChooseResponse, Draft, DraftAnswer, DraftChoice, DraftPick, DraftRequest, DraftResponse, ExistingRecipe,
};
use crate::db;
use crate::error::{AppError, AppResult};
use crate::features::Feature;
use crate::models::PreviewRequest;

/// Most tags or categories a draft keeps.
const MAX_TAGS: usize = 10;
/// How long a read video stays in memory (so a `pick` after a `choose` does not run yt-dlp again).
const VIDEO_CACHE_TTL: Duration = Duration::from_secs(600);
/// Most videos kept in memory.
const VIDEO_CACHE_MAX: usize = 32;
/// Most links of a video description fetched to look for recipe pages.
const MAX_LINKED_PAGES: usize = 5;
/// Longest `pick.title`.
const PICK_TITLE_MAX: usize = 200;
/// The warning on every AI draft made from a video.
const VIDEO_WARNING: &str = "Drafted from a video's spoken words and description; check the amounts.";

/// The title note of an AI draft of video `r` (docs/DRAFTS.md): when the draft's title is not
/// the video's own (ignoring case and punctuation), the model named the dish itself, so the
/// owner can compare the two. None for a video without a title, and for TikTok, Instagram and
/// Facebook, whose "title" is the caption's first line.
fn title_note(r: &VideoRef, video_title: &str, draft_title: &str) -> Option<String> {
    let video_title = crate::draft::one_line(video_title);
    (r.has_own_title() && !video_title.is_empty() && title_key(draft_title) != title_key(&video_title))
        .then(|| format!("The model wrote this title. The video is titled “{video_title}”."))
}

/// The first warning of an AI draft from a video that holds only part of a recipe ([`is_fragment`]).
const FRAGMENT_WARNING: &str = "The video gives only part of a recipe (few ingredients or no amounts); treat this draft as a starting point.";
/// Fewer different ingredients than this make a draft a fragment.
const FRAGMENT_MIN_INGREDIENTS: usize = 3;

/// Does the draft's body, read as Cooklang, have fewer than [`FRAGMENT_MIN_INGREDIENTS`]
/// different ingredients (by name, ignoring case), or no ingredient with an amount?
fn is_fragment(body: &str) -> bool {
    let ingredients = crate::cooklang::parse(body).ingredients();
    let mut names: Vec<String> = ingredients.iter().map(|i| i.name.trim().to_lowercase()).filter(|n| !n.is_empty()).collect();
    names.sort();
    names.dedup();
    let amounts = ingredients.iter().any(|i| i.quantity.as_deref().is_some_and(|q| !q.trim().is_empty()));
    names.len() < FRAGMENT_MIN_INGREDIENTS || !amounts
}

/// Most links named when no recipe is found in a video.
const ELSEWHERE_MAX_LINKS: usize = 2;

/// The sentence added to "no recognisable recipe was found" for a video (docs/DRAFTS.md):
/// the links that gave no draft (`missed`, then the link hubs of the caption,
/// `other`), at most [`ELSEWHERE_MAX_LINKS`], shown without query strings; else, when the
/// caption says so, that the recipe is elsewhere. Only http(s) links that pass
/// [`fetch::check_url`] are named.
fn elsewhere_note(missed: &[Url], other: &[String], caption: &[&str]) -> Option<String> {
    let mut shown: Vec<String> = vec![];
    let candidates = missed.iter().map(|u| u.as_str()).chain(other.iter().map(String::as_str));
    for raw in candidates {
        let Ok(u) = fetch::check_url(raw) else { continue };
        let s = fetch::loggable(&u);
        if !shown.contains(&s) {
            shown.push(s);
        }
        if shown.len() == ELSEWHERE_MAX_LINKS {
            break;
        }
    }
    match shown.as_slice() {
        [one] => Some(format!("The caption links to {one}; the recipe may be on that page: add it by its address.")),
        [a, b, ..] => Some(format!("The caption links to {a} and {b}; the recipe may be on one of those pages: add it by its address.")),
        [] if video::says_recipe_elsewhere(caption) => {
            Some("The caption says the recipe is elsewhere (in the creator's profile, in the comments, or sent on request), where this server cannot read it.".to_string())
        }
        [] => None,
    }
}

/// What becomes of a link from a video's description once the server tried to read it
/// ([`link_fate`]).
#[derive(Debug, PartialEq, Eq)]
enum LinkFate {
    /// The page was read: its recipe data is looked for.
    Read,
    /// No recipe page, but named when no recipe is found.
    Named,
    /// Neither read as a recipe page nor ever named.
    Dropped,
}

/// The fate of a link: `reached` is the address finally asked (after redirects; `None` when
/// the link itself was refused), `error` why the page was not read. Never named: an address
/// the server does not fetch (so nothing private is named either), and one that ends on a
/// video or social site, a shop or a shortener (also one that serves a page itself, and one
/// whose destination did not load). A link hub is named, never read as a recipe page.
fn link_fate(reached: Option<&Url>, error: Option<&AppError>) -> LinkFate {
    let Some(url) = reached else { return LinkFate::Dropped };
    if matches!(error, Some(AppError::UrlNotAllowed(_))) {
        return LinkFate::Dropped;
    }
    match url.host_str().and_then(video::skipped_host) {
        Some(video::SkippedHost::Hub) => LinkFate::Named,
        Some(_) => LinkFate::Dropped,
        None if error.is_some() => LinkFate::Named,
        None => LinkFate::Read,
    }
}

/// The links fetched to look for recipe pages, at most [`MAX_LINKED_PAGES`], each with its
/// place in `links`: shortener and affiliate links come after all others, since most of them
/// lead to shops and would use up the pages before the recipe's own link is reached.
fn links_to_fetch(links: &[String]) -> Vec<(usize, &String)> {
    let shortener = |l: &str| Url::parse(l).ok().is_some_and(|u| u.host_str().and_then(video::skipped_host).is_some());
    let (short, direct): (Vec<_>, Vec<_>) = links.iter().enumerate().partition(|(_, l)| shortener(l));
    direct.into_iter().chain(short).take(MAX_LINKED_PAGES).collect()
}

/// Who a video credits: its channel (one line, capped), for a draft without an author.
fn channel_of(v: &Video) -> Option<String> {
    v.channel.as_deref().map(crate::draft::one_line).filter(|c| !c.is_empty()).map(|c| crate::draft::cap_chars(&c, crate::draft::AUTHOR_MAX))
}

/// The first warning of a draft taken from a recipe page a video links to.
fn linked_page_note(page: &Url) -> String {
    format!("Taken from the recipe page linked in the video description: {page}.")
}

/// What a draft of a page gets from the video that links to it: its first warning
/// ([`linked_page_note`]) and the author when the page names none ([`channel_of`]).
type VideoCredit = (String, Option<String>);

/// `s` with its first character in uppercase when it is a lowercase letter (a video draft's
/// title, docs/DRAFTS.md); the rest is untouched.
fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_lowercase() => c.to_uppercase().chain(chars).collect(),
        _ => s.to_string(),
    }
}

/// Longest title of a variation (as for every AI draft, see `ai::interpret`).
const VARIATION_TITLE_MAX: usize = 200;

/// How long YouTube videos are not read after YouTube refused the server ([`video::YOUTUBE_REFUSAL`]).
const YOUTUBE_PAUSE: Duration = Duration::from_secs(15 * 60);

/// Videos read recently, by canonical address (oldest first; at most [`VIDEO_CACHE_MAX`]), the
/// limit of yt-dlp runs at the same time (`DRAFT_VIDEO_MAX_CONCURRENT`), and the pause of YouTube
/// after a refusal (in memory only).
pub(crate) struct VideoCache {
    entries: Mutex<VecDeque<(String, Instant, Arc<Video>)>>,
    /// The recipe pages offered as choices for a video, by its canonical address (as long as
    /// the video is in `entries`): a pick of one of them is credited like a single linked page.
    offered: Mutex<Vec<(String, Vec<Url>)>>,
    runs: tokio::sync::Semaphore,
    /// Until when YouTube videos are answered with [`video::YOUTUBE_REFUSAL`] without running yt-dlp.
    youtube_paused_until: Mutex<Option<Instant>>,
}

impl Default for VideoCache {
    fn default() -> Self {
        Self::new(crate::config::DraftConfig::default().video_max_concurrent)
    }
}

impl VideoCache {
    pub(crate) fn new(max_runs: usize) -> Self {
        Self { entries: Mutex::default(), offered: Mutex::default(), runs: tokio::sync::Semaphore::new(max_runs.max(1)), youtube_paused_until: Mutex::default() }
    }

    /// Start the pause of YouTube at `now`, for [`YOUTUBE_PAUSE`]; true when it started now
    /// (a pause that is still running is neither extended nor started again).
    fn pause_youtube_at(&self, now: Instant) -> bool {
        let mut until = self.youtube_paused_until.lock().unwrap_or_else(|p| p.into_inner());
        if until.is_some_and(|u| now < u) {
            return false;
        }
        *until = Some(now + YOUTUBE_PAUSE);
        true
    }

    /// Is YouTube paused at `now`?
    fn youtube_paused_at(&self, now: Instant) -> bool {
        self.youtube_paused_until.lock().unwrap_or_else(|p| p.into_inner()).is_some_and(|until| now < until)
    }

    fn get(&self, id: &str) -> Option<Arc<Video>> {
        let mut e = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        e.retain(|(_, at, _)| at.elapsed() < VIDEO_CACHE_TTL);
        e.iter().find(|(k, _, _)| k == id).map(|(_, _, v)| v.clone())
    }

    /// Remember the recipe pages offered as the choices for video `id`.
    fn offer(&self, id: &str, pages: Vec<Url>) {
        let mut o = self.offered.lock().unwrap_or_else(|p| p.into_inner());
        o.retain(|(k, _)| k != id);
        o.push((id.to_string(), pages));
    }

    /// The video `id` when it is still in the cache and `page` was offered as one of its choices.
    fn offered(&self, id: &str, page: &Url) -> Option<Arc<Video>> {
        let v = self.get(id)?;
        let o = self.offered.lock().unwrap_or_else(|p| p.into_inner());
        o.iter().any(|(k, pages)| k == id && pages.contains(page)).then_some(v)
    }

    fn put(&self, id: &str, v: Arc<Video>) {
        let mut e = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        e.retain(|(k, at, _)| k != id && at.elapsed() < VIDEO_CACHE_TTL);
        while e.len() >= VIDEO_CACHE_MAX {
            e.pop_front();
        }
        e.push_back((id.to_string(), Instant::now(), v));
        self.offered.lock().unwrap_or_else(|p| p.into_inner()).retain(|(k, _)| e.iter().any(|(c, _, _)| c == k));
    }
}

/// The warning when the material text had to be cut (the transcript, or the head itself when
/// there is no transcript).
const CUT_WARNING: &str = "The video's text was too long; only its first part was read.";

/// Whose picture [`AppService::attach_picture`] fetches (the warnings differ).
#[derive(Clone, Copy)]
enum PictureOf {
    Page,
    Video,
}

/// The part of the video a pick names: `(start, end)` with an end only when it is after the
/// start; an end alone is `(0, end)`; nothing (or an end of 0 alone) is no span.
fn pick_span(p: &DraftPick) -> Option<(u32, Option<u32>)> {
    match (p.start_secs, p.end_secs) {
        (Some(s), e) => Some((s, e.filter(|e| *e > s))),
        (None, Some(e)) if e > 0 => Some((0, Some(e))),
        _ => None,
    }
}

/// "0:45 to 6:10" / "from 6:10".
fn span_hint((start, end): (u32, Option<u32>)) -> String {
    match end {
        Some(e) => format!("{} to {}", video::format_secs(start), video::format_secs(e)),
        None => format!("from {}", video::format_secs(start)),
    }
}

/// What the request lets the server answer.
struct Ask<'a> {
    /// A `choose` answer is allowed (`choices: true`, no `pick`, no `combine`).
    choices: bool,
    /// Draft only the recipe with this title.
    pick: Option<&'a str>,
    combine: bool,
}

impl Ask<'_> {
    fn mode(&self) -> Mode<'_> {
        match (self.combine, self.pick) {
            (true, _) => Mode::Combine,
            (false, Some(t)) => Mode::Only(t),
            (false, None) => Mode::AllowList,
        }
    }
}

/// What the model gave, after the checks.
enum AiOutcome {
    Draft(Draft, Vec<String>),
    Listed(Vec<ListedRecipe>, Vec<String>),
}

/// A page linked from a video whose structured data converts into a draft.
struct Linked {
    url: Url,
    ld: jsonld::LdRecipe,
    conv: convert::Converted,
}

/// The pick's title, checked (one line, 1 to 200 characters); `pick.url` must pass the URL rules.
fn check_pick(p: &DraftPick) -> AppResult<String> {
    let t = crate::draft::one_line(&p.title);
    if t.is_empty() {
        return Err(AppError::BadRequest("`pick.title` must not be empty".into()));
    }
    if t.chars().count() > PICK_TITLE_MAX {
        return Err(AppError::BadRequest(format!("`pick.title` is longer than {PICK_TITLE_MAX} characters")));
    }
    if let Some(u) = &p.url {
        fetch::check_url(u).map_err(|e| match e {
            AppError::BadRequest(m) => AppError::BadRequest(format!("`pick.url`: {m}")),
            e => e,
        })?;
    }
    Ok(t)
}

/// `url` of a text or picture draft: the optional link to the original recipe (the URL
/// rules of `source: "url"`, never fetched); empty means none.
fn original_link(raw: Option<&str>) -> AppResult<Option<String>> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else { return Ok(None) };
    let u = fetch::check_url(raw).map_err(|e| match e {
        AppError::BadRequest(m) => AppError::BadRequest(format!("`url` (the link to the original): {m}")),
        AppError::UrlNotAllowed(m) => AppError::UrlNotAllowed(format!("`url` (the link to the original): {m}")),
        e => e,
    })?;
    Ok(Some(u.to_string()))
}

/// A title compared loosely: lowercase letters and digits, words separated by one space.
fn title_key(s: &str) -> String {
    s.chars().map(|c| if c.is_alphanumeric() { c.to_lowercase().next().unwrap_or(c) } else { ' ' }).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A source address compared loosely: host lowercase, no fragment, no `t` (video time)
/// parameter, no trailing slash. Every address of one video ([`video::video_ref`]) is its
/// canonical address first, so `youtu.be/<id>` and `/watch?v=<id>` are the same source.
fn source_key(s: &str) -> Option<String> {
    let mut u = Url::parse(s.trim()).ok()?;
    if let Some(c) = video::video_ref(&u).and_then(|r| Url::parse(&r.canonical_url()).ok()) {
        u = c;
    }
    u.set_fragment(None);
    let pairs: Vec<(String, String)> = u.query_pairs().filter(|(k, _)| k != "t").map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
    if pairs.is_empty() {
        u.set_query(None);
    } else {
        u.query_pairs_mut().clear().extend_pairs(pairs);
    }
    let host = u.host_str()?.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host).to_string();
    Some(format!("{host}{}{}", u.path().trim_end_matches('/'), u.query().map(|q| format!("?{q}")).unwrap_or_default()))
}

/// Is the saved recipe (`saved_title`, `saved_source`) probably this choice? Same title
/// (ignoring case, punctuation and surrounding whitespace), or the same source address and a
/// title that contains the other.
fn same_recipe(title: &str, source: Option<&str>, saved_title: &str, saved_source: Option<&str>) -> bool {
    let (a, b) = (title_key(title), title_key(saved_title));
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a == b {
        return true;
    }
    match (source.and_then(source_key), saved_source.and_then(source_key)) {
        (Some(x), Some(y)) if x == y => a.contains(&b) || b.contains(&a),
        _ => false,
    }
}

/// The model's list as choices: times and a hint for a video, nothing else otherwise.
fn listed_choices(list: Vec<ListedRecipe>, is_video: bool) -> Vec<DraftChoice> {
    list.into_iter()
        .map(|r| {
            let (start, end) = if is_video { (r.start_secs, r.end_secs) } else { (None, None) };
            let hint = match (start, end) {
                (Some(s), Some(e)) => Some(format!("{} to {}", video::format_secs(s), video::format_secs(e))),
                (Some(s), None) => Some(format!("from {}", video::format_secs(s))),
                (None, Some(e)) => Some(format!("until {}", video::format_secs(e))),
                (None, None) => None,
            };
            DraftChoice { title: r.title, hint, start_secs: start, end_secs: end, url: None, existing: None }
        })
        .collect()
}

impl AppService {
    /// The `drafts` object of `GET /api/me`: which draft sources this server offers, and the limits.
    pub fn draft_features(&self) -> Value {
        let d = &self.cfg.drafts;
        // `url` stays true with AI off: a page that carries recipe data needs no model
        let ai = self.cfg.feature(Feature::Drafts).is_available();
        json!({
            "url": true,
            "text": ai,
            "image": self.cfg.ai.on(Feature::Drafts) && self.cfg.vision_configured() && self.llm.vision_model.is_some(),
            "video": video::settings(d).is_some() && ai,
            "max_images": d.max_images,
            "max_image_bytes": d.max_image_bytes,
            "max_text_chars": d.max_text_chars,
        })
    }

    /// `drafts.video_ytdlp` when video links are available (the program is set and AI drafts
    /// are on: `video` of [`Self::draft_features`]), else `None`. The scheduled yt-dlp check
    /// runs only while this is set.
    pub fn video_links_program(&self) -> Option<std::path::PathBuf> {
        let s = video::settings(&self.cfg.drafts)?;
        self.cfg.feature(Feature::Drafts).is_available().then_some(s.ytdlp)
    }

    /// Make a recipe draft from a web page, a video link, pasted text or pictures, or the
    /// list of recipes the material holds (`choices`). Nothing is saved.
    pub async fn draft_recipe(&self, req: DraftRequest) -> AppResult<DraftAnswer> {
        self.draft_recipe_with(req, FetchSettings::from_config(&self.cfg.drafts)).await
    }

    /// [`Self::draft_recipe`] with explicit fetch settings (tests pin the allowed addresses).
    #[doc(hidden)]
    pub async fn draft_recipe_with(&self, mut req: DraftRequest, fetch: FetchSettings) -> AppResult<DraftAnswer> {
        if req.source.trim() == "variation" {
            return self.variation_source(req).await;
        }
        if req.source.trim() == "dish" {
            return self.dish_source(req).await;
        }
        if req.dish.is_some() {
            return Err(AppError::BadRequest("`dish` is only for source=dish".into()));
        }
        // the variation fields mean nothing to the other sources: a request that sends them is a
        // mistake, not material
        for (name, set) in [
            ("recipe", req.recipe.is_some()),
            ("instruction", req.instruction.is_some()),
            ("context", req.context.is_some()),
            ("copy_image", req.copy_image),
        ] {
            if set {
                return Err(AppError::BadRequest(format!("`{name}` is only for source=variation")));
            }
        }
        if req.combine && req.pick.is_some() {
            return Err(AppError::BadRequest("`combine` and `pick` cannot be used together".into()));
        }
        let pick_title = req.pick.as_ref().map(check_pick).transpose()?;
        let ask = Ask { choices: req.choices && req.pick.is_none() && !req.combine, pick: pick_title.as_deref(), combine: req.combine };
        let limits = self.cfg.drafts.clone();
        // a linked recipe page: drafted like `source: "url"` for that page; the request's own
        // material is not read
        if let Some(u) = req.pick.as_ref().and_then(|p| p.url.as_deref()) {
            let page = fetch::check_url(u)?;
            if video::video_ref(&page).is_some() {
                return self.url_source(u, None, None, &ask, &fetch).await;
            }
            // one of the pages offered for the request's video (still in the cache): credited
            // like a single linked page; any other address is drafted as a page of its own
            let credit = (req.source.trim() == "url")
                .then(|| req.url.as_deref().and_then(|v| Url::parse(v.trim()).ok()))
                .flatten()
                .and_then(|v| video::video_ref(&v))
                .and_then(|r| self.video_cache.offered(&r.canonical_url(), &page))
                .map(|v| (linked_page_note(&page), channel_of(&v)));
            return self.page_source(u, &ask, &fetch, credit).await;
        }
        match req.source.trim() {
            "url" => {
                let span = req.pick.as_ref().and_then(pick_span);
                let t = req.pick.as_ref().and_then(|p| p.start_secs);
                self.url_source(req.url.as_deref().unwrap_or(""), span, t, &ask, &fetch).await
            }
            "text" => {
                let text = req.text.as_deref().unwrap_or("");
                if text.trim().is_empty() {
                    return Err(AppError::BadRequest("source=text needs `text` (the pasted recipe)".into()));
                }
                let n = text.chars().count();
                if n > limits.max_text_chars {
                    return Err(AppError::PayloadTooLarge(format!("the text has {n} characters; at most {} are accepted (DRAFT_MAX_TEXT_CHARS)", limits.max_text_chars)));
                }
                if text.contains('\0') {
                    return Err(AppError::BadRequest("the text contains a NUL character".into()));
                }
                if !self.feature_ready(Feature::Drafts)? {
                    return Err(AppError::Unavailable("no AI model is configured (LLM_MODEL), so text cannot be turned into a recipe".into()));
                }
                let link = original_link(req.url.as_deref())?;
                tracing::info!(chars = n, link = link.is_some(), "draft: from pasted text");
                let model = self.llm.model.clone();
                match self.ai_answer(&Material::Text(text), &ask, &model, link.as_deref(), "text").await? {
                    AiOutcome::Draft(draft, mut warnings) => {
                        let missing = ai::quantities_not_in(&draft.body, text);
                        if !missing.is_empty() {
                            warnings.push(format!("These quantities do not appear in the pasted text; check them: {}.", missing.join(", ")));
                        }
                        self.respond(draft, "ai", Some(model), warnings).await
                    }
                    AiOutcome::Listed(list, warnings) => self.choose("ai", Some(model), listed_choices(list, false), warnings, None).await,
                }
            }
            "image" => {
                // base64 decoding and sniffing of up to DRAFT_MAX_IMAGES pictures: on the blocking
                // pool under a picture permit, as `POST /api/images` does
                let raw = std::mem::take(&mut req.images);
                let (max_images, max_image_bytes) = (limits.max_images, limits.max_image_bytes);
                let images = crate::blocking::run(&crate::blocking::PICTURE, move || ai::check_images(&raw, max_images, max_image_bytes)).await??;
                let link = original_link(req.url.as_deref())?;
                // picture drafts need the switch and a vision model, not the text model
                if !self.cfg.ai.on(Feature::Drafts) {
                    return Err(self.cfg.feature_off(Feature::Drafts));
                }
                let model = match (&self.llm.vision_model, self.cfg.vision_configured()) {
                    (Some(m), true) => m.clone(),
                    _ => return Err(AppError::Unavailable("picture drafts need a vision model (LLM_VISION_MODEL), which is not configured".into())),
                };
                if self.cfg.ai.drafts_withheld {
                    return Err(self.cfg.drafts_withheld());
                }
                let sizes: Vec<usize> = images.iter().map(|i| i.bytes.len()).collect();
                let types: Vec<&str> = images.iter().map(|i| i.media_type).collect();
                tracing::info!(images = images.len(), bytes = ?sizes, types = ?types, "draft: from pictures");
                let outcome = self.ai_answer(&Material::Images(&images), &ask, &model, link.as_deref(), "picture").await?;
                match outcome {
                    AiOutcome::Draft(mut draft, mut warnings) => {
                        // a draft (also of a `pick` or `combine`, which send the pictures again):
                        // the photographed pages stay with the recipe as its original pictures
                        self.keep_source_pictures(&mut draft, &mut warnings, images).await;
                        self.respond(draft, "ai", Some(model), warnings).await
                    }
                    AiOutcome::Listed(list, warnings) => self.choose("ai", Some(model), listed_choices(list, false), warnings, None).await,
                }
            }
            "" => Err(AppError::BadRequest("`source` is required: url, text, image, variation or dish".into())),
            _ => Err(AppError::BadRequest("unknown `source`; use url, text, image, variation or dish".into())),
        }
    }

    /// `source: "variation"`: the saved recipe `recipe`, rewritten by the model as
    /// `instruction` asks (following `context`, an earlier Ask answer, when given). The answer
    /// is a draft of a new recipe: the original is never changed. The draft keeps the
    /// original's tags and categories, takes none of its source or author, and names it in
    /// `adapted_from`. Its main picture stays unset unless `copy_image` is set, in which case
    /// the draft references the original's main picture (the same repository path). Needs the
    /// Drafts and the Ask feature.
    async fn variation_source(&self, req: DraftRequest) -> AppResult<DraftAnswer> {
        // everything about the request is checked before the database or the model is asked
        for (name, set) in [
            ("url", req.url.is_some()),
            ("text", req.text.is_some()),
            ("images", !req.images.is_empty()),
            ("choices", req.choices),
            ("pick", req.pick.is_some()),
            ("combine", req.combine),
            ("dish", req.dish.is_some()),
        ] {
            if set {
                return Err(AppError::BadRequest(format!("`{name}` cannot be used with source=variation")));
            }
        }
        let reference = req.recipe.as_deref().map(str::trim).filter(|r| !r.is_empty());
        let Some(reference) = reference else {
            return Err(AppError::BadRequest("source=variation needs `recipe`: the id, slug or path of the recipe to adapt".into()));
        };
        let instruction = req.instruction.as_deref().map(str::trim).unwrap_or("");
        if instruction.is_empty() {
            return Err(AppError::BadRequest("source=variation needs `instruction`: what to change in the recipe".into()));
        }
        let max = self.llm.limits.max_question_chars;
        let n = instruction.chars().count();
        if n > max {
            return Err(AppError::BadRequest(format!("the instruction is too long ({n} characters; the limit is {max}, LLM_MAX_QUESTION_CHARS)")));
        }
        let context = req.context.as_deref().map(str::trim).filter(|c| !c.is_empty());
        if let Some(c) = context {
            let n = c.chars().count();
            if n > crate::draft::VARIATION_CONTEXT_MAX {
                return Err(AppError::BadRequest(format!("`context` is too long ({n} characters; the limit is {})", crate::draft::VARIATION_CONTEXT_MAX)));
            }
        }
        if instruction.contains('\0') || context.is_some_and(|c| c.contains('\0')) {
            return Err(AppError::BadRequest("the instruction or the context contains a NUL character".into()));
        }
        // a variation is a draft (the Drafts feature) made from a question about a recipe (Ask).
        // A visitor who may not use the AI is turned away last: that is the answer only when
        // nothing is switched off or missing
        let withheld = self.cfg.feature(Feature::Drafts) == crate::features::Availability::Withheld;
        if !withheld {
            self.require_feature(Feature::Drafts)?;
        }
        self.require_feature(Feature::Ask)?;
        if withheld {
            return Err(self.cfg.drafts_withheld());
        }
        let path = db::resolve(&self.pool, reference).await?;
        let stored = db::get_stored(&self.pool, &path).await?;
        let mut parsed = crate::cooklang::parse(&stored.source_text);
        parsed.finalize();
        let original = parsed.derive(&stored.path);
        let title = original.title.clone().filter(|t| !t.trim().is_empty()).unwrap_or_else(|| stored.title.clone());
        let text = ai::variation_text(&stored.source_text);
        // the user's words are never logged, only their size
        tracing::info!(path = %stored.path, chars = n, context = context.is_some(), copy_image = req.copy_image, "draft: a variation of a saved recipe");
        let material = Material::Variation { title: &title, recipe: &text, instruction, context };
        let ask = Ask { choices: false, pick: None, combine: true };
        let model = self.llm.model.clone();
        let labels = self.existing_labels().await.unwrap_or_default();
        let AiOutcome::Draft(mut draft, model_warnings) = self.ai_answer_with(&material, &ask, &model, None, "variation", &labels).await? else {
            return Err(AppError::BadGateway("the model answered with a list of recipes when asked for one".into()));
        };
        // not the model's to choose: where the recipe comes from, and its labels.
        // the picture too, unless the request asks to keep the original's main picture
        draft.source = None;
        draft.author = None;
        draft.image = None;
        draft.image_generated = false;
        // the original's photographed pages are not the variation's
        draft.source_images = vec![];
        let mut no_picture = false;
        if req.copy_image {
            let pics = crate::images::pictures_of_text(&stored.source_text);
            if let Some(path) = pics.main {
                draft.image = Some(path);
                draft.image_generated = pics.main_generated;
            } else {
                no_picture = true;
            }
        }
        draft.tags = original.tags.clone();
        draft.categories = original.categories.clone();
        draft.adapted_from = Some(stored.id);
        // a title like the original's would draw the duplicate warning; say it is a variation
        let t = crate::draft::one_line(&draft.title);
        draft.title = if t.is_empty() || title_key(&t) == title_key(&title) {
            crate::draft::cap_chars(&format!("{} (variation)", crate::draft::one_line(&title)), VARIATION_TITLE_MAX)
        } else {
            crate::draft::cap_chars(&t, VARIATION_TITLE_MAX)
        };
        let (mut draft, more) = self
            .check_draft(draft)
            .map_err(|_| AppError::BadGateway("the variation could not be turned into a valid recipe; try again, or word the change differently".into()))?;
        labels.ai(&mut draft);
        let mut warnings = vec![format!("Adapted by AI from \"{}\"; check the amounts and that the change does what you asked.", crate::draft::one_line(&title))];
        if !model_warnings.iter().any(|w| w.starts_with("Changed: ")) {
            warnings.push("The model did not list what it changed; compare the steps with the original.".to_string());
        }
        warnings.extend(model_warnings);
        warnings.extend(more);
        let asked = format!("{text}\n{instruction}\n{}", context.unwrap_or(""));
        let new_amounts = ai::quantities_not_in(&draft.body, &asked);
        if !new_amounts.is_empty() {
            warnings.push(format!("These amounts are not in the original recipe or in your request; check them: {}.", new_amounts.join(", ")));
        }
        if no_picture {
            warnings.push("The original has no picture to copy.".to_string());
        }
        self.respond(draft, "ai", Some(model), warnings).await
    }

    /// `source: "dish"`: a dish that is not in the collection, as a meal plan suggestion named
    /// it (docs/MEAL_PLAN.md 14.6): the model writes a new recipe for it from its name, its
    /// description, the servings and the household's wishes. The draft has the dish's name as its
    /// title, the servings when they were given, no source, author or picture, and suggested
    /// labels from the existing ones only. Needs the Drafts feature.
    async fn dish_source(&self, req: DraftRequest) -> AppResult<DraftAnswer> {
        // everything about the request is checked before the model is asked
        for (name, set) in [
            ("url", req.url.is_some()),
            ("text", req.text.is_some()),
            ("images", !req.images.is_empty()),
            ("choices", req.choices),
            ("pick", req.pick.is_some()),
            ("combine", req.combine),
            ("recipe", req.recipe.is_some()),
            ("instruction", req.instruction.is_some()),
            ("context", req.context.is_some()),
            ("copy_image", req.copy_image),
        ] {
            if set {
                return Err(AppError::BadRequest(format!("`{name}` cannot be used with source=dish")));
            }
        }
        let Some(dish) = req.dish.as_ref() else {
            return Err(AppError::BadRequest("source=dish needs `dish`: {title, description, servings, wishes}".into()));
        };
        let title = crate::draft::one_line(&dish.title);
        let n = title.chars().count();
        if n == 0 {
            return Err(AppError::BadRequest("source=dish needs `dish.title`: the name of the dish".into()));
        }
        if n > crate::draft::DISH_TITLE_MAX {
            return Err(AppError::BadRequest(format!("`dish.title` is too long ({n} characters; the limit is {})", crate::draft::DISH_TITLE_MAX)));
        }
        let description = dish.description.as_deref().map(crate::draft::one_line).filter(|d| !d.is_empty());
        if let Some(d) = &description {
            let n = d.chars().count();
            if n > crate::draft::DISH_DESCRIPTION_MAX {
                return Err(AppError::BadRequest(format!("`dish.description` is too long ({n} characters; the limit is {})", crate::draft::DISH_DESCRIPTION_MAX)));
            }
        }
        let wishes = dish.wishes.as_deref().map(str::trim).filter(|w| !w.is_empty());
        if let Some(w) = wishes {
            let n = w.chars().count();
            if n > crate::draft::DISH_WISHES_MAX {
                return Err(AppError::BadRequest(format!("`dish.wishes` is too long ({n} characters; the limit is {})", crate::draft::DISH_WISHES_MAX)));
            }
        }
        if let Some(s) = dish.servings {
            if !(1..=crate::draft::DISH_SERVINGS_MAX).contains(&s) {
                return Err(AppError::BadRequest(format!("`dish.servings` must be a whole number from 1 to {}", crate::draft::DISH_SERVINGS_MAX)));
            }
        }
        if [dish.title.as_str(), dish.description.as_deref().unwrap_or(""), dish.wishes.as_deref().unwrap_or("")].iter().any(|t| t.contains('\0')) {
            return Err(AppError::BadRequest("the dish contains a NUL character".into()));
        }
        if !self.feature_ready(Feature::Drafts)? {
            return Err(AppError::Unavailable("no AI model is configured (LLM_MODEL), so no recipe can be written for the dish".into()));
        }
        // the person's words are never logged, only their size
        tracing::info!(chars = n, description = description.is_some(), wishes = wishes.is_some(), servings = dish.servings.is_some(), "draft: a dish that is not in the collection");
        let material = Material::Dish { title: &title, description: description.as_deref(), servings: dish.servings, wishes };
        let ask = Ask { choices: false, pick: None, combine: true };
        let model = self.llm.model.clone();
        let labels = self.existing_labels().await.unwrap_or_default();
        let AiOutcome::Draft(mut draft, model_warnings) = self.ai_answer_with(&material, &ask, &model, None, "dish", &labels).await? else {
            return Err(AppError::BadGateway("the model answered with a list of recipes when asked for one".into()));
        };
        // not the model's to choose: the name the person kept, where the recipe comes from, its
        // picture and its labels (only suggestions of existing ones)
        draft.title = title.clone();
        draft.source = None;
        draft.author = None;
        draft.image = None;
        draft.image_generated = false;
        draft.source_images = vec![];
        draft.adapted_from = None;
        draft.tags = vec![];
        draft.categories = vec![];
        if let Some(s) = dish.servings {
            draft.servings = i32::try_from(s).ok();
            draft.servings_text = None;
        }
        let (mut draft, more) = self
            .check_draft(draft)
            .map_err(|_| AppError::BadGateway("the recipe for the dish could not be turned into a valid recipe; try again".into()))?;
        labels.ai(&mut draft);
        let mut warnings = vec![format!(
            "Written by AI from the name of a dish, \"{title}\"; it does not come from a cookbook or a web page. Check the amounts, times and steps before you save."
        )];
        warnings.extend(model_warnings);
        warnings.extend(more);
        self.respond(draft, "ai", Some(model), warnings).await
    }

    /// `source: "url"`: a video address ([`video::video_ref`]) goes to [`Self::video_source`], anything else is a web page.
    async fn url_source(&self, raw: &str, span: Option<(u32, Option<u32>)>, t: Option<u32>, ask: &Ask<'_>, fetch: &FetchSettings) -> AppResult<DraftAnswer> {
        // syntax first, so a bad URL is a 400/422 before anything else
        let parsed = fetch::check_url(raw)?;
        if let Some(r) = video::video_ref(&parsed) {
            return self.video_source(&r, span, t, ask, fetch).await;
        }
        self.page_source(raw, ask, fetch, None).await
    }

    /// A web page: its schema.org Recipe without AI when it has one, else its text to the model.
    /// `credit`: for a page picked among those a video links to ([`VideoCredit`]).
    async fn page_source(&self, url: &str, ask: &Ask<'_>, fetch: &FetchSettings, credit: Option<VideoCredit>) -> AppResult<DraftAnswer> {
        let (note, author) = credit.unzip();
        let author = author.flatten();
        let limits = &self.cfg.drafts;
        let page = fetch::fetch_page(url, fetch).await?;
        let page_url = page.url.to_string();
        // reading the page is CPU work on untrusted text: on the bounded lane, off the async workers
        let page_html: Arc<str> = Arc::from(page.html);
        let ld = {
            let h = page_html.clone();
            crate::blocking::run(&crate::blocking::COMPUTE, move || jsonld::find_recipe(&h)).await?
        };
        let picture = ld.as_ref().and_then(|r| r.image.clone());
        // may the page's text go to the model when its recipe data is missing or unusable?
        let ai = self.cfg.feature(Feature::Drafts).is_available();
        if let Some(r) = ld
            && let Some(c) = convert::structured_draft(&r, &page_url)
        {
            let steps = r.instructions.iter().any(|i| matches!(i, jsonld::Instruction::Step(_)));
            if steps || !ai {
                if let Some(answer) = self.structured_answer(Linked { url: page.url.clone(), ld: r, conv: c }, fetch, note.clone(), author.clone()).await? {
                    return Ok(answer);
                }
                if !ai {
                    // switched off: 403 feature_off; not configured: as before the switches
                    self.feature_ready(Feature::Drafts)?;
                    return Err(AppError::NoRecipeFound(
                        "the page's recipe data could not be converted into a valid recipe, and no AI model is configured".into(),
                    ));
                }
            }
        }
        if !ai {
            self.feature_ready(Feature::Drafts)?;
            return Err(AppError::NoRecipeFound(
                "the page has no structured recipe data (schema.org Recipe), and no AI model is configured to read its text".into(),
            ));
        }
        let (mut text, title) = {
            let max = limits.max_text_chars;
            crate::blocking::run(&crate::blocking::COMPUTE, move || (html::html_to_text(&page_html, max), html::page_title(&page_html))).await?
        };
        if let Some(t) = title
            && !text.starts_with(&t)
        {
            text = format!("{t}\n{text}");
        }
        if text.chars().filter(|c| c.is_alphanumeric()).count() < 40 {
            return Err(AppError::NoRecipeFound("the page has no readable text that could hold a recipe".into()));
        }
        tracing::info!(url = %fetch::loggable(&page.url), chars = text.chars().count(), "draft: no structured data; asking the model");
        let model = self.llm.model.clone();
        match self.ai_answer(&Material::Page { url: &page_url, text: &text }, ask, &model, Some(&page_url), "page").await? {
            AiOutcome::Draft(mut draft, mut warnings) => {
                warnings.splice(0..0, note);
                if draft.author.is_none() {
                    draft.author = author;
                }
                self.attach_picture(&mut draft, &mut warnings, picture.as_deref(), &page.url, fetch, PictureOf::Page).await;
                let missing = ai::quantities_not_in(&draft.body, &text);
                if !missing.is_empty() {
                    warnings.push(format!("These quantities do not appear in the page's text; check them: {}.", missing.join(", ")));
                }
                self.respond(draft, "ai", Some(model), warnings).await
            }
            AiOutcome::Listed(list, warnings) => self.choose("ai", Some(model), listed_choices(list, false), warnings, Some(&page_url)).await,
        }
    }

    /// The draft of a page's structured recipe data (no AI), checked like a create; `None`
    /// when it does not pass the checks. `note` is put first in the warnings; `author` is the
    /// draft's author when the page names none (a video's channel, for a page linked from it).
    async fn structured_answer(&self, page: Linked, fetch: &FetchSettings, note: Option<String>, author: Option<String>) -> AppResult<Option<DraftAnswer>> {
        let Linked { url, ld, conv } = page;
        // the recipe card's notes never cost the import: should they make the draft fail a
        // check, the draft without them is checked instead
        let checked = match (self.check_draft(conv.draft.clone()), conv.body_without_notes) {
            (Err(_), Some(body)) => self.check_draft(Draft { body, ..conv.draft }),
            (r, _) => r,
        };
        match checked {
            Ok((mut draft, mut more)) => {
                // no AI: suggestions from the page's own labels and the title, existing labels only
                let labels = self.existing_labels().await.unwrap_or_default();
                labels.structured(&mut draft);
                if draft.author.is_none() {
                    draft.author = author;
                }
                let mut warnings: Vec<String> = note.into_iter().collect();
                warnings.extend(conv.warnings);
                warnings.append(&mut more);
                self.attach_picture(&mut draft, &mut warnings, ld.image.as_deref(), &url, fetch, PictureOf::Page).await;
                tracing::info!(url = %fetch::loggable(&url), "draft: converted structured recipe data");
                Ok(Some(self.respond(draft, "structured_data", None, warnings).await?))
            }
            Err(problems) => {
                tracing::warn!(url = %fetch::loggable(&url), problems = problems.len(), "draft: structured recipe data did not convert to a valid recipe");
                Ok(None)
            }
        }
    }

    /// A video link (docs/DRAFTS.md): read with yt-dlp (or from the
    /// cache), a single linked recipe page used instead when there is one, else the video's
    /// material text to the model. `span` = the picked recipe's place in the video ([`pick_span`]);
    /// `t` = the pick's `start_secs`, added to the draft's source address (YouTube only).
    async fn video_source(&self, r: &VideoRef, span: Option<(u32, Option<u32>)>, t: Option<u32>, ask: &Ask<'_>, fetch: &FetchSettings) -> AppResult<DraftAnswer> {
        let Some(vs) = video::settings(&self.cfg.drafts) else {
            return Err(AppError::Unavailable("video links are not enabled on this server".into()));
        };
        let canonical = r.canonical_url();
        let v = match self.video_cache.get(&canonical) {
            Some(v) => {
                tracing::info!(video = %r, "draft: video from the cache");
                v
            }
            None => {
                // YouTube refused the server a moment ago: another try now would only prolong it
                if r.is_youtube() && self.video_cache.youtube_paused_at(Instant::now()) {
                    tracing::info!(video = %r, "draft: YouTube is paused after refusing the server; yt-dlp not run");
                    return Err(AppError::FetchFailed(video::YOUTUBE_REFUSAL.to_string()));
                }
                // a yt-dlp run takes a slot; none free is 429 `busy` (with Retry-After), never a queue
                let _run = self.video_cache.runs.try_acquire().map_err(|_| {
                    tracing::info!(video = %r, "draft: every video reader is busy");
                    AppError::Busy("other videos are being read right now; try again in a moment".into())
                })?;
                let start = Instant::now();
                // the copy an administrator installed, else the configured one (src/ytdlp.rs);
                // held until the run ends, so an update meanwhile does not remove it
                let lease = self.ytdlp.lease(&vs.ytdlp).await;
                let run = video::VideoSettings { ytdlp: lease.path.clone(), ..vs.clone() };
                let fetched = video::fetch_video(r, &run).await;
                drop(lease);
                let v = match fetched {
                    Ok(v) => Arc::new(v),
                    // YouTube wants a sign-in to prove the server is not a bot: no YouTube video
                    // is read for a while, and no newer yt-dlp would help
                    Err(AppError::FetchFailed(m)) if m == video::YOUTUBE_REFUSAL => {
                        if self.video_cache.pause_youtube_at(Instant::now()) {
                            tracing::warn!(
                                video = %r,
                                minutes = YOUTUBE_PAUSE.as_secs() / 60,
                                "draft: YouTube asks the server to sign in (bot check); YouTube videos are not read for a while"
                            );
                        }
                        return Err(AppError::FetchFailed(m));
                    }
                    Err(AppError::FetchFailed(m)) if video::is_plain_failure(&m) => return Err(AppError::FetchFailed(m)),
                    // an old yt-dlp is the usual reason: say so when the last check found a
                    // newer release (recorded; nobody is asked now)
                    Err(AppError::FetchFailed(m)) => {
                        return Err(AppError::FetchFailed(match self.ytdlp.failure_hint(&vs.ytdlp) {
                            Some(hint) => format!("{}. {hint}", m.trim_end_matches(['.', ' '])),
                            None => m,
                        }));
                    }
                    Err(e) => return Err(e),
                };
                tracing::info!(
                    video = %r,
                    ms = start.elapsed().as_millis() as u64,
                    description_chars = v.description.chars().count(),
                    cues = v.transcript.len(),
                    chapters = v.chapters.len(),
                    links = v.links.len(),
                    "draft: video read"
                );
                self.video_cache.put(&canonical, v.clone());
                v
            }
        };
        // the channel is who the video credits (one line, capped), for a draft without an author
        let channel = channel_of(&v);
        // linked pages that gave no draft: named when the model finds no recipe either
        let mut missed: Vec<Url> = vec![];
        if ask.pick.is_none() && !ask.combine {
            let (linked, not_drafted) = self.linked_recipe_pages(&v.links, fetch).await;
            missed = not_drafted;
            if linked.len() == 1 && video::recipe_like_chapters(&v) < 2 {
                let page = linked.into_iter().next().expect("one page");
                let page_url = page.url.clone();
                let note = linked_page_note(&page.url);
                if let Some(answer) = self.structured_answer(page, fetch, Some(note), channel.clone()).await? {
                    return Ok(answer);
                }
                missed.insert(0, page_url);
            } else if linked.len() >= 2 && ask.choices {
                let linked: Vec<Linked> = linked.into_iter().take(ai::MAX_CHOICES).collect();
                self.video_cache.offer(&canonical, linked.iter().map(|l| l.url.clone()).collect());
                let choices = linked
                    .into_iter()
                    .map(|l| DraftChoice {
                        title: crate::draft::cap_chars(&crate::draft::one_line(l.ld.name.as_deref().unwrap_or("")), PICK_TITLE_MAX),
                        hint: l.url.host_str().map(str::to_string),
                        start_secs: None,
                        end_secs: None,
                        url: Some(l.url.to_string()),
                        existing: None,
                    })
                    .collect();
                return self.choose("links", None, choices, vec![], None).await;
            } else {
                // recipe pages that are not used (one beside a video of several recipes, or
                // several without `choices`): named first when the model finds no recipe
                missed.splice(0..0, linked.into_iter().map(|l| l.url));
            }
        }
        if !self.feature_ready(Feature::Drafts)? {
            return Err(AppError::Unavailable("no AI model is configured (LLM_MODEL), so a video cannot be turned into a recipe".into()));
        }
        let mut first: Vec<String> = vec![];
        // a picked span without any captions in it: the whole transcript rather than none
        let span = match span {
            Some(sp) if !v.transcript.is_empty() && !video::span_has_cues(&v, sp) => {
                first.push(format!("The picked part of the video ({}) has no captions; the whole transcript was read.", span_hint(sp)));
                None
            }
            sp => sp,
        };
        let (text, cut) = video::material_text(&v, span, vs.max_text_chars);
        if cut {
            first.push(CUT_WARNING.to_string());
        }
        // `&t=` is YouTube's way to name a start time; a Facebook address has none
        let source = match t {
            Some(s) if r.is_youtube() => format!("{canonical}&t={s}s"),
            _ => canonical.clone(),
        };
        tracing::info!(video = %r, chars = text.chars().count(), span = span.is_some(), "draft: asking the model about a video");
        let model = self.llm.model.clone();
        let labels = self.existing_labels().await.unwrap_or_default();
        let caption = [v.title.as_str(), v.description.as_str(), v.pinned_comment.as_deref().unwrap_or("")];
        let outcome = match self.ai_answer_with(&Material::Video { url: &canonical, text: &text }, ask, &model, Some(&source), "video", &labels).await {
            // say where the recipe may be instead, when the caption tells
            Err(AppError::NoRecipeFound(m)) => {
                return Err(AppError::NoRecipeFound(match elsewhere_note(&missed, &v.other_links, &caption) {
                    Some(note) => format!("{}. {note}", m.trim_end_matches(['.', ' '])),
                    None => m,
                }));
            }
            r => r?,
        };
        match outcome {
            AiOutcome::Draft(mut draft, warnings) => {
                labels.ai(&mut draft);
                // the caption's hashtags: those that name an existing label are applied, the
                // others are not labels (docs/DRAFTS.md)
                self.with_group_tags(labels).await.hashtags(&mut draft, &caption, MAX_TAGS);
                draft.title = capitalize_first(&draft.title);
                // a title the model wrote itself is named next to the video's (a picked title
                // was chosen by the user; TikTok, Instagram and Facebook have no titles), before
                // the model's own warnings
                if ask.pick.is_none()
                    && let Some(note) = title_note(r, &v.title, &draft.title)
                {
                    first.push(note);
                }
                // only part of a recipe: said before anything else
                if is_fragment(&draft.body) {
                    first.insert(0, FRAGMENT_WARNING.to_string());
                }
                first.extend(warnings);
                let mut warnings = first;
                // the channel is who the video credits, unless the model read another author
                if draft.author.is_none() {
                    draft.author = channel;
                }
                if let Some(thumb) = v.thumbnail.as_deref()
                    && let Ok(page) = Url::parse(&canonical)
                {
                    self.attach_picture(&mut draft, &mut warnings, Some(thumb), &page, fetch, PictureOf::Video).await;
                }
                let missing = ai::quantities_not_in(&draft.body, &text);
                if !missing.is_empty() {
                    warnings.push(format!("These quantities do not appear in the video's text; check them: {}.", missing.join(", ")));
                }
                warnings.push(VIDEO_WARNING.to_string());
                self.respond(draft, "ai", Some(model), warnings).await
            }
            AiOutcome::Listed(list, warnings) => {
                first.extend(warnings);
                self.choose("ai", Some(model), listed_choices(list, true), first, Some(&canonical)).await
            }
        }
    }

    /// At most [`MAX_LINKED_PAGES`] of the links ([`links_to_fetch`]), fetched concurrently
    /// through the safe fetcher (a shortener link like any other: the fetcher follows its
    /// redirects). First: the pages whose structured data converts into a draft, in the links'
    /// order, each final address once. Second, in the same order: the links to name when no
    /// recipe is found ([`link_fate`]), as the address finally asked. Failures are logged
    /// (without query strings).
    async fn linked_recipe_pages(&self, links: &[String], fetch: &FetchSettings) -> (Vec<Linked>, Vec<Url>) {
        enum Read {
            Page(Linked),
            Missed(Url),
        }
        let mut set = tokio::task::JoinSet::new();
        for (i, link) in links_to_fetch(links) {
            let (link, fetch) = (link.clone(), fetch.clone());
            set.spawn(async move {
                let (page, reached, error) = match fetch::fetch_page_or_reached(&link, &fetch).await {
                    Ok(p) => (Some(p.html), Some(p.url), None),
                    Err((e, reached)) => (None, reached, Some(e)),
                };
                let shown = reached.as_ref().map(fetch::loggable).unwrap_or_default();
                if let Some(e) = &error {
                    tracing::info!(url = %shown, code = e.code(), "draft: a page linked from the video was not read");
                }
                let (url, page_html) = match (link_fate(reached.as_ref(), error.as_ref()), reached, page) {
                    (LinkFate::Read, Some(url), Some(html)) => (url, html),
                    (LinkFate::Named, Some(url), _) => return Some((i, Read::Missed(url))),
                    _ => {
                        tracing::info!(url = %shown, "draft: a link from the video is neither read as a recipe page nor named");
                        return None;
                    }
                };
                let ld = crate::blocking::run(&crate::blocking::COMPUTE, move || jsonld::find_recipe(&page_html)).await.ok().flatten();
                match ld.and_then(|ld| convert::structured_draft(&ld, url.as_str()).map(|conv| (ld, conv))) {
                    Some((ld, conv)) => Some((i, Read::Page(Linked { url, ld, conv }))),
                    None => Some((i, Read::Missed(url))),
                }
            });
        }
        let mut read = vec![];
        while let Some(r) = set.join_next().await {
            if let Ok(Some(x)) = r {
                read.push(x);
            }
        }
        read.sort_by_key(|x| x.0);
        let (mut found, mut missed): (Vec<Linked>, Vec<Url>) = (vec![], vec![]);
        for (_, r) in read {
            match r {
                // two links to one page (a shortener and the page's own address) are one recipe
                Read::Page(l) if found.iter().any(|f| f.url == l.url) => {}
                Read::Page(l) => found.push(l),
                Read::Missed(u) => missed.push(u),
            }
        }
        (found, missed)
    }

    /// A `choose` answer, with `existing` filled in where a saved recipe probably is the
    /// choice. `source` is the material's address (a choice's own `url` wins).
    async fn choose(&self, method: &'static str, model: Option<String>, mut choices: Vec<DraftChoice>, warnings: Vec<String>, source: Option<&str>) -> AppResult<DraftAnswer> {
        self.find_existing(&mut choices, source).await;
        tracing::info!(method, choices = choices.len(), "draft: the material holds several recipes");
        Ok(DraftAnswer::Choose(ChooseResponse { method, model, warnings, choices }))
    }

    /// Best effort: one read of the index's titles and sources; nothing on any error.
    async fn find_existing(&self, choices: &mut [DraftChoice], source: Option<&str>) {
        let q = db::saved_titles(&self.pool);
        let saved = match tokio::time::timeout(Duration::from_secs(3), q).await {
            Ok(Ok(rows)) => rows,
            Ok(Err(e)) => {
                tracing::info!(error = %e, "draft: saved recipes not compared with the choices");
                return;
            }
            Err(_) => return,
        };
        for c in choices.iter_mut() {
            let src = c.url.as_deref().or(source);
            c.existing = saved
                .iter()
                .find(|(_, t, s)| same_recipe(&c.title, src, t, s.as_deref()))
                .map(|(id, t, _)| ExistingRecipe { id: id.to_string(), title: t.clone() });
        }
    }

    /// Ask the model as the request allows. Without `choices`, a recipes list is not an
    /// answer: the model is asked again for the first recipe only, and a warning names the
    /// others.
    ///
    /// The inference slot is taken once for both rounds, so the follow-up question cannot get
    /// 429 `busy` because another request took the slot in between.
    async fn ai_answer(&self, material: &Material<'_>, ask: &Ask<'_>, model: &str, forced_source: Option<&str>, what: &str) -> AppResult<AiOutcome> {
        let labels = self.existing_labels().await.unwrap_or_default();
        let outcome = self.ai_answer_with(material, ask, model, forced_source, what, &labels).await?;
        Ok(match outcome {
            AiOutcome::Draft(mut d, w) => {
                labels.ai(&mut d);
                AiOutcome::Draft(d, w)
            }
            other => other,
        })
    }

    /// The labels that exist now (tags and categories, most used first), for the model's
    /// suggestions; `None` when the index cannot be read (then nothing is suggested). One
    /// query, at most 3 seconds.
    async fn existing_labels(&self) -> Option<ai::Labels> {
        let q = db::labels_by_use(&self.pool);
        let rows = match tokio::time::timeout(Duration::from_secs(3), q).await {
            Ok(Ok(rows)) => rows,
            Ok(Err(e)) => {
                tracing::info!(error = %e, "draft: existing labels not read; no suggestions");
                return None;
            }
            Err(_) => {
                tracing::info!("draft: existing labels not read in time; no suggestions");
                return None;
            }
        };
        let mut labels = ai::Labels::default();
        let (mut tags, mut categories) = (vec![], vec![]);
        for (kind, name, declared) in rows {
            if validate_tag_name(&name).is_err() {
                continue;
            }
            if kind == "category" { categories.push((name, declared)) } else { tags.push((name, declared)) }
        }
        labels.tags = preferred_first(tags);
        labels.categories = preferred_first(categories);
        Some(labels)
    }

    /// `labels` and the members of the tag groups that no recipe uses and the definitions
    /// file does not define (a group may list such a tag): they exist for a hashtag to name.
    async fn with_group_tags(&self, mut labels: ai::Labels) -> ai::Labels {
        for g in self.tag_groups().await.unwrap_or_default() {
            for t in g.tags {
                let k = super::label_key(&t);
                if validate_tag_name(&t).is_ok() && !labels.tags.iter().any(|e| super::label_key(e) == k) {
                    labels.tags.push(t);
                }
            }
        }
        labels
    }

    async fn ai_answer_with(&self, material: &Material<'_>, ask: &Ask<'_>, model: &str, forced_source: Option<&str>, what: &str, labels: &ai::Labels) -> AppResult<AiOutcome> {
        // every draft that uses the model passes here: never with the switch off, and never
        // for a visitor who may not use the AI
        if !self.cfg.ai.on(Feature::Drafts) {
            return Err(self.cfg.feature_off(Feature::Drafts));
        }
        if self.cfg.ai.drafts_withheld {
            return Err(self.cfg.drafts_withheld());
        }
        // reading a batch of web addresses: wait for the import's AI turn first
        let _turn = match super::import_urls::import_read() {
            Some(read) => read.ai_turn().await?,
            None => None,
        };
        let slot = self.llm.take_slot()?;
        let task = if what == "picture" { crate::ai_timing::Task::DraftPicture } else { crate::ai_timing::Task::DraftText };
        let timing = self.ai_start(task, model);
        let out = self.ai_rounds(&slot, material, ask, model, forced_source, what, labels).await;
        // a draft the model answered, even "no recipe here", is a successful call
        if matches!(out, Ok(_) | Err(AppError::NoRecipeFound(_))) {
            self.ai_timing.finish(timing);
        }
        out
    }

    /// The model rounds of [`Self::ai_answer_with`] (the second one when the material holds
    /// several recipes and no choice was asked for).
    #[allow(clippy::too_many_arguments)]
    async fn ai_rounds(&self, slot: &crate::llm::HeldSlot, material: &Material<'_>, ask: &Ask<'_>, model: &str, forced_source: Option<&str>, what: &str, labels: &ai::Labels) -> AppResult<AiOutcome> {
        match self.ai_round(slot, material, ask.mode(), model, forced_source, what, labels).await? {
            AiOutcome::Listed(list, list_warnings) if !ask.choices => {
                let names: Vec<&str> = list.iter().map(|r| r.title.as_str()).collect();
                let note = format!(
                    "The material holds {} recipes: {}. This draft is {}; ask again with \"pick\" to draft another.",
                    list.len(),
                    names.join(", "),
                    names[0]
                );
                match self.ai_round(slot, material, Mode::Only(names[0]), model, forced_source, what, labels).await? {
                    AiOutcome::Draft(d, warnings) => {
                        let mut all = vec![note];
                        all.extend(list_warnings);
                        all.extend(warnings);
                        Ok(AiOutcome::Draft(d, all))
                    }
                    AiOutcome::Listed(..) => Err(AppError::BadGateway("the model answered with a list of recipes when asked for one".into())),
                }
            }
            other => Ok(other),
        }
    }

    /// Ask the model, repair its answer, and check it like a create; one more round with the
    /// problems fed back. `what` names the material in messages ("text", "page", "picture",
    /// "video"). A recipes list is only accepted in [`Mode::AllowList`].
    #[allow(clippy::too_many_arguments)]
    async fn ai_round(&self, slot: &crate::llm::HeldSlot, material: &Material<'_>, mode: Mode<'_>, model: &str, forced_source: Option<&str>, what: &str, labels: &ai::Labels) -> AppResult<AiOutcome> {
        let content = ai::user_content_with(material, mode, Some(labels));
        let list_allowed = mode == Mode::AllowList;
        let res = self
            .llm
            .draft_json_held(slot, self.cfg.llm_draft_reasoning, model, material.system(), content, 1, |answer| match ai::interpret(answer, forced_source, list_allowed)? {
                Answer::NoRecipe => Ok(None),
                Answer::Recipe { draft, mut warnings } => {
                    let (draft, mut more) = self.check_draft(draft).map_err(|p| p.join("; "))?;
                    warnings.append(&mut more);
                    Ok(Some(AiOutcome::Draft(draft, warnings)))
                }
                Answer::Choices { recipes, warnings } => Ok(Some(AiOutcome::Listed(recipes, warnings))),
            })
            .await?;
        match res {
            Ok(Some(d)) => Ok(d),
            Ok(None) => Err(AppError::NoRecipeFound(match what {
                "picture" => "no recognisable recipe was found in the picture".to_string(),
                "page" => "no recognisable recipe was found in the page's text".to_string(),
                "video" => "no recognisable recipe was found in the video's description or transcript".to_string(),
                "variation" => "the model did not make this variation of the recipe; word the change differently and try again".to_string(),
                "dish" => "the model did not write a recipe for this dish; try again, or keep another suggestion".to_string(),
                _ => "no recognisable recipe was found in the text".to_string(),
            })),
            Err(problems) => {
                // the problems describe the model's output, which echoes the material: count only
                tracing::warn!(model, problems = problems.split("; ").count(), "draft: the model's answer stayed invalid after one retry");
                Err(AppError::BadGateway(
                    "the model's answer could not be turned into a valid recipe, even after one retry; try again, or use another source".into(),
                ))
            }
        }
    }

    /// The checks every draft passes before it is returned: tags and categories by the tag
    /// naming rule (invalid ones dropped with a warning), then the body and fields exactly as
    /// a create would check them (size limit, assembly, parse, NUL, indexability, lint).
    /// `Err` lists the problems.
    pub(crate) fn check_draft(&self, mut d: Draft) -> Result<(Draft, Vec<String>), Vec<String>> {
        let mut warnings = vec![];
        for (label, list) in [("tag", &mut d.tags), ("category", &mut d.categories)] {
            let mut kept: Vec<String> = vec![];
            let mut dropped: Vec<String> = vec![];
            for t in list.iter() {
                match validate_tag_name(t) {
                    Ok(n) if !kept.iter().any(|k| k.eq_ignore_ascii_case(&n)) => kept.push(n),
                    Ok(_) => {}
                    Err(_) => dropped.push(crate::draft::cap_chars(&crate::draft::one_line(t), 40)),
                }
            }
            if kept.len() > MAX_TAGS {
                warnings.push(format!("Only the first {MAX_TAGS} {label} names were kept."));
                kept.truncate(MAX_TAGS);
            }
            if !dropped.is_empty() {
                warnings.push(format!("Dropped {label} names that are not allowed (no commas, slashes or newlines, at most 80 characters): {}.", dropped.join(" | ")));
            }
            *list = kept;
        }
        d.description = d.description.filter(|s| !s.trim().is_empty());
        d.source = d.source.filter(|s| !s.trim().is_empty());
        d.author = d.author.filter(|s| !s.trim().is_empty());
        d.servings_text = d.servings_text.filter(|s| !s.trim().is_empty());
        let input = d.to_input();
        let mut problems = vec![];
        if let Err(e) = self.check_recipe_input(&input) {
            problems.push(e.to_string());
        }
        match super::build_source(&input) {
            Err(e) => problems.push(e.to_string()),
            Ok(src) => {
                if let Err(e) = write::validate_indexable(&src, self.cfg.security.index_max_file_bytes) {
                    problems.push(e.to_string());
                }
                for i in crate::cooklang::lint(&src).into_iter().take(10) {
                    problems.push(format!("Cooklang problem in body: {}", i.message));
                }
            }
        }
        if problems.is_empty() { Ok((d, warnings)) } else { Err(problems) }
    }

    /// Fetch the picture the page's recipe data names (relative to the page), or a video's
    /// thumbnail, through the same safe fetcher, check it like an upload and keep it pending
    /// (kept with the batch instead while a batch of web addresses is read); `draft.image` is
    /// its path. Any failure is a warning, never an error: the draft is still
    /// useful.
    async fn attach_picture(&self, draft: &mut Draft, warnings: &mut Vec<String>, picture: Option<&str>, page: &url::Url, fetch: &FetchSettings, of: PictureOf) {
        let Some(raw) = picture else { return };
        let Ok(url) = page.join(raw) else {
            warnings.push(match of {
                PictureOf::Page => "The page names a picture at an address that cannot be read; no picture was taken.".into(),
                PictureOf::Video => "The video's picture was not taken: its address cannot be read.".into(),
            });
            return;
        };
        let max = self.cfg.images.max_bytes;
        let res = async {
            let (mt, bytes) = fetch::fetch_image(url.as_str(), fetch, max).await?;
            // reading a batch of web addresses: the bytes go to the batch, not the pending area
            if let Some(read) = super::import_urls::import_read() {
                return self.import_picture(&read, mt, bytes).await;
            }
            // every check of an upload, on the raw bytes (no base64 round trip)
            self.upload_image_raw(bytes, mt.mime(), None).await.map(|(_, up)| up.path)
        }
        .await;
        match res {
            Ok(path) => draft.image = Some(path),
            Err(e) => {
                tracing::info!(error = %e, "draft: the page's or video's picture was not taken");
                let why = match &e {
                    AppError::PayloadTooLarge(_) => format!("it is larger than {max} bytes (IMAGE_MAX_BYTES)"),
                    AppError::BadRequest(m) if m.contains("JPEG") || m.contains("declared") => "it is not a JPEG, PNG or WebP picture".to_string(),
                    AppError::BadRequest(_) => "it could not be read as a picture".to_string(),
                    AppError::UrlNotAllowed(_) => "its address is not allowed".to_string(),
                    _ => "it could not be fetched".to_string(),
                };
                warnings.push(match of {
                    PictureOf::Page => format!("The page names a picture, but it was not taken: {why}."),
                    PictureOf::Video => format!("The video's picture was not taken: {why}."),
                });
            }
        }
    }

    /// source=image, when the answer is a draft: keep each of the request's pictures as an
    /// original picture of the recipe (`draft.source_images`, in the request's order). Each is
    /// decoded, turned upright, scaled and re-encoded as JPEG within `IMAGE_MAX_BYTES` without
    /// metadata (EXIF, location), with a 480 px thumbnail ([`crate::imagegen::prepare_original`],
    /// on the picture lane), and stored as a pending upload. A picture that cannot be kept is a
    /// warning, never an error: the draft is answered either way.
    async fn keep_source_pictures(&self, draft: &mut Draft, warnings: &mut Vec<String>, images: Vec<ai::CheckedImage>) {
        let (max, max_thumb) = (self.cfg.images.max_bytes, self.cfg.images.max_thumb_bytes);
        for (k, img) in images.into_iter().enumerate() {
            let n = k + 1;
            let gate = crate::imagegen::gate_for(&img.bytes);
            let prepared = crate::blocking::run_picture(gate, move || crate::imagegen::prepare_original(img.bytes, max, max_thumb)).await;
            let why = match prepared {
                Ok(Ok(p)) => match self.upload_image_raw(p.full, "image/jpeg", Some((p.thumb, "image/jpeg"))).await {
                    Ok((_, up)) => {
                        if !draft.source_images.contains(&up.path) {
                            draft.source_images.push(up.path);
                        }
                        continue;
                    }
                    Err(e) => {
                        tracing::info!(picture = n, error = %e, "draft: a picture was not kept with the draft");
                        match e {
                            AppError::Unavailable(_) => "the server has no room for more unsaved pictures right now".to_string(),
                            AppError::PayloadTooLarge(_) => format!("it is larger than {max} bytes (IMAGE_MAX_BYTES)"),
                            _ => "it could not be stored".to_string(),
                        }
                    }
                },
                Ok(Err(why)) => {
                    tracing::info!(picture = n, why = %why, "draft: a picture was not kept with the draft");
                    if why.contains("lowest quality") {
                        format!("it does not fit in {max} bytes (IMAGE_MAX_BYTES), even at the lowest quality")
                    } else if crate::imagegen::is_too_large(&why) {
                        // names the limit: "the picture is 48.0 megapixels (8000x6000); the
                        // server reads pictures up to 40 megapixels. Make it smaller and try again"
                        why
                    } else {
                        "it could not be read as a picture".to_string()
                    }
                }
                Err(e) => {
                    tracing::warn!(picture = n, error = %e, "draft: preparing a picture failed");
                    "it could not be prepared".to_string()
                }
            };
            warnings.push(format!("Picture {n} was not kept with the recipe: {why}."));
        }
    }

    async fn respond(&self, draft: Draft, method: &'static str, model: Option<String>, warnings: Vec<String>) -> AppResult<DraftAnswer> {
        // a batch of web addresses never shows the preview (its own preview is the Import's)
        let preview = if super::import_urls::import_read().is_some() {
            Default::default()
        } else {
            self.preview_recipe(PreviewRequest { id: None, recipe: draft.to_input() }).await?
        };
        Ok(DraftAnswer::Draft(DraftResponse { draft, method, model, warnings, preview }))
    }
}

/// Labels most used first, with the spelling the `label_spelling` warning asks for moved to
/// the front of every group that shares a [`super::label_key`] ("make-ahead" and "make ahead"):
/// a declared spelling (the first by code point), else the most used one (the list is already
/// ordered by use, then code point). The suggestion filter takes the first label of a group,
/// so an accepted suggestion does not draw that warning.
fn preferred_first(list: Vec<(String, bool)>) -> Vec<String> {
    use std::collections::HashMap;
    let keys: Vec<String> = list.iter().map(|(n, _)| super::label_key(n)).collect();
    let mut best: HashMap<&str, usize> = HashMap::new();
    for (i, k) in keys.iter().enumerate() {
        match best.get(k.as_str()) {
            None => {
                best.insert(k, i);
            }
            Some(&j) => {
                let (bj, bi) = (&list[j], &list[i]);
                if bi.1 && (!bj.1 || bi.0 < bj.0) {
                    best.insert(k, i);
                }
            }
        }
    }
    // each group's preferred label takes the place of the group's first (most used) one
    let mut out: Vec<String> = Vec::with_capacity(list.len());
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for (i, k) in keys.iter().enumerate() {
        let b = best[k.as_str()];
        if seen.insert(k) {
            out.push(list[b].0.clone());
            if b != i {
                out.push(list[i].0.clone());
            }
        } else if b != i {
            out.push(list[i].0.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_video_title_gets_a_capital_first_letter() {
        assert_eq!(capitalize_first("beef stew"), "Beef stew");
        assert_eq!(capitalize_first("éclairs au café"), "Éclairs au café");
        for same in ["Beef stew", "3-bean chili", "", "¡hola"] {
            assert_eq!(capitalize_first(same), same);
        }
    }

    #[test]
    fn youtube_pauses_after_a_refusal_and_resumes_by_itself() {
        let c = VideoCache::new(1);
        let t0 = Instant::now();
        assert!(!c.youtube_paused_at(t0), "no pause at first");
        assert!(c.pause_youtube_at(t0), "the pause starts");
        assert!(c.youtube_paused_at(t0 + Duration::from_secs(60)));
        // a second refusal while it runs neither extends it nor starts it again (no second log)
        assert!(!c.pause_youtube_at(t0 + Duration::from_secs(600)));
        // asking does not extend it either
        for m in [1, 5, 10, 14] {
            assert!(c.youtube_paused_at(t0 + Duration::from_secs(m * 60)), "{m} min");
        }
        assert!(c.youtube_paused_at(t0 + YOUTUBE_PAUSE - Duration::from_millis(1)));
        assert!(!c.youtube_paused_at(t0 + YOUTUBE_PAUSE), "ends after 15 minutes");
        assert!(!c.youtube_paused_at(t0 + YOUTUBE_PAUSE + Duration::from_secs(1)));
        // a refusal after the pause starts a new one
        let t1 = t0 + YOUTUBE_PAUSE + Duration::from_secs(2);
        assert!(c.pause_youtube_at(t1));
        assert!(c.youtube_paused_at(t1 + Duration::from_secs(1)));
        assert_eq!(YOUTUBE_PAUSE, Duration::from_secs(900));
    }

    #[test]
    fn the_title_note_only_for_sites_with_titles() {
        let r = |u: &str| video::video_ref(&Url::parse(u).unwrap()).unwrap();
        let yt = r("https://youtu.be/dQw4w9WgXcQ");
        assert_eq!(title_note(&yt, "Soup!", "Tomato soup").as_deref(), Some("The model wrote this title. The video is titled “Soup!”."));
        assert_eq!(title_note(&yt, "Tomato  Soup!", "tomato soup"), None, "the same apart from case and punctuation");
        assert_eq!(title_note(&yt, " ", "Tomato soup"), None, "a video without a title");
        for u in ["https://vimeo.com/76979871", "https://dai.ly/xa50n0q"] {
            assert!(title_note(&r(u), "Soup!", "Tomato soup").is_some(), "{u}");
        }
        for u in [
            "https://www.tiktok.com/@a/video/7716282466570407190",
            "https://vm.tiktok.com/ZMabc12Xy/",
            "https://www.instagram.com/reel/DaSCSoWCdAx/",
            "https://www.facebook.com/reel/1834574887663460",
            "https://www.facebook.com/share/r/1AbC_d-9xZ/",
            "https://fb.watch/qR5tUv-W_x/",
        ] {
            assert_eq!(title_note(&r(u), "Best soup ever 🍅 #soup #easy so good", "Tomato soup"), None, "{u}");
        }
    }

    #[test]
    fn fragments_have_few_ingredients_or_no_amounts() {
        assert!(!is_fragment("Peel @garlic{3%heads}, cover with @olive oil{300%ml} and add @salt.\n"));
        assert!(is_fragment("Peel @garlic{3%heads} and cover with @olive oil{300%ml}.\n"), "two ingredients");
        assert!(is_fragment("Mix @flour{}, @sugar and @butter{}.\n"), "no amounts");
        assert!(is_fragment("Fry @egg{1}, then another @Egg{1} and @egg{2}.\n"), "one ingredient named three times");
        assert!(is_fragment("Just cook it.\n"));
        assert!(!is_fragment("== Dough ==\n\nMix @flour{500%g} and @water{300%ml}.\n\n== Topping ==\n\nAdd @cheese{}.\n"));
    }

    #[test]
    fn no_recipe_says_where_it_may_be() {
        let u = |s: &str| Url::parse(s).unwrap();
        let none: [&str; 0] = [];
        assert_eq!(
            elsewhere_note(&[u("https://cook.example/r/1?token=x&utm_source=y")], &[], &none).as_deref(),
            Some("The caption links to https://cook.example/r/1; the recipe may be on that page: add it by its address.")
        );
        // two at most, linked pages first, then the link hubs; the same address once
        let missed = [u("https://cook.example/a?x=1"), u("https://cook.example/a?x=2")];
        let other = ["https://linktr.ee/cook".to_string(), "https://beacons.ai/cook".to_string()];
        assert_eq!(
            elsewhere_note(&missed, &other, &["link in bio"]).as_deref(),
            Some("The caption links to https://cook.example/a and https://linktr.ee/cook; the recipe may be on one of those pages: add it by its address.")
        );
        // only http(s) links that pass the URL check
        let bad = ["ftp://cook.example/x".to_string(), "not a link".to_string()];
        assert_eq!(elsewhere_note(&[], &bad, &none), None);
        // no link: the caption's own words
        assert_eq!(
            elsewhere_note(&[], &bad, &["Garlic confit", "Comment RECIPE and I'll DM you"]).as_deref(),
            Some("The caption says the recipe is elsewhere (in the creator's profile, in the comments, or sent on request), where this server cannot read it.")
        );
        assert_eq!(elsewhere_note(&[], &[], &["Garlic confit", "Great video!"]), None);
    }

    #[test]
    fn a_link_is_read_named_or_dropped_by_where_it_ends() {
        let u = |s: &str| Url::parse(s).unwrap();
        let failed = AppError::FetchFailed("the page answered HTTP 403".into());
        let fate = |reached: &str, error: Option<&AppError>| link_fate(Some(&u(reached)), error);
        // a page that was read is looked at; one that was not is named
        assert_eq!(fate("https://cook.example/r", None), LinkFate::Read);
        assert_eq!(fate("https://cook.example/r", Some(&failed)), LinkFate::Named);
        // a link hub is named, read or not, never taken as a recipe page
        assert_eq!(fate("https://linktr.ee/cook", None), LinkFate::Named);
        assert_eq!(fate("https://linktr.ee/cook", Some(&failed)), LinkFate::Named);
        // a shortener whose destination did not load, one that serves a page itself, and a
        // link that ends at a shop, a payment page or a social site, read or not
        for end in ["https://bit.ly/3xYzAbc", "https://kit.co/cook/gear", "https://www.amazon.com/dp/B00X", "https://www.paypal.com/donate", "https://www.instagram.com/cook/", "https://dai.ly/xa50n0q"] {
            assert_eq!(fate(end, None), LinkFate::Dropped, "{end}");
            assert_eq!(fate(end, Some(&failed)), LinkFate::Dropped, "{end}");
        }
        // an address the server does not fetch, and a link that is none
        let refused = AppError::UrlNotAllowed("127.0.0.1 resolves to a private address".into());
        assert_eq!(fate("http://127.0.0.1/admin", Some(&refused)), LinkFate::Dropped);
        assert_eq!(fate("http://nas.example/recipes", Some(&refused)), LinkFate::Dropped);
        assert_eq!(link_fate(None, Some(&failed)), LinkFate::Dropped);
    }

    #[test]
    fn shortener_links_do_not_use_up_the_pages_before_the_other_links() {
        let l = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let places = |links: &[String]| links_to_fetch(links).into_iter().map(|(i, _)| i).collect::<Vec<_>>();
        // five gear links ahead of the recipe: the recipe's link is still fetched
        let gear = l(&["https://geni.us/a", "https://bit.ly/b", "https://geni.us/c", "https://kit.co/d", "https://tinyurl.com/e", "https://cook.example/recipe"]);
        assert_eq!(places(&gear), [5, 0, 1, 2, 3]);
        assert_eq!(links_to_fetch(&gear)[0].1, "https://cook.example/recipe");
        // no shortener: the first five, in their order
        let plain = l(&["https://a.example/1", "https://b.example/2", "https://c.example/3", "https://d.example/4", "https://e.example/5", "https://f.example/6"]);
        assert_eq!(places(&plain), [0, 1, 2, 3, 4]);
        assert_eq!(places(&l(&["https://bit.ly/b", "not a link", "https://a.example/1"])), [1, 2, 0]);
        assert_eq!(MAX_LINKED_PAGES, 5);
    }

    #[test]
    fn the_spelling_label_spelling_asks_for_leads_each_group() {
        let l = |v: &[(&str, bool)]| preferred_first(v.iter().map(|(n, d)| (n.to_string(), *d)).collect());
        // most used first already: unchanged
        assert_eq!(l(&[("make-ahead", false), ("Quick", false), ("make ahead", false)]), vec!["make-ahead", "Quick", "make ahead"]);
        // a declared spelling leads its group, at the group's first place; other labels keep their order
        assert_eq!(
            l(&[("make-ahead", false), ("Quick", false), ("make ahead", true), ("Soup", false)]),
            vec!["make ahead", "make-ahead", "Quick", "Soup"]
        );
        assert_eq!(l(&[("a_b", true), ("A B", true)]), vec!["A B", "a_b"], "several declared: the first by code point");
    }

    #[test]
    fn saved_recipes_are_matched_loosely() {
        assert!(same_recipe("Confit Garlic Pasta!", None, "  confit garlic-pasta ", None));
        assert!(!same_recipe("Garlic confit", None, "Confit garlic pasta", None));
        let v = "https://www.youtube.com/watch?v=dQw4w9WgXcQ";
        assert!(same_recipe("Garlic confit", Some(v), "Easy garlic confit", Some("https://youtube.com/watch?v=dQw4w9WgXcQ&t=45s")));
        assert!(!same_recipe("Garlic confit", Some(v), "Easy garlic confit", Some("https://www.youtube.com/watch?v=xxxxxxxxxxx")));
        assert!(!same_recipe("!!!", None, "???", None));
        // every address of one video is the same source
        for (x, y) in [
            (v, "https://youtu.be/dQw4w9WgXcQ?si=abc"),
            ("https://www.youtube.com/shorts/dQw4w9WgXcQ", "https://m.youtube.com/watch?feature=share&v=dQw4w9WgXcQ"),
            ("https://www.facebook.com/reel/1834574887663460", "https://m.facebook.com/watch/?v=1834574887663460&ref=sharing"),
            ("https://www.tiktok.com/@_/video/7716282466570407190", "https://www.tiktok.com/@some.cook/video/7716282466570407190?lang=en"),
            ("https://www.instagram.com/reel/DaSCSoWCdAx/", "https://instagram.com/p/DaSCSoWCdAx?igsh=x"),
            ("https://vimeo.com/76979871", "https://player.vimeo.com/video/76979871"),
            ("https://www.dailymotion.com/video/xa50n0q", "https://dai.ly/xa50n0q"),
        ] {
            assert!(same_recipe("Garlic confit", Some(x), "Easy garlic confit", Some(y)), "{x} {y}");
        }
        assert!(!same_recipe("Garlic confit", Some("https://www.facebook.com/reel/1834574887663460"), "Easy garlic confit", Some("https://www.facebook.com/reel/1834574887663461")));
    }

    #[test]
    fn odd_pick_spans_are_made_sensible() {
        let p = |s: Option<u32>, e: Option<u32>| DraftPick { title: "T".into(), start_secs: s, end_secs: e, url: None };
        assert_eq!(pick_span(&p(Some(45), Some(370))), Some((45, Some(370))));
        assert_eq!(pick_span(&p(Some(370), Some(370))), Some((370, None)), "an end not after the start is dropped");
        assert_eq!(pick_span(&p(Some(370), Some(45))), Some((370, None)));
        assert_eq!(pick_span(&p(None, Some(370))), Some((0, Some(370))), "an end alone is from the start");
        assert_eq!(pick_span(&p(None, Some(0))), None);
        assert_eq!(pick_span(&p(None, None)), None);
        assert_eq!(span_hint((45, Some(370))), "0:45 to 6:10");
        assert_eq!(span_hint((370, None)), "from 6:10");
    }

}
