//! Hidden data in picture files (docs/IMAGES.md, "Hidden data"): EXIF (camera, time and
//! place a photo was taken, an embedded preview), XMP, IPTC, comments, text chunks and data
//! after the end of the image. A picture is stored only after this is removed; the pass for
//! pictures stored before is `simmer strip-picture-metadata`.
//!
//! The work is on the container only: JPEG segments, PNG chunks, WebP (RIFF) chunks are walked
//! and copied or left out; the compressed picture data is copied byte for byte and never
//! decoded, so the pixels stay exactly as they were and a picture of any size can be cleaned.
//! What the picture needs to look the same is kept: the colour profile and colour chunks, the
//! Adobe colour marker of a JPEG, and the orientation, as an EXIF block that holds nothing
//! else.
//!
//! The input is untrusted. Every length read from the file is checked against what is left of
//! the input before it is used; nothing is allocated from a size the file declares (the output
//! is at most the size of the input plus a few bytes). A file whose structure contradicts
//! itself (a marker where none can be, an impossible length, an unknown chunk a decoder must
//! understand) is [`Malformed`]: the caller refuses it instead of storing it with data that
//! could not be removed.
//!
//! A file that simply stops early (an upload cut short, a damaged copy) is not refused for
//! that: everything before the cut has been read, and what is cut off belongs to the last
//! segment or chunk, so it goes when that is metadata and stays when it is picture data or a
//! table the decoder needs, as the earlier versions stored it. A cut-off part that is kept is
//! searched for the signatures of metadata first ([`may_hide_metadata`]): a length that was
//! damaged rather than cut would otherwise carry later metadata along as picture data, so such
//! a file is [`Malformed`].

/// The file's structure cannot be followed safely; the reason is a fixed text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Malformed(pub &'static str);

impl std::fmt::Display for Malformed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

/// What [`strip`] found.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Stripped {
    /// The cleaned file, when anything was removed; `None` when the file had nothing to remove
    /// (it is kept byte for byte).
    pub bytes: Option<Vec<u8>>,
    /// The removed data said where the picture was taken (EXIF GPS, or GPS fields in XMP or a
    /// text chunk that can be read without unpacking it).
    pub location: bool,
}

impl Stripped {
    /// Something was removed.
    pub fn changed(&self) -> bool {
        self.bytes.is_some()
    }
}

/// Remove the hidden data of a JPEG, PNG or WebP file (by its magic number). A file of any
/// other kind is [`Malformed`].
pub fn strip(b: &[u8]) -> Result<Stripped, Malformed> {
    match crate::images::sniff(b) {
        Some(crate::images::MediaType::Jpeg) => strip_jpeg(b),
        Some(crate::images::MediaType::Png) => strip_png(b),
        Some(crate::images::MediaType::Webp) => strip_webp(b),
        None => Err(Malformed("not a JPEG, PNG or WebP file")),
    }
}

fn outcome(input: &[u8], out: Vec<u8>, location: bool) -> Stripped {
    Stripped { bytes: (out.as_slice() != input).then_some(out), location }
}

/// Does the text mention GPS fields (XMP `exif:GPSLatitude`, `GPSLongitude`)?
fn mentions_gps(b: &[u8]) -> bool {
    contains(b, b"GPSLatitude") || contains(b, b"GPSLongitude")
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && hay.windows(needle.len()).any(|w| w == needle)
}

/// Data after the end of the image (a second image of a multi-picture file, a maker's
/// trailer): does any EXIF block in it say where the picture was taken?
fn trailer_has_location(t: &[u8]) -> bool {
    const SIG: &[u8] = b"Exif\0\0";
    let mut i = 0;
    while let Some(off) = t.get(i..).and_then(|rest| rest.windows(SIG.len()).position(|w| w == SIG)) {
        let start = i + off + SIG.len();
        if tiff_info(&t[start..]).is_some_and(|x| x.gps) {
            return true;
        }
        i = start;
    }
    mentions_gps(t)
}

/// Could these bytes, kept as the cut-off end of a picture segment, hold metadata? The
/// signatures of EXIF (also a bare TIFF header), XMP, PNG text and EXIF chunks and WebP
/// metadata chunks. Four bytes or more each, so compressed picture data matches by chance
/// about once in a thousand million positions per signature.
fn may_hide_metadata(rest: &[u8]) -> bool {
    const SIGNATURES: [&[u8]; 10] = [b"Exif\0\0", b"II*\0", b"MM\0*", b"http://ns.adobe.com", b"eXIf", b"tEXt", b"iTXt", b"zTXt", b"EXIF", b"XMP "];
    SIGNATURES.iter().any(|sig| contains(rest, sig))
}

// ----- EXIF (a TIFF structure) -------------------------------------------------------------------

/// EXIF tag of the orientation (IFD0, SHORT).
const TAG_ORIENTATION: u16 = 0x0112;
/// EXIF tag pointing at the GPS fields (IFD0).
const TAG_GPS: u16 = 0x8825;
/// Size of an EXIF block holding only the orientation: header (8), entry count (2), one entry
/// (12), offset of the next IFD (4).
const ORIENTATION_ONLY_LEN: usize = 26;

/// What IFD0 of an EXIF block says.
#[derive(Debug, Clone, Copy)]
struct TiffInfo {
    big_endian: bool,
    /// 1 to 8, when IFD0 has a readable orientation.
    orientation: Option<u16>,
    /// IFD0 points at GPS fields.
    gps: bool,
    /// The block is exactly what [`orientation_only`] writes: nothing to remove.
    minimal: bool,
}

/// Read IFD0 of a TIFF structure. `None` when it cannot be read (the block is then left out
/// whole, which removes everything in it).
fn tiff_info(t: &[u8]) -> Option<TiffInfo> {
    let big_endian = match t.get(..4)? {
        [b'M', b'M', 0, 42] => true,
        [b'I', b'I', 42, 0] => false,
        _ => return None,
    };
    let u16_at = |i: usize| -> Option<u16> {
        let b: [u8; 2] = t.get(i..i.checked_add(2)?)?.try_into().ok()?;
        Some(if big_endian { u16::from_be_bytes(b) } else { u16::from_le_bytes(b) })
    };
    let u32_at = |i: usize| -> Option<u32> {
        let b: [u8; 4] = t.get(i..i.checked_add(4)?)?.try_into().ok()?;
        Some(if big_endian { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) })
    };
    let ifd = usize::try_from(u32_at(4)?).ok()?;
    let count = usize::from(u16_at(ifd)?);
    // every entry must be inside the block before any is read
    let entries_end = ifd.checked_add(2)?.checked_add(count.checked_mul(12)?)?;
    if entries_end > t.len() {
        return None;
    }
    let (mut orientation, mut gps) = (None, false);
    for k in 0..count {
        let e = ifd + 2 + 12 * k;
        let (tag, kind, n) = (u16_at(e)?, u16_at(e + 2)?, u32_at(e + 4)?);
        match tag {
            TAG_ORIENTATION if kind == 3 && n == 1 => orientation = u16_at(e + 8).filter(|v| (1..=8).contains(v)),
            TAG_GPS => gps = true,
            _ => {}
        }
    }
    let minimal = ifd == 8 && count == 1 && orientation.is_some() && t.len() == ORIENTATION_ONLY_LEN && u32_at(entries_end) == Some(0) && t[20..22] == [0, 0];
    Some(TiffInfo { big_endian, orientation, gps, minimal })
}

/// An EXIF block (TIFF structure) holding only the orientation, in the given byte order.
fn orientation_only(big_endian: bool, value: u16) -> Vec<u8> {
    let mut t = Vec::with_capacity(ORIENTATION_ONLY_LEN);
    let (u16b, u32b): (fn(u16) -> [u8; 2], fn(u32) -> [u8; 4]) =
        if big_endian { (u16::to_be_bytes, u32::to_be_bytes) } else { (u16::to_le_bytes, u32::to_le_bytes) };
    t.extend_from_slice(if big_endian { b"MM" } else { b"II" });
    t.extend_from_slice(&u16b(42));
    t.extend_from_slice(&u32b(8));
    t.extend_from_slice(&u16b(1));
    t.extend_from_slice(&u16b(TAG_ORIENTATION));
    t.extend_from_slice(&u16b(3)); // SHORT
    t.extend_from_slice(&u32b(1));
    t.extend_from_slice(&u16b(value));
    t.extend_from_slice(&[0, 0]);
    t.extend_from_slice(&u32b(0));
    t
}

/// What to keep of an EXIF block: itself when it holds only the orientation, a new block with
/// only the orientation, or nothing. Also whether it said where the picture was taken.
fn reduce_exif(t: &[u8]) -> (Option<std::borrow::Cow<'_, [u8]>>, bool) {
    match tiff_info(t) {
        Some(i) if i.minimal => (Some(std::borrow::Cow::Borrowed(t)), false),
        Some(i) => (i.orientation.map(|o| std::borrow::Cow::Owned(orientation_only(i.big_endian, o))), i.gps),
        None => (None, mentions_gps(t)),
    }
}

// ----- JPEG ----------------------------------------------------------------------------------------

fn strip_jpeg(b: &[u8]) -> Result<Stripped, Malformed> {
    const EXIF: &[u8] = b"Exif\0\0";
    let mut out = Vec::with_capacity(b.len());
    out.extend_from_slice(&b[..2]); // start of image
    let mut i = 2;
    let mut location = false;
    let mut seen_exif = false;
    loop {
        let start = i;
        // the file ends between segments, or inside a marker or a segment's length: nothing
        // that is cut off can be read, and it goes
        let Some(&first) = b.get(i) else { return Ok(outcome(b, out, location)) };
        if first != 0xFF {
            return Err(Malformed("the JPEG file has data where a marker must be"));
        }
        // a marker: one or more 0xFF, then its code
        while b.get(i) == Some(&0xFF) {
            i += 1;
        }
        let Some(&m) = b.get(i) else { return Ok(outcome(b, out, location)) };
        i += 1;
        match m {
            0xD9 => {
                // end of image: anything after it (a second picture, a maker's trailer) goes
                out.extend_from_slice(&b[start..i]);
                location |= trailer_has_location(&b[i..]);
                return Ok(outcome(b, out, location));
            }
            0xD0..=0xD7 | 0x01 => {
                out.extend_from_slice(&b[start..i]);
                continue;
            }
            // stuffing, a second start of image, and the reserved codes no JPEG uses
            0x00 | 0xD8 | 0x02..=0xBF => return Err(Malformed("the JPEG file has a marker where none can be")),
            _ => {}
        }
        let Some(len) = b.get(i..i + 2).map(|l| usize::from(u16::from_be_bytes([l[0], l[1]]))) else { return Ok(outcome(b, out, location)) };
        if len < 2 {
            return Err(Malformed("the JPEG file has a segment shorter than its header"));
        }
        let declared_end = i + len;
        let end = declared_end.min(b.len());
        let payload = &b[i + 2..end];
        let whole = &b[start..end];
        let metadata = match m {
            0xE0 => !payload.starts_with(b"JFIF\0"),
            0xE2 => !payload.starts_with(b"ICC_PROFILE\0"),
            0xEE => !payload.starts_with(b"Adobe"),
            0xE1 | 0xE3..=0xED | 0xEF | 0xFE => true,
            _ => false,
        };
        if declared_end > b.len() {
            // the file stops inside this segment: metadata goes, anything else stays as it is
            if metadata {
                location |= mentions_gps(payload) || payload.strip_prefix(EXIF).and_then(tiff_info).is_some_and(|x| x.gps);
            } else if may_hide_metadata(payload) {
                return Err(Malformed("a JPEG segment runs past the end of the file and what follows looks like metadata"));
            } else {
                out.extend_from_slice(whole);
            }
            return Ok(outcome(b, out, location));
        }
        match m {
            // JFIF: kept (pixel aspect, colour space); any other APP0 goes
            0xE0 if payload.starts_with(b"JFIF\0") => out.extend_from_slice(whole),
            0xE1 if payload.starts_with(EXIF) && !seen_exif => {
                // the first EXIF block is the one decoders and browsers read the orientation from
                seen_exif = true;
                let (keep, gps) = reduce_exif(&payload[EXIF.len()..]);
                location |= gps;
                match keep {
                    Some(std::borrow::Cow::Borrowed(_)) => out.extend_from_slice(whole),
                    Some(std::borrow::Cow::Owned(t)) => {
                        let seg_len = 2 + EXIF.len() + t.len();
                        out.extend_from_slice(&[0xFF, 0xE1]);
                        out.extend_from_slice(&(seg_len as u16).to_be_bytes());
                        out.extend_from_slice(EXIF);
                        out.extend_from_slice(&t);
                    }
                    None => {}
                }
            }
            // further EXIF blocks, XMP, extended XMP and anything else in APP1
            0xE1 => location |= if payload.starts_with(EXIF) { tiff_info(&payload[EXIF.len()..]).is_some_and(|x| x.gps) } else { mentions_gps(payload) },
            // the colour profile is kept; MPF (pointers to further pictures), FlashPix and others go
            0xE2 if payload.starts_with(b"ICC_PROFILE\0") => out.extend_from_slice(whole),
            // Adobe: tells the decoder the colour transform; kept
            0xEE if payload.starts_with(b"Adobe") => out.extend_from_slice(whole),
            // APP2 to APP15 otherwise (IPTC and Photoshop in APP13, maker data) and comments
            0xE2..=0xEF | 0xFE => location |= mentions_gps(payload),
            0xDA => {
                // start of scan: the header, then entropy-coded data up to the next marker that
                // is not a stuffed byte or a restart marker
                out.extend_from_slice(whole);
                let mut k = end;
                loop {
                    match b.get(k..).and_then(|r| r.iter().position(|&x| x == 0xFF)) {
                        None => {
                            // the file stops inside the picture data (no end-of-image marker):
                            // nothing but picture data follows, so it is kept as it is
                            out.extend_from_slice(&b[end..]);
                            return Ok(outcome(b, out, location));
                        }
                        Some(p) => {
                            let at = k + p;
                            match b.get(at + 1) {
                                None => {
                                    out.extend_from_slice(&b[end..]);
                                    return Ok(outcome(b, out, location));
                                }
                                Some(0x00) | Some(0xD0..=0xD7) => k = at + 2,
                                Some(0xFF) => k = at + 1,
                                Some(_) => {
                                    out.extend_from_slice(&b[end..at]);
                                    i = at;
                                    break;
                                }
                            }
                        }
                    }
                }
                continue;
            }
            // tables, frame headers and everything else the decoder needs
            _ => out.extend_from_slice(whole),
        }
        i = end;
    }
}

// ----- PNG -----------------------------------------------------------------------------------------

/// PNG chunks kept: the critical ones, transparency, the colour chunks, pixel size, background
/// and animation (APNG).
const PNG_KEEP: [&[u8; 4]; 21] = [
    b"IHDR", b"PLTE", b"IDAT", b"IEND", b"tRNS", b"cHRM", b"gAMA", b"iCCP", b"sBIT", b"sRGB", b"cICP", b"mDCV", b"cLLI", b"mDCv", b"cLLi", b"pHYs", b"bKGD", b"acTL",
    b"fcTL", b"fdAT", b"sCAL",
];

fn strip_png(b: &[u8]) -> Result<Stripped, Malformed> {
    let mut out = Vec::with_capacity(b.len());
    out.extend_from_slice(&b[..8]);
    let mut i = 8;
    let mut location = false;
    let mut seen_exif = false;
    while i < b.len() {
        // the file ends inside a chunk header: nothing cut off can be read, and it goes
        let Some(head) = b.get(i..i + 8) else { break };
        let len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
        if len > 0x7FFF_FFFF {
            return Err(Malformed("a PNG chunk declares an impossible length"));
        }
        let kind: [u8; 4] = [head[4], head[5], head[6], head[7]];
        if !kind.iter().all(u8::is_ascii_alphabetic) {
            return Err(Malformed("the PNG file has a chunk with an invalid name"));
        }
        let declared_end = i + 12 + len as usize;
        if declared_end > b.len() {
            // the file stops inside this chunk: a chunk the picture needs stays as it is, any
            // other goes
            let rest = &b[i + 8..];
            if PNG_KEEP.contains(&&kind) {
                if may_hide_metadata(rest) {
                    return Err(Malformed("a PNG chunk runs past the end of the file and what follows looks like metadata"));
                }
                out.extend_from_slice(&b[i..]);
            } else if kind[0].is_ascii_lowercase() {
                location |= mentions_gps(rest) || (&kind == b"eXIf" && tiff_info(rest).is_some_and(|x| x.gps));
            } else {
                return Err(Malformed("the PNG file has an unknown chunk that a decoder must understand"));
            }
            return Ok(outcome(b, out, location));
        }
        let end = declared_end;
        let data = &b[i + 8..end - 4];
        let whole = &b[i..end];
        if PNG_KEEP.contains(&&kind) {
            out.extend_from_slice(whole);
            if &kind == b"IEND" {
                // anything after the end goes
                location |= trailer_has_location(&b[end..]);
                return Ok(outcome(b, out, location));
            }
        } else if &kind == b"eXIf" && !seen_exif {
            seen_exif = true;
            let (keep, gps) = reduce_exif(data);
            location |= gps;
            match keep {
                Some(std::borrow::Cow::Borrowed(_)) => out.extend_from_slice(whole),
                Some(std::borrow::Cow::Owned(t)) => {
                    out.extend_from_slice(&(t.len() as u32).to_be_bytes());
                    out.extend_from_slice(b"eXIf");
                    out.extend_from_slice(&t);
                    out.extend_from_slice(&crc32(&[b"eXIf".as_slice(), &t]).to_be_bytes());
                }
                None => {}
            }
        } else if kind[0].is_ascii_lowercase() {
            // an ancillary chunk: text (`tEXt`, `zTXt`, `iTXt`, XMP), time, further EXIF and
            // anything unknown; a decoder may ignore it, so it goes
            location |= match &kind {
                b"eXIf" => tiff_info(data).is_some_and(|x| x.gps),
                b"tEXt" | b"iTXt" => mentions_gps(data),
                _ => false,
            };
        } else {
            // an unknown critical chunk: a decoder must understand it, so it cannot be left out,
            // and what it holds is not known
            return Err(Malformed("the PNG file has an unknown chunk that a decoder must understand"));
        }
        i = end;
    }
    // every chunk was read and the file ends without IEND: nothing unread is left
    Ok(outcome(b, out, location))
}

/// CRC-32 of a PNG chunk (ISO 3309, as zlib), over the parts in order.
fn crc32(parts: &[&[u8]]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for p in parts {
        for &byte in *p {
            c ^= u32::from(byte);
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
        }
    }
    c ^ 0xFFFF_FFFF
}

// ----- WebP ----------------------------------------------------------------------------------------

/// WebP chunks kept: the extended header, the picture data, alpha, animation and the colour
/// profile.
const WEBP_KEEP: [&[u8; 4]; 7] = [b"VP8X", b"VP8 ", b"VP8L", b"ALPH", b"ANIM", b"ANMF", b"ICCP"];
/// VP8X flag bits: EXIF and XMP present.
const VP8X_EXIF: u8 = 0x08;
const VP8X_XMP: u8 = 0x04;

fn strip_webp(b: &[u8]) -> Result<Stripped, Malformed> {
    let riff = u32::from_le_bytes([b[4], b[5], b[6], b[7]]) as usize;
    if riff < 4 {
        return Err(Malformed("the WebP file declares an impossible size"));
    }
    // a file shorter than its RIFF size says was cut short: read what is there
    let total = (riff + 8).min(b.len());
    let mut body = Vec::with_capacity(total);
    let mut i = 12;
    let mut location = false;
    let mut vp8x: Option<usize> = None; // offset of the VP8X flags byte in `body`
    let mut exif_kept = false;
    let mut seen_exif = false;
    // a chunk was left out or rewritten
    let mut dropped = false;
    while i < total {
        // the data ends inside a chunk header: nothing cut off can be read, and it goes
        let Some(head) = b.get(i..i + 8).filter(|_| i + 8 <= total) else {
            dropped = true;
            break;
        };
        let kind: [u8; 4] = [head[0], head[1], head[2], head[3]];
        let size = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
        if i + 8 + size > total {
            // the data stops inside this chunk: a chunk the picture needs stays, any other goes
            let rest = &b[i + 8..total];
            if WEBP_KEEP.contains(&&kind) {
                if &kind == b"VP8X" {
                    return Err(Malformed("the WebP file has an invalid extended header"));
                }
                if may_hide_metadata(rest) {
                    return Err(Malformed("a WebP chunk runs past the end of the file and what follows looks like metadata"));
                }
                body.extend_from_slice(&b[i..total]);
            } else {
                dropped = true;
                location |= mentions_gps(rest) || (&kind == b"EXIF" && tiff_info(rest.strip_prefix(b"Exif\0\0").unwrap_or(rest)).is_some_and(|x| x.gps));
            }
            break;
        }
        let data_end = i + 8 + size;
        // chunks are padded to an even size; a missing pad byte at the very end is tolerated
        let end = (data_end + (size & 1)).min(total);
        let data = &b[i + 8..data_end];
        let whole = &b[i..end];
        if WEBP_KEEP.contains(&&kind) {
            if &kind == b"VP8X" {
                if size < 10 || vp8x.is_some() {
                    return Err(Malformed("the WebP file has an invalid extended header"));
                }
                vp8x = Some(body.len() + 8);
            }
            body.extend_from_slice(whole);
        } else if &kind == b"EXIF" && !seen_exif {
            seen_exif = true;
            // some writers put the JPEG-style "Exif\0\0" before the TIFF structure
            let had_prefix = data.starts_with(b"Exif\0\0");
            let tiff = if had_prefix { &data[6..] } else { data };
            let (keep, gps) = reduce_exif(tiff);
            location |= gps;
            // an orientation means something only in the extended format (with VP8X before it)
            match keep.filter(|_| vp8x.is_some()) {
                Some(std::borrow::Cow::Borrowed(_)) if !had_prefix => {
                    body.extend_from_slice(whole);
                    exif_kept = true;
                }
                Some(t) => {
                    body.extend_from_slice(b"EXIF");
                    body.extend_from_slice(&(t.len() as u32).to_le_bytes());
                    body.extend_from_slice(&t); // 26 bytes: even, no pad
                    exif_kept = true;
                    dropped = true;
                }
                None => dropped = true,
            }
        } else {
            // XMP, further EXIF and unknown chunks (a decoder ignores them)
            dropped = true;
            location |= match &kind {
                b"EXIF" => tiff_info(data.strip_prefix(b"Exif\0\0").unwrap_or(data)).is_some_and(|x| x.gps),
                _ => mentions_gps(data),
            };
        }
        i = end;
    }
    location |= trailer_has_location(&b[total..]);
    dropped |= total < b.len();
    // a file with nothing to remove is kept exactly as it was, whatever its flags say
    if !dropped {
        return Ok(Stripped { bytes: None, location });
    }
    let mut out = Vec::with_capacity(body.len() + 12);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((body.len() + 4) as u32).to_le_bytes());
    out.extend_from_slice(b"WEBP");
    out.extend_from_slice(&body);
    if let Some(f) = vp8x.map(|v| v + 12) {
        let flags = out[f] & !(VP8X_EXIF | VP8X_XMP);
        out[f] = flags | if exif_kept { VP8X_EXIF } else { 0 };
    }
    Ok(outcome(b, out, location))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orientation_only_block_is_read_back_as_minimal() {
        for be in [true, false] {
            let t = orientation_only(be, 6);
            assert_eq!(t.len(), ORIENTATION_ONLY_LEN);
            let i = tiff_info(&t).unwrap();
            assert!(i.minimal && i.orientation == Some(6) && !i.gps && i.big_endian == be);
        }
    }

    #[test]
    fn crc_matches_the_png_reference() {
        // the CRC of an IEND chunk is fixed
        assert_eq!(crc32(&[b"IEND"]), 0xAE42_6082);
    }

    #[test]
    fn tiff_with_a_huge_entry_count_is_not_read() {
        let mut t = b"II*\0\x08\0\0\0".to_vec();
        t.extend_from_slice(&0xFFFFu16.to_le_bytes());
        assert!(tiff_info(&t).is_none());
        let mut t = b"MM\0*\xFF\xFF\xFF\xF0".to_vec();
        t.extend_from_slice(&[0; 20]);
        assert!(tiff_info(&t).is_none());
    }
}
