-- WI-164 (design-v11 section 3.1): metadata of SSH keys. The private key is a secret with
-- the name `ssh.<name>` (table `secrets`), in the same scope and with the same owner.
-- The table is new, so an old server ignores it. The triggers remove the rows of a deleted
-- workspace or user, like the triggers of `secrets`.
CREATE TABLE ssh_keys (
    id               TEXT NOT NULL PRIMARY KEY,
    scope            TEXT NOT NULL CHECK (scope IN ('global', 'workspace', 'user')),
    owner_id         TEXT,
    name             TEXT NOT NULL,
    key_type         TEXT NOT NULL,
    public_key       TEXT NOT NULL,
    fingerprint      TEXT NOT NULL,
    has_passphrase   INTEGER NOT NULL DEFAULT 0,
    created_at       TEXT NOT NULL,
    updated_at       TEXT NOT NULL,
    CHECK ((scope = 'global' AND owner_id IS NULL)
        OR (scope <> 'global' AND owner_id IS NOT NULL))
);
CREATE UNIQUE INDEX uq_ssh_keys_global_name
    ON ssh_keys (name) WHERE scope = 'global';
CREATE UNIQUE INDEX uq_ssh_keys_owned_name
    ON ssh_keys (scope, owner_id, name) WHERE scope <> 'global';

CREATE TRIGGER trg_workspace_delete_ssh_keys AFTER DELETE ON workspaces
BEGIN
    DELETE FROM ssh_keys WHERE scope = 'workspace' AND owner_id = OLD.id;
END;

CREATE TRIGGER trg_user_delete_ssh_keys AFTER DELETE ON users
BEGIN
    DELETE FROM ssh_keys WHERE scope = 'user' AND owner_id = OLD.id;
END;
