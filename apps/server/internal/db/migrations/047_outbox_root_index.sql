-- +goose Up

-- While a storage row has failed, the worker reads the pending rows of the
-- affected sync roots before every claim (ADR-0103).
CREATE INDEX idx_outbox_storage_failed_root ON outbox ((COALESCE(payload->>'root_id', '')))
    WHERE done_at IS NULL AND attempts > 0 AND starts_with(kind, 'storage_');
CREATE INDEX idx_outbox_storage_pending_root ON outbox ((COALESCE(payload->>'root_id', '')), ord)
    WHERE done_at IS NULL AND starts_with(kind, 'storage_');

-- +goose Down

DROP INDEX IF EXISTS idx_outbox_storage_pending_root;
DROP INDEX IF EXISTS idx_outbox_storage_failed_root;
