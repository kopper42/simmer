//! Recipe pictures (docs/IMAGES.md): upload into the pending area, serving, the picture part
//! of a recipe save (pending pictures committed with the recipe, unreferenced files removed in
//! the same commit), the `image_files` projection, the `gc-images` clean-up, the
//! `make-thumbnails` pass and the `strip-picture-metadata` pass.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::blobs::{BlobPool, BlobStream};
use super::{read_blobs, AppService};
use crate::db::{self, ImageFileRow};
use crate::error::{AppError, AppResult};
use crate::git::{LockedRepo, OpTrailers, TreeEntry};
use crate::images::{self, MediaType, PendingStore, PictureInfo, PicturePath};
use crate::models::RecipePreview;

/// `POST /api/images` request.
#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
pub struct ImageUpload {
    /// `image/jpeg`, `image/png` or `image/webp`.
    pub media_type: String,
    /// The picture, base64 (standard alphabet; a `data:` URL prefix is accepted).
    pub data: String,
    /// Optional thumbnail (any of the three types). Without it the server makes one, unless
    /// the picture is small enough to be its own.
    pub thumb: Option<ThumbUpload>,
}

#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
pub struct ThumbUpload {
    pub media_type: String,
    pub data: String,
}

/// `POST /api/images` answer.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ImageUploaded {
    /// Repository path to reference from a recipe (`image:`, `images:`, `[- image: … -]`).
    pub path: String,
    /// Repository path of the thumbnail, if there is one.
    pub thumb: Option<String>,
    pub bytes: usize,
    pub width: u32,
    pub height: u32,
    /// True: waiting in the pending area for a recipe save. False: already in the repository.
    pub pending: bool,
}

/// The answer to `GET /images/<hh>/<file>`.
pub struct ServedImage {
    pub media_type: MediaType,
    pub etag: String,
    /// `Cache-Control` (see [`cache_control`]).
    pub cache_control: &'static str,
    pub body: ImageBody,
}

/// `Cache-Control` of a picture. A full picture's path is its content hash, so a browser may
/// keep it for a year without asking again. A thumbnail's path is the full picture's hash, so
/// its bytes can change under the same path: it is revalidated, unless the address carries the
/// version of the bytes served (`?v=`, [`images::thumb_url`]), which makes it as fixed as a full
/// picture (`immutable` is `true` then). `public` (shared caches may keep it) only when anyone
/// may read the recipes; otherwise `private`.
pub fn cache_control(immutable: bool, open_to_anyone: bool) -> &'static str {
    match (immutable, open_to_anyone) {
        (true, true) => "public, max-age=31536000, immutable",
        (true, false) => "private, max-age=31536000, immutable",
        (false, true) => "no-cache",
        (false, false) => "private, no-cache",
    }
}

/// What `GET /images/...` sends after the headers.
pub enum ImageBody {
    /// `If-None-Match` matched: `304`, nothing read.
    NotModified,
    Bytes(axum::body::Bytes),
    /// A large picture from the repository: its first bytes (already checked) and the rest.
    Stream(BlobStream),
}

/// What `gc-images` found (and removed unless it was a dry run).
#[derive(Debug, Clone, Serialize, Default)]
pub struct GcReport {
    pub dry_run: bool,
    /// Picture files no recipe references at the remote head.
    pub unreferenced: Vec<String>,
    /// The commit that removed them (not on a dry run, or when nothing was unreferenced).
    pub commit: Option<String>,
    /// Why nothing was removed although files looked unreferenced, if so.
    pub skipped_reason: Option<String>,
}

/// What `make-thumbnails` made (or, on a dry run, would make) and what it passed over.
#[derive(Debug, Clone, Serialize, Default)]
pub struct ThumbnailsReport {
    pub dry_run: bool,
    /// Pictures that got (on a dry run: would get) a thumbnail, in path order.
    pub made: Vec<ThumbnailMade>,
    /// Pictures without a thumbnail that get none, with the reason, in path order.
    pub skipped: Vec<ThumbnailSkipped>,
    /// The commit that added the thumbnails (not on a dry run, or when none was made).
    pub commit: Option<String>,
}

/// One picture `make-thumbnails` made a thumbnail for.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ThumbnailMade {
    /// The full picture (`images/<hh>/<sha256>.<ext>`).
    pub path: String,
    /// The thumbnail's path (`images/<hh>/<sha256>.thumb.jpg`).
    pub thumb: String,
    /// The full picture's size in bytes, width and height (from its header).
    pub bytes: u64,
    pub width: u32,
    pub height: u32,
}

/// One picture without a thumbnail that `make-thumbnails` passed over.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ThumbnailSkipped {
    pub path: String,
    pub bytes: u64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// `small`: the picture is its own thumbnail (at most 480 px and `IMAGE_THUMB_MAX_BYTES`).
    /// `too_large`: it is larger than the server decodes (`crate::imagegen::MAX_DECODE_PIXELS`,
    /// or a kind that needs more memory than the budget); it stays stored and served.
    /// `unreadable`: it cannot be decoded (damaged, not what its name says) or read. `changed`:
    /// the repository changed while the thumbnails were made (the picture is gone or has a
    /// thumbnail now). `why` says more.
    pub reason: &'static str,
    pub why: String,
}

/// What `strip-picture-metadata` found and removed (on a dry run: would remove).
#[derive(Debug, Clone, Serialize, Default)]
pub struct MetadataReport {
    pub dry_run: bool,
    /// Pictures at the remote head: each full picture with its thumbnail counts once (a
    /// thumbnail whose picture is not there counts on its own).
    pub pictures: usize,
    /// Of these, how many carry hidden data (in the picture or its thumbnail): EXIF beyond the
    /// orientation, XMP, IPTC, comments, text chunks, data after the end of the image.
    pub with_hidden_data: usize,
    /// Of these, how many say where they were taken (EXIF GPS, GPS fields in XMP or text).
    pub with_location: usize,
    /// Pictures cleaned (on a dry run: that would be), in path order.
    pub cleaned: Vec<MetadataCleaned>,
    /// Recipe files whose picture references were changed to the cleaned pictures' new names.
    pub recipes_updated: Vec<String>,
    /// Pictures left exactly as they are, with the reason, in path order.
    pub skipped: Vec<MetadataSkipped>,
    /// The commit (not on a dry run, or when nothing was cleaned).
    pub commit: Option<String>,
}

/// One picture `strip-picture-metadata` cleaned.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct MetadataCleaned {
    /// The picture's path before (its thumbnail's, for a thumbnail without its picture).
    pub path: String,
    /// Its path after: a full picture is named by its content, so a cleaned one gets a new
    /// name (and its thumbnail with it); a thumbnail cleaned alone keeps its name.
    pub new_path: String,
    /// The removed data said where the picture was taken.
    pub location: bool,
}

/// One picture `strip-picture-metadata` left as it is.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct MetadataSkipped {
    pub path: String,
    /// `unreadable`: larger than the server reads, or it cannot be read from the repository.
    /// `damaged`: its structure cannot be followed (or it is not what its name says), so
    /// nothing can be removed safely. `references`: a recipe mentions it in a way that cannot
    /// be changed safely (not as a picture path, not UTF-8 text, or too large to check).
    /// `changed`: the repository changed while the pictures were read. `why` says more.
    pub reason: &'static str,
    pub why: String,
}

/// Picture paths whose file the work tree now holds or no longer holds (part of a save).
#[derive(Debug, Clone, Default)]
pub(super) struct StagedPictures {
    /// Pending pictures (and thumbnails) copied into the work tree; removed from the pending
    /// area once the save is published and indexed.
    pub consumed: Vec<PicturePath>,
    /// Picture files removed from the work tree because nothing references them any more.
    pub removed: Vec<String>,
}

/// An upload that passed the checks, with the SHA-256 of the picture (its name).
struct CheckedUpload {
    full: images::CheckedPicture,
    thumb: Option<images::CheckedPicture>,
    hash: String,
}

impl CheckedUpload {
    fn new(full: images::CheckedPicture, thumb: Option<images::CheckedPicture>) -> Self {
        let hash = images::content_hash(&full.bytes);
        CheckedUpload { full, thumb, hash }
    }
}

/// Pictures larger than this are streamed from their own `git cat-file` process instead of
/// being read into memory (and are never cached).
pub const STREAM_ABOVE: u64 = 1024 * 1024;

/// The picture files at `rev` (regular files under `images/` matching the pattern), with the
/// width and height read from each new blob's header. Rows in `known` with the same blob are
/// reused, so only new files are read (at most [`images::HEADER_BYTES`] each). Blobs larger
/// than [`images::MAX_PICTURE_BLOB_BYTES`] are left out (never read, never served), and so are
/// files whose first bytes do not match the media type of their extension: a row in
/// `image_files` means the file passed that check, so `GET /images/...` may answer a
/// conditional request from the row alone.
///
/// The new headers are read through the pool, at most `readers` at a time (the pool's worker
/// count, so the indexer never fills the pool's queue).
pub(super) async fn picture_rows(
    blobs: &Arc<BlobPool>,
    entries: &HashMap<String, TreeEntry>,
    known: &HashMap<String, ImageFileRow>,
    readers: usize,
) -> AppResult<Vec<ImageFileRow>> {
    let mut rows = vec![];
    let mut to_read: Vec<(String, String, PicturePath, u64)> = vec![];
    for (path, e) in entries {
        let Some(pp) = PicturePath::parse(path) else { continue };
        if !e.is_regular_file() {
            continue;
        }
        let size = e.size.unwrap_or(u64::MAX);
        if size > images::MAX_PICTURE_BLOB_BYTES {
            tracing::warn!(path = %path, size, "picture file larger than the cap; not served");
            continue;
        }
        if let Some(k) = known.get(path).filter(|k| k.blob_sha == e.sha) {
            rows.push(k.clone());
            continue;
        }
        to_read.push((path.clone(), e.sha.clone(), pp, size));
    }
    // dropping the set (an error) aborts the reads still running
    let mut running = tokio::task::JoinSet::new();
    let mut read: Vec<Option<ImageFileRow>> = Vec::with_capacity(to_read.len());
    let finish = |r: Result<AppResult<Option<ImageFileRow>>, tokio::task::JoinError>| r.map_err(|e| AppError::Internal(format!("picture header read: {e}")))?;
    for (path, sha, pp, size) in to_read {
        if running.len() >= readers.max(1) {
            if let Some(r) = running.join_next().await {
                read.push(finish(r)?);
            }
        }
        let blobs = blobs.clone();
        running.spawn(async move {
            // the size from the tree listing lets a large picture's header be read without
            // costing (killing) a pool worker
            let head = blobs.read_prefix_sized(&sha, Some(size), images::HEADER_BYTES).await?.unwrap_or_default();
            if images::sniff(&head) != Some(pp.media_type) {
                // never served (the bytes are not what the name says), so not a picture file
                tracing::warn!(path = %path, "picture content does not match its extension; not indexed or served");
                return Ok(None);
            }
            let dims = images::dimensions(&head);
            Ok(Some(ImageFileRow {
                hash: pp.hash.clone(),
                is_thumb: pp.thumb,
                path,
                blob_sha: sha,
                bytes: size as i64,
                width: dims.map(|d| d.0 as i32),
                height: dims.map(|d| d.1 as i32),
            }))
        });
    }
    while let Some(r) = running.join_next().await {
        read.push(finish(r)?);
    }
    rows.extend(read.into_iter().flatten());
    rows.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(rows)
}

impl AppService {
    /// The pending picture area.
    pub fn pending_images(&self) -> PendingStore {
        let c = &self.cfg.images;
        PendingStore::new(self.cfg.pending_dir(), Duration::from_secs(c.pending_ttl_secs), c.pending_max_bytes)
    }

    /// Delete expired pending pictures (run by the poller and before each upload).
    pub fn sweep_pending_images(&self) -> usize {
        let n = self.pending_images().sweep();
        if n > 0 {
            tracing::info!(removed = n, "expired pending pictures deleted");
        }
        n
    }

    /// `POST /api/images`: check the picture (and thumbnail) and keep it in the pending area,
    /// or report that the repository already has it. Returns (created, answer): `created` is
    /// false when the picture was already in the repository (200 instead of 201).
    ///
    /// The base64 decoding, the checks and the SHA-256 run on the blocking pool under a permit
    /// of [`crate::blocking::PICTURE`]; no lock is held. See [`Self::keep_checked`] for the rest.
    pub async fn upload_image(&self, req: ImageUpload) -> AppResult<(bool, ImageUploaded)> {
        let (max, max_thumb) = (self.cfg.images.max_bytes, self.cfg.images.max_thumb_bytes);
        let checked = crate::blocking::run(&crate::blocking::PICTURE, move || -> AppResult<CheckedUpload> {
            let full = images::check_upload(&req.media_type, &req.data, max, "picture")?;
            let thumb = match &req.thumb {
                Some(t) => Some(images::check_upload(&t.media_type, &t.data, max_thumb, "thumbnail")?),
                None => None,
            };
            Ok(CheckedUpload::new(full, thumb))
        })
        .await??;
        self.keep_checked(checked).await
    }

    /// [`Self::upload_image`] for picture bytes the server already holds (a picture made by AI,
    /// a picture fetched for a draft), without encoding them to base64 and decoding them again.
    /// Exactly the same checks run, in the same order, with the same refusals ([`images::check_raw`]
    /// shares them with the upload's [`images::check_upload`]), and the picture is kept the same
    /// way. Not reachable over HTTP or MCP.
    pub async fn upload_image_raw(&self, bytes: Vec<u8>, media_type: &str, thumb: Option<(Vec<u8>, &str)>) -> AppResult<(bool, ImageUploaded)> {
        let (max, max_thumb) = (self.cfg.images.max_bytes, self.cfg.images.max_thumb_bytes);
        let media_type = media_type.to_string();
        let thumb = thumb.map(|(b, mt)| (b, mt.to_string()));
        let checked = crate::blocking::run(&crate::blocking::PICTURE, move || -> AppResult<CheckedUpload> {
            let full = images::check_raw(&media_type, bytes, max, "picture")?;
            let thumb = match thumb {
                Some((b, mt)) => Some(images::check_raw(&mt, b, max_thumb, "thumbnail")?),
                None => None,
            };
            Ok(CheckedUpload::new(full, thumb))
        })
        .await??;
        self.keep_checked(checked).await
    }

    /// The part of an upload after the checks: is the picture already in the repository (at
    /// the indexed commit)? If not, keep it in the pending area; keep the thumbnail unless the
    /// picture has one already (in the repository, or pending). When the upload has no
    /// thumbnail and the picture has none either, one is made from the picture
    /// ([`crate::imagegen::thumbnail`]): `POST /api/images` and `images_upload` without
    /// `thumb`, and the pictures drafts fetch, all end here. The thumbnail is pending like any
    /// uploaded one, also for a picture already in the repository (the next save that
    /// references it commits it).
    ///
    /// The file work (one sweep of the pending area that also yields its total size, the
    /// stores with their fsync and rename, and making a missing thumbnail) runs in one call on the blocking pool on
    /// the picture lane ([`crate::blocking::run_picture`]; alone when a large picture is to be
    /// decoded for its thumbnail); no lock is held. A dropped request does not
    /// stop a store that has started; the file is complete or absent either way (temporary
    /// file, fsync, rename), and an unused pending file expires.
    async fn keep_checked(&self, checked: CheckedUpload) -> AppResult<(bool, ImageUploaded)> {
        let CheckedUpload { full, thumb, hash } = checked;
        let path = PicturePath::full(&hash, full.media_type);
        let in_repo = db::image_file(&self.pool, &path.repo_path()).await?.is_some();
        let repo_thumb: Option<String> = if in_repo { db::picture_info(&self.pool, &[path.repo_path()]).await?.remove(&path.repo_path()).and_then(|i| i.thumb) } else { None };
        let (bytes, width, height) = (full.bytes.len(), full.width, full.height);
        let max_thumb = self.cfg.images.max_thumb_bytes;
        let store = self.pending_images();
        let p2 = path.clone();
        // a thumbnail may be made from the picture: then the work is admitted as its decode
        // needs (a large picture alone on the lane); a picture over the decode limits is stored
        // as sent, without a thumbnail
        let gate = if thumb.is_none() && repo_thumb.is_none() { crate::imagegen::gate_for(&full.bytes) } else { crate::blocking::PictureGate::Ordinary };
        let thumb_path = crate::blocking::run_picture_or(gate, move || -> AppResult<Option<String>> {
            // at most one walk of the directory, and only when a new file is stored: expired
            // files go, and the total of what stays is the starting point of the size cap for
            // both stores below. An upload that stores nothing new (the picture is in the
            // repository or already pending, the thumbnail too) walks nothing; the poller's
            // sweep removes expired files meanwhile.
            let mut total: Option<u64> = None;
            let walk_before_new = |p: &PicturePath, total: &mut Option<u64>| {
                if total.is_none() && !store.contains(p) {
                    *total = Some(store.sweep_total().1);
                }
            };
            if !in_repo {
                walk_before_new(&p2, &mut total);
                store.store_counted(&p2, &full.bytes, &mut total)?;
            }
            if repo_thumb.is_some() {
                return Ok(repo_thumb);
            }
            // one thumbnail per picture: keep a pending one that is already there
            if let Some(existing) = store.thumb_of(&p2.hash) {
                if thumb.is_some() {
                    store.store_counted(&existing, &[], &mut total)?; // refresh its time (it exists)
                }
                return Ok(Some(existing.repo_path()));
            }
            // the client's thumbnail wins; without one the server makes it from the picture
            // (which stays as it is). A picture that is its own thumbnail gets none, and one
            // that cannot be decoded is kept without one.
            let (tmt, tbytes, made) = match thumb {
                Some(t) => (t.media_type, t.bytes, false),
                None => match crate::imagegen::thumbnail(&full.bytes, max_thumb) {
                    Ok(Some(t)) => (MediaType::Jpeg, t.bytes, true),
                    Ok(None) => return Ok(None),
                    Err(why) => {
                        tracing::info!(path = %p2.repo_path(), why = %why, "no thumbnail was made for the picture");
                        return Ok(None);
                    }
                },
            };
            drop(full);
            let tp = PicturePath::thumbnail(&p2.hash, tmt);
            walk_before_new(&tp, &mut total);
            match store.store_counted(&tp, &tbytes, &mut total) {
                Ok(_) => Ok(Some(tp.repo_path())),
                // the upload did not ask for a thumbnail: a full pending area costs it the
                // thumbnail, not the picture
                Err(e) if made => {
                    tracing::info!(path = %p2.repo_path(), error = %e, "the thumbnail made for the picture was not stored");
                    Ok(None)
                }
                Err(e) => Err(e),
            }
        }, |e| AppError::Internal(e.to_string()))
        .await??;
        Ok((!in_repo, ImageUploaded { path: path.repo_path(), thumb: thumb_path, bytes, width, height, pending: !in_repo }))
    }

    /// `GET /images/<hh>/<file>`: the picture from the repository at the indexed commit, else
    /// from the pending area. `None` for anything else (wrong pattern, unknown, too large,
    /// content that does not match the extension).
    ///
    /// `if_none_match` is the request's header. For a file in the index it is answered from
    /// the `image_files` row before anything is read: the row exists only for a regular file at
    /// the indexed commit whose first bytes passed the magic-number check when it was indexed.
    /// A pending file is read and checked first. The `ETag` of a full picture is its hash (in
    /// the path); of a thumbnail an opaque value that changes with its bytes (the blob sha in
    /// the repository, the SHA-256 of the bytes in the pending area).
    ///
    /// `version` is the `v` of the query. A thumbnail in the index whose blob sha starts with it
    /// is served `immutable` ([`images::thumb_url`] puts it there); any other thumbnail (no `v`,
    /// a stale one, or a pending file) keeps `no-cache`. Full pictures ignore it.
    pub async fn serve_image(&self, hh: &str, file: &str, if_none_match: Option<&str>, version: Option<&str>) -> AppResult<Option<ServedImage>> {
        let rel = format!("{}/{hh}/{file}", images::IMAGES_DIR);
        let Some(pp) = PicturePath::parse(&rel) else { return Ok(None) };
        let matches = |etag: &str| if_none_match.is_some_and(|v| crate::assets::none_match(v, etag));
        let open = self.cfg.access.level(crate::access::Group::Read) == crate::access::Level::Anyone;
        let served = |etag: String, immutable: bool, body: ImageBody| ServedImage { media_type: pp.media_type, etag, cache_control: cache_control(immutable, open), body };
        let not_served = || {
            tracing::warn!(path = %rel, "picture content does not match its extension; not served");
            Ok(None)
        };
        let cap = images::MAX_PICTURE_BLOB_BYTES as usize;
        if let Some((sha, size)) = db::image_file(&self.pool, &rel).await?
            && (size as u64) <= images::MAX_PICTURE_BLOB_BYTES
        {
            let size = size as u64;
            let etag = if pp.thumb { format!("\"{sha}\"") } else { format!("\"{}\"", pp.hash) };
            let immutable = !pp.thumb || version.is_some_and(|v| images::thumb_version_matches(v, &sha));
            let served = |etag: String, body: ImageBody| served(etag, immutable, body);
            if matches(&etag) {
                return Ok(Some(served(etag, ImageBody::NotModified)));
            }
            if size > STREAM_ABOVE {
                if let Some(st) = self.blobs.stream(&sha, size).await? {
                    if images::sniff(&st.head) != Some(pp.media_type) {
                        return not_served();
                    }
                    return Ok(Some(served(etag, ImageBody::Stream(st))));
                }
            } else if let Some(bytes) = self.blobs.read(&sha, STREAM_ABOVE, true).await? {
                if images::sniff(&bytes) != Some(pp.media_type) {
                    return not_served();
                }
                return Ok(Some(served(etag, ImageBody::Bytes(bytes))));
            }
        }
        let store = self.pending_images();
        let p2 = pp.clone();
        let bytes = tokio::task::spawn_blocking(move || store.read(&p2, cap as u64)).await.map_err(|e| AppError::Internal(e.to_string()))?;
        let Some(bytes) = bytes else { return Ok(None) };
        if images::sniff(&bytes) != Some(pp.media_type) {
            return not_served();
        }
        let etag = if pp.thumb { format!("\"{}\"", images::content_hash(&bytes)) } else { format!("\"{}\"", pp.hash) };
        let body = if matches(&etag) { ImageBody::NotModified } else { ImageBody::Bytes(bytes.into()) };
        // a pending thumbnail has no version: its address names no bytes, so it is revalidated
        Ok(Some(served(etag, !pp.thumb, body)))
    }

    /// Width, height and thumbnail of each path: from the index, else from the pending area.
    pub(super) async fn picture_info_with_pending(&self, paths: &[String]) -> AppResult<HashMap<String, PictureInfo>> {
        let mut info = db::picture_info(&self.pool, paths).await?;
        let missing: Vec<PicturePath> = paths.iter().filter(|p| !info.contains_key(*p)).filter_map(|p| PicturePath::parse(p)).collect();
        if !missing.is_empty() {
            let store = self.pending_images();
            let found = tokio::task::spawn_blocking(move || missing.into_iter().filter_map(|p| store.info(&p).map(|i| (p.repo_path(), i))).collect::<Vec<_>>())
                .await
                .map_err(|e| AppError::Internal(e.to_string()))?;
            info.extend(found);
        }
        Ok(info)
    }

    /// The picture fields of a preview: references resolved against the index and the
    /// pending area; a reference found in neither is reported as an error (the save would
    /// answer `image_not_found` unless the recipe already referenced it).
    /// `recipe` is the preview's own parse of `preview.source` (`None`: it did not parse).
    pub(super) async fn preview_pictures(&self, preview: &mut RecipePreview, recipe: Option<&crate::cooklang::Recipe>) -> AppResult<()> {
        let Some(recipe) = recipe else { return Ok(()) };
        let pics = images::pictures_of(recipe);
        let all = pics.all();
        let info = self.picture_info_with_pending(&all).await?;
        preview.image = pics.main.as_deref().map(|m| {
            let mut r = images::resolve_one(m, &info);
            r.generated = pics.main_generated;
            r
        });
        preview.images = images::resolve_list(&pics.gallery, &info);
        preview.external_images = pics.external.clone();
        preview.source_images = images::resolve_list(&pics.sources, &info);
        images::resolve_steps(&mut preview.steps, &info);
        for p in all.iter().filter(|p| !info.contains_key(*p)) {
            preview.errors.push(crate::models::PreviewError {
                line: None,
                column: None,
                message: format!("picture {p} is neither in the repository nor uploaded (pending); upload it with POST /api/images"),
            });
        }
        Ok(())
    }

    /// The picture part of a save, run inside the write lock after the recipe file was
    /// written to (or removed from) the work tree. `old` is the recipe's text at `base`,
    /// `new` the text being saved (`None` for a delete).
    ///
    /// * More distinct pictures than `IMAGE_MAX_PER_RECIPE`: 422 `too_many_images` (only
    ///   when the save adds references; an existing over-full recipe can still be edited).
    /// * A referenced picture missing from the tree at `base` is copied from the pending area
    ///   (with its pending thumbnail); a NEW reference found in neither place is 422
    ///   `image_not_found`. A reference the recipe already had is tolerated even if dangling.
    /// * A pending thumbnail is added for a picture already in the tree that has none.
    /// * Pictures the recipe referenced before and no longer does are removed (with every
    ///   thumbnail of the same picture) unless another `.cook` file at `base` mentions their
    ///   hash. Any other file that cannot be read keeps every candidate.
    pub(super) async fn stage_pictures(&self, repo: &LockedRepo<'_>, base: &str, recipe_path: &str, old: Option<&str>, new: Option<&str>) -> AppResult<StagedPictures> {
        self.stage_pictures_with(repo, base, recipe_path, old, new, &HashSet::new()).await
    }

    /// [`Self::stage_pictures`], where `restored` names pictures the caller has already
    /// written to the work tree (a restore brings them back from an older commit, with their
    /// thumbnails): they count as present and are neither looked up in the pending area nor
    /// refused.
    pub(super) async fn stage_pictures_with(
        &self,
        repo: &LockedRepo<'_>,
        base: &str,
        recipe_path: &str,
        old: Option<&str>,
        new: Option<&str>,
        restored: &HashSet<String>,
    ) -> AppResult<StagedPictures> {
        let old_p = old.map(images::pictures_of_text).unwrap_or_default();
        let new_p = new.map(images::pictures_of_text).unwrap_or_default();
        let (old_refs, new_refs) = (old_p.all(), new_p.all());
        let mut staged = StagedPictures::default();
        if old_refs.is_empty() && new_refs.is_empty() {
            return Ok(staged);
        }
        let max = self.cfg.images.max_per_recipe;
        if new_refs.len() > max && new_refs.len() > old_refs.len() {
            return Err(AppError::ImageRefused {
                code: "too_many_images",
                message: format!("the recipe references {} pictures; the limit is {max} (IMAGE_MAX_PER_RECIPE). Nothing was saved", new_refs.len()),
                image: None,
            });
        }
        // pictures may be removed only when the recipe lets go of some: then the `.cook` entries
        // are needed as well, and one `git ls-tree` of the whole tree gives both
        let may_remove = {
            let new_set: HashSet<&String> = new_refs.iter().collect();
            old_refs.iter().any(|r| !new_set.contains(r))
        };
        let (cook_entries, tree) = if may_remove {
            let (cook, pictures) = repo.ls_tree_index(base).await?;
            (Some(cook), pictures)
        } else {
            (None, repo.ls_tree_pictures(base).await?)
        };
        let in_tree = |p: &str| tree.get(p).is_some_and(|e| e.is_regular_file());
        let thumb_in_tree = |hash: &str| MediaType::ALL.iter().any(|mt| in_tree(&PicturePath::thumbnail(hash, *mt).repo_path()));
        let store = self.pending_images();
        let old_set: HashSet<&String> = old_refs.iter().collect();
        // The pending files are read, hashed and sniffed on the blocking pool, one call per
        // reference ([`crate::blocking::unbounded`]: the caller holds the repository lock, which
        // already keeps this to one save at a time per repository, and the lock stays held
        // around each call as it was around the same work before). A dropped request leaves
        // at most one read of the pending area running; it changes nothing.
        let pending_thumb = |store: &PendingStore, hash: &str| store.thumb_of(hash).and_then(|t| store.read(&t, images::MAX_PICTURE_BLOB_BYTES).map(|b| (t, b)));
        for r in &new_refs {
            let Some(pp) = PicturePath::parse(r) else { continue };
            if in_tree(r) {
                if !thumb_in_tree(&pp.hash) {
                    let (store, hash) = (store.clone(), pp.hash.clone());
                    if let Some((t, b)) = crate::blocking::unbounded(move || pending_thumb(&store, &hash)).await? {
                        repo.write_picture(&t.repo_path(), &b).await?;
                        staged.consumed.push(t);
                    }
                }
                continue;
            }
            if restored.contains(r) {
                continue;
            }
            if tree.contains_key(r) {
                // a symbolic link or submodule at a picture path: never written over
                return Err(AppError::BadRequest(format!("{r} exists in the repository but is not a regular file; refusing to use it")));
            }
            let want_thumb = !thumb_in_tree(&pp.hash);
            let (store2, pp2) = (store.clone(), pp.clone());
            // the pending picture when it is intact (its hash and type match its name), and
            // then its pending thumbnail when the tree has none
            let pending = crate::blocking::unbounded(move || {
                let b = store2.read(&pp2, images::MAX_PICTURE_BLOB_BYTES).filter(|b| images::content_hash(b) == pp2.hash && images::sniff(b) == Some(pp2.media_type))?;
                let t = if want_thumb { pending_thumb(&store2, &pp2.hash) } else { None };
                Some((b, t))
            })
            .await?;
            match pending {
                Some((b, thumb)) => {
                    repo.write_picture(r, &b).await?;
                    staged.consumed.push(pp.clone());
                    if let Some((t, tb)) = thumb {
                        repo.write_picture(&t.repo_path(), &tb).await?;
                        staged.consumed.push(t);
                    }
                }
                _ if old_set.contains(r) => {
                    tracing::warn!(recipe = %recipe_path, picture = %r, "recipe keeps a reference to a picture that is not in the repository");
                }
                _ => {
                    return Err(AppError::ImageRefused {
                        code: "image_not_found",
                        message: format!("picture {r} is neither in the repository nor uploaded (pending; uploads expire after IMAGES_PENDING_TTL_SECS); upload it with POST /api/images and save again. Nothing was saved"),
                        image: Some(r.clone()),
                    });
                }
            }
        }
        // removal candidates: pictures this recipe let go of, present in the tree
        let new_set: HashSet<&String> = new_refs.iter().collect();
        let candidates: Vec<PicturePath> = old_refs.iter().filter(|r| !new_set.contains(r) && in_tree(r)).filter_map(|r| PicturePath::parse(r)).collect();
        if candidates.is_empty() {
            return Ok(staged);
        }
        let cook_entries = match cook_entries {
            Some(c) => c,
            None => repo.ls_tree_entries(base).await?,
        };
        let others: Vec<(String, TreeEntry)> = cook_entries.into_iter().filter(|(p, _)| p != recipe_path).collect();
        let Ok(mentioned) = self.hashes_mentioned(repo, base, &others, Some(recipe_path), candidates.iter().map(|c| c.hash.clone()).collect()).await? else {
            return Ok(staged);
        };
        for c in candidates {
            if mentioned.contains(&c.hash) {
                continue;
            }
            for (p, e) in &tree {
                if PicturePath::parse(p).is_some_and(|q| q.hash == c.hash) && e.is_regular_file() {
                    repo.remove_picture(p).await?;
                    staged.removed.push(p.clone());
                }
            }
        }
        staged.removed.sort();
        Ok(staged)
    }

    /// Which of `hashes` appear anywhere in the content at `rev` of the given `.cook` files
    /// (path, tree entry at `rev`; `exclude` is the one `.cook` path left out of `files`).
    /// `Err(reason)` declines: some regular file is too large to read (checked first, from
    /// the tree entries alone), or the search failed. Callers then remove nothing.
    ///
    /// Entries that are not regular files are never read, as before. The search is one
    /// `git grep` over the blobs at `rev` (the same content the earlier read of every blob
    /// saw; the work tree is not looked at): fixed strings (`-F`), binary files included
    /// (`-a`), patterns on standard input (`-f -`, any number of them), `.cook` pathspecs
    /// with the excluded path as a literal pathspec, listing the files that mention any
    /// hash (`-l -z`). Only those files are then read, and which hash each mentions is
    /// decided by the same comparison as before (on the text with invalid UTF-8 replaced,
    /// which leaves ASCII hashes intact). Files outside `files` that the pathspec reaches
    /// are ignored. Exit status 1 is "nothing found"; any other failure declines.
    pub(super) async fn hashes_mentioned(
        &self,
        repo: &LockedRepo<'_>,
        rev: &str,
        files: &[(String, TreeEntry)],
        exclude: Option<&str>,
        hashes: HashSet<String>,
    ) -> AppResult<Result<HashSet<String>, &'static str>> {
        const TOO_LARGE: &str = "a recipe file is too large to check for picture references";
        const FAILED: &str = "the check for picture references failed";
        let max = self.cfg.security.index_max_file_bytes;
        let mut readable: HashMap<&str, &str> = HashMap::new();
        for (path, e) in files {
            if !e.is_regular_file() {
                continue; // never read; not a recipe the server shows
            }
            match e.size {
                Some(n) if n <= max => {
                    readable.insert(path.as_str(), e.sha.as_str());
                }
                _ => {
                    tracing::warn!(path = %path, "a recipe file is too large to check for picture references; no picture is removed");
                    return Ok(Err(TOO_LARGE));
                }
            }
        }
        let mut found = HashSet::new();
        if readable.is_empty() || hashes.is_empty() {
            return Ok(Ok(found));
        }
        // an empty pattern would match every file; no picture hash is empty, but keep the
        // earlier answer for it (every text contains "")
        let patterns: Vec<&str> = hashes.iter().map(String::as_str).filter(|h| !h.is_empty()).collect();
        if patterns.len() < hashes.len() {
            found.insert(String::new());
        }
        if patterns.is_empty() {
            return Ok(Ok(found));
        }
        let listed = match grep_files(repo.dir(), rev, &patterns, exclude).await {
            Ok(l) => l,
            Err(e) => {
                tracing::warn!(error = %e, "searching the recipe files for picture references failed; no picture is removed");
                return Ok(Err(FAILED));
            }
        };
        let mut shas: Vec<String> = listed.iter().filter_map(|p| readable.get(p.as_str())).map(|s| s.to_string()).collect();
        shas.sort();
        shas.dedup();
        let blobs = match read_blobs(repo.dir(), &shas).await {
            Ok(b) => b,
            Err(e) => {
                tracing::warn!(error = %e, "reading the recipe files that mention a picture failed; no picture is removed");
                return Ok(Err(FAILED));
            }
        };
        for b in blobs.values() {
            let text = String::from_utf8_lossy(b);
            for h in &patterns {
                if !found.contains(*h) && text.contains(h) {
                    found.insert(h.to_string());
                }
            }
            if found.len() == hashes.len() {
                break;
            }
        }
        Ok(Ok(found))
    }

    /// Remove consumed pending pictures after a published, indexed save. The removals run on
    /// the blocking pool (no lock is held; the caller released the repository lock); a
    /// dropped request does not stop them.
    pub(super) async fn release_pending(&self, consumed: Vec<PicturePath>) {
        if consumed.is_empty() {
            return;
        }
        let store = self.pending_images();
        let removed = crate::blocking::unbounded(move || {
            for p in &consumed {
                store.remove(p);
            }
        })
        .await;
        if let Err(e) = removed {
            tracing::warn!(error = %e, "removing used pending pictures failed; they expire later");
        }
    }

    /// Remove picture files that no `.cook` file at the remote head mentions (by hash), in one
    /// commit. Bulk operations, imports and edits made outside this server (Forgejo) do no
    /// picture clean-up; this is the clean-up for them. With `dry_run` nothing is changed.
    pub async fn gc_images(&self, dry_run: bool) -> AppResult<GcReport> {
        let op_id = format!("op-{}", uuid::Uuid::new_v4());
        let repo = self.git.lock().await?;
        self.prepare_clone(&repo, Some(&op_id)).await?;
        let base = repo.remote_head().await?;
        let tree = repo.ls_tree_pictures(&base).await?;
        let pictures: Vec<(String, PicturePath)> =
            tree.iter().filter(|(_, e)| e.is_regular_file()).filter_map(|(p, _)| PicturePath::parse(p).map(|pp| (p.clone(), pp))).collect();
        let mut report = GcReport { dry_run, ..Default::default() };
        if pictures.is_empty() {
            return Ok(report);
        }
        let hashes: HashSet<String> = pictures.iter().map(|(_, p)| p.hash.clone()).collect();
        let cooks: Vec<(String, TreeEntry)> = repo.ls_tree_entries(&base).await?.into_iter().collect();
        let mentioned = match self.hashes_mentioned(&repo, &base, &cooks, None, hashes).await? {
            Ok(m) => m,
            Err(reason) => {
                report.skipped_reason = Some(reason.into());
                return Ok(report);
            }
        };
        report.unreferenced = pictures.iter().filter(|(_, p)| !mentioned.contains(&p.hash)).map(|(path, _)| path.clone()).collect();
        report.unreferenced.sort();
        if dry_run || report.unreferenced.is_empty() {
            return Ok(report);
        }
        for p in &report.unreferenced {
            repo.remove_picture(p).await?;
        }
        let caller = self.caller.clone();
        let trailers = OpTrailers { op_id: op_id.clone(), caller: caller.principal.clone(), op_type: "gc_images".into(), request_hash: String::new() };
        let message = format!("Remove {} unreferenced picture file(s)", report.unreferenced.len());
        let Some(local) = repo.commit(&message, caller.uid.as_deref(), Some(&trailers)).await? else {
            return Ok(report);
        };
        match self.bulk_push(&repo, &local, &op_id).await? {
            Some(c) => {
                report.commit = Some(c);
                let _ = self.index_after_push(&repo).await;
            }
            None => {
                return Err(AppError::stale(
                    "the recipe repository changed while removing unreferenced pictures; nothing was removed, run it again",
                    crate::error::ConflictDetails { reason: "remote_busy".into(), operation_id: Some(op_id), ..Default::default() },
                ));
            }
        }
        Ok(report)
    }

    /// `simmer make-thumbnails`: give every full picture file at the remote head that has no
    /// thumbnail one, made from it ([`crate::imagegen::thumbnail`]; the picture is not
    /// changed), all in one commit (trailer `Op-Type: make_thumbnails`); the one-time pass for
    /// pictures stored before the server made thumbnails itself, or pushed to the git server by
    /// hand. With `dry_run` nothing is written.
    ///
    /// Every picture file matching the path pattern counts, referenced or not: telling them
    /// apart needs a search of every recipe file, and a picture no recipe uses is `gc-images`'
    /// business (which removes its thumbnail with it). A picture that is its own thumbnail, one
    /// larger than the server decodes, or one that cannot be decoded, is reported in `skipped`
    /// and does not fail the run (a dry run reports them the same way).
    ///
    /// The repository lock is held only to fetch and list the pictures, and later to write and
    /// commit: the pictures are read and their thumbnails made in between, without the lock,
    /// one at a time on the blocking pool on the picture lane ([`crate::blocking::run_picture`];
    /// a large picture alone), and
    /// kept in a private temporary directory under the data directory (never the collection in
    /// memory). Under the lock again, the fetched head is listed anew and only the thumbnails
    /// whose picture is still there without a thumbnail are written (the others are `skipped`,
    /// `changed`). A second run finds nothing to make and commits nothing.
    pub async fn make_thumbnails(&self, dry_run: bool) -> AppResult<ThumbnailsReport> {
        let op_id = format!("op-{}", uuid::Uuid::new_v4());
        let mut report = ThumbnailsReport { dry_run, ..Default::default() };
        // 1. under the lock: the pictures at the fetched head that have no thumbnail
        let todo: Vec<(String, PicturePath, TreeEntry)> = {
            let repo = self.git.lock().await?;
            self.prepare_clone(&repo, Some(&op_id)).await?;
            let base = repo.remote_head().await?;
            without_thumbnail(&repo.ls_tree_pictures(&base).await?)
        };
        // 2. without the lock: read each picture and make its thumbnail
        let tmp = if dry_run || todo.is_empty() {
            None
        } else {
            let data_dir = self.cfg.data_dir.clone();
            Some(
                crate::blocking::unbounded(move || -> std::io::Result<tempfile::TempDir> {
                    std::fs::create_dir_all(&data_dir)?;
                    tempfile::Builder::new().prefix(".thumbnails-").tempdir_in(&data_dir)
                })
                .await??,
            )
        };
        let max_thumb = self.cfg.images.max_thumb_bytes;
        for (path, pp, entry) in todo {
            let size = entry.size.unwrap_or(0);
            let skip = |reason: &'static str, why: String, dims: Option<(u32, u32)>| ThumbnailSkipped { path: path.clone(), bytes: size, width: dims.map(|d| d.0), height: dims.map(|d| d.1), reason, why };
            if size > images::MAX_PICTURE_BLOB_BYTES {
                report.skipped.push(skip("unreadable", format!("the file is larger than {} bytes; it is never read", images::MAX_PICTURE_BLOB_BYTES), None));
                continue;
            }
            let bytes = match self.blobs.read(&entry.sha, images::MAX_PICTURE_BLOB_BYTES, false).await {
                Ok(Some(b)) => b,
                Ok(None) => {
                    report.skipped.push(skip("unreadable", "the file cannot be read from the repository".into(), None));
                    continue;
                }
                Err(e) => {
                    tracing::warn!(path = %path, error = %e, "make-thumbnails: reading the picture failed");
                    report.skipped.push(skip("unreadable", "the file cannot be read from the repository".into(), None));
                    continue;
                }
            };
            let dest = tmp.as_ref().map(|t| t.path().join(format!("{}.jpg", pp.hash)));
            let expected = pp.media_type;
            let gate = crate::imagegen::gate_for(&bytes);
            let made = crate::blocking::run_picture(gate, move || -> std::io::Result<(Option<(u32, u32)>, Result<bool, String>)> {
                let dims = images::dimensions(&bytes);
                if images::sniff(&bytes) != Some(expected) {
                    return Ok((dims, Err(format!("the file is not a {} picture", expected.ext()))));
                }
                Ok(match crate::imagegen::thumbnail(&bytes, max_thumb) {
                    Ok(Some(t)) => {
                        if let Some(dest) = dest {
                            drop(bytes);
                            std::fs::write(dest, &t.bytes)?;
                        }
                        (dims, Ok(true))
                    }
                    Ok(None) => (dims, Ok(false)),
                    Err(why) => (dims, Err(why)),
                })
            })
            .await??;
            match made {
                (Some((w, h)), Ok(true)) => {
                    report.made.push(ThumbnailMade { thumb: PicturePath::thumbnail(&pp.hash, MediaType::Jpeg).repo_path(), path: path.clone(), bytes: size, width: w, height: h })
                }
                (dims, Ok(true)) => report.skipped.push(skip("unreadable", "the picture's header cannot be read (width and height)".into(), dims)),
                (dims, Ok(false)) => report.skipped.push(skip(
                    "small",
                    format!("it is its own thumbnail: at most {} px on its longest side and {max_thumb} bytes", crate::imagegen::THUMB_MAX_SIDE),
                    dims,
                )),
                (dims, Err(why)) => {
                    tracing::info!(path = %path, why = %why, "make-thumbnails: no thumbnail for the picture");
                    // a picture over the decode limits stays as it is (and is served); only its
                    // thumbnail is not made
                    let reason = if crate::imagegen::is_too_large(&why) { "too_large" } else { "unreadable" };
                    report.skipped.push(skip(reason, why, dims));
                }
            }
        }
        if dry_run || report.made.is_empty() {
            return Ok(report);
        }
        let tmp = tmp.ok_or_else(|| AppError::Internal("make-thumbnails: no temporary directory".into()))?;
        // 3. under the lock again: write what still fits the head, commit, push, index
        let repo = self.git.lock().await?;
        self.prepare_clone(&repo, Some(&op_id)).await?;
        let head = repo.remote_head().await?;
        let still: HashSet<String> = without_thumbnail(&repo.ls_tree_pictures(&head).await?).into_iter().map(|(p, _, _)| p).collect();
        let mut written = Vec::with_capacity(report.made.len());
        for m in std::mem::take(&mut report.made) {
            if !still.contains(&m.path) {
                report.skipped.push(ThumbnailSkipped {
                    path: m.path,
                    bytes: m.bytes,
                    width: Some(m.width),
                    height: Some(m.height),
                    reason: "changed",
                    why: "the repository changed meanwhile: the picture is gone or has a thumbnail now".into(),
                });
                continue;
            }
            let hash = PicturePath::parse(&m.thumb).map(|p| p.hash).unwrap_or_default();
            let file = tmp.path().join(format!("{hash}.jpg"));
            let bytes = tokio::fs::read(&file).await?;
            repo.write_picture(&m.thumb, &bytes).await?;
            written.push(m);
        }
        report.made = written;
        report.skipped.sort_by(|a, b| a.path.cmp(&b.path));
        let _ = crate::blocking::unbounded(move || drop(tmp)).await;
        if report.made.is_empty() {
            return Ok(report);
        }
        let caller = self.caller.clone();
        let trailers = OpTrailers { op_id: op_id.clone(), caller: caller.principal.clone(), op_type: "make_thumbnails".into(), request_hash: String::new() };
        let message = format!("Add thumbnails of {} picture(s)", report.made.len());
        let Some(local) = repo.commit(&message, caller.uid.as_deref(), Some(&trailers)).await? else {
            return Ok(report);
        };
        match self.bulk_push(&repo, &local, &op_id).await? {
            Some(c) => {
                report.commit = Some(c);
                let _ = self.index_after_push(&repo).await;
            }
            None => {
                return Err(AppError::stale(
                    "the recipe repository changed while adding the thumbnails; nothing was added, run it again",
                    crate::error::ConflictDetails { reason: "remote_busy".into(), operation_id: Some(op_id), ..Default::default() },
                ));
            }
        }
        Ok(report)
    }

    /// `simmer strip-picture-metadata`: remove the hidden data ([`crate::picture_metadata`]:
    /// EXIF beyond the orientation, with the place a photo was taken; XMP, IPTC, comments, text
    /// chunks, data after the end of the image) from every picture file at the remote head, in
    /// one commit (trailer `Op-Type: strip_picture_metadata`); the one-time pass for pictures
    /// stored before uploads were cleaned, or pushed to the git server by hand. The pixel data
    /// is copied, never decoded, so no picture is refused for its size and none loses quality.
    /// With `dry_run` nothing is written, and the report says what a run would do.
    ///
    /// A full picture is named by the SHA-256 of its content, so a cleaned one gets a new name:
    /// its thumbnail moves with it (cleaned too), and every `.cook` file that mentions the old
    /// name is changed to the new one in the same commit. A thumbnail of a picture that has
    /// nothing to remove is cleaned under its own name. The old files stay in the repository's
    /// history (docs/IMAGES.md).
    ///
    /// Nothing is risked: a picture whose file is not what its name says, cannot be read, or
    /// whose structure cannot be followed is left as it is (`skipped`), and so is one a recipe
    /// mentions other than by its picture path, or in a file that is not UTF-8 text. A second
    /// run finds nothing to do and commits nothing.
    ///
    /// As `make-thumbnails`: the lock is held to fetch and list, then released while the
    /// pictures are read and cleaned one at a time on the blocking pool (cleaned files wait in
    /// a private temporary directory under the data directory), and held again to check that
    /// every file is unchanged, find the references, write, commit, push and index.
    pub async fn strip_picture_metadata(&self, dry_run: bool) -> AppResult<MetadataReport> {
        let op_id = format!("op-{}", uuid::Uuid::new_v4());
        let mut report = MetadataReport { dry_run, ..Default::default() };
        // 1. under the lock: the picture files at the fetched head, by hash
        let units = {
            let repo = self.git.lock().await?;
            self.prepare_clone(&repo, Some(&op_id)).await?;
            let base = repo.remote_head().await?;
            picture_units(&repo.ls_tree_pictures(&base).await?)
        };
        report.pictures = units.len();
        let tmp = if dry_run || units.is_empty() {
            None
        } else {
            let data_dir = self.cfg.data_dir.clone();
            Some(
                crate::blocking::unbounded(move || -> std::io::Result<tempfile::TempDir> {
                    std::fs::create_dir_all(&data_dir)?;
                    tempfile::Builder::new().prefix(".strip-metadata-").tempdir_in(&data_dir)
                })
                .await??,
            )
        };
        // 2. without the lock: read and clean every file of each picture
        let mut plans: Vec<StripPlan> = vec![];
        let mut n_file = 0usize;
        'units: for unit in units {
            let label = unit.label().to_string();
            let skip = |reason: &'static str, why: String| MetadataSkipped { path: label.clone(), reason, why };
            if let Some(twin) = &unit.twin {
                report.skipped.push(skip("damaged", format!("{twin} has the same hash in its name as another picture file")));
                continue;
            }
            let mut files: Vec<PlannedFile> = vec![];
            let (mut changed, mut location) = (false, false);
            for (path, pp, entry) in unit.files() {
                let size = entry.size.unwrap_or(0);
                if size > images::MAX_PICTURE_BLOB_BYTES {
                    report.skipped.push(skip("unreadable", format!("{path} is larger than {} bytes; it is never read", images::MAX_PICTURE_BLOB_BYTES)));
                    continue 'units;
                }
                let bytes = match self.blobs.read(&entry.sha, images::MAX_PICTURE_BLOB_BYTES, false).await {
                    Ok(Some(b)) => b,
                    other => {
                        if let Err(e) = other {
                            tracing::warn!(path = %path, error = %e, "strip-picture-metadata: reading the picture failed");
                        }
                        report.skipped.push(skip("unreadable", format!("{path} cannot be read from the repository")));
                        continue 'units;
                    }
                };
                n_file += 1;
                let dest = tmp.as_ref().map(|t| t.path().join(format!("f{n_file}")));
                let (expected, name_hash, thumb) = (pp.media_type, pp.hash.clone(), pp.thumb);
                let p2 = path.clone();
                let cleaned = crate::blocking::run(&crate::blocking::PICTURE, move || -> std::io::Result<Result<(bool, bool, Option<String>), String>> {
                    if images::sniff(&bytes) != Some(expected) {
                        return Ok(Err(format!("{p2} is not a {} picture", expected.ext())));
                    }
                    if !thumb && images::content_hash(&bytes) != name_hash {
                        return Ok(Err(format!("{p2}: its content does not match the hash in its name")));
                    }
                    let s = match crate::picture_metadata::strip(&bytes) {
                        Ok(s) => s,
                        Err(e) => return Ok(Err(format!("{p2}: {e}"))),
                    };
                    let (changed, location) = (s.changed(), s.location);
                    let out: &[u8] = s.bytes.as_deref().unwrap_or(&bytes);
                    let new_hash = (!thumb).then(|| images::content_hash(out));
                    // every file of a picture that changes is kept: a thumbnail with nothing to
                    // remove still moves to the picture's new name
                    if let Some(dest) = dest {
                        std::fs::write(dest, out)?;
                    }
                    Ok(Ok((changed, location, new_hash)))
                })
                .await??;
                match cleaned {
                    Ok((c, l, new_hash)) => {
                        changed |= c;
                        location |= l;
                        files.push(PlannedFile { path: path.clone(), pp: pp.clone(), sha: entry.sha.clone(), changed: c, tmp: tmp.as_ref().map(|t| t.path().join(format!("f{n_file}"))), new_hash });
                    }
                    Err(why) => {
                        tracing::info!(why = %why, "strip-picture-metadata: picture left as it is");
                        report.skipped.push(skip("damaged", why));
                        continue 'units;
                    }
                }
            }
            if !changed {
                continue;
            }
            report.with_hidden_data += 1;
            report.with_location += usize::from(location);
            plans.push(StripPlan { hash: unit.hash.clone(), label, location, files });
        }
        // 3. under the lock again: check, find the references, write, commit
        let repo = self.git.lock().await?;
        self.prepare_clone(&repo, Some(&op_id)).await?;
        let head = repo.remote_head().await?;
        let tree = repo.ls_tree_pictures(&head).await?;
        let now = picture_units(&tree);
        let now_by_hash: HashMap<&str, &PictureUnit> = now.iter().map(|u| (u.hash.as_str(), u)).collect();
        plans.retain(|p| {
            let same = now_by_hash.get(p.hash.as_str()).is_some_and(|u| {
                let mut a: Vec<(&str, &str)> = u.files().iter().map(|(path, _, e)| (path.as_str(), e.sha.as_str())).collect();
                let mut b: Vec<(&str, &str)> = p.files.iter().map(|f| (f.path.as_str(), f.sha.as_str())).collect();
                a.sort();
                b.sort();
                a == b
            });
            if !same {
                report.skipped.push(MetadataSkipped { path: p.label.clone(), reason: "changed", why: "the repository changed meanwhile: the picture's files are not the ones that were read".into() });
            }
            same
        });
        // the recipe files that mention a picture that gets a new name
        let renamed: HashMap<String, String> = plans.iter().filter_map(|p| p.new_full_hash().filter(|n| *n != p.hash).map(|n| (p.hash.clone(), n.to_string()))).collect();
        let mut new_texts: Vec<(String, String)> = vec![];
        if !renamed.is_empty() {
            let mut blocked: HashMap<String, String> = HashMap::new();
            match self.mentioning_recipes(&repo, &head, renamed.keys().map(String::as_str).collect()).await? {
                Err(why) => {
                    for h in renamed.keys() {
                        blocked.insert(h.clone(), why.to_string());
                    }
                }
                Ok(files) => {
                    for (path, bytes) in &files {
                        let Ok(text) = std::str::from_utf8(bytes) else {
                            for h in renamed.keys().filter(|h| bytes.windows(h.len()).any(|w| w == h.as_bytes())) {
                                blocked.insert(h.clone(), format!("{path} mentions it and is not UTF-8 text"));
                            }
                            continue;
                        };
                        for (old, new) in &renamed {
                            if text.contains(old.as_str()) && text.replace(&hash_seg(old), &hash_seg(new)).contains(old.as_str()) {
                                blocked.insert(old.clone(), format!("{path} mentions it other than by its picture path"));
                            }
                        }
                    }
                    for (path, bytes) in files {
                        let Ok(text) = String::from_utf8(bytes) else { continue };
                        let mut t = text.clone();
                        for (old, new) in renamed.iter().filter(|(o, _)| !blocked.contains_key(*o)) {
                            t = t.replace(&hash_seg(old), &hash_seg(new));
                        }
                        if t != text {
                            new_texts.push((path, t));
                        }
                    }
                }
            }
            plans.retain(|p| match blocked.get(&p.hash) {
                Some(why) if renamed.contains_key(&p.hash) => {
                    report.skipped.push(MetadataSkipped { path: p.label.clone(), reason: "references", why: why.clone() });
                    false
                }
                _ => true,
            });
        }
        new_texts.sort();
        report.recipes_updated = new_texts.iter().map(|(p, _)| p.clone()).collect();
        // what each picture becomes: its new name; a name another file already has is used as it is
        let mut taken: HashSet<String> = tree.iter().filter(|(_, e)| e.is_regular_file()).map(|(p, _)| p.clone()).collect();
        let mut writes: Vec<(String, std::path::PathBuf)> = vec![];
        let mut removes: Vec<String> = vec![];
        for p in &plans {
            let new_hash = p.new_full_hash().unwrap_or(&p.hash).to_string();
            let renamed_here = new_hash != p.hash;
            let new_has_thumb = |taken: &HashSet<String>| MediaType::ALL.iter().any(|mt| taken.contains(&PicturePath::thumbnail(&new_hash, *mt).repo_path()));
            let thumb_there = renamed_here && new_has_thumb(&taken);
            let mut new_label = p.label.clone();
            for f in &p.files {
                let target = if f.pp.thumb { PicturePath::thumbnail(&new_hash, f.pp.media_type) } else { PicturePath::full(&new_hash, f.pp.media_type) };
                let target = target.repo_path();
                if f.path == p.label {
                    new_label = target.clone();
                }
                if !renamed_here {
                    // a thumbnail cleaned under its own name
                    if f.changed {
                        writes.push((target, f.tmp.clone().unwrap_or_default()));
                    }
                    continue;
                }
                removes.push(f.path.clone());
                if (f.pp.thumb && thumb_there) || taken.contains(&target) {
                    continue; // the cleaned picture (or a thumbnail of it) is there already
                }
                taken.insert(target.clone());
                writes.push((target, f.tmp.clone().unwrap_or_default()));
            }
            report.cleaned.push(MetadataCleaned { path: p.label.clone(), new_path: new_label, location: p.location });
        }
        report.cleaned.sort_by(|a, b| a.path.cmp(&b.path));
        report.skipped.sort_by(|a, b| a.path.cmp(&b.path));
        if dry_run || report.cleaned.is_empty() {
            return Ok(report);
        }
        let tmp = tmp.ok_or_else(|| AppError::Internal("strip-picture-metadata: no temporary directory".into()))?;
        for (target, file) in &writes {
            let bytes = tokio::fs::read(file).await?;
            repo.write_picture(target, &bytes).await?;
        }
        let written: HashSet<&String> = writes.iter().map(|(t, _)| t).collect();
        for r in removes.iter().filter(|r| !written.contains(r)) {
            repo.remove_picture(r).await?;
        }
        for (path, text) in &new_texts {
            repo.write_file(path, text).await?;
        }
        let _ = crate::blocking::unbounded(move || drop(tmp)).await;
        let caller = self.caller.clone();
        let trailers = OpTrailers { op_id: op_id.clone(), caller: caller.principal.clone(), op_type: "strip_picture_metadata".into(), request_hash: String::new() };
        let message = format!("Remove hidden data from {} picture(s)", report.cleaned.len());
        let Some(local) = repo.commit(&message, caller.uid.as_deref(), Some(&trailers)).await? else {
            return Ok(report);
        };
        match self.bulk_push(&repo, &local, &op_id).await? {
            Some(c) => {
                report.commit = Some(c);
                let _ = self.index_after_push(&repo).await;
            }
            None => {
                return Err(AppError::stale(
                    "the recipe repository changed while removing hidden data from the pictures; nothing was changed, run it again",
                    crate::error::ConflictDetails { reason: "remote_busy".into(), operation_id: Some(op_id), ..Default::default() },
                ));
            }
        }
        Ok(report)
    }

    /// The `.cook` files at `rev` (regular files) that mention any of `hashes`, with their
    /// content; `Err(reason)` when that cannot be told (a recipe file too large to read, or the
    /// search failed), as for [`Self::hashes_mentioned`].
    async fn mentioning_recipes(&self, repo: &LockedRepo<'_>, rev: &str, hashes: Vec<&str>) -> AppResult<Result<Vec<(String, Vec<u8>)>, &'static str>> {
        const TOO_LARGE: &str = "a recipe file is too large to check for picture references";
        const FAILED: &str = "the check for picture references failed";
        let max = self.cfg.security.index_max_file_bytes;
        let mut readable: HashMap<String, String> = HashMap::new();
        for (path, e) in repo.ls_tree_entries(rev).await? {
            if !e.is_regular_file() {
                continue;
            }
            match e.size {
                Some(n) if n <= max => {
                    readable.insert(path, e.sha);
                }
                _ => return Ok(Err(TOO_LARGE)),
            }
        }
        if readable.is_empty() || hashes.is_empty() {
            return Ok(Ok(vec![]));
        }
        let listed = match grep_files(repo.dir(), rev, &hashes, None).await {
            Ok(l) => l,
            Err(e) => {
                tracing::warn!(error = %e, "strip-picture-metadata: searching the recipe files for picture references failed");
                return Ok(Err(FAILED));
            }
        };
        let wanted: Vec<(String, String)> = listed.into_iter().filter_map(|p| readable.get(&p).map(|s| (p, s.clone()))).collect();
        let mut shas: Vec<String> = wanted.iter().map(|(_, s)| s.clone()).collect();
        shas.sort();
        shas.dedup();
        let blobs = match read_blobs(repo.dir(), &shas).await {
            Ok(b) => b,
            Err(e) => {
                tracing::warn!(error = %e, "strip-picture-metadata: reading the recipe files that mention a picture failed");
                return Ok(Err(FAILED));
            }
        };
        let mut out: Vec<(String, Vec<u8>)> = wanted.into_iter().filter_map(|(p, s)| blobs.get(&s).map(|b| (p, b.clone()))).collect();
        out.sort();
        Ok(Ok(out))
    }

    /// Picture files to include in an export: every picture in `refs` (the references of the
    /// exported texts) present at the indexed commit, and every thumbnail of the same hashes,
    /// as (repository path, blob sha), in path order.
    pub(super) async fn export_picture_files(&self, refs: &HashSet<String>) -> AppResult<Vec<(String, String)>> {
        if refs.is_empty() {
            return Ok(vec![]);
        }
        let hashes: HashSet<String> = refs.iter().filter_map(|r| PicturePath::parse(r).map(|p| p.hash)).collect();
        let mut conn = db::acquire(&self.pool).await?;
        let files = db::image_files(&mut conn).await?;
        drop(conn);
        let mut wanted: Vec<(String, String)> =
            files.into_values().filter(|f| hashes.contains(&f.hash) && (f.is_thumb || refs.contains(&f.path))).map(|f| (f.path, f.blob_sha)).collect();
        wanted.sort();
        Ok(wanted)
    }
}

/// The full pictures among `tree` (regular files) that have no thumbnail of any type there,
/// in path order.
fn without_thumbnail(tree: &HashMap<String, TreeEntry>) -> Vec<(String, PicturePath, TreeEntry)> {
    let mut out: Vec<(String, PicturePath, TreeEntry)> = tree
        .iter()
        .filter(|(_, e)| e.is_regular_file())
        .filter_map(|(p, e)| PicturePath::parse(p).filter(|pp| !pp.thumb).map(|pp| (p.clone(), pp, e.clone())))
        .filter(|(_, pp, _)| !MediaType::ALL.iter().any(|mt| tree.contains_key(&PicturePath::thumbnail(&pp.hash, *mt).repo_path())))
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// The picture files of one hash: the full picture (if there) and its thumbnails.
struct PictureUnit {
    hash: String,
    full: Option<(String, PicturePath, TreeEntry)>,
    thumbs: Vec<(String, PicturePath, TreeEntry)>,
    /// A second full picture of the same hash (another extension): not what names promise.
    twin: Option<String>,
}

impl PictureUnit {
    /// The path the reports name it by: the full picture, else its first thumbnail.
    fn label(&self) -> &str {
        self.full.as_ref().map(|f| f.0.as_str()).or_else(|| self.thumbs.first().map(|t| t.0.as_str())).unwrap_or_default()
    }

    fn files(&self) -> Vec<&(String, PicturePath, TreeEntry)> {
        self.full.iter().chain(self.thumbs.iter()).collect()
    }
}

/// The regular picture files of `tree` grouped by hash, in hash order.
fn picture_units(tree: &HashMap<String, TreeEntry>) -> Vec<PictureUnit> {
    let mut by_hash: std::collections::BTreeMap<String, PictureUnit> = std::collections::BTreeMap::new();
    for (p, e) in tree.iter().filter(|(_, e)| e.is_regular_file()) {
        let Some(pp) = PicturePath::parse(p) else { continue };
        let u = by_hash.entry(pp.hash.clone()).or_insert_with(|| PictureUnit { hash: pp.hash.clone(), full: None, thumbs: vec![], twin: None });
        let thumb = pp.thumb;
        let item = (p.clone(), pp, e.clone());
        if thumb {
            u.thumbs.push(item);
        } else if u.full.is_none() {
            u.full = Some(item);
        } else {
            // the same hash with two extensions: at most one of them can be named by its content
            u.twin = Some(item.0);
        }
    }
    let mut out: Vec<PictureUnit> = by_hash.into_values().collect();
    for u in &mut out {
        u.thumbs.sort_by(|a, b| a.0.cmp(&b.0));
    }
    out
}

/// One file of a picture `strip-picture-metadata` changes.
struct PlannedFile {
    path: String,
    pp: PicturePath,
    /// Its blob at the head that was read.
    sha: String,
    /// Something was removed from it.
    changed: bool,
    /// The cleaned (or unchanged) bytes, waiting in the temporary directory (not on a dry run).
    tmp: Option<std::path::PathBuf>,
    /// A full picture: the SHA-256 of the cleaned bytes.
    new_hash: Option<String>,
}

/// A picture `strip-picture-metadata` changes: every file of its hash.
struct StripPlan {
    hash: String,
    label: String,
    location: bool,
    files: Vec<PlannedFile>,
}

impl StripPlan {
    /// The new name of the full picture, when there is one.
    fn new_full_hash(&self) -> Option<&str> {
        self.files.iter().find(|f| !f.pp.thumb).and_then(|f| f.new_hash.as_deref())
    }
}

/// `<hh>/<hash>`: how a picture's hash appears in its path (`images/<hh>/<hash>.<ext>`), its
/// thumbnail's path and its address.
fn hash_seg(hash: &str) -> String {
    format!("{}/{hash}", &hash[..2])
}

/// The `.cook` files at `rev` (not `exclude`) whose content contains any of `patterns` as a
/// fixed string, binary files included: `git grep -a -F -l -z -f - <rev> -- <pathspecs>`.
/// `Err` for anything but exit status 0 (matches) or 1 (no match).
async fn grep_files(dir: &std::path::Path, rev: &str, patterns: &[&str], exclude: Option<&str>) -> Result<Vec<String>, String> {
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;

    crate::git::note_git_spawn(dir, "grep");
    let mut cmd = crate::git::command(Some(dir));
    cmd.args(["grep", "-a", "-F", "-l", "-z", "--no-color", "--no-recurse-submodules", "-f", "-", rev, "--", ":(glob)**/*.cook"]);
    if let Some(p) = exclude {
        cmd.arg(format!(":(exclude,literal){p}"));
    }
    // pathspec magic is spelled out above: settings from the environment must not change it
    for v in ["GIT_LITERAL_PATHSPECS", "GIT_GLOB_PATHSPECS", "GIT_NOGLOB_PATHSPECS", "GIT_ICASE_PATHSPECS"] {
        cmd.env_remove(v);
    }
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let work = async {
        let mut child = cmd.spawn().map_err(|e| format!("cannot run git: {e}"))?;
        let mut stdin = child.stdin.take().ok_or("no stdin for git grep")?;
        let input: Vec<u8> = patterns.iter().flat_map(|p| format!("{p}\n").into_bytes()).collect();
        let writer = tokio::spawn(async move {
            let r = stdin.write_all(&input).await;
            drop(stdin);
            r
        });
        let out = child.wait_with_output().await.map_err(|e| format!("git grep: {e}"))?;
        let written = writer.await.map_err(|e| format!("git grep: {e}"))?;
        // before the status is believed: a search that did not get every pattern proves nothing,
        // not even "no match"
        written.map_err(|e| format!("git grep: writing the patterns: {e}"))?;
        match out.status.code() {
            Some(0) => {}
            Some(1) => return Ok(vec![]),
            _ => return Err(format!("git grep: {} {}", out.status, String::from_utf8_lossy(&out.stderr).trim())),
        }
        let prefix = format!("{rev}:");
        Ok(out
            .stdout
            .split(|b| *b == 0)
            .filter(|n| !n.is_empty())
            .map(String::from_utf8_lossy) // as `ls-tree` paths are read, so names compare equal
            .filter_map(|n| n.strip_prefix(&prefix).map(str::to_string))
            .collect())
    };
    tokio::time::timeout(Duration::from_secs(90), work).await.map_err(|_| "git grep timed out".to_string())?
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::grep_files;

    fn git(dir: &std::path::Path, args: &[&str]) -> String {
        let out = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }

    /// The search behind `hashes_mentioned`: binary content, names with spaces and glob
    /// characters, the excluded path taken literally, the commit and not the work tree, and
    /// more patterns than a command line holds comfortably.
    #[tokio::test]
    async fn grep_lists_the_cook_files_at_the_commit_that_mention_a_pattern() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        git(dir, &["init", "-q"]);
        let hash = |i: usize| format!("{:064x}", i * 7919 + 1);
        let files: &[(&str, Vec<u8>)] = &[
            ("plain.cook", format!("image: images/aa/{}.jpg\n", hash(1)).into_bytes()),
            ("bin [1]*?.cook", [b"\0\xff\xfe binary ".as_slice(), hash(2).as_bytes(), b"\0".as_slice()].concat()),
            ("dir with space/self [x].cook", hash(3).into_bytes()),
            ("dir with space/other.cook", hash(3).into_bytes()),
            ("notes.txt", hash(4).into_bytes()),
            ("nothing.cook", b"no picture here\n".to_vec()),
        ];
        for (p, b) in files {
            let full = dir.join(p);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, b).unwrap();
        }
        git(dir, &["add", "-A"]);
        git(dir, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-qm", "x"]);
        let rev = git(dir, &["rev-parse", "HEAD"]).trim().to_string();
        // the work tree changes after the commit: not looked at
        std::fs::write(dir.join("nothing.cook"), hash(5)).unwrap();

        let mut patterns: Vec<String> = (100..6100).map(hash).collect();
        patterns.extend([1, 2, 3, 4, 5].map(hash));
        let pats: Vec<&str> = patterns.iter().map(String::as_str).collect();
        let mut got = grep_files(dir, &rev, &pats, Some("dir with space/self [x].cook")).await.unwrap();
        got.sort();
        assert_eq!(got, vec!["bin [1]*?.cook", "dir with space/other.cook", "plain.cook"]);

        // a glob-looking exclusion is literal: it leaves out nothing else
        let mut got = grep_files(dir, &rev, &[&hash(2), &hash(3)], Some("*.cook")).await.unwrap();
        got.sort();
        assert_eq!(got, vec!["bin [1]*?.cook", "dir with space/other.cook", "dir with space/self [x].cook"]);

        // no match (exit status 1) is an empty list, an unknown commit is an error
        assert!(grep_files(dir, &rev, &[&hash(9)], None).await.unwrap().is_empty());
        assert!(grep_files(dir, &"0".repeat(40), &[&hash(1)], None).await.is_err());
    }
}
