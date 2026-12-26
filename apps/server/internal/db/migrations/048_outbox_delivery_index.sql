-- +goose Up

-- Downloads ask whether a pending storage row still touches a path (ADR-0104).
-- Open rows are few compared with the done ones but can be tens of thousands
-- after a bulk upload, so the lookup goes by root and path.
CREATE INDEX idx_outbox_delivery_to ON outbox
    ((payload->>'root_id'), (lower(payload->>'to') COLLATE "C"))
    WHERE done_at IS NULL AND kind IN ('storage_rename', 'storage_copy', 'storage_trash', 'storage_untrash');
CREATE INDEX idx_outbox_delivery_from ON outbox
    ((payload->>'root_id'), (lower(payload->>'from') COLLATE "C"))
    WHERE done_at IS NULL AND kind IN ('storage_rename', 'storage_trash', 'storage_untrash');

-- +goose Down

DROP INDEX IF EXISTS idx_outbox_delivery_from;
DROP INDEX IF EXISTS idx_outbox_delivery_to;
