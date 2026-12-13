-- Pictures made by AI (docs/IMAGES.md, "Pictures made by AI").
--
-- A recipe whose main picture was made by AI carries `image_generated: true` in its front
-- matter; the index keeps it next to recipes.image_path so list queries can return
-- `image.generated`. Like every index column it is a projection of the repository: the
-- indexer's format version is bumped to 7 and the marker below is cleared, so the first start
-- after the upgrade is a full reindex that fills it from Git.

ALTER TABLE recipes ADD COLUMN image_generated boolean NOT NULL DEFAULT false;

DELETE FROM repo_state WHERE key = 'index_format_version';
