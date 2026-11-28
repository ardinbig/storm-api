-- Existing station users retain ordinary privileges. Preserve the seeded
-- root account's role without changing its ID, username, or password.
ALTER TABLE users ADD COLUMN role TEXT NOT NULL DEFAULT 'user';
UPDATE users SET role = 'superadmin' WHERE username = 'suadmin';
ALTER TABLE users ADD CONSTRAINT users_valid_role
    CHECK (role IN ('user', 'admin', 'superadmin'));
ALTER TABLE users ADD CONSTRAINT users_reserved_superadmin
    CHECK ((username = 'suadmin') = (role = 'superadmin'));
