-- +goose Up

-- Failed second-factor attempts (TOTP / backup code), kept apart from
-- login_attempts: they are counted per user, not per typed username, and each
-- row remembers the 2FA session token (its jti) it was made with so a session
-- can be retired after a few misses.
CREATE TABLE second_factor_failures (
    id         BIGSERIAL   PRIMARY KEY,
    user_id    UUID        NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    session_id TEXT        NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX idx_second_factor_failures_user    ON second_factor_failures (user_id, created_at DESC);
CREATE INDEX idx_second_factor_failures_session ON second_factor_failures (session_id);

-- +goose Down
DROP TABLE IF EXISTS second_factor_failures;
