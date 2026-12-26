//! Video links (YouTube, Facebook, TikTok, Instagram, Vimeo, Dailymotion) for drafts: recognising the address, running `yt-dlp` safely,
//! reading its info.json and captions, and the material text the model is given (docs/DRAFTS.md).
//!
//! * Only the hosts and paths in [`video_ref`] are videos; everything else is an ordinary page.
//! * yt-dlp only ever receives an address built from the checked parts of a [`VideoRef`]
//!   (the canonical URL; for Vimeo the player address of the same video), after `--`, so
//!   nothing else the user typed reaches its command line.
//! * yt-dlp runs without a shell, stdin closed, stdout and stderr read with a cap, inside one
//!   time limit (`DRAFT_VIDEO_TIMEOUT_SECS`), killed when the run is abandoned, in a fresh
//!   private temporary directory that is removed afterwards.
//! * Logs carry the video's site and ID, run time, sizes and counts only; never the transcript,
//!   description or comments.
//!
//! The cache of fetched videos and the orchestration live in `service/draft.rs`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::{cap_chars, one_line};
use crate::error::AppError;

/// Settings of the video reader (from [`crate::config::DraftConfig`]).
#[derive(Debug, Clone)]
pub struct VideoSettings {
    /// `DRAFT_VIDEO_YTDLP`: absolute path of the program.
    pub ytdlp: PathBuf,
    /// `DRAFT_VIDEO_TIMEOUT_SECS`: time limit of one run.
    pub timeout: Duration,
    /// `DRAFT_VIDEO_MAX_COMMENTS`: top-level comments asked for (0 = none).
    pub max_comments: usize,
    /// `DRAFT_VIDEO_SUB_LANGS`: the `--sub-langs` value, also the language preference order.
    pub sub_langs: String,
    /// `DRAFT_MAX_TEXT_CHARS`: cap of the material text.
    pub max_text_chars: usize,
}

/// None when video links are off (DRAFT_VIDEO_YTDLP unset/empty).
pub fn settings(c: &crate::config::DraftConfig) -> Option<VideoSettings> {
    let ytdlp = c.video_ytdlp.as_ref().filter(|p| !p.as_os_str().is_empty())?;
    Some(VideoSettings {
        ytdlp: ytdlp.clone(),
        timeout: Duration::from_secs(c.video_timeout_secs),
        max_comments: c.video_max_comments,
        sub_langs: c.video_sub_langs.clone(),
        max_text_chars: c.max_text_chars,
    })
}

/// Hosts whose `/watch?v=`, `/shorts/`, `/live/` and `/embed/` addresses are videos.
const YOUTUBE_HOSTS: &[&str] = &["youtube.com", "www.youtube.com", "m.youtube.com", "music.youtube.com"];
/// Hosts whose `/reel/`, `/watch?v=`, `/<page>/videos/` and `/share/r|v/` addresses are videos.
const FACEBOOK_HOSTS: &[&str] = &["facebook.com", "www.facebook.com", "m.facebook.com", "web.facebook.com"];
/// Longest numeric Facebook video ID taken (they have 15 to 17 digits today).
const FACEBOOK_ID_MAX: usize = 20;
/// Shortest numeric Facebook video ID taken.
const FACEBOOK_ID_MIN: usize = 5;
/// Longest code of a Facebook share link or an fb.watch link.
const FACEBOOK_CODE_MAX: usize = 32;
/// Shortest such code.
const FACEBOOK_CODE_MIN: usize = 4;

/// Hosts whose `/@<handle>/video/<id>`, `/v/<id>.html` and `/t/<code>/` addresses are videos.
const TIKTOK_HOSTS: &[&str] = &["tiktok.com", "www.tiktok.com", "m.tiktok.com"];
/// Hosts whose `/reel/`, `/reels/`, `/p/` and `/tv/` addresses are videos.
const INSTAGRAM_HOSTS: &[&str] = &["instagram.com", "www.instagram.com"];
/// Hosts whose `/<id>`, `/video/<id>`, `/channels/<name>/<id>` and `/groups/<name>/videos/<id>` addresses are videos.
const VIMEO_HOSTS: &[&str] = &["vimeo.com", "www.vimeo.com"];
/// Hosts whose `/video/<code>` addresses are videos.
const DAILYMOTION_HOSTS: &[&str] = &["dailymotion.com", "www.dailymotion.com"];

/// Where a TikTok short link lives; each is passed to yt-dlp in its own form.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TikTokShort {
    /// `www.tiktok.com/t/<code>/`
    T,
    /// `vm.tiktok.com/<code>/`
    Vm,
    /// `vt.tiktok.com/<code>/`
    Vt,
}

/// A video address the server reads with yt-dlp, reduced to its checked parts.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum VideoRef {
    /// The 11-character YouTube video ID.
    YouTube(String),
    /// The numeric ID of a Facebook video or reel.
    Facebook(String),
    /// The code of a Facebook share link: `/share/r/<code>/` (`reel` true) or `/share/v/<code>/`.
    FacebookShare { reel: bool, code: String },
    /// The code of an `fb.watch/<code>/` short link.
    FbWatch(String),
    /// The numeric ID of a TikTok video.
    TikTok(String),
    /// The code of a TikTok short link.
    TikTokShort { kind: TikTokShort, code: String },
    /// The code of an Instagram reel or post.
    Instagram(String),
    /// The numeric ID of a Vimeo video and, for an unlisted one, the hash that opens it.
    Vimeo { id: String, hash: Option<String> },
    /// The code of a Dailymotion video.
    Dailymotion(String),
}

/// `min..=max` bytes, every one accepted by `ok`.
fn all_of(s: &str, min: usize, max: usize, ok: impl Fn(u8) -> bool) -> bool {
    (min..=max).contains(&s.len()) && s.bytes().all(ok)
}

/// A TikTok video ID: 5 to 20 digits (19 today).
fn valid_tiktok_id(s: &str) -> bool {
    all_of(s, 5, 20, |b| b.is_ascii_digit())
}

/// The code of a TikTok short link: 5 to 20 letters, digits, `_` and `-`.
fn valid_tiktok_code(s: &str) -> bool {
    all_of(s, 5, 20, |b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `@<handle>` as a path segment: 1 to 24 letters, digits, `.` and `_` (the handle is checked
/// and then dropped: yt-dlp reads `/@_/video/<id>` as the same video).
fn valid_tiktok_handle(seg: &str) -> bool {
    seg.strip_prefix('@').is_some_and(|h| all_of(h, 1, 24, |b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_'))
}

/// The code of an Instagram reel or post: 5 to 40 letters, digits, `_` and `-`.
fn valid_instagram_code(s: &str) -> bool {
    all_of(s, 5, 40, |b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// An Instagram account name as a path segment: 1 to 30 letters, digits, `.` and `_`.
fn valid_instagram_user(s: &str) -> bool {
    all_of(s, 1, 30, |b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_')
}

/// A Vimeo video ID: 4 to 12 digits.
fn valid_vimeo_id(s: &str) -> bool {
    all_of(s, 4, 12, |b| b.is_ascii_digit())
}

/// The hash of an unlisted Vimeo video: 8 to 12 lowercase hexadecimal digits.
fn valid_vimeo_hash(s: &str) -> bool {
    all_of(s, 8, 12, |b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A Dailymotion video code: 5 to 10 lowercase letters and digits.
fn valid_dailymotion_code(s: &str) -> bool {
    all_of(s, 5, 10, |b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// A name in a Vimeo channel or group address.
fn valid_vimeo_name(s: &str) -> bool {
    all_of(s, 1, 64, |b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn valid_id(s: &str) -> bool {
    s.len() == 11 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn valid_facebook_id(s: &str) -> bool {
    (FACEBOOK_ID_MIN..=FACEBOOK_ID_MAX).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
}

fn valid_facebook_code(s: &str) -> bool {
    (FACEBOOK_CODE_MIN..=FACEBOOK_CODE_MAX).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

impl VideoRef {
    /// Do the parts pass the rules of [`video_ref`]? (The variants can be built by hand.)
    fn valid(&self) -> bool {
        match self {
            VideoRef::YouTube(id) => valid_id(id),
            VideoRef::Facebook(id) => valid_facebook_id(id),
            VideoRef::FacebookShare { code, .. } | VideoRef::FbWatch(code) => valid_facebook_code(code),
            VideoRef::TikTok(id) => valid_tiktok_id(id),
            VideoRef::TikTokShort { code, .. } => valid_tiktok_code(code),
            VideoRef::Instagram(code) => valid_instagram_code(code),
            VideoRef::Vimeo { id, hash } => valid_vimeo_id(id) && hash.as_deref().is_none_or(valid_vimeo_hash),
            VideoRef::Dailymotion(code) => valid_dailymotion_code(code),
        }
    }

    pub fn is_youtube(&self) -> bool {
        matches!(self, VideoRef::YouTube(_))
    }

    /// Does the site give its videos titles of their own? TikTok, Instagram and Facebook do
    /// not: the server takes the first line of the caption (or the post's text) instead.
    pub fn has_own_title(&self) -> bool {
        matches!(self, VideoRef::YouTube(_) | VideoRef::Vimeo { .. } | VideoRef::Dailymotion(_))
    }

    /// The address kept as the draft's `source` and used as the cache key; also the address
    /// given to yt-dlp, except for Vimeo ([`Self::fetch_url`]).
    /// Built from the checked parts only: no query string of the request survives.
    pub fn canonical_url(&self) -> String {
        match self {
            VideoRef::YouTube(id) => format!("https://www.youtube.com/watch?v={id}"),
            // yt-dlp reads `/reel/<id>` as `/watch/?v=<id>`, so this serves ordinary videos too
            VideoRef::Facebook(id) => format!("https://www.facebook.com/reel/{id}"),
            VideoRef::FacebookShare { reel, code } => format!("https://www.facebook.com/share/{}/{code}/", if *reel { 'r' } else { 'v' }),
            VideoRef::FbWatch(code) => format!("https://fb.watch/{code}/"),
            // yt-dlp reads the video by its ID alone; the handle need not be the real one
            VideoRef::TikTok(id) => format!("https://www.tiktok.com/@_/video/{id}"),
            VideoRef::TikTokShort { kind: TikTokShort::T, code } => format!("https://www.tiktok.com/t/{code}/"),
            VideoRef::TikTokShort { kind: TikTokShort::Vm, code } => format!("https://vm.tiktok.com/{code}/"),
            VideoRef::TikTokShort { kind: TikTokShort::Vt, code } => format!("https://vt.tiktok.com/{code}/"),
            VideoRef::Instagram(code) => format!("https://www.instagram.com/reel/{code}/"),
            VideoRef::Vimeo { id, hash: None } => format!("https://vimeo.com/{id}"),
            VideoRef::Vimeo { id, hash: Some(h) } => format!("https://vimeo.com/{id}/{h}"),
            VideoRef::Dailymotion(code) => format!("https://www.dailymotion.com/video/{code}"),
        }
    }

    /// The address given to yt-dlp: the canonical one, except for Vimeo. Without a login
    /// yt-dlp is refused the `vimeo.com/<id>` page ("The web client only works when
    /// logged-in") and reads the player address of the same video instead.
    pub fn fetch_url(&self) -> String {
        match self {
            VideoRef::Vimeo { id, hash: None } => format!("https://player.vimeo.com/video/{id}"),
            VideoRef::Vimeo { id, hash: Some(h) } => format!("https://player.vimeo.com/video/{id}?h={h}"),
            _ => self.canonical_url(),
        }
    }

    /// The `%(id)s` yt-dlp names its files with, when the address already says it (a share or
    /// fb.watch link only gives it once yt-dlp has followed the link).
    fn known_id(&self) -> Option<&str> {
        match self {
            VideoRef::YouTube(id) | VideoRef::Facebook(id) | VideoRef::TikTok(id) | VideoRef::Instagram(id) | VideoRef::Dailymotion(id) => Some(id),
            VideoRef::Vimeo { id, .. } => Some(id),
            _ => None,
        }
    }
}

/// For the logs: the bare ID of a YouTube video, `<site>:<id>` for every other one
/// (`facebook:<id>`, `facebook-share:<code>`, `fb.watch:<code>`, `tiktok:<id>`,
/// `tiktok-short:<code>`, `instagram:<code>`, `vimeo:<id>`, `dailymotion:<code>`).
impl std::fmt::Display for VideoRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VideoRef::YouTube(id) => f.write_str(id),
            VideoRef::Facebook(id) => write!(f, "facebook:{id}"),
            VideoRef::FacebookShare { code, .. } => write!(f, "facebook-share:{code}"),
            VideoRef::FbWatch(code) => write!(f, "fb.watch:{code}"),
            VideoRef::TikTok(id) => write!(f, "tiktok:{id}"),
            VideoRef::TikTokShort { code, .. } => write!(f, "tiktok-short:{code}"),
            VideoRef::Instagram(code) => write!(f, "instagram:{code}"),
            // the hash is a secret of the address: not in the logs
            VideoRef::Vimeo { id, .. } => write!(f, "vimeo:{id}"),
            VideoRef::Dailymotion(code) => write!(f, "dailymotion:{code}"),
        }
    }
}

/// The one value of the query parameter `name`; none when it is missing or given twice.
fn one_query_value(url: &url::Url, name: &str) -> Option<String> {
    let mut vs = url.query_pairs().filter(|(k, _)| k == name).map(|(_, v)| v.into_owned());
    let v = vs.next()?;
    // two different values would be ambiguous
    vs.next().is_none().then_some(v)
}

/// The video when `url` is a recognised video address of one of the sites (docs/DRAFTS.md).
pub fn video_ref(url: &url::Url) -> Option<VideoRef> {
    if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() || url.password().is_some() || url.port().is_some() {
        return None;
    }
    let host = match url.host()? {
        url::Host::Domain(d) => d.to_ascii_lowercase(),
        _ => return None,
    };
    // path segments without one trailing empty segment ("/shorts/ID/")
    let mut segs: Vec<&str> = url.path_segments()?.collect();
    if segs.len() > 1 && segs.last() == Some(&"") {
        segs.pop();
    }
    let r = if host == "youtu.be" {
        match segs.as_slice() {
            [id] => VideoRef::YouTube((*id).to_string()),
            _ => return None,
        }
    } else if YOUTUBE_HOSTS.contains(&host.as_str()) {
        match segs.as_slice() {
            ["watch"] => VideoRef::YouTube(one_query_value(url, "v")?),
            ["shorts" | "live" | "embed", id] => VideoRef::YouTube((*id).to_string()),
            _ => return None,
        }
    } else if host == "fb.watch" {
        match segs.as_slice() {
            [code] => VideoRef::FbWatch((*code).to_string()),
            _ => return None,
        }
    } else if FACEBOOK_HOSTS.contains(&host.as_str()) {
        match segs.as_slice() {
            ["reel", id] => VideoRef::Facebook((*id).to_string()),
            ["watch"] => VideoRef::Facebook(one_query_value(url, "v")?),
            ["share", kind @ ("r" | "v"), code] => VideoRef::FacebookShare { reel: *kind == "r", code: (*code).to_string() },
            // a page's video, with or without a title slug before the ID
            [page, "videos", id] | [page, "videos", _, id] if !page.is_empty() => VideoRef::Facebook((*id).to_string()),
            _ => return None,
        }
    } else if host == "vm.tiktok.com" || host == "vt.tiktok.com" {
        let kind = if host == "vm.tiktok.com" { TikTokShort::Vm } else { TikTokShort::Vt };
        match segs.as_slice() {
            [code] => VideoRef::TikTokShort { kind, code: (*code).to_string() },
            _ => return None,
        }
    } else if TIKTOK_HOSTS.contains(&host.as_str()) {
        match segs.as_slice() {
            // `/@<handle>/photo/<id>` is a set of pictures, not a video
            [handle, "video", id] if valid_tiktok_handle(handle) => VideoRef::TikTok((*id).to_string()),
            ["v", file] => VideoRef::TikTok(file.strip_suffix(".html")?.to_string()),
            ["t", code] => VideoRef::TikTokShort { kind: TikTokShort::T, code: (*code).to_string() },
            _ => return None,
        }
    } else if INSTAGRAM_HOSTS.contains(&host.as_str()) {
        match segs.as_slice() {
            ["reel" | "reels" | "p" | "tv", code] => VideoRef::Instagram((*code).to_string()),
            // the form the app's share sheet gives: `/<account>/reel/<code>/`
            [user, "reel" | "p", code] if valid_instagram_user(user) => VideoRef::Instagram((*code).to_string()),
            _ => return None,
        }
    } else if VIMEO_HOSTS.contains(&host.as_str()) || host == "player.vimeo.com" {
        let player = host == "player.vimeo.com";
        let (id, path_hash) = match segs.as_slice() {
            ["video", id] => (*id, None),
            [id] if !player => (*id, None),
            [id, hash] if !player && valid_vimeo_id(id) => (*id, Some((*hash).to_string())),
            ["channels", name, id] if !player && valid_vimeo_name(name) => (*id, None),
            ["groups", name, "videos", id] if !player && valid_vimeo_name(name) => (*id, None),
            _ => return None,
        };
        // an unlisted video's hash: a path segment, or `?h=` (the player's form)
        let hash = match path_hash {
            Some(h) => Some(h),
            None if url.query_pairs().any(|(k, _)| k == "h") => Some(one_query_value(url, "h")?),
            None => None,
        };
        VideoRef::Vimeo { id: id.to_string(), hash }
    } else if host == "dai.ly" {
        match segs.as_slice() {
            [code] => VideoRef::Dailymotion((*code).to_string()),
            _ => return None,
        }
    } else if DAILYMOTION_HOSTS.contains(&host.as_str()) {
        match segs.as_slice() {
            // `/video/<code>_a-title-slug`: the code ends at the first `_`
            ["video", code] => VideoRef::Dailymotion(code.split('_').next().unwrap_or("").to_string()),
            _ => return None,
        }
    } else {
        return None;
    };
    r.valid().then_some(r)
}

#[derive(Debug, Clone, Default)]
pub struct Chapter {
    pub title: String,
    pub start_secs: u32,
    pub end_secs: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct Cue {
    pub start_secs: f64,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TranscriptKind {
    #[default]
    None,
    Subtitles,
    Automatic,
}

#[derive(Debug, Clone, Default)]
pub struct Video {
    /// The ID yt-dlp gave the video (for a Facebook share link, the video the link led to).
    pub id: String,
    /// The canonical URL.
    pub url: String,
    pub title: String,
    pub channel: Option<String>,
    pub description: String,
    pub duration_secs: Option<u32>,
    pub thumbnail: Option<String>,
    pub chapters: Vec<Chapter>,
    pub pinned_comment: Option<String>,
    pub transcript: Vec<Cue>,
    pub transcript_kind: TranscriptKind,
    /// Later cues were dropped when the video was read ([`limit_transcript`]).
    pub transcript_truncated: bool,
    /// Recipe-page candidates from the description and pinned comment, shortener links
    /// included (see [`skipped_host`]).
    pub links: Vec<String>,
    /// The links of the description and pinned comment that are never fetched but are not
    /// video or social sites (link hubs; not shops): named when no recipe is found.
    pub other_links: Vec<String>,
}

// ----- running yt-dlp -----------------------------------------------------------------------

/// Cap of stdout and stderr each.
const MAX_OUTPUT_BYTES: usize = 1024 * 1024;
/// Largest info.json read.
const MAX_INFO_BYTES: u64 = 32 * 1024 * 1024;
/// Largest subtitle file read.
const MAX_VTT_BYTES: u64 = 16 * 1024 * 1024;
/// Longest yt-dlp error text passed on to the client.
const MAX_ERROR_CHARS: usize = 200;
/// Public prefix of every failure.
const FAILED: &str = "the video could not be read";
/// Longest description kept (YouTube allows 5000 characters).
pub const MAX_DESCRIPTION_CHARS: usize = 10_000;
/// Longest pinned comment kept (YouTube allows 10000 characters).
pub const MAX_PINNED_CHARS: usize = 10_000;
/// The transcript kept in memory (and in the cache) is at most this many times
/// `DRAFT_MAX_TEXT_CHARS` characters of cue text; later cues are dropped.
pub const TRANSCRIPT_KEEP_FACTOR: usize = 4;

/// The exact argument list (contract section 3).
fn ytdlp_args(r: &VideoRef, out_dir: &Path, s: &VideoSettings) -> Vec<OsString> {
    let mut a: Vec<OsString> = [
        "--ignore-config",
        "--no-playlist",
        "--skip-download",
        "--no-progress",
        "--no-warnings",
        // one caption track that cannot be downloaded (YouTube answers 429 for some, often the
        // machine-translated one) must not end the run before info.json and the other tracks
        // are written; a video that cannot be read at all still fails with its ERROR line
        "--ignore-errors",
        "--write-info-json",
        "--write-subs",
        "--write-auto-subs",
        "--sub-format",
        "vtt",
        "--sub-langs",
    ]
    .iter()
    .map(OsString::from)
    .collect();
    a.push(s.sub_langs.clone().into());
    if s.max_comments > 0 {
        a.push("--write-comments".into());
        // the comment limits are settings of the YouTube extractor only
        if r.is_youtube() {
            a.push("--extractor-args".into());
            a.push(format!("youtube:max_comments={},all,0,0;comment_sort=top", s.max_comments).into());
        }
    }
    a.push("-o".into());
    a.push(out_dir.join("%(id)s.%(ext)s").into_os_string());
    a.push("--".into());
    a.push(r.fetch_url().into());
    a
}

/// The whole message when YouTube refuses to show a video to the server until it signs in
/// ("Sign in to confirm you’re not a bot"): plain words, without yt-dlp's text, since neither a
/// newer yt-dlp nor another try right away helps.
pub const YOUTUBE_REFUSAL: &str = "YouTube is refusing to show videos to this server for now (it asks for a sign-in to prove the request is not automated). This usually passes within a day. Try again later, or paste the video's description as text.";
/// The whole message when Vimeo wants a login for a video (HTTP 401 on the player address, an
/// embed-only video, or "The web client only works when logged-in").
pub const VIMEO_LOGIN: &str = "Vimeo did not let this server read the video without a login. Paste the video's description as text instead.";

/// Is `m` one of the failures said in plain words ([`YOUTUBE_REFUSAL`], [`VIMEO_LOGIN`])? Such
/// a message is passed on as it is, without the hint about a newer yt-dlp release.
pub fn is_plain_failure(m: &str) -> bool {
    m == YOUTUBE_REFUSAL || m == VIMEO_LOGIN
}

/// Is this yt-dlp error YouTube's demand to sign in and prove the request is not automated
/// ("Sign in to confirm you’re not a bot", with a typographic or a plain apostrophe)? Not the
/// age check ("Sign in to confirm your age").
fn is_bot_refusal(error: &str) -> bool {
    error.replace('’', "'").to_ascii_lowercase().contains("sign in to confirm you're not a bot")
}

/// Is this yt-dlp error Vimeo asking for a login (seen with yt-dlp 2026.12.06 and 2026.12.12 on
/// public videos)?
fn is_vimeo_login(error: &str) -> bool {
    error.contains("HTTP Error 401") || error.contains("embed-only video") || error.contains("only works when logged-in")
}

/// The client-visible failure, from what yt-dlp printed: a known refusal in plain words
/// ([`YOUTUBE_REFUSAL`], [`VIMEO_LOGIN`]) when any `ERROR:` line is one (with
/// `--ignore-errors` the refusal need not be the first), else [`FAILED`] plus at most 200
/// characters of the first error line, with URL query strings and the temporary directory
/// removed.
fn failure(r: &VideoRef, stderr: &[u8], tmp: &Path) -> AppError {
    let text = String::from_utf8_lossy(stderr);
    let errors: Vec<&str> = text.lines().filter_map(|l| l.trim().strip_prefix("ERROR:")).map(str::trim).collect();
    let plain = match r {
        VideoRef::YouTube(_) => errors.iter().any(|e| is_bot_refusal(e)).then_some(YOUTUBE_REFUSAL),
        VideoRef::Vimeo { .. } => errors.iter().any(|e| is_vimeo_login(e)).then_some(VIMEO_LOGIN),
        _ => None,
    };
    if let Some(m) = plain {
        return AppError::FetchFailed(m.to_string());
    }
    match errors.first().map(|d| clean_error_text(d, tmp)).filter(|d| !d.is_empty()) {
        Some(d) => AppError::FetchFailed(format!("{FAILED}: {d}")),
        None => AppError::FetchFailed(FAILED.to_string()),
    }
}

fn clean_error_text(d: &str, tmp: &Path) -> String {
    let tmp = tmp.to_string_lossy();
    let d = if tmp.len() > 1 { d.replace(tmp.as_ref(), "<tmp>") } else { d.to_string() };
    let words: Vec<String> = d
        .split_whitespace()
        .map(|w| match w.find("://") {
            Some(_) => w.split(['?', '#']).next().unwrap_or("").to_string(),
            None => w.to_string(),
        })
        .collect();
    let s: String = words.join(" ").chars().filter(|c| !c.is_control()).collect();
    cap_chars(&s, MAX_ERROR_CHARS)
}

/// Run yt-dlp and read its files. Errors: AppError::FetchFailed (section 2 message rules).
pub async fn fetch_video(r: &VideoRef, s: &VideoSettings) -> crate::error::AppResult<Video> {
    if !r.valid() {
        return Err(AppError::BadRequest("not a video address this server reads".into()));
    }
    let id = r.to_string();
    let id = id.as_str();
    let started = Instant::now();
    let tmp = tempfile::Builder::new().prefix("recipe-video-").tempdir().map_err(|e| AppError::Internal(format!("video temp dir: {e}")))?;
    let dir = tmp.path().to_path_buf();

    let mut cmd = tokio::process::Command::new(&s.ytdlp);
    // a short list of variables, never the server's settings and secrets (src/ytdlp.rs)
    crate::ytdlp::program_env(&mut cmd);
    cmd.args(ytdlp_args(r, &dir, s)).current_dir(&dir);
    // stdin closed, its own process group killed when the run ends (also every program it
    // started, and when the request is abandoned), output read with a cap (src/ytdlp/run.rs)
    let (status, stderr) = match crate::ytdlp::run::run_capped(&mut cmd, s.timeout, MAX_OUTPUT_BYTES).await {
        Ok(f) => (f.status, f.stderr),
        Err(crate::ytdlp::run::RunError::Spawn(e)) => {
            tracing::warn!(video_id = id, error = %e, "yt-dlp could not be started");
            return Err(AppError::FetchFailed(format!("{FAILED}: the video reader could not be started")));
        }
        Err(crate::ytdlp::run::RunError::TimedOut) => {
            tracing::warn!(video_id = id, secs = s.timeout.as_secs(), "yt-dlp timed out");
            return Err(AppError::FetchFailed(format!("{FAILED}: it took longer than {} seconds", s.timeout.as_secs())));
        }
    };
    let ok = matches!(&status, Ok(st) if st.success());
    let code = status.as_ref().ok().and_then(|st| st.code());
    let elapsed_ms = started.elapsed().as_millis() as u64;

    // the video's info.json: `<id>.info.json`. A share or fb.watch link names its video only
    // here, and a post with several videos also writes one file for the list, which is skipped.
    let mut found = None;
    for stem in info_stems(&dir, r).await {
        let info_path = dir.join(format!("{stem}.info.json"));
        let info_len = match tokio::fs::metadata(&info_path).await {
            Ok(m) if m.is_file() => m.len(),
            _ => continue,
        };
        if info_len > MAX_INFO_BYTES {
            tracing::warn!(video_id = id, info_bytes = info_len, "yt-dlp info.json too large");
            return Err(AppError::FetchFailed(format!("{FAILED}: its information is too large")));
        }
        // up to 32 MiB of JSON: read and parsed on the blocking pool (yt-dlp runs are limited
        // by DRAFT_VIDEO_MAX_CONCURRENT, which bounds these too)
        let parsed = crate::blocking::unbounded(move || std::fs::read(&info_path).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok())).await?;
        let info: Value = match parsed {
            Some(v @ Value::Object(_)) => v,
            _ => return Err(AppError::FetchFailed(format!("{FAILED}: its information could not be understood"))),
        };
        if str_field(&info, "_type") == Some("playlist") {
            continue;
        }
        found = Some((stem, info, info_len));
        break;
    }
    let Some((stem, info, info_len)) = found else {
        tracing::warn!(video_id = id, elapsed_ms, exit_code = ?code, stderr_bytes = stderr.len(), "yt-dlp wrote no info.json");
        return Err(failure(r, &stderr, &dir));
    };

    // captions: manual before automatic, then the language order of DRAFT_VIDEO_SUB_LANGS
    let mut vtt_raw: Option<Vec<u8>> = None;
    let mut automatic = false;
    let mut vtt_bytes = 0u64;
    for (lang, auto) in subtitle_choices(&info, &list_vtt_langs(&dir, &stem).await, &s.sub_langs) {
        // `.srt` when the site has no VTT (Dailymotion); [`parse_vtt`] reads both
        for ext in SUBTITLE_EXTS {
            let p = dir.join(format!("{stem}.{lang}.{ext}"));
            let Ok(m) = tokio::fs::metadata(&p).await else { continue };
            if !m.is_file() || m.len() > MAX_VTT_BYTES {
                continue;
            }
            if let Ok(b) = tokio::fs::read(&p).await {
                vtt_bytes = b.len() as u64;
                vtt_raw = Some(b);
                // Dailymotion lists its speech recognition among the subtitles, as `<lang>-auto`
                automatic = auto || lang.ends_with("-auto");
                break;
            }
        }
        if vtt_raw.is_some() {
            break;
        }
    }

    // the captions (up to 16 MiB) and the information are parsed on the blocking pool
    let keep_chars = s.max_text_chars.saturating_mul(TRANSCRIPT_KEEP_FACTOR);
    let mut v = crate::blocking::unbounded(move || {
        let vtt_text = vtt_raw.map(|b| String::from_utf8_lossy(&b).into_owned());
        let mut v = parse_info(&info, vtt_text.as_deref(), automatic);
        drop(vtt_text);
        limit_transcript(&mut v, keep_chars);
        v
    })
    .await?;
    v.id = stem;
    v.url = r.canonical_url();
    if s.max_comments == 0 {
        v.pinned_comment = None;
        (v.links, v.other_links) = extract_links(&[v.description.as_str()]);
    }
    tracing::info!(
        video_id = id,
        elapsed_ms,
        exit_ok = ok,
        exit_code = ?code,
        info_bytes = info_len,
        vtt_bytes,
        cues = v.transcript.len(),
        transcript_truncated = v.transcript_truncated,
        automatic_captions = matches!(v.transcript_kind, TranscriptKind::Automatic),
        chapters = v.chapters.len(),
        links = v.links.len(),
        pinned_comment = v.pinned_comment.is_some(),
        "video read"
    );
    drop(tmp);
    Ok(v)
}

/// The names `<stem>.info.json` to look for, in order. YouTube: the video ID only. The other
/// sites: the ID the address gives first, then every such file yt-dlp wrote with a name of
/// letters, digits, `_` and `-` (a share or short link names its video only there, and an
/// Instagram post with several videos names each by its own code).
async fn info_stems(dir: &Path, r: &VideoRef) -> Vec<String> {
    let known = r.known_id().map(str::to_string);
    if r.is_youtube() {
        return known.into_iter().collect();
    }
    let mut out = vec![];
    let Ok(mut rd) = tokio::fs::read_dir(dir).await else { return out };
    while let Ok(Some(e)) = rd.next_entry().await {
        let name = e.file_name().to_string_lossy().into_owned();
        if let Some(stem) = name.strip_suffix(".info.json")
            && !stem.is_empty()
            && stem.len() <= 64
            && stem.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            out.push(stem.to_string());
        }
    }
    out.sort();
    out.retain(|s| Some(s) != known.as_ref());
    known.into_iter().chain(out).collect()
}

/// The subtitle files read, in order of preference.
const SUBTITLE_EXTS: [&str; 2] = ["vtt", "srt"];

/// Languages `L` of the files `<id>.<L>.vtt` (or `.srt`) in `dir`, each once.
async fn list_vtt_langs(dir: &Path, id: &str) -> Vec<String> {
    let mut out = vec![];
    let Ok(mut rd) = tokio::fs::read_dir(dir).await else { return out };
    let prefix = format!("{id}.");
    while let Ok(Some(e)) = rd.next_entry().await {
        let name = e.file_name().to_string_lossy().into_owned();
        if let Some(lang) = name.strip_prefix(&prefix).and_then(|r| r.strip_suffix(".vtt").or_else(|| r.strip_suffix(".srt"))) {
            if !lang.is_empty() && lang.len() <= 40 && lang.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') && !out.iter().any(|l| l == lang) {
                out.push(lang.to_string());
            }
        }
    }
    out
}

/// The available languages in preference order, each with "is automatic": manual subtitles
/// (keys of info.json `subtitles`) first, then by the first `sub_langs` pattern that matches,
/// then (automatic captions only) the `-orig` track before the others, then shorter and
/// alphabetical names. YouTube's `<lang>-orig` is the speech recognition in the video's own
/// language; a plain `<lang>` automatic track may be a machine translation of another
/// language's recognition, so `en-orig` beats `en` when both exist.
fn subtitle_choices(info: &Value, available: &[String], sub_langs: &str) -> Vec<(String, bool)> {
    let manual = |l: &str| info.get("subtitles").and_then(Value::as_object).is_some_and(|m| m.contains_key(l));
    let patterns: Vec<&str> = sub_langs.split(',').map(str::trim).filter(|p| !p.is_empty()).collect();
    let rank = |l: &str| -> Option<usize> {
        if patterns.iter().any(|p| p.strip_prefix('-').is_some_and(|n| lang_matches(n, l))) {
            return None;
        }
        Some(patterns.iter().filter(|p| !p.starts_with('-')).position(|p| lang_matches(p, l)).unwrap_or(patterns.len()))
    };
    let mut v: Vec<(String, bool, usize)> = available.iter().filter_map(|l| rank(l).map(|r| (l.clone(), !manual(l), r))).collect();
    let not_orig = |l: &(String, bool, usize)| !(l.1 && l.0.ends_with("-orig"));
    v.sort_by(|a, b| (a.1, a.2, not_orig(a), a.0.len(), &a.0).cmp(&(b.1, b.2, not_orig(b), b.0.len(), &b.0)));
    v.into_iter().map(|(l, auto, _)| (l, auto)).collect()
}

/// Whole-string match of a `--sub-langs` pattern (a regular expression of literal characters,
/// `.` = any character and `x*` = any number of x; the only syntax the setting allows), or
/// `all`.
fn lang_matches(pattern: &str, lang: &str) -> bool {
    if pattern == "all" {
        return true;
    }
    fn m(p: &[u8], s: &[u8]) -> bool {
        if p.is_empty() {
            return s.is_empty();
        }
        let one = |c: u8| p[0] == b'.' || p[0] == c;
        if p.len() >= 2 && p[1] == b'*' {
            if m(&p[2..], s) {
                return true;
            }
            let mut i = 0;
            while i < s.len() && one(s[i]) {
                i += 1;
                if m(&p[2..], &s[i..]) {
                    return true;
                }
            }
            return false;
        }
        !s.is_empty() && one(s[0]) && m(&p[1..], &s[1..])
    }
    m(pattern.as_bytes(), lang.as_bytes())
}

// ----- info.json and captions -----------------------------------------------------------------

fn str_field<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

fn secs_field(v: &Value, k: &str) -> Option<u32> {
    v.get(k).and_then(Value::as_f64).filter(|f| f.is_finite() && *f >= 0.0 && *f < u32::MAX as f64).map(|f| f as u32)
}

/// Longest title kept of a Facebook video (Facebook has no titles; yt-dlp gives the post's text).
pub const MAX_FACEBOOK_TITLE_CHARS: usize = 200;

/// Is `s` a count as Facebook writes it ("577", "2.9K", "1,234", "1.2M")?
fn engagement_count(s: &str) -> bool {
    let digits = s.trim_end_matches(['K', 'M', 'B', 'k', 'm', 'b']);
    s.len() - digits.len() <= 1 && digits.starts_with(|c: char| c.is_ascii_digit()) && digits.chars().all(|c| c.is_ascii_digit() || c == '.' || c == ',')
}

/// The title yt-dlp gives a Facebook video, without what Facebook adds to the post's text:
/// the counts in front ("2.9K reactions · 577 shares | ", "1.2M views · 3K reactions | ") and
/// the page's name behind (" | Page name"); at most [`MAX_FACEBOOK_TITLE_CHARS`] characters.
fn facebook_title(title: &str, uploader: Option<&str>) -> String {
    const COUNTED: &[&str] = &["reaction", "reactions", "share", "shares", "view", "views", "comment", "comments", "like", "likes"];
    let mut t = title;
    if let Some((head, rest)) = t.split_once(" | ") {
        let counts = head.split(" · ").all(|part| {
            let mut words = part.split(' ');
            matches!((words.next(), words.next(), words.next()), (Some(n), Some(w), None) if engagement_count(n) && COUNTED.contains(&w))
        });
        if counts && !rest.trim().is_empty() {
            t = rest;
        }
    }
    if let Some(rest) = uploader.filter(|u| !u.is_empty()).and_then(|u| t.strip_suffix(u)).and_then(|r| r.strip_suffix(" | "))
        && !rest.trim().is_empty()
    {
        t = rest;
    }
    cap_chars(t.trim(), MAX_FACEBOOK_TITLE_CHARS)
}

/// Longest title made from a caption ([`caption_title`]).
pub const MAX_CAPTION_TITLE_CHARS: usize = MAX_FACEBOOK_TITLE_CHARS;

/// The title of a TikTok or Instagram video. Neither site has titles: yt-dlp gives the
/// caption cut short with "..." (TikTok) or "Video by <account>" (Instagram), so the first
/// line of the caption (the description) is used, at most [`MAX_CAPTION_TITLE_CHARS`]
/// characters; yt-dlp's title when there is no caption.
fn caption_title(title: &str, description: Option<&str>) -> String {
    let first = description.and_then(|d| d.lines().map(one_line).find(|l| !l.is_empty()));
    cap_chars(first.as_deref().unwrap_or(title).trim(), MAX_CAPTION_TITLE_CHARS)
}

/// Pure: build a Video from info.json and an optional VTT text (`automatic` = the VTT came from automatic captions).
/// `id` and `url` are only filled in for a YouTube ID; [`fetch_video`] sets both from its [`VideoRef`].
pub fn parse_info(info: &Value, vtt: Option<&str>, automatic: bool) -> Video {
    let id = str_field(info, "id").filter(|i| valid_id(i)).unwrap_or("").to_string();
    let url = if id.is_empty() { String::new() } else { VideoRef::YouTube(id.clone()).canonical_url() };
    let nonempty = |k: &str| str_field(info, k).map(one_line).filter(|s| !s.is_empty());
    let channel = nonempty("channel").or_else(|| nonempty("uploader"));
    let title = str_field(info, "title").map(one_line).unwrap_or_default();
    let title = match str_field(info, "extractor_key") {
        Some(k) if k.eq_ignore_ascii_case("facebook") => facebook_title(&title, nonempty("uploader").as_deref()),
        Some(k) if k.eq_ignore_ascii_case("tiktok") || k.eq_ignore_ascii_case("instagram") => caption_title(&title, str_field(info, "description")),
        _ => title,
    };
    let description = str_field(info, "description").map(|d| cap_chars(d.replace("\r\n", "\n").trim(), MAX_DESCRIPTION_CHARS)).unwrap_or_default();
    let thumbnail = str_field(info, "thumbnail").filter(|t| t.starts_with("https://") || t.starts_with("http://")).map(str::to_string);
    let chapters = info
        .get("chapters")
        .and_then(Value::as_array)
        .map(|cs| {
            cs.iter()
                .filter_map(|c| {
                    let title = one_line(str_field(c, "title")?);
                    let start_secs = secs_field(c, "start_time")?;
                    Some(Chapter { title, start_secs, end_secs: secs_field(c, "end_time") })
                })
                .collect()
        })
        .unwrap_or_default();
    let pinned_comment = info
        .get("comments")
        .and_then(Value::as_array)
        .and_then(|cs| cs.iter().find(|c| c.get("is_pinned").and_then(Value::as_bool) == Some(true)))
        .and_then(|c| str_field(c, "text"))
        .map(|t| cap_chars(t.replace("\r\n", "\n").trim(), MAX_PINNED_CHARS))
        .filter(|t| !t.is_empty());
    let mut texts: Vec<&str> = vec![description.as_str()];
    if let Some(p) = &pinned_comment {
        texts.push(p);
    }
    let (links, other_links) = extract_links(&texts);
    let transcript = vtt.map(parse_vtt).unwrap_or_default();
    let transcript_kind = match (transcript.is_empty(), automatic) {
        (true, _) => TranscriptKind::None,
        (false, true) => TranscriptKind::Automatic,
        (false, false) => TranscriptKind::Subtitles,
    };
    Video {
        id,
        url,
        title,
        channel,
        description,
        duration_secs: secs_field(info, "duration"),
        thumbnail,
        chapters,
        pinned_comment,
        transcript,
        transcript_kind,
        transcript_truncated: false,
        links,
        other_links,
    }
}

/// Keep at most `max_chars` characters of cue text (whole cues, from the start); the rest is
/// dropped and `transcript_truncated` set, so a long video does not keep megabytes in the cache.
pub fn limit_transcript(v: &mut Video, max_chars: usize) {
    let mut total = 0usize;
    let keep = v
        .transcript
        .iter()
        .position(|c| {
            total += c.text.chars().count() + 1;
            total > max_chars
        })
        .unwrap_or(v.transcript.len());
    if keep < v.transcript.len() {
        v.transcript.truncate(keep);
        v.transcript.shrink_to_fit();
        v.transcript_truncated = true;
    }
}

/// `hh:mm:ss.mmm` or `mm:ss.mmm` -> seconds.
fn vtt_time(s: &str) -> Option<f64> {
    let s = s.trim().replace(',', ".");
    let parts: Vec<&str> = s.split(':').collect();
    let (h, m, sec) = match parts.as_slice() {
        [h, m, s] => (h.parse::<u64>().ok()?, m.parse::<u64>().ok()?, s.parse::<f64>().ok()?),
        [m, s] => (0, m.parse::<u64>().ok()?, s.parse::<f64>().ok()?),
        _ => return None,
    };
    let whole = h.checked_mul(3600)?.checked_add(m.checked_mul(60)?)?;
    (sec.is_finite() && sec >= 0.0).then(|| whole as f64 + sec)
}

/// Remove `<...>` tags (`<c>`, `<00:00:01.000>`, `<v Name>`), decode entities, one line.
fn cue_text(lines: &[&str]) -> String {
    let mut out = String::new();
    for l in lines {
        let mut in_tag = false;
        for ch in l.chars() {
            match ch {
                '<' => in_tag = true,
                '>' if in_tag => in_tag = false,
                c if !in_tag => out.push(c),
                _ => {}
            }
        }
        out.push(' ');
    }
    one_line(&super::html::decode_entities(&out))
}

/// Words of a rolling auto-caption cue compared with the transcript so far.
const MAX_OVERLAP_WORDS: usize = 80;

pub fn parse_vtt(vtt: &str) -> Vec<Cue> {
    let vtt = vtt.strip_prefix('\u{feff}').unwrap_or(vtt);
    let lines: Vec<&str> = vtt.lines().map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    let mut cues: Vec<Cue> = vec![];
    // the last words emitted, for collapsing the rolling duplicates of automatic captions
    let mut tail: Vec<String> = vec![];
    let mut i = 0;
    while i < lines.len() {
        // a block: lines up to the next empty line
        let start = i;
        while i < lines.len() && !lines[i].is_empty() {
            i += 1;
        }
        let block = &lines[start..i];
        while i < lines.len() && lines[i].is_empty() {
            i += 1;
        }
        let Some(t) = block.iter().position(|l| l.contains("-->")) else { continue };
        if t > 1 {
            continue; // header, NOTE, STYLE or REGION block
        }
        let Some(start_secs) = block[t].split("-->").next().and_then(vtt_time) else { continue };
        let text = cue_text(&block[t + 1..]);
        if text.is_empty() {
            continue;
        }
        let words: Vec<&str> = text.split(' ').collect();
        let max_k = words.len().min(tail.len()).min(MAX_OVERLAP_WORDS);
        let k = (1..=max_k)
            .rev()
            .find(|&k| tail[tail.len() - k..].iter().zip(&words[..k]).all(|(a, b)| *a == b.to_lowercase()))
            .unwrap_or(0);
        let new = &words[k..];
        if new.is_empty() {
            continue;
        }
        tail.extend(new.iter().map(|w| w.to_lowercase()));
        if tail.len() > MAX_OVERLAP_WORDS {
            tail.drain(..tail.len() - MAX_OVERLAP_WORDS);
        }
        cues.push(Cue { start_secs, text: new.join(" ") });
    }
    cues
}

// ----- links ----------------------------------------------------------------------------------

/// Hosts never taken as recipe pages, by group (see [`skipped_host`]). `name` matches the host
/// and its subdomains; `name.*` matches `name` under any one- or two-label top-level domain
/// (amazon.com, amazon.co.uk, smile.amazon.de).
///
/// Video and social sites.
pub const SOCIAL_LINK_HOSTS: &[&str] = &[
    "youtube.com", "youtu.be", "youtube-nocookie.com", "google.*", "goo.gl", "g.co", "g.page",
    "instagram.com", "instagr.am", "tiktok.com", "facebook.com", "fb.com", "fb.me", "fb.watch",
    "x.com", "twitter.com", "t.co", "threads.net", "pinterest.*", "pin.it", "snapchat.com",
    "reddit.com", "redd.it", "twitch.tv", "discord.gg", "discord.com", "whatsapp.com", "wa.me",
    "t.me", "telegram.me", "spotify.com", "spoti.fi", "apple.co", "music.apple.com", "podcasts.apple.com",
    "bsky.app", "linkedin.com", "lnkd.in", "vimeo.com", "dailymotion.com", "dai.ly",
];
/// Support and link hubs.
pub const HUB_LINK_HOSTS: &[&str] = &[
    "patreon.com", "ko-fi.com", "buymeacoffee.com",
    "linktr.ee", "beacons.ai", "linkin.bio", "lnk.bio", "campsite.bio", "hoo.be", "msha.ke", "bio.link",
    "stan.store", "flow.page",
];
/// Shorteners and affiliate redirects: followed (the page finally reached is used when its
/// host is on none of these lists).
pub const SHORTENER_LINK_HOSTS: &[&str] = &[
    "bit.ly", "bitly.com", "tinyurl.com", "ow.ly", "buff.ly", "is.gd", "v.gd", "rebrand.ly", "cutt.ly",
    "shorturl.at", "tiny.cc", "rb.gy", "t.ly", "geni.us", "lnk.to", "found.ee", "smarturl.it", "go.magik.ly",
    "shareasale.com", "awin1.com", "howl.me", "shop-links.co", "click.linksynergy.com", "kit.co",
];
/// Shops and payment pages.
pub const SHOP_LINK_HOSTS: &[&str] = &[
    "paypal.com", "paypal.me", "gofundme.com",
    "amazon.*", "amzn.to", "amzn.eu", "amzn.com", "a.co", "ebay.*", "etsy.com", "aliexpress.com",
    "temu.com", "walmart.com", "target.com", "bestbuy.com", "shopltk.com", "liketoknow.it", "shopmy.us",
    "shop.app", "myshopify.com", "teespring.com", "spring.com", "creator-spring.com", "fourthwall.com",
    "redbubble.com", "teepublic.com", "skillshare.com", "squarespace.com", "bookshop.org", "toasttab.com",
];

/// Why a link's host is never read as a recipe page ([`skipped_host`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkippedHost {
    /// A video or social site ([`SOCIAL_LINK_HOSTS`]).
    Social,
    /// A support or link hub ([`HUB_LINK_HOSTS`]).
    Hub,
    /// A shortener or affiliate redirect ([`SHORTENER_LINK_HOSTS`]).
    Shortener,
    /// A shop or payment page ([`SHOP_LINK_HOSTS`]).
    Shop,
}

/// Links taken at most.
pub const MAX_LINKS: usize = 20;

fn host_in(host: &str, list: &[&str]) -> bool {
    list.iter().any(|e| match e.strip_suffix(".*") {
        Some(name) => {
            let labels: Vec<&str> = host.split('.').collect();
            labels.iter().enumerate().any(|(i, l)| {
                let rest = &labels[i + 1..];
                *l == name && (1..=2).contains(&rest.len()) && rest.iter().all(|r| (2..=3).contains(&r.len()) && r.bytes().all(|b| b.is_ascii_alphabetic()))
            })
        }
        None => host == *e || host.ends_with(&format!(".{e}")),
    })
}

/// The group of the never-a-recipe-page lists `host` is on, if any (the first match in the
/// order social, hub, shortener, shop).
pub fn skipped_host(host: &str) -> Option<SkippedHost> {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    [(SOCIAL_LINK_HOSTS, SkippedHost::Social), (HUB_LINK_HOSTS, SkippedHost::Hub), (SHORTENER_LINK_HOSTS, SkippedHost::Shortener), (SHOP_LINK_HOSTS, SkippedHost::Shop)]
        .into_iter()
        .find_map(|(list, kind)| host_in(&host, list).then_some(kind))
}

/// Every http(s) URL in `texts`, cleaned (`utm_*` parameters and fragments removed),
/// deduplicated, without video and social sites. First: the links to fetch (any other host,
/// shortener links included), at most [`MAX_LINKS`]; second: the link hubs (shop links are dropped), at most
/// [`MAX_LINKS`], which are never fetched.
fn extract_links(texts: &[&str]) -> (Vec<String>, Vec<String>) {
    let mut out: Vec<String> = vec![];
    let mut other: Vec<String> = vec![];
    for t in texts {
        let lower = t.to_ascii_lowercase();
        let mut pos = 0;
        while let Some(off) = lower[pos..].find("http") {
            let at = pos + off;
            pos = at + 4;
            let rest = &lower[at..];
            if !(rest.starts_with("http://") || rest.starts_with("https://")) {
                continue;
            }
            // a URL inside a word ("xhttp://") is not one
            if at > 0 && t[..at].chars().next_back().is_some_and(|c| c.is_alphanumeric()) {
                continue;
            }
            let end = t[at..].find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`' | '|' | '\\' | '^' | '{' | '}')).map_or(t.len(), |e| at + e);
            pos = end.max(pos);
            let mut raw = &t[at..end];
            // trailing punctuation belongs to the sentence; a closing bracket only when unbalanced
            loop {
                let Some(last) = raw.chars().next_back() else { break };
                let unbalanced = |o: char, c: char| last == c && raw.matches(o).count() < raw.matches(c).count();
                if matches!(last, '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*') || unbalanced('(', ')') || unbalanced('[', ']') {
                    raw = &raw[..raw.len() - last.len_utf8()];
                } else {
                    break;
                }
            }
            let Ok(mut url) = url::Url::parse(raw) else { continue };
            let Some(host) = url.host_str() else { continue };
            if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() || url.password().is_some() {
                continue;
            }
            let list = match skipped_host(host) {
                Some(SkippedHost::Social) => continue,
                None | Some(SkippedHost::Shortener) => &mut out,
                // a shop link is never where the recipe is
                Some(SkippedHost::Shop) => continue,
                Some(SkippedHost::Hub) => &mut other,
            };
            if list.len() >= MAX_LINKS {
                continue;
            }
            url.set_fragment(None);
            let kept: Vec<(String, String)> = url.query_pairs().filter(|(k, _)| !k.starts_with("utm_")).map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
            if kept.is_empty() {
                url.set_query(None);
            } else if url.query_pairs().count() != kept.len() {
                url.query_pairs_mut().clear().extend_pairs(kept);
            }
            let s = url.to_string();
            if s.len() <= super::fetch::MAX_URL_CHARS && !list.contains(&s) {
                list.push(s);
                if out.len() == MAX_LINKS && other.len() == MAX_LINKS {
                    return (out, other);
                }
            }
        }
    }
    (out, other)
}

/// Words that say the recipe is somewhere this server cannot read ([`says_recipe_elsewhere`]),
/// each matched as whole words in a row.
const ELSEWHERE_PHRASES: &[&[&str]] = &[
    &["link", "in", "bio"],
    &["link", "in", "my", "bio"],
    &["recipe", "in", "bio"],
    &["recipe", "in", "my", "bio"],
    &["recipe", "in", "the", "comments"],
    &["recipe", "in", "comments"],
];
/// "comment" followed by "recipe" within this many words ("Comment RECIPE", "comment the word
/// “recipe”") asks viewers to comment to be sent the recipe.
const COMMENT_RECIPE_WORDS: usize = 3;

/// Does the caption say that the recipe is elsewhere: in the creator's profile ("link in bio")
/// or sent on request ("comment “recipe”", "recipe in the comments")? Case and punctuation are
/// ignored.
pub fn says_recipe_elsewhere(texts: &[&str]) -> bool {
    texts.iter().any(|t| {
        let lower = t.to_lowercase();
        let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
        let phrase = ELSEWHERE_PHRASES.iter().any(|p| words.windows(p.len()).any(|w| w == *p));
        let comment = words.iter().enumerate().any(|(i, w)| *w == "comment" && words[i + 1..].iter().take(COMMENT_RECIPE_WORDS).any(|n| *n == "recipe"));
        phrase || comment
    })
}

// ----- material text --------------------------------------------------------------------------

/// Margin added on each side of a picked span.
pub const SPAN_MARGIN_SECS: u32 = 15;
/// The line that marks a cut transcript.
pub const CUT_MARKER: &str = "[transcript cut]";

/// Transcript blocks of about 20 to 30 seconds: a block ends at a sentence end after 20 s,
/// or after 25 s anyway (automatic captions have no punctuation).
fn transcript_blocks(cues: &[&Cue]) -> Vec<String> {
    let mut blocks = vec![];
    let mut cur: Option<(f64, String)> = None;
    for c in cues {
        if let Some((start, text)) = &cur {
            let el = c.start_secs - start;
            let sentence_end = text.ends_with(['.', '!', '?']);
            if el >= 25.0 || (el >= 20.0 && sentence_end) {
                blocks.push(format!("[{}] {}", format_secs(*start as u32), text));
                cur = None;
            }
        }
        match &mut cur {
            None => cur = Some((c.start_secs.max(0.0), c.text.clone())),
            Some((_, t)) => {
                t.push(' ');
                t.push_str(&c.text);
            }
        }
    }
    if let Some((start, text)) = cur {
        blocks.push(format!("[{}] {}", format_secs(start as u32), text));
    }
    blocks
}

/// The cues of a picked span (margins added), or all of them.
fn span_cues(v: &Video, span: Option<(u32, Option<u32>)>) -> Vec<&Cue> {
    match span {
        None => v.transcript.iter().collect(),
        Some((start, end)) => {
            let lo = start.saturating_sub(SPAN_MARGIN_SECS) as f64;
            let hi = end.map(|e| e.saturating_add(SPAN_MARGIN_SECS) as f64);
            v.transcript.iter().filter(|c| c.start_secs >= lo && hi.is_none_or(|h| c.start_secs < h)).collect()
        }
    }
}

/// Does the picked span (margins added) hold any cue?
pub fn span_has_cues(v: &Video, span: (u32, Option<u32>)) -> bool {
    !span_cues(v, Some(span)).is_empty()
}

/// The material text (section 3). `span` = (start, end) seconds of a pick, margins added inside. Returns (text, cut).
/// `cut` is also true when the transcript was shortened when the video was read and this text
/// reaches its end, and when there is no transcript and the head alone is over `max_chars`.
pub fn material_text(v: &Video, span: Option<(u32, Option<u32>)>, max_chars: usize) -> (String, bool) {
    let mut head = format!("Video: {}\n", v.title);
    if let Some(c) = &v.channel {
        head.push_str(&format!("Channel: {c}\n"));
    }
    if !v.chapters.is_empty() {
        head.push_str("Chapters:\n");
        for c in &v.chapters {
            head.push_str(&format!("{} {}\n", format_secs(c.start_secs), c.title));
        }
    }
    if !v.description.is_empty() {
        head.push_str(&format!("Description:\n{}\n", v.description));
    }
    if let Some(p) = &v.pinned_comment {
        head.push_str(&format!("Pinned comment:\n{p}\n"));
    }

    let cues = span_cues(v, span);
    let head_chars = head.chars().count();
    if cues.is_empty() {
        return if head_chars > max_chars { (cap_chars(&head, max_chars), true) } else { (head, false) };
    }
    // the kept transcript was shortened at read time, and this text reaches its last cue
    let short_at_read = v.transcript_truncated && cues.last().map(|c| *c as *const Cue) == v.transcript.last().map(|c| c as *const Cue);
    let label = match v.transcript_kind {
        TranscriptKind::Subtitles => "Transcript (subtitles):",
        _ => "Transcript (automatic captions; words and numbers may be misheard):",
    };
    let transcript = format!("{label}\n{}\n", transcript_blocks(&cues).join("\n"));
    let marker = format!("{CUT_MARKER}\n");
    if head_chars + transcript.chars().count() <= max_chars {
        if short_at_read && head_chars + transcript.chars().count() + marker.chars().count() <= max_chars {
            return (head + &transcript + &marker, true);
        }
        if !short_at_read {
            return (head + &transcript, false);
        }
    }
    let budget = max_chars.saturating_sub(head_chars + marker.chars().count() + 1);
    if budget <= label.chars().count() + 1 {
        // no room for any of the transcript
        let mut text = if head_chars + marker.len() > max_chars { cap_chars(&head, max_chars.saturating_sub(marker.len() + 1)) + "\n" } else { head };
        text.push_str(&marker);
        return (text, true);
    }
    let byte_end = transcript.char_indices().nth(budget).map_or(transcript.len(), |(b, _)| b);
    let part = &transcript[..byte_end];
    // end at a line end, else a word end
    let part = match part.rfind('\n') {
        Some(n) if n > label.len() => &part[..=n],
        _ => match part.rfind(' ') {
            Some(n) => &part[..n],
            None => part,
        },
    };
    let mut text = head + part;
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&marker);
    (text, true)
}

/// Words that mark a chapter as not a recipe of its own.
const NON_RECIPE_CHAPTER_WORDS: &[&str] = &[
    "intro", "introduction", "outro", "ingredient", "ingredients", "tasting", "taste", "thanks", "thank",
    "sponsor", "sponsors", "sponsored", "ad", "ads", "advert", "subscribe", "welcome", "end", "ending",
    "conclusion", "recap", "summary", "bloopers", "merch", "giveaway", "preview", "overview", "verdict",
    "q&a", "qa", "equipment", "tools", "shopping", "prep", "preparation", "selection", "science", "facts",
    "assembly", "plating", "tips", "faq",
];

/// Chapters that look like recipes (section 3 rule).
pub fn recipe_like_chapters(v: &Video) -> usize {
    v.chapters
        .iter()
        .filter(|c| {
            let t = c.title.to_lowercase();
            let words: Vec<&str> = t.split(|ch: char| !(ch.is_alphanumeric() || ch == '&')).filter(|w| !w.is_empty()).collect();
            words.iter().any(|w| w.chars().any(char::is_alphabetic)) && !words.iter().any(|w| NON_RECIPE_CHAPTER_WORDS.contains(w))
        })
        .count()
}

/// "m:ss" / "h:mm:ss".
pub fn format_secs(s: u32) -> String {
    let (h, m, sec) = (s / 3600, s % 3600 / 60, s % 60);
    if h > 0 { format!("{h}:{m:02}:{sec:02}") } else { format!("{m}:{sec:02}") }
}

/// "6:10", "1:02:03", "370" -> seconds.
pub fn parse_time(s: &str) -> Option<u32> {
    let s = s.trim();
    let digits = |p: &str| !p.is_empty() && p.len() <= 9 && p.bytes().all(|b| b.is_ascii_digit());
    let parts: Vec<&str> = s.split(':').collect();
    let n = |p: &str| p.parse::<u64>().ok();
    let total = match parts.as_slice() {
        [secs] => {
            // whole seconds, or a decimal number of seconds (rounded down)
            match secs.split_once('.') {
                None if digits(secs) => n(secs)?,
                Some((w, f)) if digits(w) && (f.is_empty() || digits(f)) => n(w)?,
                _ => return None,
            }
        }
        [m, sec] if digits(m) && sec.len() == 2 && digits(sec) => {
            let (m, sec) = (n(m)?, n(sec)?);
            if sec >= 60 {
                return None;
            }
            m * 60 + sec
        }
        [h, m, sec] if digits(h) && m.len() == 2 && digits(m) && sec.len() == 2 && digits(sec) => {
            let (h, m, sec) = (n(h)?, n(m)?, n(sec)?);
            if m >= 60 || sec >= 60 {
                return None;
            }
            h * 3600 + m * 60 + sec
        }
        _ => return None,
    };
    u32::try_from(total).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> url::Url {
        url::Url::parse(s).unwrap()
    }

    fn fixture(name: &str) -> String {
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/video").join(name)).unwrap()
    }

    const FX_ID: &str = "Gk3vR9xQe2A";

    fn fx_ref() -> VideoRef {
        VideoRef::YouTube(FX_ID.into())
    }

    fn fx_video() -> Video {
        let info: Value = serde_json::from_str(&fixture("Gk3vR9xQe2A.info.json")).unwrap();
        parse_info(&info, Some(&fixture("Gk3vR9xQe2A.en.vtt")), true)
    }

    #[test]
    fn rejects_lookalikes_and_bad_ids() {
        for u in [
            "https://youtube.com.evil.example/watch?v=dQw4w9WgXcQ",
            "https://evil.example/youtube.com/watch?v=dQw4w9WgXcQ",
            "https://notyoutube.com/watch?v=dQw4w9WgXcQ",
            "https://www.youtube.co/watch?v=dQw4w9WgXcQ",
            "https://youtube.com./watch?v=dQw4w9WgXcQ",
            "https://gaming.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://www.youtube-nocookie.com/embed/dQw4w9WgXcQ",
            "https://youtu.be.evil.example/dQw4w9WgXcQ",
            "https://user:pw@www.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://www.youtube.com:8443/watch?v=dQw4w9WgXcQ",
            "ftp://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "javascript://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://www.youtube.com/watch?v=dQw4w9WgXc",          // 10 chars
            "https://www.youtube.com/watch?v=dQw4w9WgXcQQ",        // 12 chars
            "https://www.youtube.com/watch?v=dQw4w9WgX%20Q",       // space
            "https://www.youtube.com/watch?v=dQw4w9WgX.Q",         // dot
            "https://www.youtube.com/watch?v=..%2F..%2Fetc",
            "https://www.youtube.com/watch?v=-ZZZZZZZZZ;",
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ&v=aaaaaaaaaaa",
            "https://www.youtube.com/watch",
            "https://www.youtube.com/watch/dQw4w9WgXcQ",
            "https://www.youtube.com/channel/UCdQw4w9WgXcQ",
            "https://www.youtube.com/shorts/dQw4w9WgXcQ/extra",
            "https://www.youtube.com/embed/",
            "https://www.youtube.com/?v=dQw4w9WgXcQ",
            "https://youtu.be/",
            "https://youtu.be/watch?v=dQw4w9WgXcQ",
            "https://youtu.be/dQw4w9WgXcQ/x",
            "https://192.0.2.1/watch?v=dQw4w9WgXcQ",
        ] {
            assert_eq!(video_ref(&url(u)), None, "{u}");
        }
    }

    #[test]
    fn youtube_forms() {
        for (u, id) in [
            ("https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=42s", "dQw4w9WgXcQ"),
            ("https://youtu.be/dQw4w9WgXcQ?si=x", "dQw4w9WgXcQ"),
            ("http://m.youtube.com/shorts/dQw4w9WgXcQ/", "dQw4w9WgXcQ"),
            ("https://music.youtube.com/watch?list=x&v=-_w4w9WgXcQ", "-_w4w9WgXcQ"),
        ] {
            let r = video_ref(&url(u)).unwrap_or_else(|| panic!("{u}"));
            assert_eq!(r, VideoRef::YouTube(id.into()), "{u}");
            assert_eq!(r.canonical_url(), format!("https://www.youtube.com/watch?v={id}"));
            assert_eq!(r.to_string(), id);
        }
    }

    #[test]
    fn facebook_forms() {
        let id = || VideoRef::Facebook("1834574887663460".into());
        for (u, want, canonical) in [
            ("https://www.facebook.com/reel/1834574887663460/?mibextid=rS40aB7S9Ucbxw6v", id(), "https://www.facebook.com/reel/1834574887663460"),
            ("https://www.facebook.com/reel/1834574887663460", id(), "https://www.facebook.com/reel/1834574887663460"),
            ("http://m.facebook.com/reel/1834574887663460?fs=e&s=TIeQ9V", id(), "https://www.facebook.com/reel/1834574887663460"),
            ("https://facebook.com/watch/?v=1834574887663460&ref=sharing", id(), "https://www.facebook.com/reel/1834574887663460"),
            ("https://web.facebook.com/watch?ref=x&v=1834574887663460", id(), "https://www.facebook.com/reel/1834574887663460"),
            ("https://WWW.Facebook.com/Some.Page/videos/1834574887663460/", id(), "https://www.facebook.com/reel/1834574887663460"),
            ("https://www.facebook.com/some.page/videos/a-title-slug/1834574887663460?x=1#y", id(), "https://www.facebook.com/reel/1834574887663460"),
            ("https://www.facebook.com/share/r/1AbC_d-9xZ/?mibextid=wwXIfr", VideoRef::FacebookShare { reel: true, code: "1AbC_d-9xZ".into() }, "https://www.facebook.com/share/r/1AbC_d-9xZ/"),
            ("https://m.facebook.com/share/v/16xYzAbCdE", VideoRef::FacebookShare { reel: false, code: "16xYzAbCdE".into() }, "https://www.facebook.com/share/v/16xYzAbCdE/"),
            ("https://fb.watch/qR5tUv-W_x/?mibextid=abc", VideoRef::FbWatch("qR5tUv-W_x".into()), "https://fb.watch/qR5tUv-W_x/"),
            ("http://fb.watch/qR5tUv-W_x", VideoRef::FbWatch("qR5tUv-W_x".into()), "https://fb.watch/qR5tUv-W_x/"),
        ] {
            let r = video_ref(&url(u)).unwrap_or_else(|| panic!("{u}"));
            assert_eq!(r, want, "{u}");
            assert_eq!(r.canonical_url(), canonical, "{u}");
            assert!(!r.is_youtube());
            // the canonical address is read as the same video
            assert_eq!(video_ref(&url(canonical)), Some(want), "{canonical}");
        }
        assert_eq!(id().to_string(), "facebook:1834574887663460");
    }

    #[test]
    fn rejects_facebook_lookalikes_and_bad_ids() {
        for u in [
            "https://facebook.com.evil.example/reel/1834574887663460",
            "https://evil.example/facebook.com/reel/1834574887663460",
            "https://notfacebook.com/reel/1834574887663460",
            "https://www.facebook.co/reel/1834574887663460",
            "https://facebook.com./reel/1834574887663460",
            "https://business.facebook.com/reel/1834574887663460",
            "https://l.facebook.com/l.php?u=https%3A%2F%2Fwww.facebook.com%2Freel%2F1834574887663460",
            "https://www.fb.watch/qR5tUv-W_x/",
            "https://fb.watch.evil.example/qR5tUv-W_x/",
            "https://fb.com/reel/1834574887663460",
            "https://user:pw@www.facebook.com/reel/1834574887663460",
            "https://user@fb.watch/qR5tUv-W_x/",
            "https://www.facebook.com:8443/reel/1834574887663460",
            "https://fb.watch:444/qR5tUv-W_x/",
            "ftp://www.facebook.com/reel/1834574887663460",
            "https://www.facebook.com/reel/1",                       // 1 digit
            "https://www.facebook.com/reel/1234",                    // 4 digits
            "https://www.facebook.com/reel/183457488766346012345",   // 21 digits
            "https://www.facebook.com/reel/18345748876634a0",        // a letter
            "https://www.facebook.com/reel/pfbid02AbCdEf",
            "https://www.facebook.com/reel/1834574887663460/extra",
            "https://www.facebook.com/reel/",
            "https://www.facebook.com/reel/..%2F..%2Fetc",
            "https://www.facebook.com/reel/-1834574887663460",
            "https://www.facebook.com/watch",
            "https://www.facebook.com/watch/?v=18345748876634a0",
            "https://www.facebook.com/watch/?v=1834574887663460&v=1834574887663461",
            "https://www.facebook.com/watch/1834574887663460",
            "https://www.facebook.com/watch/live/?v=1834574887663460",
            "https://www.facebook.com/?v=1834574887663460",
            "https://www.facebook.com/some.page/videos/",
            "https://www.facebook.com/some.page/videos/a-title-slug",
            "https://www.facebook.com/some.page/videos/a/b/1834574887663460",
            "https://www.facebook.com//videos/1834574887663460",
            "https://www.facebook.com/some.page/posts/1834574887663460",
            "https://www.facebook.com/some.page",
            "https://www.facebook.com/share/r/abc/",                 // 3 characters
            "https://www.facebook.com/share/r/1AbC.d9xZ/",
            "https://www.facebook.com/share/r/1AbC%20d9xZ/",
            "https://www.facebook.com/share/p/1AbC_d-9xZ/",          // a post, not a video
            "https://www.facebook.com/share/1AbC_d-9xZ/",
            "https://www.facebook.com/share/r/1AbC_d-9xZ/extra",
            "https://www.facebook.com/share/r/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/", // 33 characters
            "https://fb.watch/",
            "https://fb.watch/a/",
            "https://fb.watch/qR5tUv-W_x/extra",
            "https://fb.watch/qR5tUv;W_x/",
        ] {
            assert_eq!(video_ref(&url(u)), None, "{u}");
        }
        // a code may start with a dash; it is only ever part of the canonical URL after `--`
        assert_eq!(video_ref(&url("https://fb.watch/--help")).map(|r| r.canonical_url()).as_deref(), Some("https://fb.watch/--help/"));
    }

    #[test]
    fn more_site_forms() {
        let tt = || VideoRef::TikTok("7716282466570407190".into());
        let short = |kind, code: &str| VideoRef::TikTokShort { kind, code: code.into() };
        let ig = || VideoRef::Instagram("DaSCSoWCdAx".into());
        let vimeo = |hash: Option<&str>| VideoRef::Vimeo { id: "76979871".into(), hash: hash.map(str::to_string) };
        let dm = || VideoRef::Dailymotion("xa50n0q".into());
        for (u, want, canonical, fetched) in [
            // TikTok
            ("https://www.tiktok.com/@some.cook_1/video/7716282466570407190?is_from_webapp=1&sender_device=pc", tt(), "https://www.tiktok.com/@_/video/7716282466570407190", None),
            ("http://tiktok.com/@some.cook_1/video/7716282466570407190/", tt(), "https://www.tiktok.com/@_/video/7716282466570407190", None),
            ("https://M.TikTok.com/v/7716282466570407190.html?x=1#y", tt(), "https://www.tiktok.com/@_/video/7716282466570407190", None),
            ("https://www.tiktok.com/t/ZTRabc12X/?k=1", short(TikTokShort::T, "ZTRabc12X"), "https://www.tiktok.com/t/ZTRabc12X/", None),
            ("https://vm.tiktok.com/ZMabc12Xy/", short(TikTokShort::Vm, "ZMabc12Xy"), "https://vm.tiktok.com/ZMabc12Xy/", None),
            ("http://vt.tiktok.com/ZSabc12Xy?x=1", short(TikTokShort::Vt, "ZSabc12Xy"), "https://vt.tiktok.com/ZSabc12Xy/", None),
            // Instagram
            ("https://www.instagram.com/reel/DaSCSoWCdAx/?igsh=MXhjZ3R5&utm_source=x", ig(), "https://www.instagram.com/reel/DaSCSoWCdAx/", None),
            ("https://instagram.com/reels/DaSCSoWCdAx", ig(), "https://www.instagram.com/reel/DaSCSoWCdAx/", None),
            ("http://www.instagram.com/p/DaSCSoWCdAx/", ig(), "https://www.instagram.com/reel/DaSCSoWCdAx/", None),
            ("https://www.instagram.com/tv/DaSCSoWCdAx/", ig(), "https://www.instagram.com/reel/DaSCSoWCdAx/", None),
            ("https://www.instagram.com/some.cook_1/reel/DaSCSoWCdAx/", ig(), "https://www.instagram.com/reel/DaSCSoWCdAx/", None),
            ("https://www.instagram.com/some.cook_1/p/DaSCSoWCdAx/", ig(), "https://www.instagram.com/reel/DaSCSoWCdAx/", None),
            ("https://www.instagram.com/p/Bs_-gulcnd-/", VideoRef::Instagram("Bs_-gulcnd-".into()), "https://www.instagram.com/reel/Bs_-gulcnd-/", None),
            // Vimeo: yt-dlp is given the player address
            ("https://vimeo.com/76979871?share=copy", vimeo(None), "https://vimeo.com/76979871", Some("https://player.vimeo.com/video/76979871")),
            ("http://www.vimeo.com/76979871/", vimeo(None), "https://vimeo.com/76979871", Some("https://player.vimeo.com/video/76979871")),
            ("https://vimeo.com/video/76979871", vimeo(None), "https://vimeo.com/76979871", Some("https://player.vimeo.com/video/76979871")),
            ("https://player.vimeo.com/video/76979871?autoplay=1", vimeo(None), "https://vimeo.com/76979871", Some("https://player.vimeo.com/video/76979871")),
            ("https://vimeo.com/channels/staff_picks-1/76979871", vimeo(None), "https://vimeo.com/76979871", Some("https://player.vimeo.com/video/76979871")),
            ("https://vimeo.com/groups/cooks/videos/76979871", vimeo(None), "https://vimeo.com/76979871", Some("https://player.vimeo.com/video/76979871")),
            ("https://vimeo.com/76979871/8272103f6e?share=copy", vimeo(Some("8272103f6e")), "https://vimeo.com/76979871/8272103f6e", Some("https://player.vimeo.com/video/76979871?h=8272103f6e")),
            ("https://player.vimeo.com/video/76979871?h=8272103f6e&badge=0", vimeo(Some("8272103f6e")), "https://vimeo.com/76979871/8272103f6e", Some("https://player.vimeo.com/video/76979871?h=8272103f6e")),
            ("https://vimeo.com/76979871?h=8272103f6e", vimeo(Some("8272103f6e")), "https://vimeo.com/76979871/8272103f6e", Some("https://player.vimeo.com/video/76979871?h=8272103f6e")),
            // Dailymotion
            ("https://www.dailymotion.com/video/xa50n0q?playlist=x1", dm(), "https://www.dailymotion.com/video/xa50n0q", None),
            ("http://dailymotion.com/video/xa50n0q_new-ways-of-cooking_lifestyle/", dm(), "https://www.dailymotion.com/video/xa50n0q", None),
            ("https://dai.ly/xa50n0q", dm(), "https://www.dailymotion.com/video/xa50n0q", None),
        ] {
            let r = video_ref(&url(u)).unwrap_or_else(|| panic!("{u}"));
            assert_eq!(r, want, "{u}");
            assert_eq!(r.canonical_url(), canonical, "{u}");
            assert_eq!(r.fetch_url(), fetched.unwrap_or(canonical), "{u}");
            assert!(!r.is_youtube());
            // the canonical address and the one yt-dlp is given are read as the same video
            assert_eq!(video_ref(&url(canonical)), Some(want.clone()), "{canonical}");
            assert_eq!(video_ref(&url(&r.fetch_url())), Some(want), "{}", r.fetch_url());
        }
        assert_eq!(tt().to_string(), "tiktok:7716282466570407190");
        assert_eq!(short(TikTokShort::Vm, "ZMabc12Xy").to_string(), "tiktok-short:ZMabc12Xy");
        assert_eq!(ig().to_string(), "instagram:DaSCSoWCdAx");
        assert_eq!(vimeo(Some("8272103f6e")).to_string(), "vimeo:76979871", "the hash stays out of the logs");
        assert_eq!(dm().to_string(), "dailymotion:xa50n0q");
        // a short link does not say which video it leads to
        assert_eq!(tt().known_id(), Some("7716282466570407190"));
        assert_eq!(short(TikTokShort::T, "ZTRabc12X").known_id(), None);
    }

    #[test]
    fn rejects_more_site_lookalikes_and_bad_ids() {
        for u in [
            // TikTok
            "https://tiktok.com.evil.example/@cook/video/7716282466570407190",
            "https://evil.example/tiktok.com/@cook/video/7716282466570407190",
            "https://nottiktok.com/@cook/video/7716282466570407190",
            "https://www.tiktok.co/@cook/video/7716282466570407190",
            "https://tiktok.com./@cook/video/7716282466570407190",
            "https://us.tiktok.com/@cook/video/7716282466570407190",
            "https://vm.tiktok.com.evil.example/ZMabc12Xy/",
            "https://www.vm.tiktok.com/ZMabc12Xy/",
            "https://user:pw@www.tiktok.com/@cook/video/7716282466570407190",
            "https://user@vm.tiktok.com/ZMabc12Xy/",
            "https://www.tiktok.com:8443/@cook/video/7716282466570407190",
            "https://vt.tiktok.com:444/ZSabc12Xy/",
            "ftp://www.tiktok.com/@cook/video/7716282466570407190",
            "https://www.tiktok.com/@cook/photo/7716282466570407190",   // pictures, not a video
            "https://www.tiktok.com/@cook/video/1234",                  // 4 digits
            "https://www.tiktok.com/@cook/video/771628246657040719012", // 21 digits
            "https://www.tiktok.com/@cook/video/77162824665704071a0",
            "https://www.tiktok.com/@cook/video/7716282466570407190/extra",
            "https://www.tiktok.com/@cook/video/",
            "https://www.tiktok.com/@cook/video/..%2F..%2Fetc",
            "https://www.tiktok.com/cook/video/7716282466570407190",    // no @
            "https://www.tiktok.com/@/video/7716282466570407190",
            "https://www.tiktok.com/@co%20ok/video/7716282466570407190",
            "https://www.tiktok.com/@co;ok/video/7716282466570407190",
            "https://www.tiktok.com/@aaaaaaaaaaaaaaaaaaaaaaaaa/video/7716282466570407190", // 25 characters
            "https://www.tiktok.com/@cook",
            "https://www.tiktok.com/@cook/live",
            "https://www.tiktok.com/v/7716282466570407190",              // no .html
            "https://www.tiktok.com/v/77162824665704071a0.html",
            "https://www.tiktok.com/v/.html",
            "https://www.tiktok.com/t/abc/",                             // 3 characters
            "https://www.tiktok.com/t/ZTR.bc12X/",
            "https://www.tiktok.com/t/ZTRabc12X/extra",
            "https://www.tiktok.com/t/aaaaaaaaaaaaaaaaaaaaa/",           // 21 characters
            "https://www.tiktok.com/tag/recipes",
            "https://vm.tiktok.com/",
            "https://vm.tiktok.com/ZMab/",
            "https://vm.tiktok.com/ZMabc12Xy/extra",
            "https://vm.tiktok.com/ZMabc;2Xy/",
            "https://vm.tiktok.com/t/ZMabc12Xy/",
            // Instagram
            "https://instagram.com.evil.example/reel/DaSCSoWCdAx/",
            "https://evil.example/instagram.com/reel/DaSCSoWCdAx/",
            "https://notinstagram.com/reel/DaSCSoWCdAx/",
            "https://www.instagram.co/reel/DaSCSoWCdAx/",
            "https://instagram.com./reel/DaSCSoWCdAx/",
            "https://m.instagram.com/reel/DaSCSoWCdAx/",
            "https://l.instagram.com/?u=https%3A%2F%2Fwww.instagram.com%2Freel%2FDaSCSoWCdAx%2F",
            "https://instagr.am/reel/DaSCSoWCdAx/",
            "https://user:pw@www.instagram.com/reel/DaSCSoWCdAx/",
            "https://www.instagram.com:8443/reel/DaSCSoWCdAx/",
            "ftp://www.instagram.com/reel/DaSCSoWCdAx/",
            "https://www.instagram.com/reel/DaSC/",                      // 4 characters
            "https://www.instagram.com/reel/DaSC.oWCdAx/",
            "https://www.instagram.com/reel/DaSC%20oWCdAx/",
            "https://www.instagram.com/reel/..%2F..%2Fetc/",
            "https://www.instagram.com/reel/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/", // 41 characters
            "https://www.instagram.com/reel/DaSCSoWCdAx/extra",
            "https://www.instagram.com/reel/",
            "https://www.instagram.com/some.cook_1/",
            "https://www.instagram.com/some.cook_1/reels/",
            "https://www.instagram.com/stories/some.cook_1/3123456789012345678/",
            "https://www.instagram.com/some;cook/reel/DaSCSoWCdAx/",
            "https://www.instagram.com/some.cook_1/tv/DaSCSoWCdAx/",
            "https://www.instagram.com/explore/tags/recipes/",
            "https://www.instagram.com/reels/audio/1234567890123456/",
            // Vimeo
            "https://vimeo.com.evil.example/76979871",
            "https://evil.example/vimeo.com/76979871",
            "https://notvimeo.com/76979871",
            "https://vimeo.co/76979871",
            "https://vimeo.com./76979871",
            "https://www.player.vimeo.com/video/76979871",
            "https://player.vimeo.com.evil.example/video/76979871",
            "https://user:pw@vimeo.com/76979871",
            "https://vimeo.com:8443/76979871",
            "ftp://vimeo.com/76979871",
            "https://vimeo.com/123",                                     // 3 digits
            "https://vimeo.com/1234567890123",                           // 13 digits
            "https://vimeo.com/7697987a",
            "https://vimeo.com/-76979871",
            "https://vimeo.com/76979871/8272103",                        // 7 characters
            "https://vimeo.com/76979871/8272103f6e123",                  // 13 characters
            "https://vimeo.com/76979871/8272103F6E",                     // capitals
            "https://vimeo.com/76979871/8272103g6e",
            "https://vimeo.com/76979871/8272103f6e/extra",
            "https://vimeo.com/76979871?h=8272103g6e",
            "https://vimeo.com/76979871?h=8272103f6e&h=8272103f6f",
            "https://vimeo.com/76979871?h=",
            "https://vimeo.com/somebody",
            "https://vimeo.com/somebody/76979871",
            "https://vimeo.com/channels/staff_picks",
            "https://vimeo.com/channels/staff.picks/76979871",
            "https://vimeo.com/channels//76979871",
            "https://vimeo.com/groups/cooks/76979871",
            "https://vimeo.com/groups/cooks/videos/",
            "https://vimeo.com/showcase/1234567/video/76979871",
            "https://vimeo.com/video/",
            "https://player.vimeo.com/76979871",
            "https://player.vimeo.com/video/76979871/8272103f6e",
            "https://player.vimeo.com/channels/staff_picks/76979871",
            // Dailymotion
            "https://dailymotion.com.evil.example/video/xa50n0q",
            "https://evil.example/dailymotion.com/video/xa50n0q",
            "https://notdailymotion.com/video/xa50n0q",
            "https://www.dailymotion.co/video/xa50n0q",
            "https://dailymotion.com./video/xa50n0q",
            "https://geo.dailymotion.com/video/xa50n0q",
            "https://www.dai.ly/xa50n0q",
            "https://dai.ly.evil.example/xa50n0q",
            "https://user:pw@www.dailymotion.com/video/xa50n0q",
            "https://dai.ly:444/xa50n0q",
            "ftp://www.dailymotion.com/video/xa50n0q",
            "https://www.dailymotion.com/video/xa50",                    // 4 characters
            "https://www.dailymotion.com/video/xa50n0q1234",             // 11 characters
            "https://www.dailymotion.com/video/XA50N0Q",
            "https://www.dailymotion.com/video/xa5.n0q",
            "https://www.dailymotion.com/video/_a-title-slug",
            "https://www.dailymotion.com/video/xa50n0q/extra",
            "https://www.dailymotion.com/video/",
            "https://www.dailymotion.com/video/..%2F..%2Fetc",
            "https://www.dailymotion.com/xa50n0q",
            "https://www.dailymotion.com/allrecipes",
            "https://www.dailymotion.com/playlist/x6hynp",
            "https://dai.ly/",
            "https://dai.ly/video/xa50n0q",
            "https://dai.ly/xa50n0q/extra",
            "https://dai.ly/xa50n0q_slug",
            // sites that are not read
            "https://www.pinterest.com/pin/1234567890/",
            "https://x.com/someone/status/1234567890123456789",
            "https://www.threads.net/@someone/post/AbCdEfGhIjK",
            "https://rumble.com/v4abcde-a-video.html",
        ] {
            assert_eq!(video_ref(&url(u)), None, "{u}");
        }
        // parts built by hand are checked again before yt-dlp runs
        assert!(!VideoRef::Vimeo { id: "76979871".into(), hash: Some("--help".into()) }.valid());
        assert!(!VideoRef::TikTok("--help".into()).valid());
        assert!(!VideoRef::Instagram("a b".into()).valid());
        assert!(!VideoRef::Dailymotion("x/../y".into()).valid());
    }

    #[test]
    fn tiktok_and_instagram_titles_are_the_caption() {
        // what yt-dlp 2026.12.06 gave a TikTok video: the caption cut short as the title
        let tt = serde_json::json!({
            "id": "7716282466570407190", "extractor_key": "TikTok",
            "title": "Cheesecake that never cracks: the water bath and a slow cool do i...",
            "uploader": "some.cook", "channel": "Some Cook",
            "description": "\n  Cheesecake that never cracks: the water bath and a slow cool do it  \n\n600 g cream cheese\n150 g sugar #cheesecake"
        });
        let v = parse_info(&tt, None, false);
        assert_eq!(v.title, "Cheesecake that never cracks: the water bath and a slow cool do it");
        assert_eq!(v.channel.as_deref(), Some("Some Cook"));
        assert!(v.description.contains("600 g cream cheese"));
        // Instagram: "Video by <account>"
        let ig = serde_json::json!({"extractor_key": "Instagram", "title": "Video by some.cook", "uploader": "Some Cook", "channel": "some.cook", "description": "Brown butter cookies\n225 g butter"});
        let v = parse_info(&ig, None, false);
        assert_eq!((v.title.as_str(), v.channel.as_deref()), ("Brown butter cookies", Some("some.cook")));
        // no caption: yt-dlp's title
        for d in [serde_json::json!(null), serde_json::json!(""), serde_json::json!(" \n \n")] {
            let ig = serde_json::json!({"extractor_key": "Instagram", "title": "Video by some.cook", "description": d});
            assert_eq!(parse_info(&ig, None, false).title, "Video by some.cook");
        }
        let long = caption_title("t", Some(&"word ".repeat(100)));
        assert_eq!(long.chars().count(), MAX_CAPTION_TITLE_CHARS);
        // other sites keep their titles
        for k in ["Vimeo", "Dailymotion", "Youtube"] {
            let info = serde_json::json!({"extractor_key": k, "title": "A real title", "description": "First line\nSecond"});
            assert_eq!(parse_info(&info, None, false).title, "A real title", "{k}");
        }
    }

    #[test]
    fn facebook_title_loses_the_counts_and_the_page_name() {
        // the title yt-dlp 2026.12.06 gave https://www.facebook.com/reel/1834574887663460 (middle shortened)
        let real = "2.9K reactions · 577 shares | Strawberry Shortcake🍓🍰 นุ่มละมุนในทุกคำ! ฟินสุดๆ 📝อัตราส่วน ---- ส่วนที่ 1 ---- - ไข่แดงไข่ไก่ (#2) 3 ฟอง - น้ำตาลทราย 15 กรัม *อบรองน้ำ 160 องศา 35 - 40 นาที #StrawberryShortcake #แจกสูตร #เค้ก | ครัวหัวไข่";
        let info = serde_json::json!({"id": "1834574887663460", "extractor_key": "Facebook", "title": real, "uploader": "ครัวหัวไข่", "channel": null, "description": "Strawberry Shortcake"});
        let v = parse_info(&info, None, false);
        assert_eq!(v.title, "Strawberry Shortcake🍓🍰 นุ่มละมุนในทุกคำ! ฟินสุดๆ 📝อัตราส่วน ---- ส่วนที่ 1 ---- - ไข่แดงไข่ไก่ (#2) 3 ฟอง - น้ำตาลทราย 15 กรัม *อบรองน้ำ 160 องศา 35 - 40 นาที #StrawberryShortcake #แจกสูตร #เค้ก");
        assert_eq!(v.channel.as_deref(), Some("ครัวหัวไข่"), "no channel on Facebook: the uploader");
        assert_eq!((v.id.as_str(), v.url.as_str()), ("", ""), "set by fetch_video");
        for (title, want) in [
            ("1.2M views · 3K reactions | Garlic bread | Some Page", "Garlic bread"),
            ("12 views · 1 reaction | Garlic bread", "Garlic bread"),
            ("1,234 views | Garlic | bread | Some Page", "Garlic | bread"),
            ("577 shares · 2.9K reactions · 14 comments | Garlic bread", "Garlic bread"),
            ("Garlic bread | Some Page", "Garlic bread"),
            ("Garlic bread", "Garlic bread"),
            ("3 cheeses · 2 breads | Garlic bread", "3 cheeses · 2 breads | Garlic bread"),
            ("K reactions | Garlic bread", "K reactions | Garlic bread"),
            ("2.9KK reactions | Garlic bread", "2.9KK reactions | Garlic bread"),
            ("5 views | ", "5 views |"),
            ("Some Page", "Some Page"),
            ("", ""),
        ] {
            assert_eq!(facebook_title(title, Some("Some Page")), want, "{title:?}");
        }
        let long = facebook_title(&format!("9 views | {}", "word ".repeat(100)), None);
        assert_eq!(long.chars().count(), MAX_FACEBOOK_TITLE_CHARS);
        // only Facebook titles are touched
        let yt = serde_json::json!({"extractor_key": "Youtube", "title": "10 views · 2 reactions | My first video", "uploader": "x"});
        assert_eq!(parse_info(&yt, None, false).title, "10 views · 2 reactions | My first video");
    }

    fn test_settings(ytdlp: PathBuf) -> VideoSettings {
        VideoSettings { ytdlp, timeout: Duration::from_secs(20), max_comments: 20, sub_langs: "en.*,en,-live_chat".into(), max_text_chars: 20_000 }
    }

    #[test]
    fn vtt_auto_captions_collapse_rolling_duplicates() {
        let cues = parse_vtt(&fixture("Gk3vR9xQe2A.en.vtt"));
        let texts: Vec<&str> = cues.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts.len(), 20, "{texts:#?}");
        assert_eq!(texts[0], "hey everyone welcome back to the kitchen");
        assert_eq!(texts[1], "today we are making two recipes with garlic");
        assert_eq!(texts[5], "peeled that's about forty cloves and 250 ml");
        assert_eq!(texts[19], "thanks for watching see you next time");
        assert!((cues[0].start_secs - 0.16).abs() < 1e-9);
        assert!((cues[1].start_secs - 3.2).abs() < 1e-9);
        assert!(!texts.iter().any(|t| t.contains('<') || t.contains('>')));
        // every word once, in order
        let all = texts.join(" ");
        assert_eq!(all.matches("hey everyone").count(), 1);
        assert_eq!(all.matches("250 ml").count(), 1);
    }

    #[test]
    fn vtt_manual_subtitles_tags_entities_and_hours() {
        let vtt = "\u{feff}WEBVTT\r\nKind: captions\r\nLanguage: en\r\n\r\nNOTE made by hand\r\nsecond line --> not a cue\r\n\r\nSTYLE\r\n::cue { color: red }\r\n\r\n1\r\n00:00:01.000 --> 00:00:04.000\r\n<v Chef>Melt the <b>butter</b> &amp; sugar.</v>\r\n\r\n2\r\n00:00:04.500 --> 00:00:06.000 line:90%\r\nThen add\r\nthe eggs &lt;one at a time&gt;.\r\n\r\n01:02:03.250 --> 01:02:05.000\r\nDone!\r\n\r\n00:00:07.000 --> broken\r\n\r\nbad --> 00:00:08.000\r\nignored\r\n";
        let cues = parse_vtt(vtt);
        let got: Vec<(f64, &str)> = cues.iter().map(|c| (c.start_secs, c.text.as_str())).collect();
        assert_eq!(got, vec![(1.0, "Melt the butter & sugar."), (4.5, "Then add the eggs <one at a time>."), (3723.25, "Done!")]);
        assert!(parse_vtt("").is_empty());
        assert!(parse_vtt("WEBVTT\n\n00:00.000 --> 00:01.000\n \n\n").is_empty(), "blank cue dropped");
        assert_eq!(parse_vtt("WEBVTT\n\n00:05.500 --> 00:07.000\nshort form\n")[0].start_secs, 5.5);
    }

    #[test]
    fn vtt_partial_overlap_keeps_only_new_words() {
        let vtt = "WEBVTT\n\n00:00:00.000 --> 00:00:02.000\nadd the flour\n\n00:00:02.000 --> 00:00:04.000\nthe flour and the\n\n00:00:04.000 --> 00:00:06.000\nand the salt\n\n00:00:06.000 --> 00:00:06.010\nand the salt\n";
        let t: Vec<String> = parse_vtt(vtt).into_iter().map(|c| c.text).collect();
        assert_eq!(t, vec!["add the flour", "and the", "salt"]);
    }

    #[test]
    fn info_json_fallbacks() {
        let info = serde_json::json!({
            "id": "bad id", "title": "  A\n title ", "uploader": "Uploader", "channel": "  ",
            "duration": 61.7, "thumbnail": "file:///etc/passwd",
            "chapters": [{"title": "No start"}, {"title": "Ok", "start_time": 5.9}],
            "comments": [{"text": "not pinned", "is_pinned": false}]
        });
        let v = parse_info(&info, Some("WEBVTT\n\n00:01.000 --> 00:02.000\nhello\n"), false);
        assert_eq!((v.id.as_str(), v.url.as_str(), v.title.as_str()), ("", "", "A title"));
        assert_eq!(v.channel.as_deref(), Some("Uploader"));
        assert_eq!(v.duration_secs, Some(61));
        assert_eq!(v.thumbnail, None);
        assert_eq!(v.chapters.len(), 1);
        assert_eq!((v.chapters[0].start_secs, v.chapters[0].end_secs), (5, None));
        assert_eq!(v.pinned_comment, None);
        assert_eq!(v.transcript_kind, TranscriptKind::Subtitles);
        let v = parse_info(&serde_json::json!({}), None, true);
        assert_eq!(v.transcript_kind, TranscriptKind::None);
        assert!(v.title.is_empty() && v.links.is_empty() && v.chapters.is_empty());
    }

    #[test]
    fn links_rules() {
        let text = "Recipe (https://cook.example/a-b). Also https://cook.example/a-b#print, \
            HTTPS://Other.Example/Path?id=3&utm_source=yt and https://en.wikipedia.org/wiki/Confit_(cooking) \
            https://smile.amazon.de/x https://www.pinterest.co.uk/p https://www.google.com/search?q=x \
            https://bit.ly/abc https://shop.myshopify.com/p https://youtube.com/@x https://m.facebook.com/x \
            nothttps://evil.example/x http://plain.example:8080/r?x=1 https:// https://user:pw@host.example/ \
            https://amazonfresh.example/recipes";
        let (links, other) = extract_links(&[text]);
        assert_eq!(
            links,
            vec![
                "https://cook.example/a-b",
                "https://other.example/Path?id=3",
                "https://en.wikipedia.org/wiki/Confit_(cooking)",
                // a shortener is followed, so it is a link to fetch
                "https://bit.ly/abc",
                "http://plain.example:8080/r?x=1",
                "https://amazonfresh.example/recipes",
            ]
        );
        // link hubs are never fetched but kept apart (none here); shops, video and social sites are dropped
        assert_eq!(other, Vec::<String>::new());
        let many: String = (0..30).map(|i| format!("https://site{i}.example/r https://linktr.ee/c{i} ")).collect();
        let (links, other) = extract_links(&[many.as_str()]);
        assert_eq!((links.len(), other.len()), (MAX_LINKS, MAX_LINKS));
        for h in ["amazon.com", "www.amazon.co.uk", "amzn.to", "youtu.be", "www.instagram.com", "vm.tiktok.com", "x.com", "twitter.com", "linktr.ee", "patreon.com", "pin.it", "google.de"] {
            assert!(skipped_host(h).is_some(), "{h}");
        }
        for h in ["blog.example", "amazon.example.org", "notyoutube.com", "xx.com", "seriouseats.com", "x.company.example"] {
            assert_eq!(skipped_host(h), None, "{h}");
        }
        for (h, kind) in [
            ("www.youtube.com", SkippedHost::Social),
            ("vimeo.com", SkippedHost::Social),
            // every site read as a video is one
            ("www.dailymotion.com", SkippedHost::Social),
            ("dai.ly", SkippedHost::Social),
            ("linktr.ee", SkippedHost::Hub),
            ("www.patreon.com", SkippedHost::Hub),
            ("bit.ly", SkippedHost::Shortener),
            ("TinyURL.com.", SkippedHost::Shortener),
            ("geni.us", SkippedHost::Shortener),
            ("amzn.to", SkippedHost::Shop),
            ("www.amazon.co.uk", SkippedHost::Shop),
            // a payment page is no link hub: never named as where the recipe may be
            ("www.paypal.com", SkippedHost::Shop),
            ("paypal.me", SkippedHost::Shop),
            ("gofundme.com", SkippedHost::Shop),
        ] {
            assert_eq!(skipped_host(h), Some(kind), "{h}");
        }
        assert_eq!(skipped_host("cook.example"), None);
    }

    #[test]
    fn captions_that_say_the_recipe_is_elsewhere() {
        for t in [
            "Full recipe: link in bio!",
            "LINK IN MY BIO 👆",
            "recipe in bio",
            "Recipe in my bio.",
            "Comment RECIPE and I'll send it to you",
            "comment “recipe” for the full list",
            "Comment the word \"Recipe\" below",
            "Full recipe in the comments 👇",
            "recipe in comments",
        ] {
            assert!(says_recipe_elsewhere(&["Garlic confit", t]), "{t}");
        }
        for t in [
            "Garlic confit: 3 heads of garlic, 300 ml olive oil.",
            "Leave a comment below and tell me what you think of the recipe",
            "Comments are welcome. My favourite recipe!",
            "blink in biology",
            "",
        ] {
            assert!(!says_recipe_elsewhere(&[t]), "{t}");
        }
    }

    #[test]
    fn known_refusals_are_said_in_plain_words() {
        let yt = fx_ref();
        let vimeo = VideoRef::Vimeo { id: "76979871".into(), hash: None };
        let tmp = Path::new("/tmp/recipe-video-x");
        let msg = |r: &VideoRef, stderr: &str| failure(r, stderr.as_bytes(), tmp).to_string();
        for bot in [
            "ERROR: [youtube] Gk3vR9xQe2A: Sign in to confirm you’re not a bot. Use --cookies-from-browser or --cookies for the authentication. See https://x.example/wiki?a=1 for how",
            "WARNING: x\nERROR: [youtube] Gk3vR9xQe2A: Unable to download subtitles: HTTP Error 429\nERROR: [youtube] Gk3vR9xQe2A: Sign in to confirm you're not a bot.",
        ] {
            assert_eq!(msg(&yt, bot), YOUTUBE_REFUSAL);
        }
        assert!(is_plain_failure(YOUTUBE_REFUSAL) && is_plain_failure(VIMEO_LOGIN));
        // the age check is not the bot refusal
        let age = msg(&yt, "ERROR: [youtube] Gk3vR9xQe2A: Sign in to confirm your age.");
        assert_eq!(age, "the video could not be read: [youtube] Gk3vR9xQe2A: Sign in to confirm your age.");
        assert!(!is_plain_failure(&age));
        for login in [
            "ERROR: [vimeo] 76979871: Unable to download webpage: HTTP Error 401: Unauthorized (caused by <HTTPError 401: Unauthorized>)",
            "ERROR: [vimeo] 76979871: Cannot download embed-only video without embedding URL. Please call yt-dlp with the URL of the embedding webpage instead",
            "ERROR: [vimeo] 76979871: The web client only works when logged-in. Use --cookies",
        ] {
            assert_eq!(msg(&vimeo, login), VIMEO_LOGIN, "{login}");
            // only for the site that says it
            assert!(msg(&yt, login).starts_with("the video could not be read: "), "{login}");
        }
        let fb = VideoRef::Facebook("1834574887663460".into());
        assert!(msg(&fb, "ERROR: Sign in to confirm you’re not a bot").starts_with("the video could not be read: "));
        assert_eq!(msg(&vimeo, "ERROR: [vimeo] 76979871: Video unavailable"), "the video could not be read: [vimeo] 76979871: Video unavailable");
    }

    #[test]
    fn subtitle_choice_order() {
        let info = serde_json::json!({"subtitles": {"de": [], "en-GB": []}, "automatic_captions": {"en": [], "en-orig": [], "fr": []}});
        let avail: Vec<String> = ["fr", "en-orig", "en", "de", "en-GB", "live_chat"].iter().map(|s| s.to_string()).collect();
        let got = subtitle_choices(&info, &avail, "en.*,en,-live_chat");
        assert_eq!(
            got,
            vec![("en-GB".into(), false), ("de".into(), false), ("en-orig".into(), true), ("en".into(), true), ("fr".into(), true)]
        );
        // `-orig` only wins among automatic captions
        let info2 = serde_json::json!({"subtitles": {"en": [], "en-orig": []}});
        let avail2: Vec<String> = ["en-orig", "en"].iter().map(|s| s.to_string()).collect();
        assert_eq!(subtitle_choices(&info2, &avail2, "en.*,en,-live_chat")[0], ("en".to_string(), false));
        let got = subtitle_choices(&info, &avail, "de,fr,en.*");
        assert_eq!(got[0], ("de".to_string(), false));
        assert_eq!(got[2], ("fr".to_string(), true), "{got:?}");
        assert!(lang_matches("en.*", "en") && lang_matches("en.*", "en-US") && !lang_matches("en.*", "de"));
        assert!(lang_matches("all", "xx") && lang_matches("e.", "en") && !lang_matches("en", "en-US"));
    }

    #[test]
    fn material_order_and_blocks() {
        let v = fx_video();
        let (t, cut) = material_text(&v, None, 20_000);
        assert!(!cut);
        let pos = |s: &str| t.find(s).unwrap_or_else(|| panic!("{s:?} missing in\n{t}"));
        let order = [
            "Video: Garlic Confit & Confit Garlic Pasta (2 recipes!)\n",
            "Channel: Simmer Kitchen\n",
            "Chapters:\n0:00 Intro\n0:20 Garlic confit\n1:10 Confit garlic pasta\n2:00 Tasting\n",
            "Description:\nTwo garlic recipes",
            "Pinned comment:\nCorrection:",
            "Transcript (automatic captions; words and numbers may be misheard):\n[0:00] hey everyone",
        ];
        for w in order.windows(2) {
            assert!(pos(w[0]) < pos(w[1]), "{:?} before {:?}", w[0], w[1]);
        }
        assert!(t.starts_with(order[0]));
        let blocks: Vec<&str> = t.lines().filter(|l| l.starts_with('[')).collect();
        let starts: Vec<u32> = blocks.iter().map(|b| parse_time(&b[1..b.find(']').unwrap()]).unwrap()).collect();
        assert_eq!(starts, vec![0, 28, 70, 95, 126], "{blocks:#?}");
        for w in starts.windows(2) {
            assert!(w[1] - w[0] >= 20, "{starts:?}");
        }
        assert!(t.contains("[0:28] of olive oil plus two sprigs of thyme put everything"));
        // manual subtitles get the other label
        let v2 = Video { transcript_kind: TranscriptKind::Subtitles, ..v.clone() };
        assert!(material_text(&v2, None, 20_000).0.contains("Transcript (subtitles):\n[0:00]"));
        // empty parts are left out
        let bare = Video { title: "T".into(), ..Default::default() };
        assert_eq!(material_text(&bare, None, 1000), ("Video: T\n".to_string(), false));
    }

    #[test]
    fn transcript_and_texts_are_capped_when_read() {
        let mut v = fx_video();
        let all: usize = v.transcript.iter().map(|c| c.text.chars().count() + 1).sum();
        limit_transcript(&mut v, all);
        assert!(!v.transcript_truncated && v.transcript.len() == 20, "fits: nothing dropped");
        limit_transcript(&mut v, all / 2);
        assert!(v.transcript_truncated);
        assert!(v.transcript.len() < 20 && v.transcript.iter().map(|c| c.text.chars().count() + 1).sum::<usize>() <= all / 2);
        assert!(v.transcript.last().unwrap().start_secs > 16.0, "{:?}", v.transcript.last());
        // the text reaching the end of a shortened transcript says it was cut, even when it fits
        let (t, cut) = material_text(&v, None, 20_000);
        assert!(cut && t.ends_with("\n[transcript cut]\n"), "{t}");
        // a span that ends before the dropped part is not cut
        let (_, cut) = material_text(&v, Some((0, Some(1))), 20_000);
        assert!(!cut);
        // description and pinned comment
        let info = serde_json::json!({"description": "d".repeat(50_000), "comments": [{"text": "p".repeat(50_000), "is_pinned": true}]});
        let v = parse_info(&info, None, false);
        assert_eq!(v.description.chars().count(), MAX_DESCRIPTION_CHARS);
        assert_eq!(v.pinned_comment.unwrap().chars().count(), MAX_PINNED_CHARS);
    }

    #[test]
    fn head_cut_without_transcript_is_reported() {
        let v = Video { title: "T".into(), description: "word ".repeat(100), ..Default::default() };
        let (t, cut) = material_text(&v, None, 120);
        assert!(cut && t.chars().count() <= 120, "{t}");
        let (_, cut) = material_text(&v, None, 10_000);
        assert!(!cut);
    }

    #[test]
    fn spans_without_cues_are_noticed() {
        let v = fx_video();
        assert!(span_has_cues(&v, (20, Some(50))));
        assert!(span_has_cues(&v, (120, None)));
        assert!(!span_has_cues(&v, (600, Some(700))), "after the end of the video");
        assert!(!span_has_cues(&Video::default(), (0, None)));
    }

    #[test]
    fn chapters_that_look_like_recipes() {
        let mk = |ts: &[&str]| Video { chapters: ts.iter().map(|t| Chapter { title: t.to_string(), ..Default::default() }).collect(), ..Default::default() };
        assert_eq!(recipe_like_chapters(&mk(&["Intro", "Ingredients", "Taste test", "Thanks for watching!", "Sponsor: Brand", "Outro"])), 0);
        assert_eq!(recipe_like_chapters(&mk(&["Intro", "Garlic confit", "Confit garlic pasta", "Tasting"])), 2);
        assert_eq!(recipe_like_chapters(&mk(&["Blender sauce", "Weekend brunch", "1", ""])), 2, "words, not substrings");
        assert_eq!(recipe_like_chapters(&Video::default()), 0);
    }

    #[test]
    fn times() {
        for (s, want) in [(0, "0:00"), (5, "0:05"), (65, "1:05"), (370, "6:10"), (3599, "59:59"), (3600, "1:00:00"), (3723, "1:02:03"), (36_000, "10:00:00")] {
            assert_eq!(format_secs(s), want);
            assert_eq!(parse_time(want), Some(s), "{want}");
        }
        for (s, want) in [("370", Some(370)), (" 6:10 ", Some(370)), ("1:02:03", Some(3723)), ("75:00", Some(4500)), ("0", Some(0)), ("12.5", Some(12)), ("12.", Some(12))] {
            assert_eq!(parse_time(s), want, "{s}");
        }
        for s in ["", "6:5", "6:60", "1:60:00", "1:2:03", "-5", "6:10:", ":10", "a:bc", "6m10s", "1.2.3", "99999999999", "1:02:03:04", "+5", "1e3"] {
            assert_eq!(parse_time(s), None, "{s:?}");
        }
    }

    // ----- fetch_video with a fake yt-dlp ----------------------------------------------------

    /// The program sees PATH and the like, and nothing else of the server's environment.
    #[tokio::test]
    async fn fetch_video_does_not_pass_the_servers_environment() {
        let bin = tempfile::tempdir().unwrap();
        let env_file = bin.path().join("env.txt");
        // SAFETY: a name no other test reads; set before the program is started
        unsafe { std::env::set_var("SIMMER_TEST_SECRET_FOR_YTDLP", "do-not-leak") };
        let s = test_settings(fake_ytdlp(bin.path(), &format!("env > '{}'\nexit 1", env_file.display())));
        let _ = fetch_video(&fx_ref(), &s).await;
        let seen = std::fs::read_to_string(&env_file).unwrap();
        assert!(!seen.contains("SIMMER_TEST_SECRET_FOR_YTDLP") && !seen.contains("do-not-leak"), "{seen}");
        assert!(seen.lines().any(|l| l.starts_with("PATH=")), "{seen}");
        for l in seen.lines() {
            let name = l.split('=').next().unwrap_or("");
            // sh sets a few of its own
            assert!(crate::ytdlp::PROGRAM_ENV.contains(&name) || ["PWD", "OLDPWD", "SHLVL", "_"].contains(&name), "unexpected variable {name}");
        }
    }

    /// Write an executable shell script `yt-dlp` into `dir`.
    fn fake_ytdlp(dir: &Path, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join("yt-dlp");
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    /// Script prelude: record the arguments, find the `-o` directory and the video ID.
    fn prelude(args_file: &Path) -> String {
        format!(
            r#"printf '%s\n' "$@" > '{}'
out=""; prev=""; last=""
for a in "$@"; do
  if [ "$prev" = "-o" ]; then out="$a"; fi
  prev="$a"; last="$a"
done
dir="${{out%/*}}"
id="${{last##*v=}}"
"#,
            args_file.display()
        )
    }

    #[tokio::test]
    async fn fetch_video_with_fake_ytdlp() {
        let bin = tempfile::tempdir().unwrap();
        let args_file = bin.path().join("args.txt");
        let fx = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/video");
        let script = format!(
            "{}cp '{}' \"$dir/$id.info.json\"\ncp '{}' \"$dir/$id.en.vtt\"\nprintf 'WEBVTT\\n\\n00:00.000 --> 00:01.000\\nnicht diese\\n' > \"$dir/$id.de.vtt\"\necho \"$dir\" > '{}'\n",
            prelude(&args_file),
            fx.join("Gk3vR9xQe2A.info.json").display(),
            fx.join("Gk3vR9xQe2A.en.vtt").display(),
            bin.path().join("dir.txt").display(),
        );
        let s = test_settings(fake_ytdlp(bin.path(), &script));
        let v = fetch_video(&fx_ref(), &s).await.unwrap();
        assert_eq!(v.id, FX_ID);
        assert_eq!(v.url, fx_ref().canonical_url());
        assert_eq!(v.transcript_kind, TranscriptKind::Automatic);
        assert_eq!(v.transcript[0].text, "hey everyone welcome back to the kitchen", "en chosen over de");
        assert!(v.pinned_comment.is_some());
        // the two blog pages and the geni.us shortener; linktr.ee apart; the shop links are dropped
        assert_eq!(v.links.len(), 3, "{:?}", v.links);
        assert!(v.links.iter().any(|l| l.starts_with("https://geni.us/")), "{:?}", v.links);
        assert_eq!(v.other_links, ["https://linktr.ee/simmerkitchen"]);
        let args: Vec<String> = std::fs::read_to_string(&args_file).unwrap().lines().map(str::to_string).collect();
        let n = args.len();
        assert_eq!(&args[n - 2..], ["--", "https://www.youtube.com/watch?v=Gk3vR9xQe2A"]);
        assert_eq!(args[0], "--ignore-config");
        // the temporary directory is gone afterwards
        let used = std::fs::read_to_string(bin.path().join("dir.txt")).unwrap();
        assert!(used.trim().contains("recipe-video-"), "{used}");
        assert!(!Path::new(used.trim()).exists(), "temp dir removed");

        // no comments asked: no pinned comment, links from the description only
        let v = fetch_video(&fx_ref(), &VideoSettings { max_comments: 0, ..s.clone() }).await.unwrap();
        assert!(v.pinned_comment.is_none());
        assert!(!std::fs::read_to_string(&args_file).unwrap().contains("--write-comments"));
    }

    #[tokio::test]
    async fn fetch_video_failure_exit_with_info_is_used() {
        let bin = tempfile::tempdir().unwrap();
        let args_file = bin.path().join("args.txt");
        let fx = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/video");
        let script = format!(
            "{}cp '{}' \"$dir/$id.info.json\"\necho 'ERROR: Unable to download video subtitles for en: HTTP Error 429' >&2\nexit 1\n",
            prelude(&args_file),
            fx.join("Gk3vR9xQe2A.info.json").display()
        );
        let s = test_settings(fake_ytdlp(bin.path(), &script));
        let v = fetch_video(&fx_ref(), &s).await.unwrap();
        assert_eq!(v.title, "Garlic Confit & Confit Garlic Pasta (2 recipes!)");
        assert_eq!(v.transcript_kind, TranscriptKind::None);
        assert!(v.transcript.is_empty());
    }

    #[tokio::test]
    async fn fetch_video_without_info_json_fails() {
        let bin = tempfile::tempdir().unwrap();
        let args_file = bin.path().join("args.txt");
        let script = format!(
            "{}echo '[youtube] Extracting URL: https://www.youtube.com/watch?v='\"$id\"\necho \"ERROR: [youtube] $id: Video unavailable. See https://help.example/answer?token=SECRET&x=1 for details\" >&2\nexit 1\n",
            prelude(&args_file)
        );
        let s = test_settings(fake_ytdlp(bin.path(), &script));
        let e = fetch_video(&fx_ref(), &s).await.unwrap_err();
        assert_eq!(e.code(), "fetch_failed");
        assert_eq!(e.to_string(), "the video could not be read: [youtube] Gk3vR9xQe2A: Video unavailable. See https://help.example/answer for details");
        // exit 0 but nothing written is a failure too
        let s = test_settings(fake_ytdlp(bin.path(), "exit 0"));
        assert_eq!(fetch_video(&fx_ref(), &s).await.unwrap_err().to_string(), "the video could not be read");
        // a missing program
        let s = test_settings(bin.path().join("missing"));
        let e = fetch_video(&fx_ref(), &s).await.unwrap_err();
        assert_eq!(e.code(), "fetch_failed");
        assert!(!e.to_string().contains(&bin.path().display().to_string()), "no server paths in the message");
        // a bad ID never reaches the program
        for bad in [
            VideoRef::YouTube("../../etc/x".into()),
            VideoRef::Facebook("12345x".into()),
            VideoRef::Facebook("../../../etc".into()),
            VideoRef::FacebookShare { reel: true, code: "a/../b".into() },
            VideoRef::FbWatch("a b c d".into()),
        ] {
            assert_eq!(fetch_video(&bad, &s).await.unwrap_err().code(), "bad_request", "{bad:?}");
        }
    }

    /// Is the process gone (or a zombie nobody reaped)?
    fn dead(pid: &str) -> bool {
        match std::fs::read_to_string(format!("/proc/{}/stat", pid.trim())) {
            Err(_) => true,
            Ok(stat) => stat.rsplit(')').next().unwrap_or("").trim_start().starts_with(['Z', 'X']),
        }
    }

    async fn wait_dead(pid: &str) -> bool {
        for _ in 0..50 {
            if dead(pid) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        false
    }

    #[tokio::test]
    async fn fetch_video_timeout_kills_the_children_too() {
        // yt-dlp starts a helper (as it starts its JavaScript runtime) and both hang
        let bin = tempfile::tempdir().unwrap();
        let pid_file = bin.path().join("child.pid");
        let script = format!("sleep 30 &\necho $! > '{}'\nsleep 30\n", pid_file.display());
        let s = VideoSettings { timeout: Duration::from_secs(1), ..test_settings(fake_ytdlp(bin.path(), &script)) };
        let t0 = Instant::now();
        assert_eq!(fetch_video(&fx_ref(), &s).await.unwrap_err().code(), "fetch_failed");
        assert!(t0.elapsed() < Duration::from_secs(10), "{:?}", t0.elapsed());
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        assert!(wait_dead(&pid).await, "the helper process {pid} is still running");
    }

    #[tokio::test]
    async fn a_left_over_child_holding_the_pipes_does_not_hold_the_request() {
        // yt-dlp exits after writing info.json, but a child it started keeps stdout and stderr
        // open: the run ends at once (not at the time limit) and the child is killed
        let bin = tempfile::tempdir().unwrap();
        let args_file = bin.path().join("args.txt");
        let pid_file = bin.path().join("child.pid");
        let fx = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/video");
        let script = format!(
            "{}cp '{}' \"$dir/$id.info.json\"\nsleep 30 &\necho $! > '{}'\nexit 0\n",
            prelude(&args_file),
            fx.join("Gk3vR9xQe2A.info.json").display(),
            pid_file.display()
        );
        let s = VideoSettings { timeout: Duration::from_secs(20), ..test_settings(fake_ytdlp(bin.path(), &script)) };
        let t0 = Instant::now();
        assert_eq!(fetch_video(&fx_ref(), &s).await.unwrap().id, FX_ID);
        assert!(t0.elapsed() < Duration::from_secs(8), "waited for the left-over child: {:?}", t0.elapsed());
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        assert!(wait_dead(&pid).await, "the left-over process {pid} is still running");
    }

    /// A fake yt-dlp for Facebook: writes `info` as `<name>.info.json` (and `extra`, a
    /// second file, when given).
    fn facebook_script(bin: &Path, args_file: &Path, name: &str, info: &Value, extra: Option<(&str, &Value)>) -> PathBuf {
        let mut script = prelude(args_file);
        for (n, v) in std::iter::once((name, info)).chain(extra) {
            let f = bin.join(format!("{n}.json"));
            std::fs::write(&f, v.to_string()).unwrap();
            script.push_str(&format!("cp '{}' \"$dir/{n}.info.json\"\n", f.display()));
        }
        fake_ytdlp(bin, &script)
    }

    #[tokio::test]
    async fn fetch_facebook_video_with_fake_ytdlp() {
        let bin = tempfile::tempdir().unwrap();
        let args_file = bin.path().join("args.txt");
        let info = serde_json::json!({
            "id": "1834574887663460", "_type": "video", "extractor_key": "Facebook",
            "title": "2.9K reactions · 577 shares | Strawberry shortcake, soft in every bite | Egg Head Kitchen",
            "uploader": "Egg Head Kitchen", "channel": null, "description": "Strawberry shortcake\n- 3 egg yolks\n- 15 g sugar\nhttps://cook.example/shortcake",
            "duration": 72.312, "thumbnail": "https://scontent.example/t.jpg", "subtitles": {}, "automatic_captions": {},
            "webpage_url": "https://m.facebook.com/watch/?v=1834574887663460&_rdr"
        });
        let r = VideoRef::Facebook("1834574887663460".into());
        let s = test_settings(facebook_script(bin.path(), &args_file, "1834574887663460", &info, None));
        let v = fetch_video(&r, &s).await.unwrap();
        assert_eq!((v.id.as_str(), v.url.as_str()), ("1834574887663460", "https://www.facebook.com/reel/1834574887663460"));
        assert_eq!(v.title, "Strawberry shortcake, soft in every bite");
        assert_eq!(v.channel.as_deref(), Some("Egg Head Kitchen"));
        assert_eq!(v.duration_secs, Some(72));
        assert_eq!(v.transcript_kind, TranscriptKind::None);
        assert!(v.chapters.is_empty() && v.pinned_comment.is_none());
        assert_eq!(v.links, vec!["https://cook.example/shortcake"]);
        let args: Vec<String> = std::fs::read_to_string(&args_file).unwrap().lines().map(str::to_string).collect();
        let n = args.len();
        assert_eq!(&args[n - 2..], ["--", "https://www.facebook.com/reel/1834574887663460"]);
        assert!(args.contains(&"--write-comments".to_string()));
        assert!(!args.iter().any(|a| a == "--extractor-args" || a.contains("youtube")), "{args:?}");

        // a share link: the video's ID is only known from the file yt-dlp wrote; the file of a
        // list of videos is passed over
        let list = serde_json::json!({"id": "1000000000000001", "_type": "playlist", "title": "A post"});
        let bin = tempfile::tempdir().unwrap();
        let s = test_settings(facebook_script(bin.path(), &args_file, "1834574887663460", &info, Some(("1000000000000001", &list))));
        for (r, canonical) in [
            (VideoRef::FacebookShare { reel: true, code: "1AbC_d-9xZ".into() }, "https://www.facebook.com/share/r/1AbC_d-9xZ/"),
            (VideoRef::FbWatch("qR5tUv-W_x".into()), "https://fb.watch/qR5tUv-W_x/"),
        ] {
            let v = fetch_video(&r, &s).await.unwrap();
            assert_eq!((v.id.as_str(), v.url.as_str()), ("1834574887663460", canonical));
            assert_eq!(v.title, "Strawberry shortcake, soft in every bite");
            let args = std::fs::read_to_string(&args_file).unwrap();
            assert_eq!(args.lines().last(), Some(canonical));
        }
        // a YouTube video is never read from another video's file
        let e = fetch_video(&fx_ref(), &s).await.unwrap_err();
        assert_eq!(e.to_string(), "the video could not be read");
    }

    #[tokio::test]
    async fn fetch_more_sites_with_fake_ytdlp() {
        let args_file_dir = tempfile::tempdir().unwrap();
        let args_file = args_file_dir.path().join("args.txt");
        for (r, stem, key, canonical, fetched) in [
            (VideoRef::TikTok("7716282466570407190".into()), "7716282466570407190", "TikTok", "https://www.tiktok.com/@_/video/7716282466570407190", "https://www.tiktok.com/@_/video/7716282466570407190"),
            // a short link names its video only in the file yt-dlp wrote
            (VideoRef::TikTokShort { kind: TikTokShort::Vm, code: "ZMabc12Xy".into() }, "7716282466570407190", "TikTok", "https://vm.tiktok.com/ZMabc12Xy/", "https://vm.tiktok.com/ZMabc12Xy/"),
            (VideoRef::Instagram("DaSCSoWCdAx".into()), "DaSCSoWCdAx", "Instagram", "https://www.instagram.com/reel/DaSCSoWCdAx/", "https://www.instagram.com/reel/DaSCSoWCdAx/"),
            (VideoRef::Vimeo { id: "76979871".into(), hash: Some("8272103f6e".into()) }, "76979871", "Vimeo", "https://vimeo.com/76979871/8272103f6e", "https://player.vimeo.com/video/76979871?h=8272103f6e"),
            (VideoRef::Dailymotion("xa50n0q".into()), "xa50n0q", "Dailymotion", "https://www.dailymotion.com/video/xa50n0q", "https://www.dailymotion.com/video/xa50n0q"),
        ] {
            let bin = tempfile::tempdir().unwrap();
            let info = serde_json::json!({
                "id": stem, "_type": "video", "extractor_key": key, "title": "Garlic bread in ten minu...", "uploader": "some.cook",
                "description": "Garlic bread in ten minutes\n1 baguette\n80 g butter", "duration": 41.5, "subtitles": {}, "automatic_captions": {}
            });
            let s = test_settings(facebook_script(bin.path(), &args_file, stem, &info, None));
            let v = fetch_video(&r, &s).await.unwrap();
            assert_eq!((v.id.as_str(), v.url.as_str()), (stem, canonical), "{r}");
            let caption = matches!(key, "TikTok" | "Instagram");
            assert_eq!(v.title, if caption { "Garlic bread in ten minutes" } else { "Garlic bread in ten minu..." }, "{r}");
            assert_eq!(v.channel.as_deref(), Some("some.cook"));
            let args: Vec<String> = std::fs::read_to_string(&args_file).unwrap().lines().map(str::to_string).collect();
            let n = args.len();
            assert_eq!(&args[n - 2..], ["--", fetched], "{r}");
            assert!(!args.iter().any(|a| a == "--extractor-args"), "{args:?}");
        }
        // Dailymotion has no VTT: yt-dlp writes `.srt`, and the `-auto` track is speech recognition
        let bin = tempfile::tempdir().unwrap();
        let info = serde_json::json!({"id": "xa50n0q", "_type": "video", "extractor_key": "Dailymotion", "title": "Garlic bread", "subtitles": {"en-auto": [{"ext": "srt"}]}});
        let srt = bin.path().join("subs.srt");
        std::fs::write(&srt, "1\n00:00:00,000 --> 00:00:01,340\nSlice the baguette\n\n2\n00:01:11,480 --> 00:01:12,880\nand butter it\n").unwrap();
        let mut script = prelude(&args_file);
        let f = bin.path().join("i.json");
        std::fs::write(&f, info.to_string()).unwrap();
        script.push_str(&format!("cp '{}' \"$dir/xa50n0q.info.json\"\ncp '{}' \"$dir/xa50n0q.en-auto.srt\"\n", f.display(), srt.display()));
        let v = fetch_video(&VideoRef::Dailymotion("xa50n0q".into()), &test_settings(fake_ytdlp(bin.path(), &script))).await.unwrap();
        assert_eq!(v.transcript_kind, TranscriptKind::Automatic);
        assert_eq!(v.transcript.iter().map(|c| (c.start_secs as u32, c.text.as_str())).collect::<Vec<_>>(), vec![(0, "Slice the baguette"), (71, "and butter it")]);
        // an Instagram post with several videos: the list's file (named by the post's code) is
        // passed over and the first video's is read
        let bin = tempfile::tempdir().unwrap();
        let list = serde_json::json!({"id": "DaU7f-CjE1c", "_type": "playlist", "title": "Post by some.cook"});
        let first = serde_json::json!({"id": "DaU7UrvDOf7", "_type": "video", "extractor_key": "Instagram", "title": "Video by some.cook", "description": "Garlic bread"});
        let s = test_settings(facebook_script(bin.path(), &args_file, "DaU7f-CjE1c", &list, Some(("DaU7UrvDOf7", &first))));
        let v = fetch_video(&VideoRef::Instagram("DaU7f-CjE1c".into()), &s).await.unwrap();
        assert_eq!((v.id.as_str(), v.title.as_str()), ("DaU7UrvDOf7", "Garlic bread"));
    }
}
