//! schema.org Recipe JSON: a Recipe object, an array of them, or an object whose `@graph`
//! holds them. Nextcloud Cookbook's `recipe.json` is this shape too (with `keywords` as a
//! comma separated text, `recipeYield` as a number, `url`, `tool` and `nutrition`), and its
//! picture is `full.jpg` beside it.

use serde_json::Value;

use super::{data_url_bytes, has_content, http_url, ConvertedRecipe, Format};
use crate::draft::jsonld::{is_recipe_type, recipe_from_node};

/// The Recipe nodes of a document: the top level, the elements of a top-level array (and
/// their `@graph`), and the `@graph` of the top level.
pub fn nodes(v: &Value) -> Vec<&Value> {
    let mut out = vec![];
    fn graph<'a>(x: &'a Value, out: &mut Vec<&'a Value>) {
        if is_recipe_type(x) {
            out.push(x);
            return;
        }
        if let Some(g) = x.get("@graph").and_then(Value::as_array) {
            out.extend(g.iter().filter(|n| is_recipe_type(n)));
        }
    }
    match v {
        Value::Array(a) => a.iter().for_each(|x| graph(x, &mut out)),
        Value::Object(_) => graph(v, &mut out),
        _ => {}
    }
    out
}

/// One Recipe node.
pub fn convert(n: &Value, format: Format, origin_name: &str) -> ConvertedRecipe {
    let mut c = ConvertedRecipe::new(format, origin_name);
    c.ld = recipe_from_node(n);
    c.source_url = http_url(n.get("url").and_then(Value::as_str)).or_else(|| http_url(n.get("mainEntityOfPage").and_then(|m| m.as_str().or_else(|| m.get("@id").and_then(Value::as_str)))));
    if format == Format::NextcloudCookbook {
        c.picture_files = vec!["full"];
    }
    c.picture = raw_image(n.get("image"), 0).and_then(data_url_bytes);
    c.picture_link = c.ld.image.clone().filter(|_| c.picture.is_none());
    let mut lost = vec![];
    if has_content(n.get("nutrition")) {
        lost.push("nutrition");
    }
    if has_content(n.get("tool")) {
        lost.push("tools");
    }
    if has_content(n.get("aggregateRating")) {
        lost.push("rating");
    }
    c.left_out(&lost);
    c
}

/// The first picture value as written (a `data:` URL is longer than a link may be in
/// [`recipe_from_node`]).
fn raw_image(v: Option<&Value>, depth: usize) -> Option<&str> {
    if depth > 3 {
        return None;
    }
    match v? {
        Value::String(s) => Some(s.as_str()),
        Value::Array(a) => a.iter().find_map(|x| raw_image(Some(x), depth + 1)),
        Value::Object(o) => raw_image(o.get("url").or_else(|| o.get("contentUrl")), depth + 1),
        _ => None,
    }
}
