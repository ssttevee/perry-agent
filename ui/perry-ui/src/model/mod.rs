//! View model logic. These modules do not use GPUI, so unit tests run without a window.

pub mod attachments;
pub mod children;
pub mod command_menu;
pub mod dialog;
pub mod discovery;
pub mod extensions;
pub mod file_diff;
pub mod files;
pub mod find;
pub mod forms;
pub mod links;
pub mod local_settings;
pub mod mailbox;
pub mod markdown;
pub mod markdown_doc;
pub mod merge;
pub mod models;
pub mod panel;
pub mod pick_list;
pub mod prompt;
pub mod providers;
pub mod runners;
pub mod schema_form;
pub mod selection;
pub mod senders;
pub mod settings;
pub mod snapshot;
pub mod stats;
pub mod transcript;
pub mod tree;
pub mod worktree_status;

#[cfg(test)]
pub(crate) mod testutil;
