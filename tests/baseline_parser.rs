//! Baseline characterisation: parser, identity, metadata editing and scaling arithmetic.
//! No database, git or network. Every assertion pins CURRENT behaviour; where that
//! behaviour is a defect the test says so in a `// DEFECT:` comment.
//!
//! A defect that is now fixed is marked `// FIXED:`
//! and its test asserts the corrected behaviour; one that is not carries `// STILL PRESENT:`.
//! Tests named `verify_*` are adversarial checks of those fixes.

use simmer::cooklang::parse;

// ----- taxonomy --------------------------------------------------------------------------------

#[test]
fn tag_and_category_keys() {
    // Tags: `tags`/`tag`; categories: `category`/`categories`/`course` (after lowercasing and
    // turning space, '-' and '.' into '_'), in YAML front matter or `>>` lines, as a
    // comma list, `[a, b]`, or a YAML block list.
    let src = "---\nTags: [a, b]\n---\n\n>> course: Dessert\n>> tag: c\n\nStep.\n";
    let d = parse(src).derive("x.cook");
    assert_eq!(d.tags, ["a", "b", "c"]);
    assert_eq!(d.categories, ["Dessert"]);
    let block = "---\ntags:\n  - x\n  - y\n---\n\nStep.\n";
    assert_eq!(parse(block).derive("x.cook").tags, ["x", "y"]);
}
