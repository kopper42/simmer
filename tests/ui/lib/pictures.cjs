'use strict';
// Recipe pictures for the stub API, shaped like docs/IMAGES.md:
// - the fixture pictures (tests/ui/fixtures/images, drawn food stand-ins made with canvas; see
//   manifest.json) stand for pictures already in the recipes repository;
// - refOf(path) builds the API's picture reference object
//   { path, url, thumb_url, width, height };
// - sniff(buf) reads the type, width and height from the header (magic number), as the server does;
// - BROKEN is a well-formed picture path the store "knows" but GET /images/... answers 404 for
//   (to test the placeholder that replaces a picture that fails to load).

const fs = require('node:fs');
const path = require('node:path');

const DIR = path.resolve(__dirname, '../fixtures/images');
const MANIFEST = require('../fixtures/images/manifest.json');
const PATH_RE = /^images\/([0-9a-f]{2})\/([0-9a-f]{64})\.(jpg|png|webp)$/;
const URL_RE = /^\/images\/([0-9a-f]{2})\/([0-9a-f]{64})(\.thumb)?\.(jpg|png|webp)$/;
const EXT = { 'image/jpeg': 'jpg', 'image/png': 'png', 'image/webp': 'webp' };
const TYPE = { jpg: 'image/jpeg', png: 'image/png', webp: 'image/webp' };
const BROKEN = 'images/de/' + 'deadbeef'.repeat(8) + '.jpg';
/** GET /api/me `images` defaults (the contract). */
const IMAGE_LIMITS = Object.freeze({ max_bytes: 3145728, max_thumb_bytes: 307200, max_per_recipe: 24, types: ['image/jpeg', 'image/png', 'image/webp'] });

/** The repository's pictures: path -> { file, thumbFile, thumb, width, height }. */
const REPO = new Map();
for (const [name, m] of Object.entries(MANIFEST)) {
  REPO.set(m.path, { name, file: path.join(DIR, name + '.jpg'), thumbFile: path.join(DIR, name + '.thumb.jpg'), thumb: m.thumb, width: m.width, height: m.height });
}
/** Fixture picture path by scene name ('pasta', 'bread', 'soup', 'salad', 'pancakes', 'garlic-pan', 'pot', 'plated'). */
const pic = (name) => MANIFEST[name].path;

/** True when `v` is a repository picture path (anything else in image/images is "external"). */
const isPicturePath = (v) => typeof v === 'string' && PATH_RE.test(v);

/**
 * Type, width and height from the first bytes (JPEG SOFn, PNG IHDR, WebP VP8/VP8L/VP8X), or null.
 * @param {Buffer} b
 */
function sniff(b) {
  if (b.length > 24 && b.readUInt32BE(0) === 0x89504e47) return { type: 'image/png', width: b.readUInt32BE(16), height: b.readUInt32BE(20) };
  if (b.length > 4 && b[0] === 0xff && b[1] === 0xd8) {
    let i = 2;
    while (i + 9 < b.length) {
      if (b[i] !== 0xff) { i++; continue; }
      const marker = b[i + 1];
      const len = b.readUInt16BE(i + 2);
      if (marker >= 0xc0 && marker <= 0xcf && ![0xc4, 0xc8, 0xcc].includes(marker)) return { type: 'image/jpeg', width: b.readUInt16BE(i + 7), height: b.readUInt16BE(i + 5) };
      i += 2 + len;
    }
    return { type: 'image/jpeg', width: null, height: null };
  }
  if (b.length > 30 && b.toString('ascii', 0, 4) === 'RIFF' && b.toString('ascii', 8, 12) === 'WEBP') {
    const kind = b.toString('ascii', 12, 16);
    if (kind === 'VP8X') return { type: 'image/webp', width: 1 + b.readUIntLE(24, 3), height: 1 + b.readUIntLE(27, 3) };
    if (kind === 'VP8L') { const v = b.readUInt32LE(21); return { type: 'image/webp', width: 1 + (v & 0x3fff), height: 1 + ((v >> 14) & 0x3fff) }; }
    if (kind === 'VP8 ') return { type: 'image/webp', width: b.readUInt16LE(26) & 0x3fff, height: b.readUInt16LE(28) & 0x3fff };
    return { type: 'image/webp', width: null, height: null };
  }
  return null;
}

module.exports = { DIR, MANIFEST, REPO, PATH_RE, URL_RE, EXT, TYPE, BROKEN, IMAGE_LIMITS, pic, isPicturePath, sniff, fs };
