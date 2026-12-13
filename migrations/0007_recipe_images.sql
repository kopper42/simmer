-- Recipe pictures (docs/IMAGES.md).
--
-- Pictures are files in the recipes repository (`images/<hh>/<sha256>.<ext>`, thumbnails
-- `<sha256>.thumb.<ext>`); recipes reference them from their text. Both tables below are a
-- rebuildable projection of the repository like the recipe tables:
--   * recipes.image_path: the main picture (front matter `image`), for list queries;
--   * recipe_images: every picture reference of a recipe (main, gallery, step);
--   * image_files: the picture files present at the indexed commit, with the width and
--     height read from the file header.
-- The indexer's format version is bumped to 6, so the next reindex is a full one and fills
-- all of this from Git.

ALTER TABLE recipes ADD COLUMN image_path text;

CREATE TABLE recipe_images (
    recipe_path   text NOT NULL REFERENCES recipes(path) ON DELETE CASCADE ON UPDATE CASCADE,
    role          text NOT NULL CHECK (role IN ('main', 'gallery', 'step')),
    position      integer NOT NULL,                 -- order within the role (gallery order; order within a step)
    step_position integer,                          -- 0-based step, for role 'step'
    image_path    text NOT NULL,
    hash          text NOT NULL
);
CREATE UNIQUE INDEX recipe_images_key ON recipe_images (recipe_path, role, COALESCE(step_position, -1), position);
CREATE INDEX recipe_images_hash ON recipe_images (hash);

CREATE TABLE image_files (
    path      text PRIMARY KEY,                     -- repository path images/<hh>/<file>
    hash      text NOT NULL,                        -- sha256 of the FULL picture (from the name)
    is_thumb  boolean NOT NULL,
    blob_sha  text NOT NULL,
    bytes     bigint NOT NULL,
    width     integer,                              -- NULL when the header could not be read
    height    integer
);
CREATE INDEX image_files_hash ON image_files (hash);

DELETE FROM repo_state WHERE key = 'index_format_version';
