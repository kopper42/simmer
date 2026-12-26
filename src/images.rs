//! Recipe pictures (docs/IMAGES.md): picture files are content-addressed files in the recipes
//! repository (`images/<hh>/<sha256>.<ext>`, an optional thumbnail `<sha256>.thumb.<ext>`), and
//! a recipe references its pictures from its own text:
//!
//! * front matter `image:` (main picture) and `images:` (gallery, in display order),
//! * front matter `source_images:` (original pictures: the photographed recipe card or
//!   cookbook page a picture draft was read from, in display order),
//! * `[- image: images/ab/….jpg -]` block comments in a step (step pictures). A token outside
//!   any step (a comment-only paragraph, a note) belongs to the next step; with no next step it
//!   is ignored (and linted).
//!
//! This module holds what needs no database or Git: media types and magic numbers, header-only
//! width/height parsing, the path pattern, reading picture references out of a parsed recipe,
//! lint findings, and the pending area on local disk where uploads wait until a recipe save
//! commits them.

use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::Serialize;
use serde_json::Value;

use crate::cooklang::{Item, Recipe, Segment};
use crate::error::{AppError, AppResult};

/// Directory of the picture files in the repository.
pub const IMAGES_DIR: &str = "images";

/// Is `path` (a repository path) `images` itself or below it: what the pathspec `images`
/// selects?
pub fn is_under_images_dir(path: &str) -> bool {
    path.strip_prefix(IMAGES_DIR).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}
/// Pictures larger than this are never read from Git (for serving or for their header).
pub const MAX_PICTURE_BLOB_BYTES: u64 = 32 * 1024 * 1024;
/// Bytes of a picture read to find its width and height.
pub const HEADER_BYTES: usize = 64 * 1024;

// ----- media types ----------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MediaType {
    Jpeg,
    Png,
    Webp,
}

impl MediaType {
    pub const ALL: [MediaType; 3] = [MediaType::Jpeg, MediaType::Png, MediaType::Webp];

    pub fn ext(self) -> &'static str {
        match self {
            MediaType::Jpeg => "jpg",
            MediaType::Png => "png",
            MediaType::Webp => "webp",
        }
    }

    pub fn mime(self) -> &'static str {
        match self {
            MediaType::Jpeg => "image/jpeg",
            MediaType::Png => "image/png",
            MediaType::Webp => "image/webp",
        }
    }

    pub fn from_mime(m: &str) -> Option<Self> {
        match m.trim().to_ascii_lowercase().as_str() {
            "image/jpeg" | "image/jpg" => Some(MediaType::Jpeg),
            "image/png" => Some(MediaType::Png),
            "image/webp" => Some(MediaType::Webp),
            _ => None,
        }
    }

    pub fn from_ext(e: &str) -> Option<Self> {
        match e {
            "jpg" => Some(MediaType::Jpeg),
            "png" => Some(MediaType::Png),
            "webp" => Some(MediaType::Webp),
            _ => None,
        }
    }
}

/// The media type the bytes' magic number says, if it is one of the accepted three.
pub fn sniff(b: &[u8]) -> Option<MediaType> {
    if b.len() >= 3 && b[..3] == [0xFF, 0xD8, 0xFF] {
        Some(MediaType::Jpeg)
    } else if b.len() >= 8 && b[..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        Some(MediaType::Png)
    } else if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some(MediaType::Webp)
    } else {
        None
    }
}

/// Width and height from the file header (no decoding): JPEG start-of-frame, PNG `IHDR`,
/// WebP `VP8 ` / `VP8L` / `VP8X`. `None` when the header is not understood or a side is 0.
pub fn dimensions(b: &[u8]) -> Option<(u32, u32)> {
    let d = match sniff(b)? {
        MediaType::Jpeg => jpeg_dimensions(b),
        MediaType::Png => png_dimensions(b),
        MediaType::Webp => webp_dimensions(b),
    }?;
    (d.0 > 0 && d.1 > 0).then_some(d)
}

fn be16(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from(*b.get(i)?) << 8 | u32::from(*b.get(i + 1)?))
}

fn le16(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from(*b.get(i)?) | u32::from(*b.get(i + 1)?) << 8)
}

fn le24(b: &[u8], i: usize) -> Option<u32> {
    Some(le16(b, i)? | u32::from(*b.get(i + 2)?) << 16)
}

fn jpeg_dimensions(b: &[u8]) -> Option<(u32, u32)> {
    let mut i = 2;
    loop {
        // a marker: one or more 0xFF, then the marker code
        if *b.get(i)? != 0xFF {
            return None;
        }
        while *b.get(i)? == 0xFF {
            i += 1;
        }
        let m = *b.get(i)?;
        i += 1;
        match m {
            0xD0..=0xD7 | 0x01 => continue, // standalone markers
            0xD9 | 0xDA => return None,     // end of image / start of scan before any frame header
            _ => {}
        }
        let len = be16(b, i)? as usize;
        if len < 2 {
            return None;
        }
        // SOF0..SOF15 except DHT (C4), JPG (C8) and DAC (CC)
        if (0xC0..=0xCF).contains(&m) && !matches!(m, 0xC4 | 0xC8 | 0xCC) {
            let h = be16(b, i + 3)?;
            let w = be16(b, i + 5)?;
            return Some((w, h));
        }
        i += len;
    }
}

fn png_dimensions(b: &[u8]) -> Option<(u32, u32)> {
    if b.get(12..16)? != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes(b.get(16..20)?.try_into().ok()?);
    let h = u32::from_be_bytes(b.get(20..24)?.try_into().ok()?);
    Some((w, h))
}

fn webp_dimensions(b: &[u8]) -> Option<(u32, u32)> {
    let fourcc = b.get(12..16)?;
    let d = 20;
    match fourcc {
        b"VP8 " => {
            if b.get(d + 3..d + 6)? != [0x9D, 0x01, 0x2A] {
                return None;
            }
            Some((le16(b, d + 6)? & 0x3FFF, le16(b, d + 8)? & 0x3FFF))
        }
        b"VP8L" => {
            if *b.get(d)? != 0x2F {
                return None;
            }
            let bits = u32::from_le_bytes(b.get(d + 1..d + 5)?.try_into().ok()?);
            Some(((bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1))
        }
        b"VP8X" => Some((le24(b, d + 4)? + 1, le24(b, d + 7)? + 1)),
        _ => None,
    }
}

// ----- paths ----------------------------------------------------------------------------------

/// A picture file path that matches the pattern `images/<hh>/<sha256>[.thumb].<ext>`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PicturePath {
    /// The SHA-256 (lowercase hex) of the FULL picture's bytes.
    pub hash: String,
    /// A thumbnail (`<hash>.thumb.<ext>`).
    pub thumb: bool,
    pub media_type: MediaType,
}

fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

impl PicturePath {
    /// Parse a repository path (no leading slash). Exact match only: lowercase hex, the
    /// directory is the hash's first two characters, extension `jpg`, `png` or `webp`.
    pub fn parse(p: &str) -> Option<Self> {
        let rest = p.strip_prefix("images/")?;
        let (dir, file) = rest.split_once('/')?;
        let (stem, ext) = file.rsplit_once('.')?;
        let media_type = MediaType::from_ext(ext)?;
        let (hash, thumb) = match stem.strip_suffix(".thumb") {
            Some(h) => (h, true),
            None => (stem, false),
        };
        if !is_hex64(hash) || dir != &hash[..2] {
            return None;
        }
        Some(PicturePath { hash: hash.to_string(), thumb, media_type })
    }

    pub fn full(hash: &str, mt: MediaType) -> Self {
        PicturePath { hash: hash.to_string(), thumb: false, media_type: mt }
    }

    pub fn thumbnail(hash: &str, mt: MediaType) -> Self {
        PicturePath { hash: hash.to_string(), thumb: true, media_type: mt }
    }

    /// File name: `<hash>.<ext>` or `<hash>.thumb.<ext>`.
    pub fn file_name(&self) -> String {
        if self.thumb { format!("{}.thumb.{}", self.hash, self.media_type.ext()) } else { format!("{}.{}", self.hash, self.media_type.ext()) }
    }

    /// Repository path.
    pub fn repo_path(&self) -> String {
        format!("{IMAGES_DIR}/{}/{}", &self.hash[..2], self.file_name())
    }

    /// URL path the server serves it at.
    pub fn url(&self) -> String {
        format!("/{}", self.repo_path())
    }
}

/// Is `v` a reference to a (full) picture in the repository? Thumbnail paths are not
/// references: a recipe names the full picture and its thumbnail travels with it.
pub fn is_picture_ref(v: &str) -> bool {
    PicturePath::parse(v).is_some_and(|p| !p.thumb)
}

/// A picture as the API shows it.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ImageRef {
    pub path: String,
    pub url: String,
    pub thumb_url: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// Main picture only: the recipe says it was made by AI (front matter
    /// `image_generated: true`). Absent from the JSON when false.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub generated: bool,
    /// Only in an old version of a recipe (`GET /api/recipes/{id}/history/{commit}`): whether
    /// `url` serves the picture (it is in the repository at the indexed commit). Absent
    /// elsewhere.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub available: Option<bool>,
}

impl ImageRef {
    /// A reference with nothing known about the file yet.
    pub fn bare(path: &str) -> Self {
        ImageRef { path: path.to_string(), url: format!("/{path}"), thumb_url: None, width: None, height: None, generated: false, available: None }
    }
}

/// What is known about one picture file (repository or pending).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PictureInfo {
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// Repository path of its thumbnail, if one exists.
    pub thumb: Option<String>,
    /// Git blob sha of that thumbnail when it is in the index (not for a pending one): its
    /// first [`THUMB_VERSION_LEN`] hex digits become the `?v=` of `thumb_url`.
    pub thumb_sha: Option<String>,
}

/// Hex digits of the thumbnail's blob sha in the `?v=` of a thumbnail address.
pub const THUMB_VERSION_LEN: usize = 12;

/// The address of a thumbnail: `/<path>`, with `?v=<first 12 hex digits of its blob sha>` when
/// the sha is known. A thumbnail's path is the full picture's hash, so its bytes can change under
/// the same path; the version makes the address change with them, and `GET /images/..` serves a
/// thumbnail whose `v` matches its blob as `immutable` (src/service/images.rs, docs/IMAGES.md).
pub fn thumb_url(path: &str, blob_sha: Option<&str>) -> String {
    match blob_sha.filter(|s| s.len() >= THUMB_VERSION_LEN && s.bytes().all(|b| b.is_ascii_hexdigit())) {
        Some(sha) => format!("/{path}?v={}", &sha[..THUMB_VERSION_LEN]),
        None => format!("/{path}"),
    }
}

/// Does the `v` of a thumbnail request name this blob sha (see [`thumb_url`])?
pub fn thumb_version_matches(v: &str, blob_sha: &str) -> bool {
    v.len() == THUMB_VERSION_LEN && v.bytes().all(|b| b.is_ascii_hexdigit()) && blob_sha.get(..THUMB_VERSION_LEN).is_some_and(|p| p.eq_ignore_ascii_case(v))
}

impl PictureInfo {
    pub fn apply(&self, r: &mut ImageRef) {
        r.width = self.width;
        r.height = self.height;
        r.thumb_url = self.thumb.as_ref().map(|t| thumb_url(t, self.thumb_sha.as_deref()));
    }
}

/// References for `paths`, with what `info` knows about each.
pub fn resolve_list(paths: &[String], info: &std::collections::HashMap<String, PictureInfo>) -> Vec<ImageRef> {
    paths.iter().map(|p| resolve_one(p, info)).collect()
}

pub fn resolve_one(path: &str, info: &std::collections::HashMap<String, PictureInfo>) -> ImageRef {
    let mut r = ImageRef::bare(path);
    if let Some(i) = info.get(path) {
        i.apply(&mut r);
    }
    r
}

/// Fill the step pictures' width, height and thumbnail from `info`.
pub fn resolve_steps(steps: &mut [crate::cooklang::StepView], info: &std::collections::HashMap<String, PictureInfo>) {
    for s in steps {
        for r in &mut s.images {
            if let Some(i) = info.get(&r.path) {
                i.apply(r);
            }
        }
    }
}

// ----- references in a recipe ----------------------------------------------------------------

/// Every picture reference of one recipe, read from its parsed form.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecipePictures {
    pub main: Option<String>,
    /// The main picture was made by AI (front matter `image_generated: true`; only true
    /// when there is a main picture).
    pub main_generated: bool,
    /// Gallery, in display order, without the main picture and without repeats.
    pub gallery: Vec<String>,
    /// Values of `image` / `images` that are not repository pictures (kept, never fetched).
    pub external: Vec<String>,
    /// Step pictures by step position (0-based, as `Recipe::steps`).
    pub steps: Vec<Vec<String>>,
    /// Step picture tokens after the last step (ignored).
    pub orphans: Vec<String>,
    /// Original pictures (front matter `source_images`), in display order, without repeats.
    /// Independent of the other roles: a picture may also be the main picture, in the gallery
    /// or on a step. Values that are not picture paths are not here (and not in `external`).
    pub sources: Vec<String>,
    /// Values of `source_images` that are not picture paths (kept in the file, ignored;
    /// only the linter reads them).
    pub sources_other: Vec<String>,
}

impl RecipePictures {
    /// Every distinct repository picture referenced (main, gallery, steps, original
    /// pictures), in order.
    pub fn all(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        self.main
            .iter()
            .chain(self.gallery.iter())
            .chain(self.steps.iter().flatten())
            .chain(self.sources.iter())
            .filter(|p| seen.insert(p.as_str()))
            .cloned()
            .collect()
    }
}

/// The picture path of a comment's text when it is a picture token: `image: <value>`
/// (key case-insensitive). The value is returned as written (trimmed), valid or not.
pub fn comment_picture(text: &str) -> Option<&str> {
    let t = text.trim();
    let (k, v) = t.split_once(':')?;
    k.trim().eq_ignore_ascii_case("image").then(|| v.trim())
}

/// Picture tokens (`[- image: … -]`) inside free text (a note).
fn tokens_in_text(text: &str) -> Vec<String> {
    let mut out = vec![];
    let mut rest = text;
    while let Some(o) = rest.find("[-") {
        let after = &rest[o + 2..];
        let Some(c) = after.find("-]") else { break };
        if let Some(v) = comment_picture(&after[..c]) {
            out.push(v.to_string());
        }
        rest = &after[c + 2..];
    }
    out
}

/// The values of an `image` / `images` metadata entry. `list`: a string value is a comma list
/// (`>> images: a, b` in the legacy `>>` style, or a plain YAML scalar), read the way the index
/// reads `tags`, when every part is a picture path; anything else stays one (external) value.
fn meta_values(v: &Value, list: bool) -> Vec<String> {
    match v {
        Value::String(s) => {
            let s = s.trim();
            if s.is_empty() {
                return vec![];
            }
            if list && s.contains(',') {
                let parts = crate::metadata_edit::split_list_value(s);
                if !parts.is_empty() && parts.iter().all(|p| is_picture_ref(p)) {
                    return parts;
                }
            }
            vec![s.to_string()]
        }
        Value::Array(a) => a.iter().filter_map(|x| x.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
        _ => vec![],
    }
}

/// Front-matter key that marks the main picture as made by AI (`image_generated: true`).
pub const GENERATED_KEY: &str = "image_generated";

/// Front-matter key of the original pictures (`source_images:`, a list like `images`).
pub const SOURCES_KEY: &str = "source_images";

/// A metadata value that reads as YAML true (`true`, `yes`, `on`, any case).
fn is_true_value(v: &Value) -> bool {
    match v {
        Value::Bool(b) => *b,
        Value::String(s) => matches!(s.trim().to_ascii_lowercase().as_str(), "true" | "yes" | "on"),
        _ => false,
    }
}

/// Read the picture references of a parsed recipe.
pub fn pictures_of(recipe: &Recipe) -> RecipePictures {
    let mut p = RecipePictures::default();
    let key = |want: &str| recipe.metadata.iter().find(|(k, _)| crate::metadata_edit::norm_key(k) == want).map(|(_, v)| v);
    // a set beside each list keeps the de-duplication linear (first-seen order is the list's)
    let (mut in_gallery, mut in_external, mut in_sources, mut in_sources_other) = (HashSet::new(), HashSet::new(), HashSet::new(), HashSet::new());
    let mut push_gallery = |p: &mut RecipePictures, v: String| {
        crate::cooklang::work::PICTURE_DEDUP.add(1);
        if is_picture_ref(&v) {
            if p.main.as_deref() != Some(v.as_str()) && in_gallery.insert(v.clone()) {
                p.gallery.push(v);
            }
        } else if in_external.insert(v.clone()) {
            p.external.push(v);
        }
    };
    if let Some(v) = key("image") {
        for s in meta_values(v, false) {
            if p.main.is_none() && is_picture_ref(&s) {
                p.main = Some(s);
            } else {
                push_gallery(&mut p, s);
            }
        }
    }
    if let Some(v) = key("images") {
        for s in meta_values(v, true) {
            push_gallery(&mut p, s);
        }
    }
    p.main_generated = p.main.is_some() && key(GENERATED_KEY).is_some_and(is_true_value);
    if let Some(v) = key(SOURCES_KEY) {
        for s in meta_values(v, true) {
            crate::cooklang::work::PICTURE_DEDUP.add(1);
            if is_picture_ref(&s) {
                if in_sources.insert(s.clone()) {
                    p.sources.push(s);
                }
            } else if in_sources_other.insert(s.clone()) {
                p.sources_other.push(s);
            }
        }
    }
    // steps: tokens in the step itself, plus tokens met since the previous step
    let mut carried: Vec<String> = vec![];
    for section in &recipe.sections {
        for item in &section.items {
            match item {
                Item::Step { segments } => {
                    let mut mine = std::mem::take(&mut carried);
                    for s in segments {
                        if let Segment::Comment { text, .. } = s
                            && let Some(v) = comment_picture(text)
                        {
                            mine.push(v.to_string());
                        }
                    }
                    let mut seen = HashSet::new();
                    mine.retain(|v| is_picture_ref(v) && seen.insert(v.clone()));
                    p.steps.push(mine);
                }
                Item::Comment { text } => carried.extend(text.lines().filter_map(comment_picture).map(str::to_string)),
                Item::Note { text } => carried.extend(tokens_in_text(text)),
            }
        }
    }
    p.orphans = carried;
    p
}

/// Picture references of a `.cook` text.
pub fn pictures_of_text(src: &str) -> RecipePictures {
    pictures_of(&crate::cooklang::parse(src))
}

/// Lint findings about picture references: (byte offset in `src`, message). Malformed step
/// tokens, step tokens after the last step, and `image`/`images`/`source_images` values that
/// look like a repository picture path but do not match the pattern.
pub fn lint_pictures(src: &str, recipe: &Recipe) -> Vec<(usize, String)> {
    let mut out = vec![];
    let bad_path = |v: &str| {
        format!("{v:?} is not a picture path: a picture is images/<first two hex digits>/<sha256 in lowercase hex>.jpg, .png or .webp (upload it with POST /api/images)")
    };
    // step tokens, in source order
    let mut tokens: Vec<(usize, String)> = vec![];
    let (body_start, _) = crate::cooklang::split_front_matter(src);
    let mut i = body_start;
    while let Some(o) = src[i..].find("[-") {
        let at = i + o;
        let Some(c) = src[at + 2..].find("-]") else { break };
        let inner = &src[at + 2..at + 2 + c];
        if let Some(v) = comment_picture(inner) {
            tokens.push((at, v.to_string()));
            if v.is_empty() {
                out.push((at, "picture token without a path: write [- image: images/ab/<sha256>.jpg -]".to_string()));
            } else if !is_picture_ref(v) {
                out.push((at, format!("step picture {}", bad_path(v))));
            }
        }
        i = at + 2 + c + 2;
    }
    let pics = pictures_of(recipe);
    if !pics.orphans.is_empty() {
        let at = tokens.last().map(|t| t.0).unwrap_or(body_start);
        out.push((at, format!("{} picture token(s) after the last step belong to no step and are ignored; move them into a step", pics.orphans.len())));
    }
    // where each value is first written in the text, all found in one pass
    let looks_like_path = |v: &&String| v.starts_with("images/") || v.starts_with("/images/");
    let external: Vec<&String> = pics.external.iter().filter(looks_like_path).collect();
    let sources_other: Vec<&String> = pics.sources_other.iter().filter(looks_like_path).collect();
    let patterns: Vec<&str> = external.iter().chain(sources_other.iter()).map(|v| v.as_str()).collect();
    let found = first_occurrences(src, &patterns);
    for (k, v) in external.iter().enumerate() {
        out.push((found[k].unwrap_or(0), format!("front matter picture {}", bad_path(v))));
    }
    for (k, v) in sources_other.iter().enumerate() {
        out.push((found[external.len() + k].unwrap_or(0), format!("original picture (source_images) {}", bad_path(v))));
    }
    out.sort_by_key(|x| x.0);
    out
}

/// The byte offset where each of `patterns` (none empty) first occurs in `text`, as
/// `text.find(pattern)` gives it, for all of them in one pass over the text (Aho-Corasick):
/// linear in the text plus the patterns, where a `find` per pattern would multiply them.
fn first_occurrences(text: &str, patterns: &[&str]) -> Vec<Option<usize>> {
    use std::collections::HashMap;
    use std::collections::VecDeque;
    let mut found: Vec<Option<usize>> = vec![None; patterns.len()];
    if patterns.is_empty() {
        return found;
    }
    // the trie: edges in one map, per node the pattern that ends there (repeats share it)
    let mut edges: HashMap<(u32, u8), u32> = HashMap::new();
    let mut ends: Vec<Option<usize>> = vec![None];
    let mut depth: Vec<usize> = vec![0];
    let mut same_as: Vec<usize> = (0..patterns.len()).collect();
    for (k, p) in patterns.iter().enumerate() {
        let mut node = 0u32;
        for &b in p.as_bytes() {
            let next = ends.len() as u32;
            node = *edges.entry((node, b)).or_insert_with(|| {
                ends.push(None);
                depth.push(depth[node as usize] + 1);
                next
            });
        }
        match ends[node as usize] {
            Some(first) => same_as[k] = first,
            None => ends[node as usize] = Some(k),
        }
    }
    let n = ends.len();
    // failure links (longest proper suffix in the trie) and output links (nearest suffix that
    // ends a pattern), breadth first
    let mut children: Vec<Vec<(u8, u32)>> = vec![vec![]; n];
    for (&(from, b), &to) in &edges {
        children[from as usize].push((b, to));
    }
    let mut fail = vec![0u32; n];
    let mut out_link: Vec<Option<u32>> = vec![None; n];
    let mut queue: VecDeque<u32> = children[0].iter().map(|&(_, c)| c).collect();
    while let Some(u) = queue.pop_front() {
        for &(b, v) in &children[u as usize] {
            let mut f = fail[u as usize];
            let target = loop {
                if let Some(&t) = edges.get(&(f, b)) {
                    break t;
                }
                if f == 0 {
                    break 0;
                }
                f = fail[f as usize];
            };
            fail[v as usize] = target;
            out_link[v as usize] = if ends[target as usize].is_some() { Some(target) } else { out_link[target as usize] };
            queue.push_back(v);
        }
    }
    // the scan: a pattern seen once is done, and so is every pattern that is a suffix of it
    // (it ended at the same place), so the output walk stops at the first one already found
    let mut node = 0u32;
    for (i, &b) in text.as_bytes().iter().enumerate() {
        node = loop {
            if let Some(&t) = edges.get(&(node, b)) {
                break t;
            }
            if node == 0 {
                break 0;
            }
            node = fail[node as usize];
        };
        let mut m = if ends[node as usize].is_some() { Some(node) } else { out_link[node as usize] };
        while let Some(at) = m {
            let k = ends[at as usize].expect("an output node ends a pattern");
            if found[k].is_some() {
                break;
            }
            found[k] = Some(i + 1 - depth[at as usize]);
            m = out_link[at as usize];
        }
        crate::cooklang::work::LINT_SCAN.add(1);
    }
    for k in 0..patterns.len() {
        found[k] = found[same_as[k]];
    }
    found
}

// ----- the pending area -----------------------------------------------------------------------

/// Uploaded pictures waiting for a recipe save (`IMAGES_PENDING_DIR`). Flat directory, private
/// to the service user (0700, files 0600). File names are derived from the content hash only
/// (`<sha256>.<ext>`, `<sha256>.thumb.<ext>`); files are written to a temporary name and
/// renamed. Symbolic links are never followed.
#[derive(Debug, Clone)]
pub struct PendingStore {
    pub dir: PathBuf,
    pub ttl: Duration,
    pub max_total: u64,
}

const TMP_PREFIX: &str = ".upload-";

impl PendingStore {
    pub fn new(dir: PathBuf, ttl: Duration, max_total: u64) -> Self {
        PendingStore { dir, ttl, max_total }
    }

    /// Create the directory (0700) if needed. Refuses a directory that is a symbolic link.
    pub fn ensure_dir(&self) -> AppResult<()> {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        match std::fs::symlink_metadata(&self.dir) {
            Ok(m) if m.file_type().is_symlink() || !m.is_dir() => {
                return Err(AppError::Internal(format!("{} (IMAGES_PENDING_DIR) is not a directory", self.dir.display())));
            }
            Ok(m) => {
                if m.permissions().mode() & 0o077 != 0 {
                    std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700))?;
                }
            }
            Err(_) => {
                std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&self.dir)?;
                std::fs::set_permissions(&self.dir, std::fs::Permissions::from_mode(0o700))?;
            }
        }
        Ok(())
    }

    fn file(&self, p: &PicturePath) -> PathBuf {
        self.dir.join(p.file_name())
    }

    /// Open a regular file without following a symbolic link.
    fn open_nofollow(path: &Path) -> std::io::Result<std::fs::File> {
        use std::os::unix::fs::OpenOptionsExt;
        let f = std::fs::OpenOptions::new().read(true).custom_flags(libc_o_nofollow()).open(path)?;
        if !f.metadata()?.is_file() {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "not a regular file"));
        }
        Ok(f)
    }

    /// Whether the pending area holds this picture (a regular file).
    pub fn contains(&self, p: &PicturePath) -> bool {
        std::fs::symlink_metadata(self.file(p)).is_ok_and(|m| m.is_file())
    }

    /// The bytes of a pending picture, at most `cap` bytes (`None` when absent or larger).
    pub fn read(&self, p: &PicturePath, cap: u64) -> Option<Vec<u8>> {
        let f = Self::open_nofollow(&self.file(p)).ok()?;
        let len = f.metadata().ok()?.len();
        if len > cap {
            return None;
        }
        let mut buf = Vec::with_capacity(len as usize + 1);
        f.take(cap + 1).read_to_end(&mut buf).ok()?;
        (buf.len() as u64 <= cap).then_some(buf)
    }

    /// The first [`HEADER_BYTES`] of a pending picture.
    pub fn read_head(&self, p: &PicturePath) -> Option<Vec<u8>> {
        let f = Self::open_nofollow(&self.file(p)).ok()?;
        let mut buf = vec![];
        f.take(HEADER_BYTES as u64).read_to_end(&mut buf).ok()?;
        Some(buf)
    }

    /// The pending thumbnail of `hash`, if any.
    pub fn thumb_of(&self, hash: &str) -> Option<PicturePath> {
        MediaType::ALL.iter().map(|mt| PicturePath::thumbnail(hash, *mt)).find(|t| self.contains(t))
    }

    /// Width, height and thumbnail of a pending picture.
    pub fn info(&self, p: &PicturePath) -> Option<PictureInfo> {
        let head = self.read_head(p)?;
        let (w, h) = dimensions(&head).unzip();
        Some(PictureInfo { width: w, height: h, thumb: self.thumb_of(&p.hash).map(|t| t.repo_path()), thumb_sha: None })
    }

    /// Bytes currently held (temporary files included).
    pub fn total_bytes(&self) -> u64 {
        let Ok(rd) = std::fs::read_dir(&self.dir) else { return 0 };
        rd.filter_map(|e| e.ok()).filter_map(|e| e.metadata().ok()).filter(|m| m.is_file()).map(|m| m.len()).sum()
    }

    /// Store `bytes` as `p`, atomically (temporary file, fsync, rename). An existing file
    /// with this name (same content, by construction) only gets its time refreshed. Refuses
    /// with 503 when the pending area would exceed its total size cap.
    pub fn store(&self, p: &PicturePath, bytes: &[u8]) -> AppResult<()> {
        let mut total = None;
        self.store_counted(p, bytes, &mut total)
    }

    /// [`Self::store`] with the area's total size kept by the caller: `None` is read from the
    /// directory when it is needed (a new file), `Some` is used as it is (from
    /// [`Self::sweep_total`] or an earlier store). A stored new file is added to it. One upload
    /// stores a picture and maybe a thumbnail after a sweep, with one directory walk in all.
    pub fn store_counted(&self, p: &PicturePath, bytes: &[u8], total: &mut Option<u64>) -> AppResult<()> {
        use std::os::unix::fs::OpenOptionsExt;
        self.ensure_dir()?;
        let dest = self.file(p);
        if self.contains(p) {
            let f = std::fs::OpenOptions::new().write(true).custom_flags(libc_o_nofollow()).open(&dest)?;
            f.set_modified(SystemTime::now())?;
            return Ok(());
        }
        let total_now = *total.get_or_insert_with(|| self.total_bytes());
        if total_now + bytes.len() as u64 > self.max_total {
            let total = total_now;
            return Err(AppError::Unavailable(format!(
                "the pending picture area is full ({total} of {} bytes, IMAGES_PENDING_MAX_BYTES); save or discard recipes with uploaded pictures, or try again later",
                self.max_total
            )));
        }
        let tmp = self.dir.join(format!("{TMP_PREFIX}{}", uuid::Uuid::new_v4().simple()));
        let res = (|| -> std::io::Result<()> {
            let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).custom_flags(libc_o_nofollow()).open(&tmp)?;
            f.write_all(bytes)?;
            f.sync_all()?;
            std::fs::rename(&tmp, &dest)?;
            Ok(())
        })();
        if let Err(e) = res {
            let _ = std::fs::remove_file(&tmp);
            return Err(e.into());
        }
        *total = Some(total_now + bytes.len() as u64);
        if let Ok(d) = std::fs::File::open(&self.dir) {
            let _ = d.sync_all();
        }
        Ok(())
    }

    /// Remove a pending picture (no error when absent).
    pub fn remove(&self, p: &PicturePath) {
        let _ = std::fs::remove_file(self.file(p));
    }

    /// Delete pending pictures older than the TTL, and temporary files older than the TTL or
    /// an hour, whichever is shorter. Anything that is not a regular file with a valid name is
    /// left alone. Returns the number of files removed.
    pub fn sweep(&self) -> usize {
        self.sweep_total().0
    }

    /// [`Self::sweep`], and the bytes the regular files left in the area hold (what
    /// [`Self::total_bytes`] would read next), from the same directory walk.
    pub fn sweep_total(&self) -> (usize, u64) {
        let Ok(rd) = std::fs::read_dir(&self.dir) else { return (0, 0) };
        let now = SystemTime::now();
        let (mut removed, mut total) = (0, 0u64);
        for e in rd.filter_map(|e| e.ok()) {
            let name = e.file_name().to_string_lossy().to_string();
            let Ok(m) = e.metadata() else { continue }; // DirEntry::metadata does not follow symlinks
            if !m.is_file() {
                continue;
            }
            let age = m.modified().ok().and_then(|t| now.duration_since(t).ok()).unwrap_or_default();
            let limit = if name.starts_with(TMP_PREFIX) {
                Some(self.ttl.min(Duration::from_secs(3600)))
            } else if PicturePath::parse(&format!("images/{}/{name}", name.get(..2).unwrap_or(""))).is_some() {
                Some(self.ttl)
            } else {
                None
            };
            if limit.is_some_and(|l| age >= l) && std::fs::remove_file(e.path()).is_ok() {
                removed += 1;
            } else {
                total += m.len();
            }
        }
        (removed, total)
    }
}

/// `O_NOFOLLOW` on Linux (and the other Unix systems this builds for).
fn libc_o_nofollow() -> i32 {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        0o400000
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        0x0100
    }
}

// ----- upload checks --------------------------------------------------------------------------

/// A decoded, checked picture.
#[derive(Debug, Clone)]
pub struct CheckedPicture {
    pub bytes: Vec<u8>,
    pub media_type: MediaType,
    pub width: u32,
    pub height: u32,
}

/// Decode and check one uploaded picture: declared type accepted, base64 valid, at most
/// `max` bytes, magic number equal to the declared type, width and height readable from the
/// header. `what` names it in messages ("picture", "thumbnail").
pub fn check_upload(media_type: &str, data: &str, max: usize, what: &str) -> AppResult<CheckedPicture> {
    let declared = declared_type(media_type, what)?;
    let bytes = decode_upload(data, max, what)?;
    check_picture_bytes(declared, bytes, max, what)
}

/// [`check_upload`] for bytes the server already has (a generated picture, a picture fetched
/// for a draft): the same checks in the same order, without the base64 step.
pub fn check_raw(media_type: &str, bytes: Vec<u8>, max: usize, what: &str) -> AppResult<CheckedPicture> {
    let declared = declared_type(media_type, what)?;
    check_picture_bytes(declared, bytes, max, what)
}

/// The declared media type, if it is one of the three accepted.
fn declared_type(media_type: &str, what: &str) -> AppResult<MediaType> {
    MediaType::from_mime(media_type).ok_or_else(|| AppError::BadRequest(format!("{what}: media_type {media_type:?} is not accepted; use image/jpeg, image/png or image/webp")))
}

/// The bytes of an upload's base64 `data` (a `data:` URL prefix and ASCII whitespace are
/// accepted). An obviously oversized text is refused before decoding.
fn decode_upload(data: &str, max: usize, what: &str) -> AppResult<Vec<u8>> {
    use base64::Engine;
    let data = data.trim();
    let data = data.strip_prefix("data:").and_then(|d| d.split_once(',').map(|(_, b)| b)).unwrap_or(data);
    // the text without whitespace; copied only when it has any (ASCII bytes never occur inside
    // a multi-byte UTF-8 sequence, so dropping them byte by byte drops the same characters)
    let compact: std::borrow::Cow<[u8]> = if data.bytes().any(|b| b.is_ascii_whitespace()) {
        std::borrow::Cow::Owned(data.bytes().filter(|b| !b.is_ascii_whitespace()).collect())
    } else {
        std::borrow::Cow::Borrowed(data.as_bytes())
    };
    // base64 is 4 characters per 3 bytes: refuse an obviously oversized text before decoding
    if compact.len() / 4 * 3 > max + 3 {
        return Err(AppError::PayloadTooLarge(format!("{what} is larger than {max} bytes")));
    }
    base64::engine::general_purpose::STANDARD.decode(&compact).map_err(|_| AppError::BadRequest(format!("{what}: `data` is not valid base64 (standard alphabet)")))
}

/// The checks every picture gets, whichever way it came: not empty, at most `max` bytes,
/// magic number equal to the declared type, width and height readable from the header; then
/// its hidden data is removed ([`without_hidden_data`]).
fn check_picture_bytes(declared: MediaType, bytes: Vec<u8>, max: usize, what: &str) -> AppResult<CheckedPicture> {
    if bytes.is_empty() {
        return Err(AppError::BadRequest(format!("{what} is empty")));
    }
    if bytes.len() > max {
        return Err(AppError::PayloadTooLarge(format!("{what} is {} bytes; the limit is {max} bytes", bytes.len())));
    }
    match sniff(&bytes) {
        Some(mt) if mt == declared => {}
        Some(mt) => return Err(AppError::BadRequest(format!("{what}: declared {} but the file is {}", declared.mime(), mt.mime()))),
        None => return Err(AppError::BadRequest(format!("{what}: the data is not a JPEG, PNG or WebP picture"))),
    }
    let (width, height) = dimensions(&bytes).ok_or_else(|| AppError::BadRequest(format!("{what}: the picture's header cannot be read (width and height)")))?;
    let bytes = without_hidden_data(bytes, what)?;
    Ok(CheckedPicture { bytes, media_type: declared, width, height })
}

/// The picture without its hidden data (EXIF with the place it was taken, XMP, comments, text
/// chunks; [`crate::picture_metadata`]), the pixel data unchanged; the bytes as they are when
/// there is nothing to remove. Every picture that is stored passes here, so the content hash
/// (its name) is that of the cleaned file. A file whose structure cannot be followed is refused
/// rather than stored with data that could not be removed.
pub fn without_hidden_data(bytes: Vec<u8>, what: &str) -> AppResult<Vec<u8>> {
    match crate::picture_metadata::strip(&bytes) {
        Ok(s) => Ok(s.bytes.unwrap_or(bytes)),
        Err(_) => Err(AppError::BadRequest(format!(
            "{what}: the file's structure cannot be read, so its hidden data (such as where a photo was taken) cannot be removed; save the picture again in an image program and upload that"
        ))),
    }
}

/// SHA-256 of the bytes, lowercase hex.
pub fn content_hash(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/images/").to_string() + name).unwrap()
    }

    #[test]
    fn header_dimensions_of_real_files() {
        for (f, mt, w, h) in [
            ("a.jpg", MediaType::Jpeg, 32, 20),
            ("a-thumb.jpg", MediaType::Jpeg, 8, 5),
            ("e-progressive.jpg", MediaType::Jpeg, 10, 6),
            ("b.png", MediaType::Png, 12, 8),
            ("c.webp", MediaType::Webp, 24, 16),
            ("d-lossless.webp", MediaType::Webp, 24, 16),
            ("f-alpha.webp", MediaType::Webp, 30, 18),
        ] {
            let b = fixture(f);
            assert_eq!(sniff(&b), Some(mt), "{f}");
            assert_eq!(dimensions(&b), Some((w, h)), "{f}");
            // only the header is needed
            let head = &b[..b.len().min(HEADER_BYTES)];
            assert_eq!(dimensions(head), Some((w, h)), "{f}");
        }
    }

    #[test]
    fn truncated_and_foreign_bytes() {
        let b = fixture("a.jpg");
        for n in [0, 1, 3, 10, 20] {
            assert_eq!(dimensions(&b[..n]), None, "{n} bytes");
        }
        assert_eq!(sniff(b"GIF89a......"), None);
        assert_eq!(sniff(b"<svg xmlns="), None);
        assert_eq!(dimensions(b"RIFF\0\0\0\0WEBPVP8 "), None);
        // a JPEG whose scan starts before any frame header has no size
        assert_eq!(dimensions(&[0xFF, 0xD8, 0xFF, 0xDA, 0, 2]), None);
    }

    #[test]
    fn path_pattern() {
        let h = "ab".to_string() + &"0".repeat(62);
        let ok = format!("images/ab/{h}.jpg");
        let p = PicturePath::parse(&ok).unwrap();
        assert!(!p.thumb && p.media_type == MediaType::Jpeg && p.repo_path() == ok && p.url() == format!("/{ok}"));
        let t = PicturePath::parse(&format!("images/ab/{h}.thumb.webp")).unwrap();
        assert!(t.thumb && t.media_type == MediaType::Webp);
        assert!(is_picture_ref(&ok));
        assert!(!is_picture_ref(&format!("images/ab/{h}.thumb.jpg")));
        for bad in [
            format!("/images/ab/{h}.jpg"),
            format!("images/cd/{h}.jpg"),
            format!("images/ab/{}.jpg", h.to_uppercase()),
            format!("images/ab/{h}.jpeg"),
            format!("images/ab/{h}.gif"),
            format!("images/ab/{h}"),
            format!("images/ab/../{h}.jpg"),
            format!("images/ab/x/{h}.jpg"),
            format!("images/ab/{}.jpg", &h[..63]),
            "https://example.com/a.jpg".to_string(),
        ] {
            assert!(PicturePath::parse(&bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn references_in_a_recipe() {
        let a = format!("images/aa/{}.jpg", "a".repeat(64));
        let b = format!("images/bb/{}.png", "b".repeat(64));
        let c = format!("images/cc/{}.webp", "c".repeat(64));
        let src = format!(
            "---\ntitle: T\nimage: {a}\nimages:\n  - {b}\n  - https://example.com/x.jpg\n  - {a}\n---\n\n[- image: {c} -]\n\nBoil @water{{1%l}}. [- image: {b} -]\n\n> look [- image: {a} -]\n\n-- just a comment\n\nServe.\n\n[- image: {c} -]\n"
        );
        let r = crate::cooklang::parse(&src);
        let p = pictures_of(&r);
        assert_eq!(p.main.as_deref(), Some(a.as_str()));
        assert_eq!(p.gallery, vec![b.clone()]);
        assert_eq!(p.external, vec!["https://example.com/x.jpg".to_string()]);
        assert_eq!(p.steps, vec![vec![c.clone(), b.clone()], vec![a.clone()]]);
        assert_eq!(p.orphans, vec![c.clone()]);
        assert_eq!(p.all(), vec![a.clone(), b.clone(), c.clone()]);
        // the step text does not show the tokens
        let steps = r.steps();
        assert_eq!(steps[0].text, "Boil 1 l water.");
        assert_eq!(steps[1].text, "Serve.");
        let lint = lint_pictures(&src, &r);
        assert!(lint.iter().any(|(_, m)| m.contains("after the last step")), "{lint:?}");
    }

    #[test]
    fn comma_list_of_pictures_in_legacy_metadata_and_plain_scalars() {
        // `>>` metadata has no list syntax: the web editor writes `>> images: a, b` (as for tags)
        let a = format!("images/aa/{}.jpg", "a".repeat(64));
        let b = format!("images/bb/{}.png", "b".repeat(64));
        let c = format!("images/cc/{}.webp", "c".repeat(64));
        let src = format!(">> title: T\n>> image: {a}\n>> images: {b}, {c}\n\nBoil @water{{1%l}}.\n");
        let p = pictures_of(&crate::cooklang::parse(&src));
        assert_eq!(p.main.as_deref(), Some(a.as_str()));
        assert_eq!(p.gallery, vec![b.clone(), c.clone()]);
        assert!(p.external.is_empty());
        let src = format!("---\ntitle: T\nimages: {b}, {c}\n---\n\nBoil.\n");
        assert_eq!(pictures_of(&crate::cooklang::parse(&src)).gallery, vec![b.clone(), c.clone()]);
        // a value that is not a list of picture paths stays one external value
        let src = ">> title: T\n>> images: https://example.com/a,b.jpg\n\nBoil.\n";
        let p = pictures_of(&crate::cooklang::parse(src));
        assert!(p.gallery.is_empty());
        assert_eq!(p.external, vec!["https://example.com/a,b.jpg".to_string()]);
    }

    #[test]
    fn canonical_writer_round_trips_picture_tokens_and_keeps_ordinary_comments() {
        let a = format!("images/aa/{}.jpg", "a".repeat(64));
        let b = format!("images/bb/{}.png", "b".repeat(64));
        let src = format!("---\ntitle: T\nimage: {a}\nimages:\n  - {b}\n---\n\n[- image: {b} -]\n[- image: {a} -]\n\n[- just a note -]\n\nBoil @water{{1%l}}. [- image: {a} -] Stir. [- aside -]\n\nServe.\n");
        let r = crate::cooklang::parse(&src);
        let before = pictures_of(&r);
        let written = crate::cooklang::write(&r);
        // picture tokens stay block comments (one per line), an ordinary comment paragraph
        // is written as before (`-- text`), inline comments stay inline
        assert!(written.contains(&format!("[- image: {b} -]\n[- image: {a} -]")), "{written}");
        assert!(written.contains("-- just a note"), "{written}");
        assert!(written.contains(&format!("[- image: {a} -] Stir. [- aside -]")), "{written}");
        let again = crate::cooklang::parse(&written);
        assert_eq!(pictures_of(&again), before);
        assert_eq!(crate::cooklang::write(&again), written, "stable");
        assert_eq!(again.steps()[0].text, r.steps()[0].text);
        // ordinary block comments: unchanged model (a comment segment, not a picture)
        assert!(r.steps()[0].images.iter().map(|i| i.path.clone()).eq([b.clone(), a.clone()]));
        assert!(crate::cooklang::lint(&src).is_empty(), "{:?}", crate::cooklang::lint(&src));
    }

    #[test]
    fn pending_store_is_private_atomic_and_swept() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let store = PendingStore::new(tmp.path().join("pending"), Duration::from_secs(3600), 1000);
        let jpg = fixture("a.jpg");
        let p = PicturePath::full(&content_hash(&jpg), MediaType::Jpeg);
        store.store(&p, &jpg).unwrap();
        assert_eq!(std::fs::metadata(&store.dir).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(std::fs::metadata(store.dir.join(p.file_name())).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(store.read(&p, 10_000).unwrap(), jpg);
        assert!(store.read(&p, 10).is_none(), "size cap");
        assert_eq!(store.info(&p).unwrap().width, Some(32));
        // only the picture itself is there (no temporary file left)
        assert_eq!(std::fs::read_dir(&store.dir).unwrap().count(), 1);
        // total cap
        let png = fixture("b.png");
        let big = PendingStore { max_total: (jpg.len() + 10) as u64, ..store.clone() };
        let q = PicturePath::full(&content_hash(&png), MediaType::Png);
        assert!(matches!(big.store(&q, &png), Err(AppError::Unavailable(_))));
        // the same picture again only refreshes its time, even when the area is full
        big.store(&p, &jpg).unwrap();
        // a symlink is never read
        let link = PicturePath::full(&"d".repeat(64), MediaType::Jpeg);
        std::os::unix::fs::symlink(store.dir.join(p.file_name()), store.dir.join(link.file_name())).unwrap();
        assert!(store.read(&link, 10_000).is_none() && !store.contains(&link));
        // TTL sweep: nothing is old yet; with a zero TTL the picture goes, the symlink stays
        assert_eq!(store.sweep(), 0);
        let zero = PendingStore { ttl: Duration::ZERO, ..store.clone() };
        assert_eq!(zero.sweep(), 1);
        assert!(!store.contains(&p));
        assert!(std::fs::symlink_metadata(store.dir.join(link.file_name())).is_ok());
    }
}
