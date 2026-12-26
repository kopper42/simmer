//! The calendar feed (docs/MEAL_PLAN.md 14.7): the plan as an iCalendar file at a private
//! address, `GET /api/meal-plan/feed/<token>.ics`, for a calendar app to subscribe to. One way:
//! nothing a calendar does comes back.
//!
//! # The token
//!
//! 32 random bytes, written as 43 characters of base64url, in `user_state.meal_plan_feed`
//! ([`crate::db::meal_plan_feed`]). It is made the first time it is needed: the first read of
//! `GET /api/meal-plan/feed` with the feed on, so a switch set in the configuration needs no
//! other step. Switching the feed off and on keeps it; "Replace the address" (administrators)
//! makes a new one, and the old one stops at once. It is compared in constant time, and it is
//! never in a backup: a server restored onto a new database makes a new one.
//!
//! # Refusals
//!
//! A wrong token, the feed off (`[meal_plan] feed_enabled`) or the plan off answer 404, never
//! 403 `feature_off`: the route needs no access group ([`crate::access::Rule::Token`]), and an
//! answer must not tell a stranger that a plan exists.
//!
//! # What is in it
//!
//! One all-day event per entry that has a day, from [`window_start`] on: a recipe (its stored
//! title, "✓ " in front when ticked, the servings or "×1.5" in the description), leftovers
//! ("Leftovers: " and the meal's stored title) and a note (its text). The shelf is not in it. A
//! link to the recipe, in the description and in `URL`, only with `server.public_origin` set.
//!
//! # Unchanged answers
//!
//! The `ETag` ([`etag`]) is made from everything the file depends on: the plan's change
//! counter, the first day of the window, `feed_past_days`, the address used for links and
//! [`FORMAT`]. The token and the switches are checked before it is compared, so a replaced
//! address answers 404 and never 304. The counter is read before the entries, so a file is
//! never older than its tag.

use std::borrow::Cow;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::NaiveDate;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::{days_after, server_today};
use crate::db::meal_plan::{self as q, EntryRow};
use crate::db::meal_plan_feed as fx;
use crate::db;
use crate::error::{AppError, AppResult};
use crate::service::AppService;
use crate::shopping_sync::caldav::ical::{escape_text, fold, utc};

/// The number of the file's format: raised when the file changes for the same plan, so a
/// calendar that holds an older file gets the new one.
pub const FORMAT: u32 = 1;

/// `PRODID` of the file.
pub const PRODID: &str = "-//Simmer//Meal plan//EN";

/// The name of the calendar (`X-WR-CALNAME`).
pub const CALENDAR_NAME: &str = "Meal plan";

/// The path of the feed's addresses up to the token.
pub const PATH_PREFIX: &str = "/api/meal-plan/feed/";

/// The longest `feed_past_days` (a year and a day of a leap year).
pub const MAX_PAST_DAYS: u32 = 366;

/// The default of `feed_past_days`.
pub const DEFAULT_PAST_DAYS: u32 = 30;

/// A path as Simmer's own warnings name it: the feed's token left out.
pub fn log_path(path: &str) -> Cow<'_, str> {
    match path.strip_prefix(PATH_PREFIX) {
        Some(rest) if !rest.is_empty() && rest != "replace" => Cow::Owned(format!("{PATH_PREFIX}(token).ics")),
        _ => Cow::Borrowed(path),
    }
}

/// A new token: 32 random bytes as 43 characters of base64url.
fn new_token() -> AppResult<String> {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).map_err(|e| AppError::Internal(format!("the system's random source failed: {e}")))?;
    Ok(URL_SAFE_NO_PAD.encode(b))
}

/// The first day in the feed: `past_days` before `today`, and one day more. The server counts
/// from its own day (UTC in a container); the day of slack keeps today's dinner in the feed
/// for an evening west of UTC.
pub fn window_start(today: NaiveDate, past_days: u32) -> NaiveDate {
    let back = u64::from(past_days) + 1;
    today.checked_sub_days(chrono::Days::new(back)).unwrap_or(q::FIRST_DAY).max(q::FIRST_DAY)
}

/// The weak `ETag` of a file (see the module documentation).
pub fn etag(change: i64, from: NaiveDate, past_days: u32, origin: &str) -> String {
    let key = json!([FORMAT, change, q::day_text(from), past_days, origin]).to_string();
    let hash = Sha256::digest(key.as_bytes());
    format!("W/\"feed-{}\"", hex::encode(&hash[..16]))
}

/// What a request for the file may be answered with, once the token and the switches passed.
#[derive(Debug, Clone)]
pub struct FeedTag {
    pub etag: String,
    from: NaiveDate,
    origin: String,
}

/// A number as the feed writes it: at most two decimals, no trailing zeros.
fn number(x: f64) -> String {
    let r = (x * 100.0).round() / 100.0;
    format!("{r}")
}

/// A recipe's reference as part of the page's address (`#/r/<id>`).
fn encode_component(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

/// A date value (`20261224`).
fn date(d: NaiveDate) -> String {
    d.format("%Y%m%d").to_string()
}

/// One event of the file, folded, with CRLF line ends.
fn event(e: &EntryRow, origin: &str) -> Option<String> {
    let day = e.day?;
    let tick = if e.done_at.is_some() { "✓ " } else { "" };
    let title = |t: &str| if t.trim().is_empty() { "Recipe".to_string() } else { t.to_string() };
    let (summary, amount) = match e.kind.as_str() {
        "recipe" => {
            let amount = match e.servings {
                Some(s) if (s - 1.0).abs() < f64::EPSILON => "1 serving".to_string(),
                Some(s) => format!("{} servings", number(s)),
                None => format!("×{}", number(e.scale_factor)),
            };
            (format!("{tick}{}", title(&e.recipe_title)), Some(amount))
        }
        "leftover" => (format!("{tick}Leftovers: {}", title(&e.recipe_title)), None),
        "note" => (e.note.clone(), None),
        _ => return None,
    };
    let link = (!origin.is_empty() && !e.recipe_id.is_empty() && e.kind != "note").then(|| format!("{origin}/#/r/{}", encode_component(&e.recipe_id)));
    let description: Vec<String> = amount.into_iter().chain(link.clone()).collect();
    let stamp = utc(e.updated_at);
    let mut lines = vec![
        "BEGIN:VEVENT".to_string(),
        format!("UID:{}", e.id),
        format!("DTSTAMP:{stamp}"),
        format!("LAST-MODIFIED:{stamp}"),
        format!("SEQUENCE:{}", e.revision.max(0)),
        format!("DTSTART;VALUE=DATE:{}", date(day)),
    ];
    // the last day the plan takes has no next day in four digits: an all-day event without
    // DTEND lasts its one day
    if day < q::LAST_DAY {
        lines.push(format!("DTEND;VALUE=DATE:{}", date(days_after(day, 1))));
    }
    lines.push(format!("SUMMARY:{}", escape_text(&summary)));
    if !description.is_empty() {
        lines.push(format!("DESCRIPTION:{}", escape_text(&description.join("\n"))));
    }
    if let Some(l) = link {
        lines.push(format!("URL;VALUE=URI:{l}"));
    }
    lines.push("TRANSP:TRANSPARENT".to_string());
    lines.push("END:VEVENT".to_string());
    Some(lines.iter().map(|l| fold(l)).collect())
}

/// The whole file for these entries.
pub fn calendar(entries: &[EntryRow], origin: &str) -> String {
    let mut out = String::new();
    for l in ["BEGIN:VCALENDAR", "VERSION:2.0", &format!("PRODID:{PRODID}"), "CALSCALE:GREGORIAN", &format!("X-WR-CALNAME:{CALENDAR_NAME}")] {
        out.push_str(&fold(l));
    }
    for e in entries {
        if let Some(ev) = event(e, origin) {
            out.push_str(&ev);
        }
    }
    out.push_str(&fold("END:VCALENDAR"));
    out
}

impl AppService {
    /// Is the feed offered: the plan and the feed switched on.
    fn meal_plan_feed_on(&self) -> bool {
        self.meal_plan_enabled() && self.cfg.meal_plan.feed_enabled
    }

    /// The token, made now when there is none.
    async fn meal_plan_feed_token(&self) -> AppResult<String> {
        if let Some(t) = fx::token(&self.pool).await? {
            return Ok(t);
        }
        fx::token_or_insert(&self.pool, &new_token()?, &self.meal_plan_by()).await
    }

    /// `GET /api/meal-plan/feed`: `{enabled, token}` for the dialog. With the feed off the
    /// token is `null` (and none is made); with it on the token, made now if there is none.
    pub async fn meal_plan_feed_info(&self) -> AppResult<Value> {
        self.require_meal_plan()?;
        if !self.cfg.meal_plan.feed_enabled {
            return Ok(json!({"enabled": false, "token": null}));
        }
        let token = self.meal_plan_feed_token().await?;
        Ok(json!({"enabled": true, "token": token}))
    }

    /// `POST /api/meal-plan/feed/replace` (administrators): a new token in place of the old
    /// one, which stops at once. `{enabled, token}`.
    pub async fn meal_plan_feed_replace(&self) -> AppResult<Value> {
        self.require_meal_plan()?;
        let token = new_token()?;
        let by = self.meal_plan_by();
        fx::replace(&self.pool, &token, &by).await?;
        tracing::info!(by = %by, "the calendar feed's address was replaced; the old one no longer works");
        Ok(json!({"enabled": self.cfg.meal_plan.feed_enabled, "token": token}))
    }

    /// The first step of `GET /api/meal-plan/feed/<token>.ics`, with the server's today: the
    /// switches and the token, then the tag. `None` for 404.
    pub async fn meal_plan_feed_tag(&self, token: &str) -> AppResult<Option<FeedTag>> {
        self.meal_plan_feed_tag_on(token, server_today()).await
    }

    /// [`Self::meal_plan_feed_tag`] for a given today (the tests).
    pub async fn meal_plan_feed_tag_on(&self, token: &str, today: NaiveDate) -> AppResult<Option<FeedTag>> {
        if !self.meal_plan_feed_on() {
            return Ok(None);
        }
        let Some(stored) = fx::token(&self.pool).await? else { return Ok(None) };
        if !crate::auth::ct_eq(stored.as_bytes(), token.as_bytes()) {
            return Ok(None);
        }
        let past = self.cfg.meal_plan.feed_past_days.min(MAX_PAST_DAYS);
        let from = window_start(today, past);
        let origin = self.cfg.security.public_origin.clone().unwrap_or_default().trim_end_matches('/').to_string();
        let change = q::change_on_pool(&self.pool).await?;
        Ok(Some(FeedTag { etag: etag(change, from, past, &origin), from, origin }))
    }

    /// The second step: the file of a tag.
    pub async fn meal_plan_feed_body(&self, tag: &FeedTag) -> AppResult<String> {
        let mut c = db::acquire(&self.pool).await?;
        let rows = q::entries_from(&mut c, tag.from).await?;
        Ok(calendar(&rows, &tag.origin))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_is_left_out_of_a_logged_path() {
        assert_eq!(log_path("/api/meal-plan/feed/abc.ics"), "/api/meal-plan/feed/(token).ics");
        assert_eq!(log_path("/api/meal-plan/feed/replace"), "/api/meal-plan/feed/replace");
        assert_eq!(log_path("/api/meal-plan/feed"), "/api/meal-plan/feed");
        assert_eq!(log_path("/api/meal-plan"), "/api/meal-plan");
    }

    #[test]
    fn a_token_is_43_characters_of_base64url() {
        let t = new_token().unwrap();
        assert_eq!(t.len(), 43);
        assert!(t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'), "{t}");
        assert_ne!(t, new_token().unwrap());
    }

    #[test]
    fn the_window_keeps_a_day_of_slack() {
        let d = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap();
        assert_eq!(window_start(d("2026-12-24"), 30), d("2026-11-23"));
        assert_eq!(window_start(d("2026-12-24"), 0), d("2026-12-23"));
        assert_eq!(window_start(d("1900-01-01"), 366), d("1900-01-01"));
    }

    #[test]
    fn numbers_lose_their_trailing_zeros() {
        assert_eq!(number(4.0), "4");
        assert_eq!(number(1.5), "1.5");
        assert_eq!(number(1.0 / 3.0), "0.33");
        assert_eq!(encode_component("a b/ü"), "a%20b%2F%C3%BC");
    }
}
