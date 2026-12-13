//! Parse, export and re-parse every fixture .cook file (real recipes live in
//! tests/fixtures) and check the round trip is semantically identical.

use simmer::cooklang::{parse, write};

#[test]
fn fixtures_round_trip() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures");
    let mut n = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let p = entry.unwrap().path();
        if p.extension().and_then(|e| e.to_str()) != Some("cook") {
            continue;
        }
        let src = std::fs::read_to_string(&p).unwrap();
        let a = parse(&src);
        let out = write(&a);
        let b = parse(&out);
        assert!(a.equivalent(&b), "{} is not equivalent after export:\n{out}", p.display());
        assert_eq!(out, write(&b), "{} export is not stable", p.display());
        assert!(!a.steps().is_empty(), "{} has no steps", p.display());
        n += 1;
    }
    assert!(n >= 3, "expected at least 3 fixtures, found {n}");
}
