-- +goose Up

-- Lookups by path that include tombstones (stat, marking a folder deleted) had
-- only the single-column root index to use and read every row of the root. The
-- composite one serves them and everything idx_files_sync_root did.
CREATE INDEX idx_files_sync_root_path ON files (sync_root_id, path text_pattern_ops);
DROP INDEX idx_files_sync_root;

-- A root the statistics do not know yet is estimated at one row. The planner
-- then takes any index on sync_root_id and filters the whole root, on every
-- execution of a cached statement. The default analyzes only after a tenth of
-- the table has changed, which on a large table hides whole roots for long.
ALTER TABLE files SET (autovacuum_analyze_scale_factor = 0.01);
ANALYZE files;

-- +goose Down

ALTER TABLE files RESET (autovacuum_analyze_scale_factor);
CREATE INDEX idx_files_sync_root ON files (sync_root_id);
DROP INDEX idx_files_sync_root_path;
