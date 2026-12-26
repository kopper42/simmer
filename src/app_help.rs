//! The guide to the web UI that the general Ask sends to the model (`src/app_help.md`), so that
//! the Ask button on Home answers "how do I…" questions about Simmer as well as cooking ones.
//!
//! The guide is one Markdown file of `## ` sections. A section whose first line under the heading
//! is `<!-- needs: key, key -->` is sent only when every key holds ([`Switches::holds`]); the
//! others are always sent. HTML comments are never sent. So the model is told only about the
//! features this server offers, and is not tempted to send someone to a button that is not there.

use crate::features::{Feature, McpMode};
use crate::service::AppService;

const GUIDE: &str = include_str!("app_help.md");

/// What the guide's `needs:` keys ask about, read from the settings in effect.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Switches {
    /// AI features that are available, by [`Feature::key`] (`ask`, `smart_scale`, `drafts`,
    /// `picture_gen`, `shopping`, `plan_suggest`).
    pub ai: Vec<&'static str>,
    /// `shopping_lists`: the shopping lists are switched on.
    pub shopping_lists: bool,
    /// `meal_plan`: the meal plan is switched on.
    pub meal_plan: bool,
    /// `home_today`: Home shows the Today line of the meal plan (`[meal_plan] home_today`).
    pub home_today: bool,
    /// `meal_plan_feed`: the meal plan and its calendar feed are switched on.
    pub meal_plan_feed: bool,
    /// `mcp`: AI assistants may connect (`mcp.mode` is not off).
    pub mcp: bool,
    /// `picture_drafts`: drafts from pictures (a vision model is set up).
    pub picture_drafts: bool,
    /// `video`: drafts from video links (yt-dlp is set up).
    pub video: bool,
}

impl Switches {
    /// The switches of this server, as `GET /api/me` reports them to the web UI.
    pub fn of(s: &AppService) -> Self {
        let drafts = s.draft_features();
        Switches {
            ai: Feature::ALL.iter().filter(|f| s.cfg.feature(**f).is_available()).map(|f| f.key()).collect(),
            shopping_lists: s.shopping_enabled(),
            meal_plan: s.meal_plan_enabled(),
            home_today: s.cfg.meal_plan.home_today,
            meal_plan_feed: s.meal_plan_enabled() && s.cfg.meal_plan.feed_enabled,
            mcp: s.cfg.mcp.mode != McpMode::Off,
            picture_drafts: drafts["image"].as_bool().unwrap_or(false),
            video: drafts["video"].as_bool().unwrap_or(false),
        }
    }

    /// Does one `needs:` key hold? An unknown key never does, so a typo hides its section
    /// rather than describing a feature that may be off (a test checks every key is known).
    pub fn holds(&self, key: &str) -> bool {
        match key {
            "shopping_lists" => self.shopping_lists,
            "meal_plan" => self.meal_plan,
            "home_today" => self.home_today,
            "meal_plan_feed" => self.meal_plan_feed,
            "mcp" => self.mcp,
            "picture_drafts" => self.picture_drafts,
            "video" => self.video,
            k => self.ai.iter().any(|a| *a == k),
        }
    }
}

/// Every key a `needs:` line may name.
pub const KEYS: &[&str] = &["ask", "smart_scale", "drafts", "picture_gen", "shopping", "plan_suggest", "shopping_lists", "meal_plan", "home_today", "meal_plan_feed", "mcp", "picture_drafts", "video"];

/// One section of the guide: its text (heading included) and its `needs:` keys.
struct Section {
    text: String,
    needs: Vec<String>,
}

fn sections(src: &str) -> Vec<Section> {
    split_sections(&strip_comments_except_needs(src))
        .into_iter()
        .map(|chunk| {
            let mut needs = Vec::new();
            let mut lines: Vec<&str> = Vec::new();
            for line in chunk.lines() {
                match line.trim().strip_prefix("<!-- needs:").and_then(|r| r.strip_suffix("-->")) {
                    Some(keys) => needs.extend(keys.split(',').map(str::trim).filter(|k| !k.is_empty()).map(String::from)),
                    None => lines.push(line),
                }
            }
            Section { text: lines.join("\n").trim().to_string(), needs }
        })
        .collect()
}

/// Drop HTML comments, keeping `<!-- needs: … -->` lines.
fn strip_comments_except_needs(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut rest = src;
    while let Some(i) = rest.find("<!--") {
        out.push_str(&rest[..i]);
        let after = &rest[i..];
        let end = after.find("-->").map(|e| e + 3).unwrap_or(after.len());
        let comment = &after[..end];
        if comment.starts_with("<!-- needs:") {
            out.push_str(comment);
        }
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

/// The text from each `## ` heading to the next; text before the first heading is dropped.
fn split_sections(body: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in body.lines() {
        if line.starts_with("## ") {
            out.push(String::new());
        }
        if let Some(cur) = out.last_mut() {
            cur.push_str(line);
            cur.push('\n');
        }
    }
    out
}

/// The guide for these switches: the sections whose needs all hold, in order.
pub fn guide(sw: &Switches) -> String {
    sections(GUIDE)
        .into_iter()
        .filter(|s| s.needs.iter().all(|k| sw.holds(k)))
        .map(|s| s.text)
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Every `needs:` key the guide names (tests: each must be one of [`KEYS`]).
pub fn needs_keys() -> Vec<String> {
    sections(GUIDE).into_iter().flat_map(|s| s.needs).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_on() -> Switches {
        Switches {
            ai: vec!["ask", "smart_scale", "drafts", "picture_gen", "shopping", "plan_suggest"],
            shopping_lists: true,
            meal_plan: true,
            home_today: true,
            meal_plan_feed: true,
            mcp: true,
            picture_drafts: true,
            video: true,
        }
    }

    #[test]
    fn every_needs_key_is_known() {
        let keys = needs_keys();
        assert!(!keys.is_empty());
        for k in keys {
            assert!(KEYS.contains(&k.as_str()), "unknown needs key {k:?} in src/app_help.md");
        }
    }

    #[test]
    fn comments_never_reach_the_model() {
        let g = guide(&all_on());
        assert!(!g.contains("<!--") && !g.contains("-->"), "{g}");
        assert!(g.starts_with("## About Simmer"), "{g}");
    }

    #[test]
    fn sections_follow_the_switches() {
        let on = guide(&all_on());
        for h in ["## Shopping lists", "## Meal plan", "## Pictures made by AI", "## Adding from a video", "## AI assistants (MCP)", "## Variations", "## Smart scaling with AI"] {
            assert!(on.contains(h), "{h} missing with everything on");
        }
        let off = guide(&Switches::default());
        for h in ["## Shopping lists", "## Meal plan", "## Pictures made by AI", "## Adding from a video", "## AI assistants (MCP)", "## Variations", "## Smart scaling with AI", "## Home: Ask"] {
            assert!(!off.contains(h), "{h} present with everything off");
        }
        for h in ["## About Simmer", "## A recipe's page", "## Cook mode", "## Importing and the sample recipes"] {
            assert!(off.contains(h), "{h} missing with everything off");
        }
        // all keys of a section must hold: suggestions need the lists and the AI feature
        let lists_only = Switches { shopping_lists: true, ..Switches::default() };
        let g = guide(&lists_only);
        assert!(g.contains("## Shopping lists") && !g.contains("## Shopping list suggestions by AI"), "{g}");
        // the plan's own switch: its section, and its list section only with the lists on too
        let plan_only = Switches { meal_plan: true, ..Switches::default() };
        let g = guide(&plan_only);
        assert!(g.contains("## Meal plan") && !g.contains("## Shopping list from the meal plan") && !g.contains("## Shopping lists"), "{g}");
        assert!(guide(&all_on()).contains("## Shopping list from the meal plan"));
        // Ask's knowledge of the plan needs both; the Today line needs its own setting
        assert!(!g.contains("## Home: Ask and the meal plan") && !g.contains("## Home: today's meals"), "{g}");
        let g = guide(&Switches { meal_plan: true, home_today: true, ai: vec!["ask"], ..Switches::default() });
        assert!(g.contains("## Home: Ask and the meal plan") && g.contains("## Home: today's meals"), "{g}");
        // the calendar feed only with its own switch
        assert!(!g.contains("## The meal plan in a calendar app"), "{g}");
        assert!(guide(&Switches { meal_plan: true, meal_plan_feed: true, ..Switches::default() }).contains("## The meal plan in a calendar app"));
    }

    #[test]
    fn guide_stays_small() {
        // every general Ask question carries the whole guide
        let n = guide(&all_on()).chars().count();
        assert!(n < 24_000, "the guide is {n} characters");
    }
}
