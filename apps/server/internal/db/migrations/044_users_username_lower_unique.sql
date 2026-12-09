-- +goose Up

-- Usernames become unique regardless of letter case, so "Alice" and "alice"
-- can no longer coexist as lookalikes in the share-recipient picker.
--
-- Existing data may already contain such pairs. Fail with a readable message
-- instead of a bare unique-violation: an administrator has to decide which
-- account keeps the name.
-- +goose StatementBegin
DO $$
DECLARE
    clashes TEXT;
BEGIN
    SELECT string_agg(names, E'\n') INTO clashes FROM (
        SELECT string_agg(username, ', ' ORDER BY username) AS names
        FROM users
        GROUP BY lower(username)
        HAVING count(*) > 1
    ) d;
    IF clashes IS NOT NULL THEN
        RAISE EXCEPTION E'migration 044: usernames that differ only in letter case exist; rename all but one of each group (UPDATE users SET username = ... WHERE ...) and start the server again:\n%', clashes;
    END IF;
END
$$;
-- +goose StatementEnd

CREATE UNIQUE INDEX idx_users_username_lower ON users (lower(username));

-- +goose Down
DROP INDEX IF EXISTS idx_users_username_lower;
