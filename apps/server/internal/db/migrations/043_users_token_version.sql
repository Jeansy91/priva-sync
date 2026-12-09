-- +goose Up

-- Per-user session generation. Access tokens carry the value they were issued
-- under and are rejected once it no longer matches, so deactivating an
-- account, changing its role or resetting its password ends the 15-minute
-- access tokens at once instead of when they expire.
ALTER TABLE users ADD COLUMN token_version BIGINT NOT NULL DEFAULT 0;

-- +goose Down
ALTER TABLE users DROP COLUMN token_version;
