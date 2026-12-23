//! Import reads standard zip archives only (docs/BACKUP.md): stored and deflate entries without
//! a password. An entry with another compression method (bzip2, LZMA, zstd, deflate64, ...) or
//! an encrypted one is refused, before anything of it is decoded, with a message that names the
//! method and says to save the archive again as a standard zip. Checked through every reader:
//! a zip of recipe files, a backup archive (its manifest and its entries), and the zip exports
//! of other apps (Paprika, Mealie, Nextcloud Cookbook, Tandoor with its nested archives).
//!
//! The zip crate is built without the other decoders, so it cannot write such entries: the
//! archives are written as stored entries and their method field (and the encryption flag)
//! patched in the local header and the central directory, which is all a reader looks at
//! before it decodes. `tests/fixtures/zip_methods/python-mixed-methods.zip` was made once with
//! Python's `zipfile` and holds real bzip2 and LZMA data beside a stored and a deflate entry.

mod common;

use std::io::Write;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::*;
use http_body_util::BodyExt;
use serde_json::Value;
use simmer::backup::{Source, StagedNote, Staged};
use simmer::error::AppError;
use simmer::service::AppService;
use tower::ServiceExt;

macro_rules! fixture {
    () => {{
        let guard = DB_LOCK.lock().await;
        match Fx::with(&[("soup.cook", "---\ntitle: Soup\n---\n\nBoil @water{1%l}.\n")], |_| {}).await {
            Some(f) => (f, guard),
            None => {
                eprintln!("TEST_DATABASE_URL not set; skipping");
                return;
            }
        }
    }};
}

const AGAIN: &str = "save the archive again as a standard zip";

fn cook(title: &str) -> Vec<u8> {
    format!("---\ntitle: {title}\n---\n\nBoil @water{{1%l}}.\n").into_bytes()
}

fn fx_file(path: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/{path}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn gz(b: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(b).unwrap();
    e.finish().unwrap()
}

/// What to do to an entry's header: `(method, encrypted)`; `None` leaves it a standard entry.
type Patch = Option<(u16, bool)>;

const STORED_DEFLATE: Patch = None;
const BZIP2: Patch = Some((12, false));
const ZSTD: Patch = Some((93, false));
const DEFLATE64: Patch = Some((9, false));
const AES: Patch = Some((99, true));
const ZIPCRYPTO: Patch = Some((8, true));
const UNKNOWN: Patch = Some((42, false));

fn u16_at(b: &[u8], at: usize) -> usize {
    u16::from_le_bytes([b[at], b[at + 1]]) as usize
}

fn u32_at(b: &[u8], at: usize) -> usize {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) as usize
}

/// A zip of `entries`: the standard ones deflated, the patched ones stored and then given
/// their method number (and the encryption flag) in both headers.
fn zip_with(entries: &[(&str, &[u8], Patch)]) -> Vec<u8> {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (n, b, p) in entries {
        let method = if p.is_some() { zip::CompressionMethod::Stored } else { zip::CompressionMethod::Deflated };
        w.start_file(*n, zip::write::SimpleFileOptions::default().compression_method(method)).unwrap();
        w.write_all(b).unwrap();
    }
    let mut bytes = w.finish().unwrap().into_inner();
    let patch_of = |name: &[u8]| entries.iter().find(|(n, _, _)| n.as_bytes() == name).and_then(|(_, _, p)| *p);
    // local headers, one after the other
    let mut at = 0;
    while bytes[at..].starts_with(b"PK\x03\x04") {
        let (n, x, size) = (u16_at(&bytes, at + 26), u16_at(&bytes, at + 28), u32_at(&bytes, at + 18));
        if let Some((method, encrypted)) = patch_of(&bytes[at + 30..at + 30 + n].to_vec()) {
            bytes[at + 8..at + 10].copy_from_slice(&method.to_le_bytes());
            if encrypted {
                bytes[at + 6] |= 1;
            }
        }
        at += 30 + n + x + size;
    }
    // the central directory, from the end record
    let end = (0..bytes.len() - 21).rev().find(|&i| bytes[i..].starts_with(b"PK\x05\x06")).unwrap();
    let mut at = u32_at(&bytes, end + 16);
    while bytes[at..].starts_with(b"PK\x01\x02") {
        let (n, x, c) = (u16_at(&bytes, at + 28), u16_at(&bytes, at + 30), u16_at(&bytes, at + 32));
        if let Some((method, encrypted)) = patch_of(&bytes[at + 46..at + 46 + n].to_vec()) {
            bytes[at + 10..at + 12].copy_from_slice(&method.to_le_bytes());
            if encrypted {
                bytes[at + 8] |= 1;
            }
        }
        at += 46 + n + x + c;
    }
    bytes
}

async fn upload(svc: &AppService, files: &[(&str, &[u8])]) -> Result<Staged, AppError> {
    let pending = svc.import_staging().begin().unwrap();
    let mut sources = vec![];
    for (i, (name, bytes)) in files.iter().enumerate() {
        let path = pending.raw_path(i);
        std::fs::write(&path, bytes).unwrap();
        sources.push(Source { name: name.to_string(), path });
    }
    svc.stage_import(pending, sources).await
}

fn note<'a>(staged: &'a Staged, name: &str) -> &'a StagedNote {
    staged.notes.iter().find(|n| n.name == name).unwrap_or_else(|| panic!("no note for {name} in {:#?}", staged.notes))
}

/// `name` was left out with the message that names `what`.
fn refused(staged: &Staged, name: &str, what: &str) {
    let n = note(staged, name);
    assert_eq!(n.result, "failed", "{n:?}");
    assert!(n.reason.contains(what) && n.reason.contains(AGAIN), "{n:?}");
}

fn staged_names(staged: &Staged) -> Vec<&str> {
    let mut v: Vec<&str> = staged.recipes.iter().map(|r| r.name.as_str()).collect();
    v.sort();
    v
}

// ----- a zip of recipe files --------------------------------------------------------------------

#[tokio::test]
async fn real_bzip2_and_lzma_entries_are_refused_and_stored_and_deflate_are_read() {
    let (fx, _g) = fixture!();
    let staged = upload(&fx.svc, &[("mixed.zip", &fx_file("zip_methods/python-mixed-methods.zip"))]).await.unwrap();
    assert_eq!(staged_names(&staged), ["deflated.cook", "stored.cook"], "{:?}", staged.notes);
    refused(&staged, "bzip2.cook", "bzip2.cook is compressed with bzip2");
    refused(&staged, "lzma.cook", "lzma.cook is compressed with LZMA");
}

#[tokio::test]
async fn every_other_method_and_encryption_is_refused_by_name() {
    let (fx, _g) = fixture!();
    let (ok, z, d, b, a, c, u) = (cook("Ok"), cook("Z"), cook("D"), cook("B"), cook("A"), cook("C"), cook("U"));
    let archive = zip_with(&[
        ("ok.cook", &ok, STORED_DEFLATE),
        ("zstd.cook", &z, ZSTD),
        ("d64.cook", &d, DEFLATE64),
        ("bz.cook", &b, BZIP2),
        ("aes.cook", &a, AES),
        ("crypt.cook", &c, ZIPCRYPTO),
        ("odd.cook", &u, UNKNOWN),
    ]);
    let staged = upload(&fx.svc, &[("recipes.zip", &archive)]).await.unwrap();
    assert_eq!(staged_names(&staged), ["ok.cook"], "{:?}", staged.notes);
    refused(&staged, "zstd.cook", "is compressed with zstd");
    refused(&staged, "d64.cook", "is compressed with deflate64");
    refused(&staged, "bz.cook", "is compressed with bzip2");
    refused(&staged, "aes.cook", "is AES-encrypted");
    refused(&staged, "crypt.cook", "is encrypted with a password");
    refused(&staged, "odd.cook", "uses compression method 42");
}

// ----- a backup archive -------------------------------------------------------------------------

/// The entries of a backup of the fixture's collection, in order.
async fn backup_entries(fx: &Fx) -> Vec<(String, Vec<u8>)> {
    let file = fx.tmp.path().join("backup.zip");
    fx.svc.export_backup_to_file(&file, false).await.unwrap();
    let mut z = zip::ZipArchive::new(std::fs::File::open(&file).unwrap()).unwrap();
    (0..z.len())
        .map(|i| {
            let mut e = z.by_index(i).unwrap();
            let mut b = vec![];
            std::io::Read::read_to_end(&mut e, &mut b).unwrap();
            (e.name().unwrap().to_string(), b)
        })
        .collect()
}

#[tokio::test]
async fn a_backup_entry_is_refused_and_a_manifest_refuses_the_archive_with_a_400() {
    let (fx, _g) = fixture!();
    let entries = backup_entries(&fx).await;
    let extra = cook("Extra");
    // one recipe entry in bzip2: that entry is left out, the backup is read
    let mut list: Vec<(&str, &[u8], Patch)> = entries.iter().map(|(n, b)| (n.as_str(), b.as_slice(), STORED_DEFLATE)).collect();
    list.push(("recipes/extra.cook", &extra, BZIP2));
    let staged = upload(&fx.svc, &[("backup.zip", &zip_with(&list))]).await.unwrap();
    assert_eq!(staged.kind, "backup");
    assert_eq!(staged_names(&staged), ["soup.cook"], "{:?}", staged.notes);
    refused(&staged, "recipes/extra.cook", "is compressed with bzip2");

    // the manifest in zstd: the whole archive is refused, as a 400
    let list: Vec<(&str, &[u8], Patch)> =
        entries.iter().map(|(n, b)| (n.as_str(), b.as_slice(), if n == "simmer-backup.json" { ZSTD } else { STORED_DEFLATE })).collect();
    let bad = zip_with(&list);
    match upload(&fx.svc, &[("backup.zip", &bad)]).await {
        Err(AppError::BadRequest(m)) => assert!(m.contains("simmer-backup.json is compressed with zstd") && m.contains(AGAIN), "{m}"),
        other => panic!("expected a bad request, got {other:?}"),
    }
    // and over HTTP
    let (svc, login) = session::offline(&fx.svc, "importer", true);
    let boundary = "simmer-zip-methods-boundary";
    let mut body = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"files\"; filename=\"backup.zip\"\r\nContent-Type: application/zip\r\n\r\n").into_bytes();
    body.extend_from_slice(&bad);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    let mut b = Request::builder().method("POST").uri("/api/backup/import").header("content-type", format!("multipart/form-data; boundary={boundary}"));
    for (k, v) in login.headers() {
        b = b.header(k, v);
    }
    let resp = simmer::routes::app(svc).oneshot(b.body(Body::from(body)).unwrap()).await.unwrap();
    let status = resp.status();
    let v: Value = serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap_or(Value::Null);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{v}");
    assert!(v.to_string().contains("compressed with zstd") && v.to_string().contains(AGAIN), "{v}");
}

// ----- other apps' exports ----------------------------------------------------------------------

#[tokio::test]
async fn paprika_mealie_and_nextcloud_exports_refuse_the_entry() {
    let (fx, _g) = fixture!();
    let (rice, bread) = (gz(&fx_file("import_formats/paprika/plain-rice.json")), gz(&fx_file("import_formats/paprika/banana-bread.json")));
    let paprika = zip_with(&[("Plain Rice.paprikarecipe", &rice, STORED_DEFLATE), ("Banana Bread.paprikarecipe", &bread, BZIP2)]);
    let staged = upload(&fx.svc, &[("export.paprikarecipes", &paprika)]).await.unwrap();
    assert_eq!(staged_names(&staged), ["plain-rice.cook"], "{:?}", staged.notes);
    refused(&staged, "Banana Bread.paprikarecipe", "is compressed with bzip2");

    let pancakes = fx_file("import_formats/mealie/recipes/pancakes/pancakes.json");
    let mealie = zip_with(&[("recipes/pancakes/pancakes.json", &pancakes, ZSTD)]);
    let staged = upload(&fx.svc, &[("mealie.zip", &mealie)]).await.unwrap();
    assert!(staged.recipes.is_empty(), "{:?}", staged.recipes);
    refused(&staged, "recipes/pancakes/pancakes.json", "is compressed with zstd");

    let lemon = fx_file("import_formats/nextcloud/Lemon Cake/recipe.json");
    let full = fx_file("import_formats/nextcloud/Lemon Cake/full.jpg");
    let nextcloud = zip_with(&[("Lemon Cake/recipe.json", &lemon, STORED_DEFLATE), ("Lemon Cake/full.jpg", &full, DEFLATE64)]);
    let staged = upload(&fx.svc, &[("nextcloud.zip", &nextcloud)]).await.unwrap();
    assert_eq!(staged.recipes.len(), 1, "the recipe is read without its picture: {:?}", staged.notes);
    refused(&staged, "Lemon Cake/full.jpg", "is compressed with deflate64");
}

#[tokio::test]
async fn tandoor_nested_archives_refuse_the_entry_inside() {
    let (fx, _g) = fixture!();
    let (json, jpg) = (fx_file("import_formats/tandoor/goulash/recipe.json"), fx_file("import_formats/tandoor/goulash/image.jpg"));
    // recipe.json in bzip2: that recipe's archive fails with the message
    let a = zip_with(&[("recipe.json", &json, BZIP2), ("image.jpg", &jpg, STORED_DEFLATE)]);
    // only the picture in zstd: the recipe is read, the picture left out with the message
    let b = zip_with(&[("recipe.json", &json, STORED_DEFLATE), ("image.jpg", &jpg, ZSTD)]);
    // the inner archive itself in an outer entry that is AES-encrypted
    let c = zip_with(&[("recipe.json", &json, STORED_DEFLATE)]);
    let outer = zip_with(&[("a.zip", &a, STORED_DEFLATE), ("b.zip", &b, STORED_DEFLATE), ("c.zip", &c, AES)]);
    let staged = upload(&fx.svc, &[("tandoor.zip", &outer)]).await.unwrap();
    assert_eq!(staged.recipes.len(), 1, "{:?}", staged.notes);
    refused(&staged, "a.zip", "a.zip: recipe.json is compressed with bzip2");
    refused(&staged, "c.zip", "c.zip is AES-encrypted");
    let r = &staged.recipes[0];
    let (_, text) = fx.svc.staged_recipe_text(&staged.id, r.index).unwrap();
    assert!(simmer::images::pictures_of_text(&text).main.is_none(), "{text}");
    let warned = r.converted.as_ref().map(|c| c.warnings.clone()).unwrap_or_default();
    let all = format!("{warned:?} {:?} {text}", staged.notes);
    assert!(all.contains("b.zip: image.jpg is compressed with zstd") && all.contains(AGAIN), "{all}");
}
