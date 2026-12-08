CREATE TABLE pilot_revoked_sessions (
    token_fingerprint BYTEA PRIMARY KEY CHECK (octet_length(token_fingerprint) = 32),
    expires_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX pilot_revoked_sessions_expiry ON pilot_revoked_sessions (expires_at);
