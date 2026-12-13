//! A ticked line against what its sources need now (section 4.4).

use serde::{Deserialize, Serialize};

use super::combine::{about_equal, express, FoodKnowledge, Group, LineAmount};
use super::units::{promote, Amount};

/// What a line said when it was ticked: its total, if it had one, and its amount text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bought {
    pub amount: Option<Amount>,
    /// The amount as shown when it was ticked ("4 cups", "2 + 1 cup", "" for none).
    pub text: String,
}

impl Bought {
    /// What a line shows now, kept at the moment it is ticked.
    pub fn of(line: &LineAmount) -> Bought {
        Bought { amount: line.total.as_ref().map(|g| g.amount.clone()), text: line.amount_text() }
    }
}

/// What to say about a ticked line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum TickedState {
    /// Nothing to say: what was bought is what is needed (or there are no amounts to compare).
    Unchanged,
    /// More is needed: a new unticked line holds `extra`.
    Extra { extra: Group, text: String },
    /// Less is needed: "bought 4 cups, now needed 3 cups".
    Less { bought: String, needed: String },
    /// No source needs the food any more.
    NotNeeded { bought: String },
    /// The two cannot be compared (another dimension, amounts kept apart, no amount then or
    /// now): both are shown.
    NotComparable { bought: String, needed: String },
}

impl TickedState {
    /// A sentence for the line, or `None` when there is nothing to say.
    pub fn message(&self) -> Option<String> {
        let or_some = |s: &str| if s.is_empty() { "some".to_string() } else { s.to_string() };
        match self {
            TickedState::Unchanged => None,
            TickedState::Extra { text, .. } => Some(format!("{text} more needed")),
            TickedState::Less { bought, needed } => Some(format!("bought {bought}, now needed {needed}")),
            TickedState::NotNeeded { bought } => Some(format!("bought {}, no longer needed", or_some(bought))),
            TickedState::NotComparable { bought, needed } => Some(format!("bought {}, now needed {}", or_some(bought), or_some(needed))),
        }
    }
}

/// Compare what a ticked line said with what its sources need now (`now`, from
/// [`super::combine`]). The bought amount is put in the unit of the current total with what may
/// be used without asking (the unit table, an accepted density, a confirmed conversion); the
/// extra is the difference at each end of a range, in the unit of the current total.
pub fn ticked_state(bought: &Bought, now: &LineAmount, know: &FoodKnowledge) -> TickedState {
    let needed = now.amount_text();
    if now.groups.is_empty() && !now.to_taste && now.plain_text.is_none() {
        return TickedState::NotNeeded { bought: bought.text.clone() };
    }
    let incomparable = || TickedState::NotComparable { bought: bought.text.clone(), needed: needed.clone() };
    let (b, total) = match (&bought.amount, &now.total) {
        (None, None) => {
            // no amounts then and now: still to taste or as typed
            return if bought.text == needed { TickedState::Unchanged } else { incomparable() };
        }
        (Some(b), Some(t)) => (b, t),
        _ => return incomparable(),
    };
    let Some((b, estimate)) = express(b, &total.amount.unit, know) else { return incomparable() };
    let t = &total.amount;
    let (dlo, dhi) = (t.min - b.min, t.max - b.max);
    let more = |d: f64, base: f64| d > 0.0 && !about_equal(base + d, base);
    if more(dhi, b.max) || more(dlo, b.min) {
        let (lo, hi) = (dlo.max(0.0), dhi.max(0.0));
        let (lo, hi) = (lo.min(hi), lo.max(hi));
        let lo = if about_equal(lo, 0.0) { hi } else { lo };
        let extra = Group { amount: promote(&Amount::range(lo, hi, &t.unit)), estimate: estimate || total.estimate };
        return TickedState::Extra { text: extra.text(), extra };
    }
    if about_equal(t.min, b.min) && about_equal(t.max, b.max) {
        return TickedState::Unchanged;
    }
    TickedState::Less { bought: bought.text.clone(), needed }
}
