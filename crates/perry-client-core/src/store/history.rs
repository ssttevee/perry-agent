//! Load the older pages of the history of a session (WI-137).
//!
//! The actor loads only the newest page. The UI calls [`ClientStore::load_older_entries`] when
//! the user scrolls to the top of the transcript.

use super::ClientStore;
use crate::error::{Error, Result};
use crate::ids::SessionKey;

impl ClientStore {
    /// Load the next older page and put it before the messages of the view. It does nothing
    /// when the view has no older page or a request runs already. On a failure the view has
    /// `older_failed`, and the next call is a new try.
    ///
    /// The result is dropped when the actor loaded the newest page again while the request ran
    /// (a gap or a new epoch): the view of the new load has its own cursor.
    pub async fn load_older_entries(&self, key: SessionKey) -> Result<()> {
        let api = self.inner.require_api(key.server)?;
        let fork = self.inner.session_fork_entry_id(key.server, key.id);
        let started = self.inner.update_view(key, |v| {
            if v.older_loading {
                return None;
            }
            let before = v.older_before.clone()?;
            v.older_loading = true;
            v.older_failed = false;
            Some((v.history_gen, before))
        });
        let Some(Some((generation, before))) = started else {
            return Ok(());
        };
        let result = match api.entries_page(key.id, None, Some(before.clone())).await {
            Ok(r) if !r.paged => Err(Error::Decode(format!(
                "the server sent the whole history of session {} for an older page",
                key.id
            ))),
            // The cursor must move back. A server that repeats it would make a loop.
            Ok(r) if r.next_before.as_deref() == Some(before.as_str()) => Err(Error::Decode(
                format!("the entries of session {} did not move back", key.id),
            )),
            other => other,
        };
        match result {
            Ok(response) => {
                let (entries, fork_found) =
                    crate::session::cut_at_fork(response.entries, fork.as_deref());
                let next = if fork_found {
                    None
                } else {
                    response.next_before
                };
                self.inner.update_view(key, |v| {
                    if v.history_gen == generation && v.older_before.as_deref() == Some(&before) {
                        v.prepend_entries(&entries, next);
                    }
                });
                Ok(())
            }
            Err(e) => {
                self.inner.update_view(key, |v| {
                    if v.history_gen == generation {
                        v.older_loading = false;
                        v.older_failed = true;
                    }
                });
                Err(e)
            }
        }
    }
}
