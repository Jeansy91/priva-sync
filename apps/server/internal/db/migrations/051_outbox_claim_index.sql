-- +goose Up

-- Claim and delivery check must not depend on row estimates (ADR-0108). Statistics taken on an
-- empty queue say that nothing is pending, and any partial index on
-- done_at IS NULL then looked equally good, which made the claim quadratic.
-- Lookups through these expressions can only use the index built for them.
-- All of them hold pending rows only; building them reads the table once each.
CREATE INDEX idx_outbox_open_ord ON outbox
    ((CASE WHEN done_at IS NULL THEN ord END))
    WHERE (CASE WHEN done_at IS NULL THEN ord END) IS NOT NULL;
CREATE INDEX idx_outbox_open_group ON outbox
    ((CASE WHEN done_at IS NULL THEN group_id END), seq)
    WHERE (CASE WHEN done_at IS NULL THEN group_id END) IS NOT NULL;
CREATE INDEX idx_outbox_open_delivery_to ON outbox
    ((CASE WHEN done_at IS NULL THEN payload->>'root_id' END), (lower(payload->>'to') COLLATE "C"))
    WHERE (CASE WHEN done_at IS NULL THEN payload->>'root_id' END) IS NOT NULL
      AND kind IN ('storage_rename', 'storage_copy', 'storage_trash', 'storage_untrash');
CREATE INDEX idx_outbox_open_delivery_from ON outbox
    ((CASE WHEN done_at IS NULL THEN payload->>'root_id' END), (lower(payload->>'from') COLLATE "C"))
    WHERE (CASE WHEN done_at IS NULL THEN payload->>'root_id' END) IS NOT NULL
      AND kind IN ('storage_rename', 'storage_trash', 'storage_untrash');
DROP INDEX idx_outbox_pending;
DROP INDEX idx_outbox_group_pending;
DROP INDEX idx_outbox_delivery_to;
DROP INDEX idx_outbox_delivery_from;

-- +goose Down

CREATE INDEX idx_outbox_pending ON outbox (next_attempt_at) WHERE done_at IS NULL;
CREATE INDEX idx_outbox_group_pending ON outbox (group_id, seq) WHERE done_at IS NULL;
CREATE INDEX idx_outbox_delivery_to ON outbox
    ((payload->>'root_id'), (lower(payload->>'to') COLLATE "C"))
    WHERE done_at IS NULL AND kind IN ('storage_rename', 'storage_copy', 'storage_trash', 'storage_untrash');
CREATE INDEX idx_outbox_delivery_from ON outbox
    ((payload->>'root_id'), (lower(payload->>'from') COLLATE "C"))
    WHERE done_at IS NULL AND kind IN ('storage_rename', 'storage_trash', 'storage_untrash');
DROP INDEX idx_outbox_open_delivery_from;
DROP INDEX idx_outbox_open_delivery_to;
DROP INDEX idx_outbox_open_group;
DROP INDEX idx_outbox_open_ord;
