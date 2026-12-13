//! Parser cost (the anonymous preview runs the parser on text anyone can send): the linter caps its output and keeps reporting
//! character positions. That the parser and linter are linear in the input is checked by
//! tests/review_security_parsers.rs.

use simmer::cooklang::{self, MAX_LINT_ISSUES};

#[test]
fn lint_cap_and_positions() {
    let doc = "~a ".repeat(500);
    let issues = cooklang::lint(&doc);
    assert_eq!(issues.len(), MAX_LINT_ISSUES + 1);
    assert_eq!((issues[0].line, issues[0].column), (1, 1));
    assert_eq!((issues[99].line, issues[99].column), (1, 1 + 99 * 3));
    assert_eq!((issues[100].line, issues[100].column), (1, 1 + 100 * 3));
    assert!(issues[100].message.contains("400 more issues"), "{:?}", issues[100]);
    // columns count characters, a BOM included, as before
    let issues = cooklang::lint("\u{feff}é ~a\n\nx ~b\n");
    assert_eq!(issues.iter().map(|i| (i.line, i.column)).collect::<Vec<_>>(), [(1, 4), (3, 3)]);
}
