//! Adversarial probes of defects an early audit of the code found, for the cases the
//! `verify_*` tests in the other baseline_*.rs files do not cover. Each test asserts what the code does NOW. Comments say
//! `// FIXED:` when that is the correct behaviour, `// STILL PRESENT:` / `// PARTLY FIXED:`
//! with the exact gap when it is not, and `// RECORDED:` for intended or documented behaviour.
//! Needs TEST_DATABASE_URL and git; skips (passes without doing anything) when the variable is
//! unset.

mod baseline_support;

use axum::http::StatusCode;
use baseline_support::{Fixture, DB_LOCK};
use simmer::models::*;
use serde_json::{json, Value};

macro_rules! fixture {
    ($files:expr) => {{
        let guard = DB_LOCK.lock().await;
        match Fixture::new($files).await {
            Some(f) => (f, guard),
            None => {
                eprintln!("TEST_DATABASE_URL not set; skipping");
                return;
            }
        }
    }};
}

// ----- the id migration on the real fixtures plus awkward files --------------------------------------

/// Structured fields (metadata keys and values, explicit segments,
/// section names) must not be able to write front matter or `>>` lines the server did not
/// intend.
#[tokio::test]
async fn final_q12_5_structured_fields_cannot_inject_file_structure() {
    let (fx, _g) = fixture!(&[("soup.cook", "---\ntitle: Soup\n---\n\nBoil.\n")]);
    let svc = fx.svc.clone();
    let create = |body: Value| {
        let svc = svc.clone();
        async move { svc.create_recipe(serde_json::from_value::<RecipeInput>(body).unwrap()).await }
    };
    let meta_of = |p: &str| simmer::cooklang::parse(&fx.remote_file(p).unwrap()).metadata;

    // FIXED: metadata keys are validated (service::check_client_metadata, metadata_edit::validate_key) and values are
    // YAML-quoted, so neither can add a key.
    let e = create(json!({"title": "K1", "metadata": {"a\nid": "x"}, "steps": ["Step."]})).await.unwrap_err();
    assert_eq!(e.status(), StatusCode::BAD_REQUEST);
    assert!(e.to_string().contains("invalid metadata key"), "{e}");
    let r = create(json!({"title": "V1", "metadata": {"note": "a\n---\nid: evil\ntags: [x]"}, "steps": ["Step."]})).await.unwrap();
    let m = meta_of(r.path.as_deref().unwrap());
    assert_eq!(m["note"], "a\n---\nid: evil\ntags: [x]");
    assert!(!m.contains_key("tags") && m["id"] != "evil", "{m:?}");

    // An injected `id` is refused by the reserved-key check, whichever field carries it.
    for (what, body) in [
        ("text segment", json!({"title": "S1", "steps": [{"segments": [{"type": "text", "text": "x\n\n>> id: evil"}]}]})),
        ("ingredient name", json!({"title": "S2", "steps": [{"segments": [{"type": "ingredient", "name": "salt}\n\n>> id: evil\n\n@pepper{"}]}]})),
        ("section name", json!({"title": "S3", "steps": [{"text": "Step.", "section": "A\n>> id: evil"}]})),
    ] {
        let e = create(body).await.unwrap_err();
        assert_eq!(e.status(), StatusCode::BAD_REQUEST, "{what}");
        assert!(e.to_string().contains("is reserved"), "{what}: {e}");
    }

    // STILL PRESENT (low risk; needs an authenticated caller, who could send the same text as
    // `cook`): explicit segments and section names were written without escaping, so a text
    // segment, an ingredient name containing `}`, or a section name containing a newline
    // added `>>` metadata lines, bypassing validate_tag_name.
    // FIXED (service::check_literal_steps): explicit segments and section names must
    // read back unchanged from the written file; otherwise the create is refused with 400
    // and nothing is written. A step given as plain text is Cooklang source by contract, so
    // `>>` there is not a defect.
    let n = fx.commit_count();
    for (what, body) in [
        ("text segment", json!({"title": "S4", "steps": [{"segments": [{"type": "text", "text": "x\n\n>> tags: hacked\n>> source: evil"}]}]})),
        ("ingredient name", json!({"title": "S5", "steps": [{"segments": [{"type": "ingredient", "name": "salt}\n\n>> tags: hacked\n\n@pepper{"}]}]})),
        ("section name", json!({"title": "S6", "steps": [{"text": "Step.", "section": "A\n>> tags: hacked"}]})),
        ("text segment", json!({"title": "V2", "steps": [{"segments": [{"type": "text", "text": "x\n\n>> source: evil"}]}]})),
        ("ingredient name with a brace", json!({"title": "S7", "steps": [{"segments": [{"type": "ingredient", "name": "a}b"}]}]})),
    ] {
        let e = create(body).await.unwrap_err();
        assert_eq!(e.status(), StatusCode::BAD_REQUEST, "{what}");
        assert!(e.to_string().contains("step 1"), "{what}: {e}");
    }
    assert_eq!(fx.commit_count(), n, "nothing was written");
    // ordinary segments and section names still work, and read back exactly
    let r = create(json!({"title": "S9", "steps": [
        {"segments": [{"type": "text", "text": "Boil "}, {"type": "ingredient", "name": "sea salt", "quantity": "1", "unit": "tsp"}, {"type": "text", "text": " in "}, {"type": "cookware", "name": "pot"}, {"type": "text", "text": "."}], "section": "Base"},
        {"text": "Serve."}
    ]}))
    .await
    .unwrap();
    let parsed = simmer::cooklang::parse(&fx.remote_file(r.path.as_deref().unwrap()).unwrap());
    assert_eq!(parsed.sections[0].name.as_deref(), Some("Base"));
    assert_eq!(parsed.ingredients()[0].name, "sea salt");
    // a plain-text step is Cooklang source: `>>` there is metadata by contract
    let r = create(json!({"title": "V3", "steps": ["x\n\n>> source: by contract"]})).await.unwrap();
    assert_eq!(meta_of(r.path.as_deref().unwrap())["source"], "by contract");
}
