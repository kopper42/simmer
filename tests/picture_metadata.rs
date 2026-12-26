//! Hidden data in pictures (docs/IMAGES.md, "Hidden data"): what the server removes from every
//! picture it stores (EXIF beyond the orientation, with GPS; XMP, IPTC, comments, text chunks,
//! data after the end), what it keeps (orientation, colour profile, the pixel data byte for
//! byte), damaged files, the upload paths (REST and MCP), and `strip-picture-metadata` for the
//! pictures already stored.
//!
//! The format tests need nothing; the others use throwaway bare repositories and
//! `TEST_DATABASE_URL` (skip when unset). No network.

use std::io::Cursor;
use std::process::Command;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine;
use http_body_util::BodyExt;
use image::{ImageDecoder, ImageEncoder};
use serde_json::{json, Value};
use simmer::picture_metadata::{strip, Malformed};
use tower::ServiceExt;

mod common;
use common::*;

// ----- fixtures --------------------------------------------------------------------------------

/// The latitude of the GPS fields, as stored (three RATIONALs, little-endian): unusual values,
/// so finding these bytes anywhere means the GPS data is still there.
const LATITUDE: [u8; 24] = [0x0D, 0xF0, 0xAD, 0x0B, 1, 0, 0, 0, 0xED, 0x0D, 0xEC, 0x0D, 1, 0, 0, 0, 0xCE, 0xFA, 0xED, 0x0F, 100, 0, 0, 0];
const MAKE: &[u8] = b"TestCam\0";
const EMBEDDED_THUMB: &[u8] = b"THUMBDATA";
const XMP: &[u8] = br#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description xmlns:exif="http://ns.adobe.com/exif/1.0/" exif:GPSLatitude="52,31.4N" exif:GPSLongitude="13,24.1E" CreatorTool="SecretTool"/></rdf:RDF></x:xmpmeta>"#;
/// Stands for a colour profile: decoders hand it back as it is.
const ICC: &[u8] = b"\0\0\0\x30test colour profile, kept as it is....";

/// An EXIF block (TIFF, little-endian): IFD0 with the camera make, the orientation and a
/// pointer to GPS fields (latitude reference and latitude), and IFD1 with an embedded preview.
fn exif(orientation: u16) -> Vec<u8> {
    let mut t = vec![];
    let u16le = |t: &mut Vec<u8>, v: u16| t.extend_from_slice(&v.to_le_bytes());
    let u32le = |t: &mut Vec<u8>, v: u32| t.extend_from_slice(&v.to_le_bytes());
    let entry = |t: &mut Vec<u8>, tag: u16, kind: u16, n: u32, v: [u8; 4]| {
        t.extend_from_slice(&tag.to_le_bytes());
        t.extend_from_slice(&kind.to_le_bytes());
        t.extend_from_slice(&n.to_le_bytes());
        t.extend_from_slice(&v);
    };
    t.extend_from_slice(b"II*\0");
    u32le(&mut t, 8);
    // IFD0 at 8: three entries, ends at 50; make at 50; GPS IFD at 58; latitude at 88; IFD1 at 112; preview at 142
    u16le(&mut t, 3);
    entry(&mut t, 0x010F, 2, MAKE.len() as u32, 50u32.to_le_bytes());
    let o = orientation.to_le_bytes();
    entry(&mut t, 0x0112, 3, 1, [o[0], o[1], 0, 0]);
    entry(&mut t, 0x8825, 4, 1, 58u32.to_le_bytes());
    u32le(&mut t, 112);
    t.extend_from_slice(MAKE);
    assert_eq!(t.len(), 58);
    u16le(&mut t, 2);
    entry(&mut t, 0x0001, 2, 2, *b"N\0\0\0");
    entry(&mut t, 0x0002, 5, 3, 88u32.to_le_bytes());
    u32le(&mut t, 0);
    t.extend_from_slice(&LATITUDE);
    assert_eq!(t.len(), 112);
    u16le(&mut t, 2);
    entry(&mut t, 0x0201, 4, 1, 142u32.to_le_bytes());
    entry(&mut t, 0x0202, 4, 1, (EMBEDDED_THUMB.len() as u32).to_le_bytes());
    u32le(&mut t, 0);
    t.extend_from_slice(EMBEDDED_THUMB);
    t
}

fn pixels(w: u32, h: u32, shade: u8) -> image::RgbImage {
    image::RgbImage::from_fn(w, h, |x, y| image::Rgb([(x * 255 / w) as u8, (y * 255 / h) as u8, shade.wrapping_add((x ^ y) as u8)]))
}

fn jpeg_segment(marker: u8, payload: &[u8]) -> Vec<u8> {
    let mut s = vec![0xFF, marker];
    s.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
    s.extend_from_slice(payload);
    s
}

/// A JPEG with a colour profile (from the encoder), then EXIF with GPS and orientation 6, XMP,
/// extended XMP, an MPF block, IPTC, a comment, and a second picture with its own EXIF after
/// the end of the image.
fn jpeg_with_everything(shade: u8) -> (Vec<u8>, Vec<u8>) {
    let mut clean = vec![];
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut clean, 90);
    enc.set_icc_profile(ICC.to_vec()).unwrap();
    let img = pixels(40, 24, shade);
    enc.write_image(img.as_raw(), 40, 24, image::ExtendedColorType::Rgb8).unwrap();
    let mut f = clean[..2].to_vec();
    f.extend(jpeg_segment(0xE1, &[b"Exif\0\0".as_slice(), &exif(6)].concat()));
    f.extend(jpeg_segment(0xE1, &[b"http://ns.adobe.com/xap/1.0/\0".as_slice(), XMP].concat()));
    f.extend(jpeg_segment(0xE1, &[b"http://ns.adobe.com/xmp/extension/\0".as_slice(), &[0u8; 40], XMP].concat()));
    f.extend(jpeg_segment(0xE2, b"MPF\0II*\0\x08\0\0\0\0\0"));
    f.extend(jpeg_segment(0xED, b"Photoshop 3.0\08BIM\x04\x04\0\0\0\0\0\x10SecretIPTCcaption"));
    f.extend(jpeg_segment(0xFE, b"SecretComment"));
    f.extend_from_slice(&clean[2..]);
    // a second picture (as a multi-picture file has) with its own EXIF
    f.extend_from_slice(&[0xFF, 0xD8]);
    f.extend(jpeg_segment(0xE1, &[b"Exif\0\0".as_slice(), &exif(1)].concat()));
    f.extend_from_slice(&[0xFF, 0xD9]);
    (f, clean)
}

fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut c = (data.len() as u32).to_be_bytes().to_vec();
    c.extend_from_slice(kind);
    c.extend_from_slice(data);
    c.extend_from_slice(&crc32(kind, data).to_be_bytes());
    c
}

fn crc32(kind: &[u8], data: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &b in kind.iter().chain(data) {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    c ^ 0xFFFF_FFFF
}

/// A PNG with a colour profile (`iCCP`, from the encoder), then `eXIf` with GPS and
/// orientation 6, XMP in `iTXt`, a `tEXt` comment, `tIME`, and bytes after `IEND`.
fn png_with_everything(shade: u8) -> (Vec<u8>, Vec<u8>) {
    let mut clean = vec![];
    let mut enc = image::codecs::png::PngEncoder::new(&mut clean);
    enc.set_icc_profile(ICC.to_vec()).unwrap();
    let img = pixels(30, 20, shade);
    enc.write_image(img.as_raw(), 30, 20, image::ExtendedColorType::Rgb8).unwrap();
    let ihdr_end = 8 + 25;
    let mut f = clean[..ihdr_end].to_vec();
    f.extend(png_chunk(b"eXIf", &exif(6)));
    f.extend(png_chunk(b"iTXt", &[b"XML:com.adobe.xmp\0\0\0\0\0".as_slice(), XMP].concat()));
    f.extend(png_chunk(b"tEXt", b"Comment\0SecretComment"));
    f.extend(png_chunk(b"tIME", &[0x07, 0xEA, 12, 23, 10, 0, 0]));
    f.extend_from_slice(&clean[ihdr_end..]);
    f.extend_from_slice(b"SecretTrailer");
    (f, clean)
}

fn webp_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut c = kind.to_vec();
    c.extend_from_slice(&(data.len() as u32).to_le_bytes());
    c.extend_from_slice(data);
    if data.len() % 2 == 1 {
        c.push(0);
    }
    c
}

fn riff(chunks: &[Vec<u8>]) -> Vec<u8> {
    let body: Vec<u8> = chunks.concat();
    let mut f = b"RIFF".to_vec();
    f.extend_from_slice(&((body.len() + 4) as u32).to_le_bytes());
    f.extend_from_slice(b"WEBP");
    f.extend(body);
    f
}

fn vp8x(flags: u8, w: u32, h: u32) -> Vec<u8> {
    let mut d = vec![flags, 0, 0, 0];
    d.extend_from_slice(&(w - 1).to_le_bytes()[..3]);
    d.extend_from_slice(&(h - 1).to_le_bytes()[..3]);
    webp_chunk(b"VP8X", &d)
}

/// The VP8L chunk of a lossless WebP the encoder wrote.
fn vp8l(w: u32, h: u32, shade: u8) -> Vec<u8> {
    let mut simple = vec![];
    let img = pixels(w, h, shade);
    image::codecs::webp::WebPEncoder::new_lossless(&mut simple).write_image(img.as_raw(), w, h, image::ExtendedColorType::Rgb8).unwrap();
    assert_eq!(&simple[12..16], b"VP8L");
    simple[12..].to_vec()
}

/// An extended WebP: VP8X (colour profile, EXIF, XMP), ICCP, the picture, EXIF with GPS and
/// orientation 6, XMP, an unknown chunk, and bytes after the RIFF data.
fn webp_with_everything(shade: u8) -> (Vec<u8>, Vec<u8>) {
    let (w, h) = (26, 18);
    let pic = vp8l(w, h, shade);
    let mut f = riff(&[vp8x(0x20 | 0x08 | 0x04, w, h), webp_chunk(b"ICCP", ICC), pic.clone(), webp_chunk(b"EXIF", &exif(6)), webp_chunk(b"XMP ", XMP), webp_chunk(b"SECR", b"SecretChunk")]);
    f.extend_from_slice(b"SecretTrailer");
    let clean = riff(&[vp8x(0x20, w, h), webp_chunk(b"ICCP", ICC), pic]);
    (f, clean)
}

// ----- what stays and what goes -------------------------------------------------------------------

fn decoder(b: &[u8]) -> Box<dyn ImageDecoder + '_> {
    Box::new(image::ImageReader::new(Cursor::new(b)).with_guessed_format().unwrap().into_decoder().unwrap())
}

fn has(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// The secrets of the fixtures are gone; the colour profile, the orientation and the pixels stay.
fn assert_cleaned(name: &str, before: &[u8], after: &[u8]) {
    for secret in [&LATITUDE[..], MAKE, EMBEDDED_THUMB, b"SecretTool", b"GPSLatitude"] {
        assert!(has(before, secret), "{name}: the fixture lacks {:?}", String::from_utf8_lossy(secret));
    }
    for secret in [&LATITUDE[..], MAKE, EMBEDDED_THUMB, b"SecretTool", b"GPSLatitude", b"SecretComment", b"SecretIPTC", b"SecretTrailer", b"SecretChunk", b"http://ns.adobe.com", b"MPF\0"] {
        assert!(!has(after, secret), "{name}: still has {:?}", String::from_utf8_lossy(secret));
    }
    let mut d = decoder(after);
    assert_eq!(d.icc_profile().unwrap().as_deref(), Some(ICC), "{name}: the colour profile is kept");
    assert_eq!(d.orientation().unwrap(), image::metadata::Orientation::Rotate90, "{name}: the orientation is kept");
    let a = image::load_from_memory(before).unwrap().to_rgba8();
    let b = image::load_from_memory(after).unwrap().to_rgba8();
    assert_eq!((a.dimensions(), a.as_raw() == b.as_raw()), (b.dimensions(), true), "{name}: the pixels are the same");
    assert_eq!(simmer::images::dimensions(after), simmer::images::dimensions(before), "{name}");
}

#[test]
fn every_format_loses_its_hidden_data_and_keeps_profile_orientation_and_pixels() {
    for (name, (with, _)) in [("jpeg", jpeg_with_everything(1)), ("png", png_with_everything(2)), ("webp", webp_with_everything(3))] {
        let s = strip(&with).unwrap();
        assert!(s.location, "{name}: the GPS data is found");
        let after = s.bytes.expect("something is removed");
        assert!(after.len() < with.len(), "{name}");
        assert_cleaned(name, &with, &after);
        // a second pass has nothing more to remove
        let again = strip(&after).unwrap();
        assert_eq!((again.bytes, again.location), (None, false), "{name}: stripping twice changes nothing");
    }
}

#[test]
fn the_kept_exif_holds_only_the_orientation() {
    let (with, _) = jpeg_with_everything(4);
    let after = strip(&with).unwrap().bytes.unwrap();
    let exif = after.windows(6).position(|w| w == b"Exif\0\0").unwrap();
    let seg_len = u16::from_be_bytes([after[exif - 2], after[exif - 1]]) as usize;
    assert_eq!(seg_len, 2 + 6 + 26, "header, entry count, one entry, next-IFD offset");
    assert_eq!(after.windows(6).filter(|w| w == b"Exif\0\0").count(), 1, "the second picture's EXIF is gone");
    // the WebP flags say what is there: profile and EXIF, no XMP
    let (with, _) = webp_with_everything(5);
    let after = strip(&with).unwrap().bytes.unwrap();
    assert_eq!(after[20], 0x20 | 0x08);
    assert_eq!(u32::from_le_bytes(after[4..8].try_into().unwrap()) as usize + 8, after.len(), "RIFF size");
}

#[test]
fn without_an_orientation_no_exif_is_kept() {
    // orientation outside 1..8 is no orientation
    let mut t = exif(6);
    assert_eq!(t[30], 6);
    t[30] = 9; // the orientation's value: entry 2 starts at 8 + 2 + 12, its value 8 bytes in
    let (with, clean) = jpeg_with_everything(6);
    let with = {
        let mut f = clean[..2].to_vec();
        f.extend(jpeg_segment(0xE1, &[b"Exif\0\0".as_slice(), &t].concat()));
        f.extend_from_slice(&clean[2..]);
        let _ = with;
        f
    };
    let after = strip(&with).unwrap().bytes.unwrap();
    assert!(!has(&after, b"Exif"));
    assert_eq!(after, clean, "what is left is what the encoder wrote");
}

#[test]
fn clean_files_come_back_byte_identical() {
    let fixture = |n: &str| std::fs::read(format!("{}/tests/fixtures/images/{n}", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let mut files: Vec<(String, Vec<u8>)> =
        ["a.jpg", "a-thumb.jpg", "e-progressive.jpg", "b.png", "c.webp", "d-lossless.webp", "f-alpha.webp"].iter().map(|n| (n.to_string(), fixture(n))).collect();
    files.push(("encoder jpeg".into(), jpeg_with_everything(7).1));
    files.push(("encoder png".into(), png_with_everything(8).1));
    files.push(("extended webp".into(), webp_with_everything(9).1));
    for (name, b) in files {
        assert_eq!(strip(&b), Ok(simmer::picture_metadata::Stripped { bytes: None, location: false }), "{name}");
    }
    // a JPEG whose EXIF already holds only the orientation is clean too
    let (with, _) = jpeg_with_everything(10);
    let once = strip(&with).unwrap().bytes.unwrap();
    assert!(!strip(&once).unwrap().changed());
}

#[test]
fn damaged_files_fail_safely_without_large_allocations() {
    let refused = |b: &[u8]| matches!(strip(b), Err(Malformed(_)));
    let cleaned_to = |b: &[u8]| strip(b).unwrap().bytes;
    // JPEG: a zero-length segment, one shorter than its header, data where a marker must be, a
    // reserved marker
    assert!(refused(&[0xFF, 0xD8, 0xFF, 0xE1, 0x00, 0x00, 0xFF, 0xD9]));
    assert!(refused(&[0xFF, 0xD8, 0xFF, 0xE1, 0x00, 0x01, 0xFF, 0xD9]));
    assert!(refused(&[0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x02, 0x12, 0x34]));
    assert!(refused(&[0xFF, 0xD8, 0xFF, 0x05, 0x00, 0x04, 0x12, 0x34]));
    // a metadata segment that runs past the end (a huge declared size) goes; so does a cut marker
    assert_eq!(cleaned_to(&[0xFF, 0xD8, 0xFF, 0xE1, 0xFF, 0xFF, b'E', b'x']).as_deref(), Some(&[0xFF, 0xD8][..]));
    assert_eq!(cleaned_to(&[0xFF, 0xD8, 0xFF, 0xD9, 0xFF]).as_deref(), Some(&[0xFF, 0xD8, 0xFF, 0xD9][..]));
    assert_eq!(cleaned_to(&[0xFF, 0xD8, 0xFF]).as_deref(), Some(&[0xFF, 0xD8][..]));
    // a table cut short stays, unless what follows looks like metadata
    assert_eq!(cleaned_to(&[0xFF, 0xD8, 0xFF, 0xDB, 0x00, 0x43, 0, 1, 2, 3]), None);
    assert!(refused(&[[0xFF, 0xD8, 0xFF, 0xDB, 0x40, 0x00, 0, 1].as_slice(), b"Exif\0\0", &exif(6)].concat()));
    // an empty APP1 is fine (and goes)
    assert_eq!(cleaned_to(&[0xFF, 0xD8, 0xFF, 0xE1, 0x00, 0x02, 0xFF, 0xD9]).as_deref(), Some(&[0xFF, 0xD8, 0xFF, 0xD9][..]));
    // PNG: an impossible length, an unknown critical chunk, a chunk name that is no name
    let sig = b"\x89PNG\r\n\x1a\n";
    assert!(refused(&[sig.as_slice(), &[0xFF, 0xFF, 0xFF, 0xFF], b"IDAT"].concat()));
    assert!(refused(&[sig.as_slice(), &png_chunk(b"QQQQ", b"secret")].concat()));
    assert!(refused(&[sig.as_slice(), &[0, 0, 0, 0], b"\0\0\0\0", &[0; 4]].concat()));
    // a text chunk with a huge declared size goes; picture data cut short stays, unless what
    // follows looks like metadata
    assert_eq!(cleaned_to(&[sig.as_slice(), &[0x7F, 0xFF, 0xFF, 0xF0], b"tEXt", b"GPSLatitude=52"].concat()).as_deref(), Some(&sig[..]));
    assert_eq!(cleaned_to(&[sig.as_slice(), &[0, 0, 0, 100], b"IDAT", &[0; 20]].concat()), None);
    assert!(refused(&[sig.as_slice(), &[0, 0, 1, 0], b"IDAT", &[0; 20], &png_chunk(b"tEXt", b"Comment\0x")].concat()));
    // WebP: an impossible RIFF size, a short extended header
    assert!(refused(&[b"RIFF".as_slice(), &[2, 0, 0, 0], b"WEBP", b"VP8L"].concat()));
    assert!(refused(&riff(&[webp_chunk(b"VP8X", &[0; 4])])));
    // a huge RIFF size or chunk size: the file is read as far as it goes
    assert!(strip(&[b"RIFF".as_slice(), &[0xF0, 0xFF, 0xFF, 0xFF], b"WEBP", b"VP8L"].concat()).is_ok());
    let mut bad = riff(&[webp_chunk(b"VP8L", &[0x2F; 10])]);
    bad[16..20].copy_from_slice(&0xFFFF_FFF0u32.to_le_bytes());
    assert_eq!(cleaned_to(&bad), None);
    let mut bad = riff(&[webp_chunk(b"VP8L", &[0x2F; 10]), webp_chunk(b"XMP ", XMP)]);
    bad[16..20].copy_from_slice(&0xFFFF_FFF0u32.to_le_bytes());
    assert!(refused(&bad));
    // EXIF whose IFD declares 65535 entries: the block is left out whole, nothing is read past its end
    let mut t = b"II*\0\x08\0\0\0".to_vec();
    t.extend_from_slice(&[0xFF, 0xFF]);
    let mut f = vec![0xFF, 0xD8];
    f.extend(jpeg_segment(0xE1, &[b"Exif\0\0".as_slice(), &t].concat()));
    f.extend_from_slice(&[0xFF, 0xD9]);
    assert_eq!(strip(&f).unwrap().bytes.as_deref(), Some(&[0xFF, 0xD8, 0xFF, 0xD9][..]));

    // every truncation and many single-byte changes of each fixture: no panic, and the output
    // is never larger than the input by more than a few bytes. A truncated file is refused or
    // comes back without the GPS data. (A changed byte can turn the EXIF segment into one the
    // decoder needs, a table say: its bytes are then picture data to the decoder, and stay.)
    let mut seed = 0x2545_F491u32;
    for (name, (with, _)) in [("jpeg", jpeg_with_everything(11)), ("png", png_with_everything(12)), ("webp", webp_with_everything(13))] {
        let check = |b: &[u8]| {
            let s = strip(b);
            if let Ok(s) = &s {
                assert!(s.bytes.as_ref().is_none_or(|o| o.len() <= b.len() + 8), "{name}: output larger than input");
            }
            s
        };
        for n in 0..with.len() {
            let cut = &with[..n];
            if let Ok(s) = check(cut) {
                assert!(!has(s.bytes.as_deref().unwrap_or(cut), &LATITUDE), "{name}: a truncated file ({n} bytes) kept the GPS data");
            }
        }
        for _ in 0..3000 {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let mut m = with.clone();
            let at = seed as usize % m.len();
            m[at] = (seed >> 8) as u8;
            let _ = check(&m);
        }
    }
}

#[test]
fn check_upload_refuses_a_file_it_cannot_clean_with_a_fixed_message() {
    // a JPEG with a readable frame header followed by a marker no JPEG uses
    let mut b = vec![0xFF, 0xD8];
    b.extend(jpeg_segment(0xC0, &[8, 0, 10, 0, 20, 1, 1, 0x11, 0]));
    b.extend_from_slice(&[0xFF, 0x05, 0x00, 0x08, b'E', b'x', b'i', b'f']);
    assert_eq!(simmer::images::dimensions(&b), Some((20, 10)));
    let e = simmer::images::check_raw("image/jpeg", b, 10_000, "picture").unwrap_err();
    let msg = e.to_string();
    assert!(msg.contains("hidden data") && msg.contains("cannot be read"), "{msg}");
    // a picture with hidden data passes, cleaned
    let (with, _) = png_with_everything(14);
    let c = simmer::images::check_raw("image/png", with.clone(), with.len(), "picture").unwrap();
    assert!(!has(&c.bytes, &LATITUDE) && c.bytes.len() < with.len());
}

// ----- upload paths -------------------------------------------------------------------------------

fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

fn sha256(b: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(b))
}

fn path_of(bytes: &[u8], ext: &str) -> String {
    let h = sha256(bytes);
    format!("images/{}/{h}.{ext}", &h[..2])
}

fn thumb_path(full: &str) -> String {
    let (stem, ext) = full.rsplit_once('.').unwrap();
    format!("{stem}.thumb.{ext}")
}

impl Fx {
    async fn fetch(&self, uri: &str) -> (StatusCode, Vec<u8>) {
        let app = simmer::routes::api_router(self.svc.clone());
        let resp = app.oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap()).await.unwrap();
        let st = resp.status();
        (st, resp.into_body().collect().await.unwrap().to_bytes().to_vec())
    }

    fn remote_bytes(&self, path: &str) -> Option<Vec<u8>> {
        let out = Command::new("git").arg("-C").arg(&self.bare).args(["cat-file", "blob", &format!("main:{path}")]).output().unwrap();
        out.status.success().then_some(out.stdout)
    }

    fn pending_bytes(&self) -> Vec<Vec<u8>> {
        std::fs::read_dir(self.cfg.pending_dir()).map(|rd| rd.filter_map(|e| e.ok()).map(|e| std::fs::read(e.path()).unwrap()).collect()).unwrap_or_default()
    }
}

#[tokio::test]
async fn the_rest_upload_stores_and_serves_the_picture_without_gps() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = Fx::new(&[]).await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let (with, _) = jpeg_with_everything(20);
    let (thumb_with, _) = png_with_everything(21);
    let cleaned = strip(&with).unwrap().bytes.unwrap();
    let app = simmer::routes::api_router(fx.svc.clone());
    let body = json!({"media_type": "image/jpeg", "data": b64(&with), "thumb": {"media_type": "image/png", "data": b64(&thumb_with)}});
    let req = Request::builder().method("POST").uri("/api/images").header("content-type", "application/json").body(Body::from(body.to_string())).unwrap();
    let resp = app.oneshot(req).await.unwrap();
    let st = resp.status();
    let v: Value = serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(st, StatusCode::CREATED, "{v}");
    // named by the cleaned content; the size is the cleaned file's
    assert_eq!(v["path"], json!(path_of(&cleaned, "jpg")));
    assert_eq!(v["bytes"], json!(cleaned.len()));
    let (st, served) = fx.fetch(&format!("/{}", v["path"].as_str().unwrap())).await;
    assert_eq!((st, served == cleaned), (StatusCode::OK, true));
    let (st, served_thumb) = fx.fetch(&format!("/{}", v["thumb"].as_str().unwrap())).await;
    assert_eq!(st, StatusCode::OK);
    for b in [served, served_thumb].iter().chain(fx.pending_bytes().iter()) {
        assert!(!has(b, &LATITUDE) && !has(b, b"GPSLatitude"), "a stored or served file has GPS data");
    }
}

#[tokio::test]
async fn the_mcp_upload_stores_the_picture_without_gps() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = Fx::new(&[]).await else { return };
    let (with, _) = webp_with_everything(22);
    let cleaned = strip(&with).unwrap().bytes.unwrap();
    let app = simmer::routes::app(fx.svc.clone());
    let (is_error, v) = common::mcp(&app, "images_upload", json!({"media_type": "image/webp", "data": b64(&with)})).await;
    assert!(!is_error, "{v}");
    assert_eq!(v["path"], json!(path_of(&cleaned, "webp")), "{v}");
    let stored = fx.pending_bytes();
    assert!(!stored.is_empty());
    for b in &stored {
        assert!(!has(b, &LATITUDE) && !has(b, b"GPSLatitude"), "a pending file has GPS data");
    }
}

// ----- strip-picture-metadata ----------------------------------------------------------------------

#[tokio::test]
async fn strip_picture_metadata_cleans_stored_pictures_and_their_references() {
    let _g = DB_LOCK.lock().await;
    let (jpg, _) = jpeg_with_everything(30);
    let (png, _) = png_with_everything(31);
    let (webp, _) = webp_with_everything(32);
    let clean = std::fs::read(format!("{}/tests/fixtures/images/b.png", env!("CARGO_MANIFEST_DIR"))).unwrap();
    // a picture with hidden data but no location: a comment only
    let plain = {
        let mut f = clean[..33].to_vec();
        f.extend(png_chunk(b"tEXt", b"Comment\0just a note"));
        f.extend_from_slice(&clean[33..]);
        f
    };
    // a file damaged after its header: left as it is
    let damaged = {
        // a marker no JPEG uses right after the start
        let mut d = jpg[..2].to_vec();
        d.extend_from_slice(&[0xFF, 0x05, 0x00, 0x04, 0, 0]);
        d.extend_from_slice(&jpg[2..]);
        d
    };
    let (pj, pp, pw, pc, pl, pd) = (path_of(&jpg, "jpg"), path_of(&png, "png"), path_of(&webp, "webp"), path_of(&clean, "png"), path_of(&plain, "png"), path_of(&damaged, "jpg"));
    // the JPEG's thumbnail carries GPS too; the clean picture's thumbnail carries a comment
    let (jpg_thumb, _) = jpeg_with_everything(33);
    let clean_thumb = {
        let t = std::fs::read(format!("{}/tests/fixtures/images/a-thumb.jpg", env!("CARGO_MANIFEST_DIR"))).unwrap();
        let mut f = t[..2].to_vec();
        f.extend(jpeg_segment(0xFE, b"SecretComment"));
        f.extend_from_slice(&t[2..]);
        f
    };
    let pjt = format!("{}.thumb.jpg", pj.rsplit_once('.').unwrap().0);
    let pct = format!("{}.thumb.jpg", pc.rsplit_once('.').unwrap().0);
    let step = format!("---\ntitle: Two\nimage: {pp}\n---\n\nBoil @water{{1%l}}. [- image: {pw} -]\n\nServe. [- image: {pj} -]\n");
    let files: Vec<(String, Vec<u8>)> = vec![
        ("one.cook".into(), format!("---\ntitle: One\nimage: {pj}\nimages:\n  - {pc}\n  - {pl}\n---\n\nBoil @water{{1%l}}.\n").into_bytes()),
        ("two.cook".into(), step.into_bytes()),
        ("damaged.cook".into(), format!("---\ntitle: Damaged\nimage: {pd}\n---\n\nBoil.\n").into_bytes()),
        (pj.clone(), jpg.clone()),
        (pjt.clone(), jpg_thumb.clone()),
        (pp.clone(), png.clone()),
        (pw.clone(), webp.clone()),
        (pc.clone(), clean.clone()),
        (pct.clone(), clean_thumb.clone()),
        (pl.clone(), plain.clone()),
        (pd.clone(), damaged.clone()),
    ];
    let refs: Vec<(&str, &[u8])> = files.iter().map(|(p, b)| (p.as_str(), b.as_slice())).collect();
    let Some(fx) = Fx::with(&refs, |_| {}).await else { return };
    let before = fx.commit_count();

    // the dry run counts and lists, and changes nothing
    let dry = fx.svc.strip_picture_metadata(true).await.unwrap();
    assert!(dry.dry_run && dry.commit.is_none());
    assert_eq!((dry.pictures, dry.with_hidden_data, dry.with_location), (6, 5, 3), "{dry:?}");
    assert_eq!(dry.skipped.iter().map(|s| (s.path.as_str(), s.reason)).collect::<Vec<_>>(), vec![(pd.as_str(), "damaged")]);
    let cleaned_j = strip(&jpg).unwrap().bytes.unwrap();
    let cleaned_p = strip(&png).unwrap().bytes.unwrap();
    let cleaned_w = strip(&webp).unwrap().bytes.unwrap();
    let cleaned_l = strip(&plain).unwrap().bytes.unwrap();
    let (nj, np, nw, nl) = (path_of(&cleaned_j, "jpg"), path_of(&cleaned_p, "png"), path_of(&cleaned_w, "webp"), path_of(&cleaned_l, "png"));
    // the PNG with only a comment is, cleaned, the clean picture: it takes that picture's name,
    // which is there already
    assert_eq!(nl, pc);
    let mut want: Vec<(String, String, bool)> = vec![(pj.clone(), nj.clone(), true), (pp.clone(), np.clone(), true), (pw.clone(), nw.clone(), true), (pl.clone(), nl.clone(), false), (pc.clone(), pc.clone(), false)];
    want.sort();
    let cleaned = |r: &simmer::service::images::MetadataReport| r.cleaned.iter().map(|c| (c.path.clone(), c.new_path.clone(), c.location)).collect::<Vec<_>>();
    assert_eq!(cleaned(&dry), want);
    assert_eq!(dry.recipes_updated, vec!["one.cook".to_string(), "two.cook".to_string()]);
    assert_eq!(fx.commit_count(), before, "a dry run changes nothing");
    assert_eq!(fx.remote_bytes(&pj), Some(jpg.clone()));

    // the run: one commit, new names, references changed, old files gone
    let real = fx.svc.strip_picture_metadata(false).await.unwrap();
    assert_eq!((real.pictures, real.with_hidden_data, real.with_location), (6, 5, 3));
    assert_eq!(cleaned(&real), want);
    assert_eq!(real.commit.as_deref(), Some(fx.remote_head().as_str()));
    assert_eq!(fx.commit_count(), before + 1);
    assert!(fx.last_message().contains("Recipe-Server-Op-Type: strip_picture_metadata"), "{}", fx.last_message());
    for old in [&pj, &pjt, &pp, &pw, &pl] {
        assert!(fx.remote_bytes(old).is_none(), "{old} is removed");
    }
    assert_eq!(fx.remote_bytes(&nj), Some(cleaned_j.clone()));
    assert_eq!(fx.remote_bytes(&np), Some(cleaned_p.clone()));
    assert_eq!(fx.remote_bytes(&nw), Some(cleaned_w.clone()));
    assert_eq!(fx.remote_bytes(&nl), Some(cleaned_l.clone()));
    assert_eq!(fx.remote_bytes(&pd), Some(damaged.clone()), "the damaged file is left as it is");
    assert_eq!(fx.remote_bytes(&pc), Some(clean.clone()), "the clean picture keeps its name and bytes");
    let new_jt = thumb_path(&nj);
    let jt = fx.remote_bytes(&new_jt).expect("the thumbnail moved with its picture");
    assert!(!has(&jt, &LATITUDE));
    assert_eq!(jt, strip(&jpg_thumb).unwrap().bytes.unwrap());
    let ct = fx.remote_bytes(&pct).unwrap();
    assert!(!has(&ct, b"SecretComment"), "a thumbnail is cleaned under its own name");
    let one = fx.remote_file("one.cook").unwrap();
    let two = fx.remote_file("two.cook").unwrap();
    assert!(one.contains(&nj) && one.contains(&nl) && one.contains(&pc) && !one.contains(&pj) && !one.contains(&pl), "{one}");
    assert!(two.contains(&np) && two.contains(&nw) && two.contains(&nj) && !two.contains(&pp), "{two}");
    // nothing stored has GPS any more (but for the damaged file nobody can clean)
    for (p, b) in [(&nj, &cleaned_j), (&np, &cleaned_p), (&nw, &cleaned_w)] {
        assert!(!has(b, &LATITUDE), "{p}");
    }

    // the pictures are still viewable, under their new names, from the index
    for p in [&nj, &np, &nw, &nl, &new_jt, &pct] {
        assert_eq!(fx.fetch(&format!("/{p}")).await.0, StatusCode::OK, "{p}");
    }
    let r = fx.svc.get_recipe("one").await.unwrap();
    assert_eq!(r.summary.image.as_ref().map(|i| i.path.clone()), Some(nj.clone()));
    assert!(r.summary.image.as_ref().and_then(|i| i.thumb_url.clone()).is_some_and(|u| u.starts_with(&format!("/{new_jt}"))), "{:?}", r.summary.image);

    // a second run finds nothing to do
    let again = fx.svc.strip_picture_metadata(false).await.unwrap();
    // (one picture fewer: the cleaned comment-only PNG became the clean one)
    assert_eq!((again.pictures, again.with_hidden_data, again.with_location, again.cleaned.len(), again.commit.clone()), (5, 0, 0, 0, None), "{again:?}");
    assert_eq!(fx.commit_count(), before + 1);

    // the command prints the same report
    let out = Command::new(env!("CARGO_BIN_EXE_simmer"))
        .args(["strip-picture-metadata", "--dry-run"])
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", fx.tmp.path())
        .env("SIMMER_DATA_DIR", fx.tmp.path().join("data"))
        .env("SIMMER_DATABASE_URL", std::env::var("TEST_DATABASE_URL").unwrap())
        .env("SIMMER_REPO_URL", format!("file://{}", fx.bare.display()))
        .env("SIMMER_REPO_DIR", &fx.clone)
        .env("RUST_LOG", "warn")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!((v["dry_run"].as_bool(), v["pictures"].as_u64(), v["with_hidden_data"].as_u64(), v["with_location"].as_u64()), (Some(true), Some(5), Some(0), Some(0)), "{v}");
}

#[tokio::test]
async fn strip_picture_metadata_leaves_a_picture_mentioned_other_than_by_its_path() {
    let _g = DB_LOCK.lock().await;
    let (jpg, _) = jpeg_with_everything(40);
    let pj = path_of(&jpg, "jpg");
    let hash = sha256(&jpg);
    let files: Vec<(String, Vec<u8>)> = vec![
        ("one.cook".into(), format!("---\ntitle: One\nimage: {pj}\n---\n\nBoil. -- picture {hash}\n").into_bytes()),
        (pj.clone(), jpg.clone()),
    ];
    let refs: Vec<(&str, &[u8])> = files.iter().map(|(p, b)| (p.as_str(), b.as_slice())).collect();
    let Some(fx) = Fx::with(&refs, |_| {}).await else { return };
    let before = fx.commit_count();
    let r = fx.svc.strip_picture_metadata(false).await.unwrap();
    assert_eq!((r.with_hidden_data, r.with_location, r.cleaned.len(), r.commit.clone()), (1, 1, 0, None), "{r:?}");
    assert_eq!(r.skipped.iter().map(|s| (s.path.as_str(), s.reason)).collect::<Vec<_>>(), vec![(pj.as_str(), "references")]);
    assert_eq!(fx.commit_count(), before);
    assert_eq!(fx.remote_bytes(&pj), Some(jpg));
}
