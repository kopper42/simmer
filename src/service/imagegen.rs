//! `POST /api/images/generate` (MCP `images_generate`): make a picture of a recipe's dish
//! with the picture-making AI model and keep it in the pending area like an upload
//! (docs/IMAGES.md, "Pictures made by AI"). Nothing is committed. Over HTTP the picture is
//! made in a background job (service/picture_jobs.rs).

use super::AppService;
use crate::error::{AppError, AppResult};
use crate::imagegen::{self, DishFacts, GenerateRequest, GeneratedImage};
use tokio::sync::OwnedSemaphorePermit;

/// 503 message when `IMAGE_GEN_BASE_URL` is unset.
pub const UNCONFIGURED: &str = "No picture-making AI model is set up on this server";

impl AppService {
    /// The facts a picture is made from, for a saved recipe (at the indexed revision) or a
    /// draft, with the request's `hint`. 400 for a hint over [`imagegen::HINT_MAX_CHARS`]
    /// characters, 404 for an unknown recipe, 413 for a draft body over `MAX_RECIPE_BYTES`,
    /// 422 `no_recipe_text` when there is no title.
    pub async fn dish_facts(&self, req: &GenerateRequest) -> AppResult<DishFacts> {
        let no_text = || AppError::ImageRefused {
            code: "no_recipe_text",
            message: "there is too little to describe: the recipe needs at least a title".into(),
            image: None,
        };
        let hint = req.hint()?;
        match (&req.recipe, &req.draft) {
            (Some(r), None) => {
                let r = r.trim();
                if r.is_empty() {
                    return Err(AppError::BadRequest("`recipe` must name a recipe (id, slug or path)".into()));
                }
                let d = self.get_recipe(r).await?;
                let ings: Vec<String> = d.ingredients.iter().map(|i| i.name.clone()).collect();
                let steps: Vec<String> = d.steps.iter().map(|st| st.text.clone()).collect();
                DishFacts::new(&d.summary.title, d.summary.description.as_deref(), &ings, &d.summary.categories, &d.summary.tags)
                    .map(|f| f.with_finish(&steps).with_hint(hint))
                    .ok_or_else(no_text)
            }
            (None, Some(dr)) => {
                let body = dr.body.as_deref().unwrap_or("");
                let max = self.cfg.security.max_recipe_bytes;
                if body.len() > max {
                    return Err(AppError::PayloadTooLarge(format!("the draft's body is {} bytes; the limit is {max} bytes (MAX_RECIPE_BYTES)", body.len())));
                }
                let parsed = crate::cooklang::parse(body);
                let ings: Vec<String> = parsed.ingredients().into_iter().map(|i| i.name).collect();
                let steps: Vec<String> = parsed.steps().into_iter().map(|st| st.text).collect();
                DishFacts::new(dr.title.as_deref().unwrap_or(""), dr.description.as_deref(), &ings, &dr.categories, &dr.tags)
                    .map(|f| f.with_finish(&steps).with_hint(hint))
                    .ok_or_else(no_text)
            }
            _ => Err(AppError::BadRequest("send exactly one of {\"recipe\": \"<id, slug or path>\"} or {\"draft\": {\"title\": ..., \"body\": ...}}".into())),
        }
    }

    /// The prompt for `facts`: written by the text model when it is configured and answers
    /// usably, else the deterministic template. Never fails.
    pub async fn picture_prompt(&self, facts: &DishFacts) -> String {
        // the text model is used only while AI is on at all (the master switch) and configured
        if self.cfg.ai.enabled && self.cfg.ai_configured() {
            let (system, user) = imagegen::prompt_messages(facts);
            match self.llm.chat_text(&system, &[("user".to_string(), user)]).await {
                Ok(answer) => {
                    // keeps the text model warm for the wait-time estimate; no task of its own
                    self.ai_timing.touch(&self.llm.model);
                    match imagegen::clean_model_prompt(&answer) {
                        Some(p) => return p,
                        None => tracing::info!("the text model's picture description was unusable; using the template"),
                    }
                }
                Err(e) => tracing::info!(code = e.code(), "the text model did not write the picture description; using the template"),
            }
        }
        imagegen::template_prompt(facts)
    }

    /// `images_generate` (MCP): the picture, made while the caller waits. `POST
    /// /api/images/generate` makes it the same way in a picture job
    /// ([`AppService::start_picture_job`]).
    pub async fn generate_image(&self, req: GenerateRequest) -> AppResult<GeneratedImage> {
        let (facts, slot) = self.begin_picture(&req).await?;
        self.make_picture(facts, slot).await
    }

    /// Everything that is checked before a model is asked: the feature, the configuration,
    /// the request ([`AppService::dish_facts`]) and a free generation slot (429 `busy`), which
    /// is handed back to be held until the picture is stored.
    pub(crate) async fn begin_picture(&self, req: &GenerateRequest) -> AppResult<(DishFacts, OwnedSemaphorePermit)> {
        self.require_feature(crate::features::Feature::PictureGen)?;
        if !self.imagegen.enabled() {
            return Err(AppError::Unavailable(UNCONFIGURED.into()));
        }
        let facts = self.dish_facts(req).await?;
        let slot = self.imagegen.try_slot()?;
        Ok((facts, slot))
    }

    /// Write the prompt, have the picture made, prepare it and keep it as a pending upload.
    /// `_slot` (the generation slot, or what holds it) is kept until then, or until this
    /// future is dropped.
    pub(crate) async fn make_picture<S: Send>(&self, facts: DishFacts, _slot: S) -> AppResult<GeneratedImage> {
        let timing = self.ai_start(crate::ai_timing::Task::PictureGen, &self.imagegen.model);
        let prompt = self.picture_prompt(&facts).await;
        tracing::debug!(prompt = %prompt, "picture prompt");
        let raw = self.imagegen.generate(&prompt).await?;
        let c = self.cfg.images.clone();
        // CPU (decode, scale, two JPEG encodes): on the picture lane, alone when the picture is
        // large; the generation slot taken above is held around it, so at most
        // IMAGE_GEN_MAX_CONCURRENT run. A picture over the decode limits is refused before
        // decoding, and counts as an unusable answer of the service (502)
        let gate = imagegen::gate_for(&raw);
        let prepared = crate::blocking::run_picture_or(gate, move || imagegen::prepare_owned(raw, c.max_bytes, c.max_thumb_bytes), |e| AppError::Internal(e.to_string())).await?.map_err(|why| {
            tracing::warn!(why = %why, "the picture service's answer is not a usable picture");
            AppError::BadGateway(imagegen::SERVICE_FAILED.into())
        })?;
        // the prepared JPEGs go through every check of an upload, as raw bytes (no base64)
        let (_, stored) = self.upload_image_raw(prepared.full, "image/jpeg", Some((prepared.thumb, "image/jpeg"))).await.map_err(|e| match e {
            // the prepared picture is ours; a refusal of it is the service's fault
            AppError::BadRequest(m) | AppError::PayloadTooLarge(m) => {
                tracing::warn!(why = %m, "the prepared picture was refused by the upload checks");
                AppError::BadGateway(imagegen::SERVICE_FAILED.into())
            }
            e => e,
        })?;
        tracing::info!(path = %stored.path, bytes = stored.bytes, width = stored.width, height = stored.height, "picture made by AI stored as pending");
        self.ai_timing.finish(timing);
        Ok(GeneratedImage {
            path: stored.path,
            thumb: stored.thumb,
            bytes: stored.bytes,
            width: stored.width,
            height: stored.height,
            pending: stored.pending,
            generated: true,
            model: self.imagegen.model.clone(),
            prompt,
        })
    }
}
