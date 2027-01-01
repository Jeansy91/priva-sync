-- +goose Up

-- How a root is presented: a normal sync folder or the root of a mobile device
-- (ADR-0107). Display only, nothing else depends on it.
ALTER TABLE sync_roots ADD COLUMN kind TEXT NOT NULL DEFAULT 'folder'
    CONSTRAINT sync_roots_kind_check CHECK (kind IN ('folder', 'device'));

-- +goose Down

ALTER TABLE sync_roots DROP COLUMN kind;
