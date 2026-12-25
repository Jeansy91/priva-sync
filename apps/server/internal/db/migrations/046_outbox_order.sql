-- +goose Up

-- Enqueue order across groups (ADR-0101): storage rows on overlapping paths run
-- in this order. created_at is the start of a transaction, which may have waited
-- for the root lock, and next_attempt_at moves with every retry.
CREATE SEQUENCE outbox_ord_seq;
ALTER TABLE outbox ADD COLUMN ord BIGINT;

UPDATE outbox o SET ord = n.ord
FROM (
    SELECT id, row_number() OVER (ORDER BY created_at, seq, id) AS ord
    FROM outbox WHERE done_at IS NULL
) n
WHERE o.id = n.id;

SELECT setval('outbox_ord_seq', COALESCE((SELECT MAX(ord) FROM outbox), 0) + 1, FALSE);
ALTER TABLE outbox ALTER COLUMN ord SET DEFAULT nextval('outbox_ord_seq');
ALTER SEQUENCE outbox_ord_seq OWNED BY outbox.ord;

CREATE INDEX idx_outbox_pending_ord ON outbox (ord) WHERE done_at IS NULL;
CREATE INDEX idx_outbox_failed ON outbox (ord) WHERE done_at IS NULL AND attempts > 0;

-- +goose Down

DROP INDEX IF EXISTS idx_outbox_failed;
DROP INDEX IF EXISTS idx_outbox_pending_ord;
ALTER TABLE outbox DROP COLUMN IF EXISTS ord;
