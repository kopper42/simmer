# Recipe pictures

A recipe can have a main picture (shown in lists), more pictures of the dish (a gallery),
pictures for single steps, and original pictures (the photographed recipe card or cookbook page
the recipe was read from). This page describes how the server stores and serves them and how to
operate it.

## Storage

Pictures are files in the recipes repository, next to the recipes, so they share one history,
one backup and one restore:

```
images/<first two hex digits>/<sha256 of the bytes>.<jpg|png|webp>
images/<first two hex digits>/<sha256 of the FULL picture>.thumb.<jpg|png|webp>   (optional thumbnail)
```

The name is the content hash, so a picture is stored once however many recipes use it, and the
content behind a path never changes. A picture has at most one thumbnail; the server makes one
when a picture comes without it (see "Thumbnails" below), so the optional file is missing only
for a picture that is its own thumbnail, one that cannot be decoded, or one stored by an
earlier version (or pushed to the git server by hand) that `simmer make-thumbnails` has not
been run for. Only paths that match this pattern exactly (lowercase hex,
directory equal to the first two digits of the hash) count as pictures. Postgres holds only a
projection (`image_files`: path, blob, size, width and height read from the file header;
`recipes.image_path`: the main picture; `recipe_images`: the main, gallery and step pictures,
which nothing reads), which a full reindex rebuilds from Git like everything else. Original
pictures have no rows of their own: the detail reads every reference from the recipe's stored
metadata and body. An incremental index step updates `image_files` only when it changed
something under `images/`, and then writes only the rows that changed, reading the header of new
blobs only; a full reindex after a format-version change reads every header again. A file whose first bytes do not match its extension's magic number gets
no `image_files` row (it is never served, and is reported only as a `warn` log line; since index
format version 9, so the first start after that upgrade is a full reindex). Picture files are
never index diagnostics.

## References

A recipe references its pictures from its own text:

| What | Where in the `.cook` file |
|---|---|
| main picture | front matter `image: images/ab/….jpg` |
| gallery | front matter `images:` as a list, in display order (the main picture is not repeated); in `>>` metadata, which has no list syntax, `>> images: <path>, <path>` (a comma list of picture paths, read like `tags`) |
| step picture | `[- image: images/ab/….jpg -]` inside the step, any number per step |
| original pictures | front matter `source_images:` as a list, in display order, read like `images` (in `>>` metadata a comma list) |

A token outside any step (a comment-only paragraph before a step, or inside a `>` note) belongs
to the next step, also across sections; after the last step it is ignored and the preview and the
linter say so. Tokens never appear in a step's displayed `text`. In a note the token stays in the
note's text (the file is never rewritten to move it). Values of `image` / `images` that are not
picture paths (an `https://` URL written by another tool) are kept in the file untouched and
reported as `external_images`; the server never fetches or shows them. The canonical writer (used
by structured `steps` requests and `?normalize=true`) writes picture tokens as block comments, one
per line; other comment paragraphs are written as `-- text` as before.

**Original pictures** (`source_images`) are the photographed recipe card, cookbook page or
handwritten note a recipe was read from. A picture draft keeps them (see "Drafts" below). They are
not the main picture and not the gallery: the gallery is pictures of the dish, and its first
picture leads the recipe page when there is no main picture; an original picture never does. The
roles are independent: one picture may be an original picture and also the main picture, in the
gallery or on a step. Repeats are ignored. Values of `source_images` that are not picture paths
are kept in the file untouched and ignored (they are not `external_images`); the linter reports a
value that starts with `images/` or `/images/` but is not a valid picture path, as it does for
`image` and `images`. Everything below that speaks of a recipe's pictures includes them: the
per-recipe limit, the copy from the pending area on save, the removal of unused files, export,
backup and import, restore and undelete.

API fields: list items and the detail have `image` (or `null`); the detail has `images`,
`external_images`, `steps[].images` and `source_images` (always present, `[]` when there are
none); the preview has the same fields for unsaved text, with pending uploads resolved; an old
version from the history has them too, each picture with `available`. Each picture is `{path, url, thumb_url, width, height}` (`thumb_url`,
`width`, `height` are `null` when unknown, e.g. a reference to a file that is not in the
repository). The `thumb_url` of a thumbnail in the repository ends in `?v=` and the first 12 hex
digits of its Git blob id, so the address changes when the thumbnail's bytes do (see "Serving");
a pending thumbnail's has no `?v=`. Clients use `thumb_url` as given and build no address of
their own. The main picture additionally has `"generated": true` when the recipe marks it as
made by AI (front matter `image_generated: true`, see "Pictures made by AI"); the key is absent
otherwise. `GET /api/me` has `images` with the limits and `generate` (true when a picture-making AI
model is set up). Structured create/update requests may
send `image` (a path; `null` removes it; absent keeps it), `images` (a list; `[]` removes it;
absent keeps it) and `source_images` (a list, the same rules); the values must be picture paths or
values the file already has. A new `source_images` key is written after the other keys, so it
follows `images` when both are new. Whole-file
(`cook`) requests carry the references in the text.

## Upload and save

1. `POST /api/images` (or the MCP tool `images_upload`) with `{media_type, data (base64), thumb?}`.
   The server checks the declared type against the magic number (JPEG, PNG, WebP only; the
   picture is never re-encoded), reads width and height from the header, enforces the
   limits, removes the picture's hidden data (EXIF with the place a photo was taken, XMP and
   the like; see "Hidden data" below; the pixel data stays byte for byte) and stores the
   cleaned bytes in the **pending area** (`SIMMER_IMAGES_PENDING_DIR`): a flat directory,
   mode 0700, files 0600 named only from the hash, written to a temporary name, fsynced and
   renamed; symbolic links are never followed. Answer `201` with `pending: true`, or `200` with
   `pending: false` when the indexed repository already has the picture. Without `thumb`, the
   server makes the thumbnail (see "Thumbnails"); the answer's `thumb` names it, and is `null`
   only when none is needed or none can be made. A `thumb` sent by the client is kept as it is,
   and a thumbnail the picture already has (in the repository or pending) stays the one.
2. The client references the returned `path` and saves the recipe. Inside the write lock, after
   the recipe text is checked against the fetched remote head, every referenced picture that is
   not in the tree is copied from the pending area (with its pending thumbnail) into the **same
   commit** as the recipe. A newly added reference that is in neither place is refused with
   `422 image_not_found` (`image` names the path); nothing is saved. A reference the recipe
   already had is tolerated even if its file is missing (an older edit, or a file added later by
   a push). More than `SIMMER_IMAGE_MAX_PER_RECIPE` distinct pictures is `422 too_many_images` (only when
   the save adds references, so an over-full recipe written elsewhere can still be edited).
3. Pending copies are deleted only after the push is confirmed and the index caught up, so a
   retried save never fails because its upload was consumed: a replay with the same idempotency
   key is answered from the commit trailers before any picture check, a rejected push re-checks
   against the new head with the pending files still there, and a conflict leaves them in place.
   If the index did not catch up, the pending copies keep serving the pictures until they expire.

`POST /api/recipes/draft` with `source: "url"` fetches the picture named by the page's
schema.org data (`image`: a URL, an ImageObject or a list) through the same fetcher as the page
(same address rules, redirects re-checked, time limit), at most `SIMMER_IMAGE_MAX_BYTES`, type by magic
number; it is stored as a pending upload, with a thumbnail made by the server as for an upload
without `thumb`, and returned as `draft.image`. A video's picture (`source: "url"` with a video
address) is fetched and kept the same way. Any failure is a warning and the draft has no
`image`.

### Drafts from pictures

When `POST /api/recipes/draft` with `source: "image"` ends in a draft (also after a `pick` or with
`combine`, which send the pictures again), the request's pictures are kept as original pictures:
each is decoded, turned upright as its EXIF orientation says, scaled to at most 2400 px on the longest side and re-encoded as JPEG within
`SIMMER_IMAGE_MAX_BYTES` with a 480 px thumbnail (the same preparation as "Pictures made by AI" apart from the size,
step 3, so no EXIF, location or other metadata is kept), and stored as a pending upload. Their
paths are `draft.source_images`, in the request's order; the create request carries them as
`source_images`, and the save commits them like any upload. A picture that cannot be kept (it
cannot be decoded, it does not fit the limit, the pending area is full) is a warning on the draft,
`Picture 2 was not kept with the recipe: <why>.`; the draft is answered anyway. Nothing is kept when
the request fails, no recipe is found or the answer is a choice of recipes (`kind: "choose"`).

## Thumbnails

Lists and cards show a picture's thumbnail when it has one (`thumb_url`), else the full
picture. Every way a picture comes in makes the thumbnail when none came with it:

| Way in | Thumbnail |
|---|---|
| `POST /api/images`, `images_upload` with `thumb` | the client's, kept as sent |
| `POST /api/images`, `images_upload` without `thumb`; the picture of a URL or video draft | made by the server, stored pending beside the picture |
| a picture made by AI, the original pictures of a picture draft | made with the picture ("Pictures made by AI", step 3) |
| an import (backup, recipe files, other apps' exports, git repository, folder, web addresses, the sample set) | the upload's own when it has one; otherwise made by the server and written in the import's commit, beside the picture |
| a picture pushed to the git server by hand, or stored by an earlier version | made by `simmer make-thumbnails` (below) |

**How it is made.** From the full picture, which is only read: its bytes, and so its name and
hash, stay as they are. The bytes must be JPEG, PNG or WebP by magic number and are decoded
with the limits of "Decode limits" below (at most 40 megapixels; the decoder is the `image`
crate with its `jpeg`, `png` and `webp` features, so WebP is decoded too). Transparency is
flattened onto white and the pixels are turned upright as the EXIF orientation says; the
thumbnail is a JPEG with the longest side 480 px (never enlarged),
quality 80, lowered step by step to fit `SIMMER_IMAGE_THUMB_MAX_BYTES`. It is named after the
full picture: `images/<hh>/<sha256 of the full picture>.thumb.jpg`. The work runs on the
blocking pool on the picture lane (a large picture alone, see "Decode limits"), one picture at
a time per request.

**When none is made.** A picture whose longest side is at most 480 px **and** whose size is at
most `SIMMER_IMAGE_THUMB_MAX_BYTES` is its own thumbnail: a thumbnail would be neither smaller
on screen nor lighter to load. A small but heavy picture (a 480x270 PNG of 400 KB, over the default limit of 307200 bytes)
does get one. A picture that cannot be decoded
(damaged, larger than the decode limits below, not what its name says), or whose thumbnail does not
fit the limit even at the lowest quality, gets none; that is not an
error: the picture is stored, imported or kept as before and an `info` log line says why. A
thumbnail the picture already has, of any type, is never replaced or joined by a second one.

**Imports.** The thumbnails are made once per upload, at its first preview or apply (outside
the repository lock), for every full picture of the upload that has no thumbnail beside it and
none in the index. They are kept in the upload's staging directory and are not part of the
upload: they do not count against `SIMMER_IMPORT_UNPACKED_MAX_BYTES`,
`SIMMER_IMPORT_ARCHIVE_MAX_ENTRIES` or the other import limits (each is at most
`SIMMER_IMAGE_THUMB_MAX_BYTES`), so a valid import never fails because of them, and they do not
change the upload's identity (preview tokens). A made thumbnail is written only with its
picture's recipe, and not when the repository already has a thumbnail of that picture.

**Pictures already in the repository.** One command, once after upgrading (and again after
pictures were pushed to the git server by hand):

```bash
simmer make-thumbnails --dry-run   # JSON: what would get a thumbnail, and what is passed over and why
simmer make-thumbnails             # adds them in one commit (trailer Op-Type make_thumbnails)
```

It covers every full picture file at the remote head that matches the path pattern and has no
thumbnail, whether a recipe references it or not (finding the references would mean reading
every recipe file; a picture no recipe uses is `gc-images`' business, which removes its
thumbnail with it). The report:

```json
{ "dry_run": false,
  "made": [ { "path": "images/3f/3f2a….jpg", "thumb": "images/3f/3f2a….thumb.jpg", "bytes": 1843021, "width": 4257, "height": 6385 } ],
  "skipped": [ { "path": "images/0c/0c41….png", "bytes": 4120, "width": 300, "height": 200, "reason": "small", "why": "it is its own thumbnail: …" },
               { "path": "images/9a/9a07….jpg", "bytes": 52311, "width": 1000, "height": 800, "reason": "unreadable", "why": "the picture cannot be decoded: …" } ],
  "commit": "5d1e…" }
```

`bytes`, `width` and `height` are the full picture's (from its header). `reason` is `small`
(its own thumbnail), `too_large` (larger than the server decodes, "Decode limits" below; `why`
names the limit, for example "the picture is 67.1 megapixels (8192x8192); the server reads
pictures up to 40 megapixels. Make it smaller and try again"; the picture itself stays and is
served), `unreadable` (cannot be decoded or read; `width`/`height` are `null` when the header
cannot be read either) or `changed` (the repository changed while the command ran, below).
`commit` is `null` on a dry run and when nothing was made. A dry run decodes like the real run,
so it reports the same `small`, `too_large` and `unreadable` pictures. A picture that cannot be
decoded or is too large does not fail the run. A second run makes nothing and commits nothing
(the small, too large and unreadable pictures are listed again).

The repository lock is held to fetch and list the pictures, then released while the pictures
are read and the thumbnails made (one picture at a time, kept in a private temporary directory
under the data directory, never the whole collection in memory), and taken again to write and
commit: the head is fetched and listed again, and a thumbnail is written only when its picture
is still there without one (the others are reported as `changed`). So a collection with
hundreds of large pictures does not keep saves waiting while it is decoded. The commit is
pushed and indexed like `gc-images`' (the incremental index step reads the new thumbnails'
headers), so `thumb_url` appears in `GET /api/recipes` at once, without a full reindex.

## Hidden data

A photo straight from a phone or camera carries more than its pixels: EXIF fields with the
camera, the time and often the **place it was taken** (GPS), a small embedded preview, XMP,
IPTC captions, comments, and sometimes a second picture or a maker's data after the end of the
image. A picture is served to everyone who may read the recipes (with the default access, to
anyone), so the server removes all of this **before a picture is stored**, on every way in: the
upload (`POST /api/images`, MCP `images_upload`, the web editor), a client's thumbnail, a URL
draft's picture, the picture of a video draft, and pictures made by AI or kept from picture
drafts (which are re-encoded anyway and come out unchanged). A picture is named by the SHA-256
of the **cleaned** file, and the upload answer's `bytes` is its size.

The picture is not re-encoded: the file's structure (JPEG segments, PNG chunks, WebP chunks) is
walked and the compressed picture data is copied byte for byte, so there is no loss of quality,
the decoded pixels are identical, and a picture over the decode limits is cleaned like any other.
What the picture needs to look the same is kept:

| Format | Kept | Removed |
| --- | --- | --- |
| JPEG | the frame, tables and scans; JFIF (APP0); the colour profile (APP2 `ICC_PROFILE`); Adobe (APP14, it tells the decoder the colour transform); the orientation, as an EXIF block that holds only it | the rest of EXIF (GPS, camera, times, the embedded preview), XMP and extended XMP, MPF, IPTC/Photoshop (APP13), other APPn segments, comments, everything after the end-of-image marker |
| PNG | the image chunks (`IHDR`, `PLTE`, `IDAT`, `IEND`, `tRNS`), the colour chunks (`iCCP`, `sRGB`, `gAMA`, `cHRM`, `cICP`, `sBIT`, `mDCV`, `cLLI`), `pHYs`, `sCAL`, `bKGD`, animation (`acTL`, `fcTL`, `fdAT`); `eXIf` reduced to the orientation | text (`tEXt`, `zTXt`, `iTXt`, so XMP), `tIME`, the rest of `eXIf`, any other ancillary chunk, everything after `IEND` |
| WebP | `VP8X` (its EXIF and XMP flags set to what is left), the picture (`VP8 `, `VP8L`, `ALPH`, `ANIM`, `ANMF`), the colour profile (`ICCP`); `EXIF` reduced to the orientation | `XMP `, the rest of `EXIF`, unknown chunks, everything after the RIFF data; the RIFF size is set anew |

A file with nothing to remove is stored exactly as it came. A file whose structure contradicts
itself (a marker where none can be, a segment shorter than its own header, an impossible length,
an unknown PNG chunk that a decoder must understand) is refused with `400` and the fixed message
"the file's structure cannot be read, so its hidden data (such as where a photo was taken)
cannot be removed; save the picture again in an image program and upload that", rather than
stored with data the server could not remove. Ordinary pictures never end there. A damaged EXIF
block inside an otherwise sound file is removed whole (the orientation with it). A file that
simply stops early (cut short) is read as far as it goes: the cut-off end belongs to its last
segment or chunk, which goes when it is metadata and stays when it is picture data or a table,
as earlier versions stored such files; only when that kept end holds the signature of metadata
(EXIF, XMP, a PNG text chunk and the like: a damaged length rather than a cut) is the file
refused.

**Pictures already in the repository.** Pictures stored by an earlier version, pushed to the git
server by hand, or brought in by an import (a backup archive keeps each picture under the name
its recipes use; another app's export and a batch of web addresses are not cleaned on the way
in either) still carry their hidden data. One
command, once after upgrading (and again after such pictures came in):

```bash
simmer strip-picture-metadata --dry-run   # JSON: how many pictures, how many with hidden data, how many with a location
simmer strip-picture-metadata             # cleans them in one commit (trailer Op-Type strip_picture_metadata)
```

The report:

```json
{ "dry_run": false, "pictures": 93, "with_hidden_data": 41, "with_location": 17,
  "cleaned": [ { "path": "images/3f/3f2a….jpg", "new_path": "images/c8/c871….jpg", "location": true } ],
  "recipes_updated": [ "Soups/Leek soup.cook" ],
  "skipped": [ { "path": "images/9a/9a07….jpg", "reason": "damaged", "why": "…: a JPEG segment runs past the end of the file" } ],
  "commit": "5d1e…" }
```

`pictures` counts each full picture with its thumbnail once (a thumbnail whose picture is not
there counts on its own); `with_hidden_data` and `with_location` count those that carry any
(in the picture or its thumbnail). A full picture's name is the hash of its content, so a
cleaned picture gets a **new name**: its thumbnail moves with it (cleaned too), the old files
are removed, and every `.cook` file that mentions the old name (main picture, gallery, original
pictures, step pictures, anywhere in the text) is changed to the new one **in the same
commit**. A thumbnail of a picture that has nothing to remove is cleaned under its own name.
Nothing is risked: a picture is left exactly as it is, and listed in `skipped`, when its file
is larger than the server reads or cannot be read (`unreadable`), when its structure cannot be
followed or it is not what its name says (`damaged`), when a recipe mentions it other than by
its picture path, in a file that is not UTF-8 text, or in one too large to check
(`references`), or when the repository changed while the command ran (`changed`). The dry run
does the same reading and checking, so it reports what the run will do. The locking is that of
`make-thumbnails`: the lock is held to list, released while the pictures are read and cleaned
one at a time (kept in a private temporary directory under the data directory), and taken again
to check that every file is unchanged, find the references, write, commit, push and index. A
second run finds nothing to do and commits nothing.

**The repository's history is not rewritten.** The command, like every change Simmer makes,
adds a commit: the original files, with their hidden data, stay in the recipe repository's
history, and anyone who can read the repository (clone it, browse it on the git server) can
still get them. Restoring an older version of a recipe, or a deleted recipe, brings back the
picture as it was then. If the recipe repository is public or shared more widely than the
recipes are, removing the originals for good means rewriting its history (for example with a
history-rewriting tool, then force-pushing and having every clone fetched anew) or starting a
fresh repository from the current files; that is the operator's own step, outside Simmer, and
Simmer's index must be rebuilt afterwards (`rebuild-index.sh`, [OPERATIONS.md](OPERATIONS.md)).

## Serving

`GET /images/<hh>/<file>`: the path must match the pattern (anything else, including `..`, other
extensions or upper case, is `404`). The file comes from the repository at the **indexed** commit
(only regular files listed in `image_files`; symbolic links and submodules are never served; the
blob is read with a size cap of 32 MiB) or, if it is not there, from the pending area.
Repository files are read by a few long-running `git cat-file --batch` processes
(`SIMMER_IMAGE_READERS`, started when first needed) and small files are kept in memory
(`SIMMER_IMAGE_CACHE_BYTES`), so a repeated request starts no process. Which path may be served is
still decided on every request from the index; the cache only holds bytes by Git blob id. A
repository picture larger than 1 MiB is streamed from its own `git cat-file` process (at most 8 at
once) instead of being read into memory (pending files are read whole, as before). The bytes
must match the extension's magic number, else `404`. Headers: `Content-Type` from the extension,
`X-Content-Type-Options: nosniff`, `Content-Security-Policy: default-src 'none'`,
`Cache-Control` (below), `ETag` with `304` on `If-None-Match`. The
`ETag` of a full picture is its hash. The `ETag` of a thumbnail is an opaque value that changes
whenever the thumbnail's bytes change (today the Git blob id of the committed file, or the SHA-256
of a pending file's bytes); clients must not read anything into it. For a file in the index the
conditional request is answered from the index row before anything is read (the row exists only
for a file that passed the magic-number check, see "Storage"); a pending file is read and checked
first. Open like every other read.

`Cache-Control` depends on whether the path is content-addressed and on who may read:

| | read open to `anyone` | read not open to `anyone` |
|---|---|---|
| full picture (committed or pending: the path is the hash of its bytes) | `public, max-age=31536000, immutable` | `private, max-age=31536000, immutable` |
| thumbnail in the index at its versioned address (`?v=` and the first 12 hex digits of its blob id, as `thumb_url` gives it) | `public, max-age=31536000, immutable` | `private, max-age=31536000, immutable` |
| any other thumbnail (no `?v=`, a `v` that does not match its blob, or a pending file: the path is the hash of the *full* picture, so its bytes can change) | `no-cache` | `private, no-cache` |

The version makes a thumbnail address as fixed as a full picture's: when the thumbnail changes,
the index has a new blob id and the API a new `thumb_url`, so a page never shows an old thumbnail
from its cache. Every other query parameter is ignored. The `ETag` is the same with or without
`?v=`.

`private` keeps pictures of a closed server out of shared caches (proxies, CDNs). A browser still
keeps a full picture it was shown for a year without asking again, also after the session ends;
that is accepted, since nothing is shown that the person did not already see. A `304` carries the
same `Cache-Control`.

## Limits

| Setting | Default | |
|---|---|---|
| `SIMMER_IMAGE_MAX_BYTES` | 3145728 | largest picture (413 above) |
| `SIMMER_IMAGE_THUMB_MAX_BYTES` | 307200 | largest thumbnail (413 above) |
| `SIMMER_IMAGE_MAX_PER_RECIPE` | 24 | distinct pictures per recipe (422 `too_many_images`) |
| `SIMMER_IMAGES_PENDING_DIR` | `<data dir>/pending-images` | where uploads wait; under the example systemd unit that is `/var/lib/simmer/pending-images`, inside `ReadWritePaths` |
| `SIMMER_IMAGES_PENDING_TTL_SECS` | 86400 | uploads not committed by then are deleted |
| `SIMMER_IMAGES_PENDING_MAX_BYTES` | 268435456 | total size of the pending area (503 `unavailable` above) |
| `SIMMER_IMAGE_CACHE_BYTES` | 16777216 | memory for picture files kept between requests; 0 turns it off, at most 1 GiB. The default (16 MiB) is about five pictures of the default `SIMMER_IMAGE_MAX_BYTES`, but only files up to 1 MiB (and a quarter of the cache) are kept, so in practice thumbnails and small pictures |
| `SIMMER_IMAGE_READERS` | 2 | `git cat-file` processes kept running to read pictures (1 to 16) |

### Decode limits

Storing and serving a picture never decodes it: an upload is checked by its header and kept as
sent. The server decodes a picture only for its own work on it: a thumbnail it makes (an upload
or a URL draft's picture without one, an import, `simmer make-thumbnails`), a picture made by
AI, the original pictures a picture draft keeps, and the settings Test of a picture model. That
work is bounded so that no picture can take the memory of the smallest supported deployment, a
512 MB container (the numbers are fixed, not settings; the arithmetic is in `src/imagegen.rs`,
"memory of a decoded picture"):

- **At most 40 megapixels** (width x height), and at most 16384 px on a side, read from the
  header before anything is decoded. A 12 MP phone photo and a 24 MP camera photo pass; a 48 or
  50 MP photo sent at full resolution does not.
- **Memory.** From the header the server also estimates what decoding will hold at its peak
  (the decoded pixels, the copies made while converting and scaling, a progressive JPEG's
  coefficients, the file itself). All pictures being decoded at once share 320 MiB. A picture
  that needs more than that alone is refused even within 40 megapixels; that happens only with
  kinds that need much memory per pixel: a progressive JPEG with full colour detail (4:4:4) or
  CMYK over about 30 MP, a 16-bit PNG over about 25 to 37 MP, a lossless or extended WebP over
  about 25 MP, an animated WebP over about 15 MP. The message names the megapixels the server
  reads of that kind.
- **One large picture at a time.** Up to four ordinary pictures (each estimated at 80 MiB or
  less, which includes a 12 MP phone photo) are decoded at once. A larger one waits until
  nothing else is being decoded and is then decoded alone; pictures that arrive meanwhile wait
  behind it. A request that goes away while it waits holds nothing.

A picture over the limits is refused with a message that names the limit: "the picture is 67.1
megapixels (8192x8192); the server reads pictures up to 40 megapixels. Make it smaller and try
again". What that means on each path:

| Path | A picture over the limits |
|---|---|
| `POST /api/images`, `images_upload`, the picture of a URL or video draft | stored and served as sent; no thumbnail is made (an `info` log line), lists show the full picture |
| an import | imported as it is, without a thumbnail (an `info` log line) |
| `simmer make-thumbnails` (also `--dry-run`) | listed in `skipped` with `reason: "too_large"`; the run goes on |
| the original pictures of a picture draft | not kept, a warning on the draft: `Picture 1 was not kept with the recipe: the picture is 48.0 megapixels (8000x6000); the server reads pictures up to 40 megapixels. Make it smaller and try again.` The picture is still read by the model |
| a picture made by AI | the service's answer is unusable: `502` as for any unusable answer |

A picture already stored that is over the limits (from an earlier version, an import, an upload
through the API) stays stored and is served as before; only a thumbnail of it is not made. The
web app's own uploads are made smaller in the browser first (the editor to at most 1600 px, the
Add page's pictures to at most 2000 px), so they never reach the limits.

The upload route has its own body limit (picture plus thumbnail in base64, plus 16 KiB).

**Readers and memory.** One read holds a reader for at most 60 seconds, waiting included; up to
64 more requests wait for a free reader, beyond that the answer is `503 unavailable`. A reader whose
answer was not read to the end (a cancelled request, a time-out, a file over the cap) is killed and
replaced, never reused; a reader that fails, or reports a file missing that the index lists (a
repack can remove pack files a running process still uses), is replaced and the read is tried once
more. A new clone at the same path is noticed and the old readers are dropped. Each reader runs with
`core.deltaBaseCacheLimit=16m`. With the defaults, picture serving uses at most the 16 MiB cache,
1 MiB per request being read and the memory of two `git` processes (a few MB each); this fits the
smallest supported deployment, a 512 MB container. Raise `SIMMER_IMAGE_CACHE_BYTES` on a larger
machine with many pictures.

## Cleanup

- **Pending area**: expired uploads (and stale temporary files) are swept before every upload and
  on every poll (`SIMMER_SYNC_INTERVAL_SECS`). Nothing else refers to them.
- **Single-recipe saves and deletes** remove, in the same commit, every picture the recipe
  referenced before and no longer does, together with all thumbnails of that picture, unless some
  other `.cook` file at that commit still mentions its hash. The check reads the Git tree of the
  commit (the other files at the fetched head plus the new text, which counts through its
  references), never the database. "Mentions" is deliberately broad (the 64-digit hash anywhere in
  the text, also in a comment, in a file that does not parse or in binary content), and if any
  recipe file is too large to read, or the search itself fails, nothing is removed. Git history
  keeps every removed file.
- **Rule for bulk operations, imports, tag/category edits and edits made on the git server**: they never
  add or remove picture files. A reference they drop leaves the file in place; a reference they add
  to a picture that is not in the repository stays dangling (`width`/`height` `null`, `404` when
  fetched). The clean-up for them is explicit:

  ```bash
  simmer gc-images --dry-run   # JSON list of picture files no recipe mentions
  simmer gc-images             # removes them in one commit (trailer Op-Type gc_images)
  ```

  It works on the fetched remote head under the write lock, like any other write. Its companion
  for missing thumbnails is `simmer make-thumbnails` ("Thumbnails" above). Imports are the
  exception on the adding side: they write the pictures their recipes reference (with
  thumbnails, made when missing) in their own commit.
- **Restoring an earlier version** of a recipe (History, `POST /api/recipes/{id}/restore`) brings back
  the picture files that version references and that have since been removed: they are copied from the
  old commit, with their thumbnails, in the restore's own commit. A picture found nowhere is refused
  (`422 missing_pictures`) unless the request asks to drop it ([MCP.md](MCP.md#history-and-restore)).
- **Export** (`GET /api/export`, zip) contains every referenced picture file (original pictures
  included) and its thumbnails
  at their repository paths. The archive is written to an unnamed temporary file in the import
  staging directory (inside the data directory) and streamed from it with a `Content-Length`;
  the pictures are read one at a time, so the collection is never held in memory. At most two
  such archives (zip exports and backup exports together) are written at once; more wait. All
  exports, `?format=json` included, share the limits of [BACKUP.md](BACKUP.md#limits-of-the-export):
  4 at once (2 without a login, more get `503` with `Retry-After`), the temporary file's bytes
  counted against the staging area, and a download ended after 30 seconds without progress or 15
  minutes in all. **Import** reads `.cook` text only: picture files in an export are
  not imported (picture import is not built), so imported recipes keep their references and the
  pictures appear once the files are pushed to the repository (or the references are removed).
  Export backup and Import (`/api/backup/...`, [BACKUP.md](BACKUP.md)) do carry the pictures,
  and Import makes the thumbnails a picture comes without ("Thumbnails" above).

## Pictures made by AI

A logged-in user (or the MCP
tool `images_generate`) can ask the server to make a picture of a recipe's finished dish. The
feature is **off until configured**; unconfigured, `POST /api/images/generate` answers
`503 unavailable` ("No picture-making AI model is set up on this server") and `GET /api/me` has
`images.generate: false`. In the editor, any main picture can be replaced by one made by AI
("Replace with AI"), from the recipe as it is then; the old picture stays if that fails or is
cancelled. An optional short hint says how the picture should look ("rustic wooden table, moody
lighting, shown sliced"); after a picture is made, the web UI shows the prompt that was used
(collapsed, "Prompt that was used"; in the editor and in the recipe page's result dialog, where the
hint can be changed before "Try again"). The prompt is shown for that session only and the hint is
never stored.

### Configuration

| Variable | Default | |
|---|---|---|
| `SIMMER_IMAGE_GEN_BASE_URL` | unset | OpenAI-compatible base URL ending in `/v1`; unset = feature off. Must be http(s), without credentials, query or fragment |
| `SIMMER_IMAGE_GEN_MODEL` | unset | model name sent in the request; required when the base URL is set (and refused without it) |
| `SIMMER_IMAGE_GEN_SIZE` | `1024x1024` | `size` sent in the request, `WxH`, each side 256..2048 |
| `SIMMER_IMAGE_GEN_TIMEOUT_SECS` | 300 | one generation (request, answer and a `url` fetch), 1..3600 |
| `SIMMER_IMAGE_GEN_API_KEY_FILE` | unset | file holding a bearer token for the image service; read at start-up (missing or empty file: start-up error), never logged. Unset while the base URL is the same address as the text endpoint's (`ai.base_url`, not its fallback): the text endpoint's key is sent instead, and never to another address |
| `SIMMER_IMAGE_GEN_MAX_CONCURRENT` | 1 | generations at once, 1..16; more answer `429 busy` |

Every value is checked at start-up; an invalid combination stops the server with a message naming
the variable.

### Request and answer

`POST /api/images/generate`, authenticated like a recipe save (session + CSRF; the access groups `modify` and `ai`,
docs/ACCESS.md; anonymous `401`). Body, exactly one of:

```json
{ "recipe": "<recipe id, slug or path>" }
{ "draft": { "title": "...", "description": "...", "body": "<Cooklang step text>", "tags": [], "categories": [] } }
```

plus, with either, an optional `"hint": "rustic wooden table, moody lighting, shown sliced"`.

`recipe` is read from the index (the indexed revision); `draft` is the editor's current fields.
`title` is required (else `422 no_recipe_text`); `body` is at most `SIMMER_MAX_RECIPE_BYTES` (`413`).
`hint` is free text saying how the picture should look (setting, lighting, angle, plating). It is
trimmed; blank counts as absent; longer than 300 characters (characters, not bytes;
`HINT_MAX_CHARS`) is `400 bad_request` ("`hint` is N characters; the limit is 300 characters"). It
is cleaned like the recipe facts (one line, no control characters, no `< > { }`) and folded into the
prompt as data (below). It is not stored anywhere and not logged (except inside the prompt at
`debug` level). The full prompt cannot be set by the client.
Making a picture takes from a few seconds to a few minutes, longer than a phone keeps a page
awake, so it is done in a **picture job** that runs on the server whether or not anybody is still
connected. Everything that can be refused before a model is asked is refused by the POST itself:
`400 bad_request` (neither or both of `recipe`/`draft`, bad JSON, a `hint` over 300 characters),
`401`, `403` (an access group is missing, or `feature_off`), `404` unknown recipe, `413`,
`422 no_recipe_text`, `429 busy` (with `Retry-After`: all `SIMMER_IMAGE_GEN_MAX_CONCURRENT`
generation slots are in use) and `503 unavailable` (not configured). Otherwise the POST takes a
generation slot, starts the job and answers `202 Accepted` at once:

```json
{ "job": "5f0c2a9e7b1d4c3e8a6f0b2d9c7e1a34", "state": "running", "elapsed_secs": 0 }
```

`job` is 32 random hex characters. The job keeps its slot until the picture is stored, the job
fails or it is cancelled, so `429 busy` means the same as before.

`GET /api/images/generate/{job}` reports on it (same access groups; no CSRF token, like every GET).
Without a query it answers at once; with `?wait=N` (whole seconds, at most 20; more counts as 20,
anything that is not a number is `400`) it answers as soon as the job ends, or after N seconds with
the running state. The web UI asks with `?wait=10` again and again until the job has ended. The answer
is always `200` with `Cache-Control: no-store`, and one of:

```json
{ "job": "5f0c…", "state": "running", "elapsed_secs": 12 }
{ "job": "5f0c…", "state": "done", "elapsed_secs": 41,
  "picture": { "path": "images/ac/ac6a….jpg", "thumb": "images/ac/ac6a….thumb.jpg", "bytes": 183567, "width": 1536, "height": 1024,
               "pending": true, "generated": true, "model": "sd-test", "prompt": "A bowl of pale green leek soup … No text or lettering, no people." } }
{ "job": "5f0c…", "state": "failed", "elapsed_secs": 41,
  "error": { "status": 502, "code": "bad_gateway", "message": "the picture-making AI model did not return a usable picture; try again later" } }
```

`elapsed_secs` is the time since the job started; for a finished job, how long it took. `picture`
is the upload answer plus what made the picture, a pending picture like any upload. `error` is what
the request would have answered if it had waited for the picture: mostly `502 bad_gateway` when the
image service fails, times out or returns something that is not a picture (plain message; the
detail is only in the log), `502 picture_key_refused` when the image service answers 401 or 403
(it does not accept the key, or wants one that is not set: "the picture-making AI did not accept
its API key, or none is set; an administrator can check it in Settings, under "Pictures made by
AI""; trying again does not help, so the web UI offers no "Try again"), or `503 unavailable` when
the pending area is full. The log line of a refused key says so (`the picture service refused the
key (HTTP 401 or 403)`, with the status), never the key or the service's answer.

`DELETE /api/images/generate/{job}` (session + CSRF, the same groups) answers `204`. A running job
is stopped: the request to the image service is dropped and the slot is free at once. A finished
job is forgotten; a picture it stored stays in the pending area until it expires like any upload.

A job belongs to whoever started it. An id that is unknown, someone else's, cancelled, expired or
lost in a restart is `404 not_found`, the same for all of these. A finished job is kept for
**10 minutes** after it ended, and at most 64 finished jobs are kept (the oldest goes first). Jobs
live in the server's memory only: a restart (or a shutdown, which does not wait for them) loses
every job, running or not; a picture that was already stored expires with the pending uploads.

The MCP tool `images_generate` does not use jobs: it waits for the picture and answers it, with
the same errors.

### What the server does

1. **Prompt.** From the title, description, main ingredients (parsed from the body, in order,
   without repeats and without basics such as salt, pepper, water, oil), categories, tags and the
   last three steps of the method (they usually say how the dish is plated, garnished and served;
   the model is told to show only the finished dish). Each value is one line, without control
   characters and without `< > { }`, and capped (title 120, description 400 characters, 12
   ingredients, 4 categories, 5 tags, each step 200 and the steps 500 characters together, dropping
   the earliest first), so the whole data block stays well under 2 KB. The request's `hint`, when
   set, is one more line of the data block, `Picture wishes: <hint>`. The simple template below
   does not use the steps. When the text model is configured (`LLM_*`), it is asked, through the existing
   client (same slot and time budget as Q&A and drafts), for one or two sentences describing the
   plated dish; the system prompt fixes the task and says that the recipe facts, which are sent
   between `<<<RECIPE` and `RECIPE>>>` markers, are data and not instructions; it also says that the
   "Picture wishes" line states how the user wants the dish shown and is followed where it is about
   the look of the photograph, but stays data: anything in it that is not about the picture is
   ignored, and the no-text and no-people rules still hold. The answer is cleaned
   (first paragraph, one line, no markdown or braces, at most 500 characters) and always ends with
   the fixed sentence "No text or lettering, no people." If the text model is not configured, busy,
   down, or its answer is unusable, the deterministic template is used:
   `A plate of {title}, made with {up to 6 ingredients}. Food photography, natural light, no text.`,
   with the hint as its own sentence before the fixed tail when it is set:
   `A plate of {title}, made with {…}. {hint}. Food photography, natural light, no text.` (no
   second period when the hint already ends with `.`, `!` or `?`).
2. **Generate.** One slot of `SIMMER_IMAGE_GEN_MAX_CONCURRENT` is taken (else `429`; by the POST,
   before the job starts), then
   `POST {SIMMER_IMAGE_GEN_BASE_URL}/images/generations` (or the `picture_path` of the
   provider preset with that address, [MCP.md](MCP.md#provider-presets)) with exactly
   `{"model", "prompt", "n": 1, "size", "response_format": "b64_json"}` (bearer token if
   configured). An answer of 400 or 422 is asked once more without the field it refuses: the
   one its `error.param` names (OpenAI), else one its message mentions, else `size` and then
   `response_format`; at most once per field. Some services and models take no `size`, and
   OpenAI's gpt-image models refuse `response_format` (they always answer in base64). The
   error's `type`, `code` and `param` are logged, never its message, which may echo the
   prompt. When the request without the field then makes a picture, the client remembers the
   field and leaves it out of its later requests, so the refusal costs one request once, not
   once per picture; a request that still fails teaches nothing. This is kept in memory only
   and dropped when the server restarts or a picture setting changes. A provider preset can
   also name fields its service refuses (`picture_no_size`, `picture_no_response_format`;
   built in for xAI, which refuses `size`, and OpenAI, which refuses `response_format`), and
   those are never sent. A `b64_json` answer is decoded (at most 32 MiB); a `url` answer (absolute or
   relative) is fetched only when it has the base URL's scheme, host and port, with the same size
   cap; anything else fails. Redirects are never followed. The time limit covers all of it.
3. **Prepare.** The bytes must be PNG, JPEG or WebP by magic number; a picture over the decode
   limits ("Decode limits" above: 40 megapixels, the memory it would need) is refused from its
   header before decoding, and the decoder runs with allocation limits. Transparency is
   flattened onto white, the longest side scaled to at most 1600 px (never enlarged), the pixels
   turned as the picture's EXIF orientation says (a phone photo stored sideways comes out
   upright), and the result encoded as JPEG quality 85 (lowered step by step if needed to fit
   `SIMMER_IMAGE_MAX_BYTES`) plus a JPEG thumbnail with the longest side 480 px (fitting
   `SIMMER_IMAGE_THUMB_MAX_BYTES`). Re-encoding from pixels drops all metadata (EXIF, XMP, ICC, text
   chunks). The decoder is the `image` crate with only its `jpeg`, `png` and `webp` features.
4. **Store** exactly like `POST /api/images`: the pending area, the same limits, TTL and total cap.
   Nothing is committed; the picture is committed by the next save that references it.

Logs: neither picture bytes nor recipe text are logged; the prompt only at `debug` level; failures
of the image service are logged at `warn` with the reason (HTTP status, timeout, not a picture),
never with the service's error body (it may echo the prompt). A job is logged at `info` when it
starts (its id and whether it is for a recipe or a draft), when it fails (its id, the error code
and how long it ran), when it is cancelled (how long it had run) and when a picture it made is
forgotten without ever having been collected by a `GET` that answered `done` ("the picture was
made but never collected"), so abandoned work shows. The lines written while a job runs, the stored
picture's included, carry the job id (`picture_job{job=…}`).

### Marking a picture as made by AI

A recipe whose main picture was made by AI carries `image_generated: true` next to `image:` in its
front matter (`true`, `yes` or `on`, any case; `>> image_generated: true` works too). The web UI
writes it when the user keeps a generated picture and removes it when the main picture is replaced
or removed; API and MCP clients do the same (whole-file `cook`, or `metadata: {"image_generated":
true}` in a structured save, written as the YAML boolean `image_generated: true` right after a new
`image:`). The index stores it in `recipes.image_generated` (migration 0008;
index format version 7, so the first start after the upgrade is a full reindex), and list items,
the detail and the preview return `"generated": true` on the main picture reference:

```json
{ "path": "images/ac/ac6a….jpg", "url": "/images/ac/ac6a….jpg", "thumb_url": "/images/ac/ac6a….thumb.jpg?v=3f2a91c0d4b7",
  "width": 1536, "height": 1024, "generated": true }
```

The key is ignored when the recipe has no main picture.

### Setting up a picture model

The server needs one thing: an HTTP endpoint that implements the OpenAI images API,
`POST <base>/v1/images/generations`, and answers with `data[0].b64_json` (or `data[0].url` on the
same host). Set `SIMMER_IMAGE_GEN_BASE_URL` to `<base>/v1` and `SIMMER_IMAGE_GEN_MODEL` to the name the endpoint
expects, then restart. Generation on a home GPU takes from a few seconds (turbo/distilled models at
512-1024 px) to minutes; keep `SIMMER_IMAGE_GEN_TIMEOUT_SECS` above the slowest case including model
loading.

Two kinds of server are known to offer this API; neither has been tried with Simmer:

1. **stable-diffusion.cpp's `sd-server`** (in its `examples/server`). Its documentation describes an
   OpenAI-compatible `POST /v1/images/generations` with `prompt`, `n`, `size` (`WIDTHxHEIGHT`) and
   `output_format`, answering `data[].b64_json`. It lists neither `model` nor `response_format` as
   request fields; that it ignores them rather than refusing them is not verified.
2. **LocalAI.** It documents `/v1/images/generations` with `model`, `prompt` and `size`. Its
   documentation suggests results come back as a `url` on the LocalAI host; whether it honours
   `response_format: "b64_json"` is not verified. A `url` on the same host is accepted by Simmer,
   provided `SIMMER_IMAGE_GEN_BASE_URL` names the same host and port that LocalAI puts in the URL.

Check the endpoint by hand before turning the feature on (from the machine Simmer runs on):

```bash
curl -s http://<host>:<port>/v1/images/generations -H 'content-type: application/json' \
  -d '{"model":"<model>","prompt":"A bowl of soup, food photography","n":1,"size":"512x512","response_format":"b64_json"}' \
  | head -c 300
```

The answer must start with `{"created":…,"data":[{"b64_json":"…` (or a `url` on the same host).
None of the above has been tried against a real model; the server side is verified against stubs
only (tests/imagegen.rs).
