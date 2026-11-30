//! Thread links of the prompt box (WI-072, design-v5 section 7).
//!
//! A user adds links to other threads of a workspace before a prompt. The links are client
//! state only: nothing goes to the server until the prompt, which carries them
//! (`Store::send_prompt_with_links`). The store keeps the pending links of each session so that
//! the "Merge back" button of a side chat tab can add a link for the prompt box of the parent
//! while the parent pane is not open.
//!
//! The list has no duplicates and keeps the order of the calls. A change gives
//! [`Change::SessionView`](crate::Change::SessionView) for the session.

use perry_protocol::SessionId;

use crate::ids::SessionKey;
use crate::store::{Change, ClientStore};

impl ClientStore {
    /// Add a link for the next prompt of `session`. Returns false when the link exists, or when
    /// it points to the session itself.
    pub fn add_pending_link(&self, session: SessionKey, target: SessionId) -> bool {
        if session.id == target {
            return false;
        }
        let added = {
            let mut all = self.inner.pending_links.lock().unwrap();
            let list = all.entry(session).or_default();
            if list.contains(&target) {
                false
            } else {
                list.push(target);
                true
            }
        };
        if added {
            self.inner.notify(Change::SessionView(session));
        }
        added
    }

    /// Remove one pending link. Returns false when it was not there.
    pub fn remove_pending_link(&self, session: SessionKey, target: SessionId) -> bool {
        let removed = {
            let mut all = self.inner.pending_links.lock().unwrap();
            let Some(list) = all.get_mut(&session) else {
                return false;
            };
            let before = list.len();
            list.retain(|id| *id != target);
            let removed = list.len() != before;
            if list.is_empty() {
                all.remove(&session);
            }
            removed
        };
        if removed {
            self.inner.notify(Change::SessionView(session));
        }
        removed
    }

    /// The pending links of a session, in the order that they were added.
    pub fn pending_links(&self, session: SessionKey) -> Vec<SessionId> {
        self.inner
            .pending_links
            .lock()
            .unwrap()
            .get(&session)
            .cloned()
            .unwrap_or_default()
    }

    /// Remove the links that a prompt carried. A link that the user added while the request
    /// ran stays for the next prompt.
    pub fn clear_sent_links(&self, session: SessionKey, sent: &[SessionId]) {
        let changed = {
            let mut all = self.inner.pending_links.lock().unwrap();
            let Some(list) = all.get_mut(&session) else {
                return;
            };
            let before = list.len();
            list.retain(|id| !sent.contains(id));
            let changed = list.len() != before;
            if list.is_empty() {
                all.remove(&session);
            }
            changed
        };
        if changed {
            self.inner.notify(Change::SessionView(session));
        }
    }

    /// Send a prompt with the pending links of the session. The links leave the list when the
    /// server accepted the prompt. On an error they stay (the user decides about a second try).
    pub async fn send_prompt_with_pending_links(
        &self,
        key: SessionKey,
        text: &str,
        behavior: perry_protocol::PromptBehavior,
        images: Vec<perry_protocol::rest::ImageInput>,
    ) -> crate::Result<()> {
        self.send_prompt_with_pending_extras(key, text, behavior, images, Vec::new())
            .await
    }

    /// [`ClientStore::send_prompt_with_pending_links`] with uploaded files (`attachments` are
    /// the ids that `upload_attachment` gave). The files go with any behavior.
    pub async fn send_prompt_with_pending_extras(
        &self,
        key: SessionKey,
        text: &str,
        behavior: perry_protocol::PromptBehavior,
        images: Vec<perry_protocol::rest::ImageInput>,
        attachments: Vec<String>,
    ) -> crate::Result<()> {
        // The server refuses links on a steer or a follow-up. Send those without links.
        let links = if behavior == perry_protocol::PromptBehavior::Prompt {
            self.pending_links(key)
        } else {
            Vec::new()
        };
        self.send_prompt_with_extras(key, text, behavior, images, links.clone(), attachments)
            .await?;
        self.clear_sent_links(key, &links);
        Ok(())
    }
}
