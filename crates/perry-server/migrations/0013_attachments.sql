-- Files that users upload for prompts (WI-071). The runner keeps the bytes in the workspace
-- volume (`<ws_root>/.perry/attachments/<id>/<name>`). A row has the metadata.
CREATE TABLE attachments (
    id           TEXT PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces (id) ON DELETE CASCADE,
    name         TEXT NOT NULL,
    size         INTEGER NOT NULL,
    mime         TEXT NOT NULL,
    path         TEXT NOT NULL,
    created_by   TEXT NOT NULL,
    created_at   TEXT NOT NULL
);

-- The files of a prompt, in the order that the user gave them. A file stays after the archive
-- or the delete of a session: other prompts can use it too.
CREATE TABLE prompt_attachments (
    prompt_id     TEXT NOT NULL REFERENCES session_prompts (id) ON DELETE CASCADE,
    attachment_id TEXT NOT NULL REFERENCES attachments (id) ON DELETE CASCADE,
    position      INTEGER NOT NULL,
    PRIMARY KEY (prompt_id, attachment_id)
);
