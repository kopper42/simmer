//! The routes of the meal plan's calendar feed (docs/MEAL_PLAN.md 14.7), as rows of the route
//! table. The file itself (`GET /api/meal-plan/feed/<token>.ics`) needs no access group: a
//! calendar app cannot log in, and the token in the address is the credential
//! ([`Rule::Token`]). Every refusal there is 404. The dialog reads the address with
//! `meal_plan_read`; an administrator replaces it. None of them is an MCP tool. The service is
//! `service/meal_plan/feed.rs`.
//!
//! The router cannot match a parameter with a suffix (`{token}.ics`), so the row's path names the
//! whole last part (`{file}`) and the handler takes `.ics` off.

use axum::extract::{Extension, Path};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, MethodRouter};
use axum::Json;

use super::etag::Condition;
use super::{caller_of, ep, Endpoint, State};
use crate::access::{Group, Rule};
use crate::auth::Actor;
use crate::error::AppError;
use crate::service::live::Live;
use crate::service::AppService;

type Actor_ = Option<Extension<Actor>>;

/// `Cache-Control` of the file, 200 and 304 alike.
const CACHE: &str = "private, no-cache";

fn not_found() -> Response {
    AppError::NotFound("no calendar feed at this address".into()).into_response()
}

/// `GET /api/meal-plan/feed/<token>.ics`.
async fn file(s: AppService, name: &str, headers: &HeaderMap) -> Response {
    let Some(token) = name.strip_suffix(".ics") else { return not_found() };
    // the token and the switches first, so a replaced address is 404 and never 304
    let tag = match s.meal_plan_feed_tag(token).await {
        Ok(Some(t)) => t,
        Ok(None) => return not_found(),
        Err(e) => return e.into_response(),
    };
    let etag = HeaderValue::from_str(&tag.etag).ok();
    if let Some(e) = &etag
        && Condition::from_headers(headers).matches(&tag.etag)
    {
        let mut r = StatusCode::NOT_MODIFIED.into_response();
        r.headers_mut().insert(header::ETAG, e.clone());
        r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static(CACHE));
        return r;
    }
    let body = match s.meal_plan_feed_body(&tag).await {
        Ok(b) => b,
        Err(e) => return e.into_response(),
    };
    let mut r = body.into_response();
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/calendar; charset=utf-8"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static(CACHE));
    if let Some(e) = etag {
        h.insert(header::ETAG, e);
    }
    r
}

/// The rows of the route table for the calendar feed.
pub(super) fn routes() -> Vec<(Endpoint, MethodRouter<Live>)> {
    vec![
        (
            ep(Rule::Token, "Meal plan: the calendar feed", "GET", "/api/meal-plan/feed/{file}", "", "file is <token>.ics: the plan as an iCalendar file for a calendar app to subscribe to (docs/MEAL_PLAN.md 14.7); no login and no access group, the token is the credential; 404 for a wrong token, the feed off (meal_plan.feed_enabled) or the plan off, never 403; one all-day event per entry with a day, from meal_plan.feed_past_days days back (and one day more); weak ETag, 304 on If-None-Match; Content-Type: text/calendar; charset=utf-8; Cache-Control: private, no-cache; not an MCP tool"),
            get(|State(s): State<AppService>, Path(name): Path<String>, h: HeaderMap| async move { file(s, &name, &h).await }),
        ),
        (
            ep(Rule::Group(Group::MealPlanRead), "Meal plan: the calendar feed's address", "GET", "/api/meal-plan/feed", "", "{enabled, token}: whether the feed is on, and its token (made now when there is none; null while the feed is off); the page puts the address together; not an MCP tool"),
            get(|State(s): State<AppService>, actor: Actor_| async move { s.as_caller(caller_of(&actor)).meal_plan_feed_info().await.map(Json) }),
        ),
        (
            ep(Rule::Administrator(&[]), "Meal plan: replace the calendar feed's address", "POST", "/api/meal-plan/feed/replace", "", "the administrator role; a new token, the old address stops at once for every calendar; {enabled, token}; not an MCP tool"),
            post(|State(s): State<AppService>, actor: Actor_| async move { s.as_caller(caller_of(&actor)).meal_plan_feed_replace().await.map(Json) }),
        ),
    ]
}
