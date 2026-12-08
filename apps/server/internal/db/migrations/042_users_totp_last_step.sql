-- +goose Up

-- Last accepted TOTP time step; a code from that step or earlier is rejected,
-- so a code cannot be replayed inside its validity window. NULL = none yet.
ALTER TABLE users ADD COLUMN totp_last_step BIGINT;

-- +goose Down
ALTER TABLE users DROP COLUMN totp_last_step;
