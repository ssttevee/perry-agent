-- Thread links (WI-072, design-v5 section 7.1). A prompt of a session can link other threads
-- of the same workspace. The pair is unique: a second link to the same target replaces the
-- delivery data of the first. A link stays after the prompt. `delivery_id` names the custom
-- message `perry-thread-links` that told pi about the link. The row is delivered when
-- `delivered_at` is set. A target that goes away takes its links with it.
CREATE TABLE session_links (
    session_id        TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    target_session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    created_by        TEXT NOT NULL REFERENCES users(id),
    created_at        TEXT NOT NULL,
    prompt_id         TEXT,
    delivery_id       TEXT NOT NULL,
    delivered_at      TEXT,
    PRIMARY KEY (session_id, target_session_id)
);

CREATE INDEX session_links_target ON session_links (target_session_id);
CREATE INDEX session_links_delivery ON session_links (delivery_id);
