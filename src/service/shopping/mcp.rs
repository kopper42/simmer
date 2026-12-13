//! What the MCP tools of the shopping lists (`src/mcp/shopping.rs`) need beyond the methods the
//! web API uses: a list named by its NAME, and an item checked against the list a tool names.
//!
//! The web API takes a list's id or the word `default` in its paths. An assistant knows lists by
//! name ("put milk on the party list"), so the tools take an id, `default`, or a name:
//!
//! * left out or `default`: the default list (the service resolves it);
//! * an id (a uuid): passed on as it is; an unknown id is `not_found` from the service;
//! * anything else is a name, compared without regard to case and with runs of spaces read as
//!   one, against every list, archived ones too. One match: that list. None: `not_found`,
//!   naming the lists there are. Several: `bad_request`, naming the candidates with their ids.
//!   Nothing is guessed: a name that is only part of a list's name matches nothing.
//!
//! Both helpers only read; the writes stay in the methods the web API calls.

use uuid::Uuid;

use super::{parse_id, AppService};
use crate::db::shopping as q;
use crate::db;
use crate::error::{AppError, AppResult};

/// A name as it is compared: lower case, runs of whitespace as one space.
fn fold(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

impl AppService {
    /// The `{list}` to hand to the other shopping methods for a tool's `list` argument (see the
    /// module documentation): `default`, an id, or the id of the one list with that name.
    pub async fn shopping_list_ref(&self, list: Option<&str>) -> AppResult<String> {
        let wanted = list.map(str::trim).unwrap_or("");
        if wanted.is_empty() || wanted.eq_ignore_ascii_case("default") {
            return Ok("default".into());
        }
        if Uuid::parse_str(wanted).is_ok() {
            return Ok(wanted.to_string());
        }
        // a name: the lists must exist to be found, the first call makes the default one
        self.shopping_ready().await?;
        let mut c = db::acquire(&self.pool).await?;
        let lists = q::lists(&mut c, true).await?;
        let key = fold(wanted);
        let hits: Vec<&q::ListRow> = lists.iter().filter(|l| fold(&l.name) == key).collect();
        match hits.as_slice() {
            [one] => Ok(one.id.to_string()),
            [] => {
                let names: Vec<String> = lists.iter().map(|l| format!("{:?}", l.name)).collect();
                Err(AppError::NotFound(format!("no list named {wanted:?}; the lists are: {}", names.join(", "))))
            }
            many => {
                let named: Vec<String> = many.iter().map(|l| format!("{:?} ({}{})", l.name, l.id, if l.archived_at.is_some() { ", archived" } else { "" })).collect();
                Err(AppError::BadRequest(format!("{} lists are named {wanted:?}: {}; name the list by its id", many.len(), named.join(", "))))
            }
        }
    }

    /// For an item tool that names a list: the item must be a line of that list (removed lines
    /// count, so a removed line can be restored), else `not_found`. `list` is what
    /// [`Self::shopping_list_ref`] answered.
    pub async fn shopping_item_on_list(&self, list: &str, item: &str) -> AppResult<()> {
        self.shopping_ready().await?;
        let id = parse_id("item", item)?;
        let mut c = db::acquire(&self.pool).await?;
        let row = self.shopping_list_row(&mut c, list, false).await?;
        match q::item_get(&mut c, id, false).await? {
            Some(i) if i.list_id == row.id => Ok(()),
            Some(_) => Err(AppError::NotFound(format!("the item {item} is not on the list {:?}", row.name))),
            None => Err(AppError::NotFound(format!("no item {item:?}"))),
        }
    }
}
