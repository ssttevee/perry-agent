//! Row structs and input structs.
//!
//! IDs are UUID v7 strings. Times are UTC RFC 3339 strings with millisecond precision
//! (for example `2026-11-28T10:00:00.000Z`). This fixed format sorts like time.
//!
//! In `Update*` structs, `Option<T>` means "keep when `None`".
//! `Option<Option<T>>` is for nullable columns: `None` keeps the value,
//! `Some(None)` clears it and `Some(Some(v))` sets it.

use sqlx::FromRow;

use super::enums::*;

/// The id of the system user. It sends the continue prompts (migration 0112).
pub const SYSTEM_USER_ID: &str = "01900000-0000-7000-8000-000000000001";

/// A user (design section 5: `users`).
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct User {
    pub id: String,
    pub oidc_issuer: String,
    pub oidc_sub: String,
    pub email: Option<String>,
    pub display_name: Option<String>,
    pub is_admin: bool,
    pub created_at: String,
    pub last_seen_at: String,
}

/// Input to sign in a user with OIDC. The row is created or updated.
#[derive(Debug, Clone)]
pub struct OidcLogin {
    pub issuer: String,
    pub sub: String,
    pub email: Option<String>,
    pub display_name: Option<String>,
    /// Set from the OIDC admin group at each login.
    pub is_admin: bool,
}

/// An API token. Only the hash is stored.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct ApiToken {
    pub id: String,
    pub user_id: String,
    pub kind: TokenKind,
    pub token_hash: Vec<u8>,
    pub name: Option<String>,
    pub created_at: String,
    pub last_used_at: Option<String>,
    pub expires_at: Option<String>,
}

/// Input to create an API token.
#[derive(Debug, Clone)]
pub struct NewApiToken {
    pub user_id: String,
    pub kind: TokenKind,
    /// A hash of the token (for example SHA-256). Never pass the raw token.
    pub token_hash: Vec<u8>,
    pub name: Option<String>,
    pub expires_at: Option<String>,
}

/// A workspace.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct Workspace {
    pub id: String,
    pub slug: String,
    pub name: String,
    /// The creating owner. It never changes. Current owners are the members with role `owner`.
    pub owner_id: String,
    /// Free text in the database. The values are `none`, `starting`, `running`, `stopping`,
    /// `stopped`, `removing` and `error` (`docker::RunnerState`). The default is `none`.
    pub runner_state: String,
    pub runner_container_id: Option<String>,
    /// The image of the last container that was created. It is not an override.
    pub runner_image: Option<String>,
    /// The image of this workspace. `None` uses `[docker] workspace_image`.
    pub image_override: Option<String>,
    /// The CPU limit of this workspace. `None` uses `[docker] cpus`.
    pub cpus_override: Option<f64>,
    /// The memory limit of this workspace, for example `"12g"`. `None` uses `[docker] memory`.
    pub memory_override: Option<String>,
    pub created_at: String,
    pub archived_at: Option<String>,
    /// Continue the turns that a restart stopped (migration 0112). The default is on.
    pub auto_continue: bool,
}

/// Input to create a workspace. The owner also becomes a member with role `owner`.
#[derive(Debug, Clone)]
pub struct NewWorkspace {
    pub slug: String,
    pub name: String,
    pub owner_id: String,
    pub runner_image: Option<String>,
}

/// Changes to a workspace.
#[derive(Debug, Clone, Default)]
pub struct UpdateWorkspace {
    pub name: Option<String>,
    pub runner_state: Option<String>,
    pub runner_container_id: Option<Option<String>>,
    pub runner_image: Option<Option<String>>,
    pub auto_continue: Option<bool>,
    pub image_override: Option<Option<String>>,
    pub cpus_override: Option<Option<f64>>,
    pub memory_override: Option<Option<String>>,
}

/// Filter for workspace lists.
#[derive(Debug, Clone, Default)]
pub struct WorkspaceFilter {
    /// Only workspaces where this user is a member.
    pub member_user_id: Option<String>,
    pub include_archived: bool,
}

/// A member of a workspace.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct Member {
    pub workspace_id: String,
    pub user_id: String,
    pub role: Role,
    pub added_by: String,
    pub added_at: String,
}

/// A project.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct Project {
    pub id: String,
    pub workspace_id: String,
    pub slug: String,
    pub name: String,
    pub git_url: Option<String>,
    pub default_branch: Option<String>,
    pub path: String,
    pub created_at: String,
    pub archived_at: Option<String>,
}

/// Input to create a project.
#[derive(Debug, Clone)]
pub struct NewProject {
    pub workspace_id: String,
    pub slug: String,
    pub name: String,
    pub git_url: Option<String>,
    pub default_branch: Option<String>,
    pub path: String,
}

/// Changes to a project.
#[derive(Debug, Clone, Default)]
pub struct UpdateProject {
    pub name: Option<String>,
    pub git_url: Option<Option<String>>,
    pub default_branch: Option<Option<String>>,
    pub path: Option<String>,
}

/// A git worktree of a session.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct Worktree {
    pub id: String,
    pub project_id: String,
    pub path: String,
    pub branch: String,
    pub base_branch: String,
    pub created_at: String,
    pub removed_at: Option<String>,
    /// The commit that the branch started at. `None` for a row from before migration 0006.
    pub base_commit: Option<String>,
}

/// Input to create a worktree.
#[derive(Debug, Clone)]
pub struct NewWorktree {
    pub project_id: String,
    pub path: String,
    pub branch: String,
    pub base_branch: String,
    pub base_commit: Option<String>,
}

/// A session. This is an index of a pi session. The content stays in the pi JSONL file.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct Session {
    pub id: String,
    pub workspace_id: String,
    /// `None` for a chat (a session without a project).
    pub project_id: Option<String>,
    pub pi_session_id: Option<String>,
    pub pi_session_file: Option<String>,
    pub title: Option<String>,
    pub cwd: String,
    pub worktree_id: Option<String>,
    pub model: Option<String>,
    pub status: SessionStatus,
    pub trigger: SessionTrigger,
    pub schedule_run_id: Option<String>,
    pub created_by: String,
    pub created_at: String,
    pub last_activity_at: String,
    pub archived_at: Option<String>,
    pub cost_usd: f64,
    pub tokens_in: i64,
    pub tokens_out: i64,
    /// Counter of meaningful activity (design v2 section 4.4).
    pub activity_rev: i64,
    /// Counter that every change of the row raises. Orders `Session` values for clients.
    pub rev: i64,
    pub last_prompt_at: Option<String>,
    pub last_run_ended_at: Option<String>,
    /// The parent of a delegate session. `None` for all other sessions.
    pub parent_session_id: Option<String>,
    /// `<parent_session_id>/<toolCallId>` of a delegate session. Unique.
    pub delegate_key: Option<String>,
    /// The number of children (delegates and side chats) that are not archived. Triggers of
    /// the database keep it (migration 0008).
    pub child_count: i64,
    /// For a side chat: the last pi entry that came from the parent at the fork (migration 0010).
    pub fork_entry_id: Option<String>,
    /// The session that this session was forked from, by "Fork from here" (migration 0012).
    pub forked_from: Option<String>,
    /// When the server found that a restart stopped a turn (migration 0112). It stays until the
    /// session starts again.
    pub interrupted_at: Option<String>,
    /// `restart`, `unknown_session` or `process_exit`.
    pub interrupt_reason: Option<String>,
    /// The id of the newest prompt when the turn stopped.
    pub interrupted_turn_id: Option<String>,
    /// A question to the user had no answer when the turn stopped.
    pub interrupted_waiting_ui: bool,
    /// `pending`, `manual` or `sent`. See migration 0112.
    pub continue_state: Option<String>,
    /// When the server last sent a continue prompt.
    pub continued_at: Option<String>,
    /// For an imported session: the JSON text of `[source.app, thread.source_id]` (migration
    /// 0129). Unique for each workspace.
    pub imported_from: Option<String>,
    /// For an imported session: the JSON text of the `source` of the bundle (migration 0129).
    pub imported_source: Option<String>,
    /// A private session is visible only to its owner, `created_by` (migration 0156, design
    /// v10 section 2).
    pub private: bool,
}

impl Session {
    /// A delegate or a side chat: a session that has a parent. The pi process of a child
    /// has no `delegate` tool (depth 1).
    pub fn is_child(&self) -> bool {
        self.parent_session_id.is_some()
    }

    /// The one visibility rule of a session (design v10 section 2.2). A shared session is
    /// visible to everybody who can see its workspace. A private session is visible only to its
    /// owner. An instance admin is not the owner, so the admin does not see it.
    pub fn visible_to(&self, user_id: &str) -> bool {
        !self.private || self.created_by == user_id
    }

    /// The rule for an agent that acts from `source` on this session (read, search, message,
    /// link). A shared session is open to every source. A private session is open only to a
    /// private source with the same owner. A shared source must never get the content of a
    /// private session, because other users prompt it.
    pub fn open_to_session(&self, source: &Session) -> bool {
        !self.private || (source.private && source.created_by == self.created_by)
    }
}

/// The settle and seen state of one session for one user.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct SessionMarks {
    pub user_id: String,
    pub session_id: String,
    pub settled_rev: Option<i64>,
    pub settled_at: Option<String>,
    pub unsettled_at: Option<String>,
    pub seen_rev: Option<i64>,
    /// Counter that each change of the row raises.
    pub version: i64,
}

/// Input to create a delegate session ([`Db::create_delegate_session`]). The session gets
/// the workspace, project, `cwd` and creator of its parent, and no worktree.
#[derive(Debug, Clone)]
pub struct NewDelegateSession {
    pub parent_session_id: String,
    pub delegate_key: String,
    pub title: Option<String>,
    pub model: Option<String>,
}

/// Input to create a side chat ([`Db::create_side_chat_session`]). The session gets the
/// workspace, project, `cwd` and model of its parent, and no worktree.
#[derive(Debug, Clone)]
pub struct NewSideChatSession {
    pub parent_session_id: String,
    pub created_by: String,
    pub client_request_id: Option<String>,
}

/// Input to create a session.
#[derive(Debug, Clone)]
pub struct NewSession {
    /// The workspace of the session. A session with a project takes it from the project, and
    /// the value must match. A chat (`project_id: None`) needs it.
    pub workspace_id: String,
    /// `None` makes a chat. A chat has no worktree.
    pub project_id: Option<String>,
    pub title: Option<String>,
    pub cwd: String,
    pub worktree_id: Option<String>,
    pub model: Option<String>,
    pub trigger: SessionTrigger,
    pub schedule_run_id: Option<String>,
    pub created_by: String,
    /// The idempotency key of the create call (unique for each user).
    pub client_request_id: Option<String>,
    /// Make a private session (visible only to `created_by`).
    pub private: bool,
}

/// What an imported session has beside the fields of [`NewSession`] (WI-129).
#[derive(Debug, Clone)]
pub struct NewImport {
    /// See [`Session::imported_from`]. `None`: the thread has no `source_id`, and a repeat
    /// import is not detected.
    pub imported_from: Option<String>,
    pub imported_source: String,
    pub pi_session_id: String,
    pub pi_session_file: String,
    /// The original times, in the storage format (`format_time`).
    pub created_at: String,
    pub last_activity_at: String,
    /// The session is archived and stopped. It has no worktree.
    pub archived: bool,
    /// The link to the parent session. `None` for a root. The `trigger` of the
    /// [`NewSession`] must fit the link (WI-130).
    pub link: Option<ImportLink>,
}

/// How an imported session links to the session that it comes from. The parent must be in the
/// same workspace and project, and an earlier import call can have made it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportLink {
    /// A delegate session. `delegate_key` is `<parent_session_id>/<toolCallId>`. The trigger is
    /// `delegate`.
    Delegate {
        parent_session_id: String,
        delegate_key: String,
    },
    /// A side chat. The trigger is `side_chat`.
    SideChat {
        parent_session_id: String,
        fork_entry_id: String,
    },
    /// A fork: a top-level session (trigger `manual`) with a `forked_from` link.
    Fork { forked_from: String },
}

/// Changes to a session.
#[derive(Debug, Clone, Default)]
pub struct UpdateSession {
    pub pi_session_id: Option<Option<String>>,
    pub pi_session_file: Option<Option<String>>,
    pub title: Option<Option<String>>,
    pub model: Option<Option<String>>,
    pub status: Option<SessionStatus>,
    pub last_activity_at: Option<String>,
    pub fork_entry_id: Option<Option<String>>,
    pub forked_from: Option<Option<String>>,
    /// Keep the record of an interrupted turn when the status becomes `idle`, `running` or
    /// `waiting_ui`. Only the continue sets it: the record stays until pi accepts the prompt.
    pub keep_interruption: bool,
}

/// Filter for session lists. Order: `last_activity_at` descending, then `id` descending.
#[derive(Debug, Clone, Default)]
pub struct SessionFilter {
    /// Which delegate sessions the list has. The default has all sessions.
    pub delegates: DelegateFilter,
    pub workspace_id: Option<String>,
    pub project_id: Option<String>,
    pub status: Option<SessionStatus>,
    pub trigger: Option<SessionTrigger>,
    /// `Some(true)`: only archived. `Some(false)` or `None`: only active.
    pub archived: Option<bool>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
    /// Only the sessions that this user can see: the shared sessions and the private sessions
    /// of the user (design v10 section 2.2). `None` lists all sessions. Only code that acts for
    /// the server itself (recovery, cleanup) leaves it empty. A list for a user sets it.
    pub viewer: Option<String>,
}

/// Which delegate sessions a session list has.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum DelegateFilter {
    /// All sessions, delegates too.
    #[default]
    Include,
    /// Sessions without a parent.
    Exclude,
    /// The children of one parent (delegates and side chats). Add `SessionFilter::trigger` to
    /// get one kind.
    Of(String),
}

/// A prompt that a user sent to a session.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct SessionPrompt {
    pub id: String,
    pub session_id: String,
    pub user_id: String,
    pub kind: PromptKind,
    pub text: String,
    pub sent_at: String,
}

/// A file that a user uploaded for prompts (WI-071).
#[derive(Debug, Clone, PartialEq, Eq, FromRow)]
pub struct Attachment {
    pub id: String,
    pub workspace_id: String,
    pub name: String,
    pub size: i64,
    pub mime: String,
    /// The absolute path in the runner.
    pub path: String,
    pub created_by: String,
    pub created_at: String,
}

/// Input to store an [`Attachment`].
#[derive(Debug, Clone)]
pub struct NewAttachment {
    pub id: String,
    pub workspace_id: String,
    pub name: String,
    pub size: i64,
    pub mime: String,
    pub path: String,
    pub created_by: String,
}

/// A schedule.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct Schedule {
    pub id: String,
    pub workspace_id: String,
    pub project_id: Option<String>,
    pub name: String,
    pub cron: String,
    pub timezone: String,
    pub prompt: String,
    pub model: Option<String>,
    pub worktree_mode: WorktreeMode,
    pub branch: Option<String>,
    pub overlap: Overlap,
    pub catch_up: CatchUp,
    pub enabled: bool,
    pub next_run_at: Option<String>,
    pub created_by: String,
    pub created_at: String,
    /// Counts edits and scheduler commits (WI-016).
    pub revision: i64,
    /// Planned time of the queued run (`overlap = queue`).
    pub queued_at: Option<String>,
    /// Counts the edits through the API (migration 0009). Sent to clients as `revision`.
    pub edit_revision: i64,
    /// A private schedule makes private sessions of its owner (migration 0156).
    pub private: bool,
}

/// The data for [`Db::commit_schedule_plan`](super::Db::commit_schedule_plan).
#[derive(Debug, Clone, Default)]
pub struct SchedulePlanCommit {
    /// Token of the process that makes the claims.
    pub claimed_by: String,
    pub expected_revision: i64,
    pub expected_next_run_at: Option<String>,
    pub expected_queued_at: Option<String>,
    pub expected_open_runs: i64,
    pub new_next_run_at: Option<String>,
    pub new_queued_at: Option<String>,
    /// Planned times of runs to start.
    pub starts: Vec<String>,
    /// Planned times of runs that `overlap = skip` dropped.
    pub skipped: Vec<String>,
}

/// The runs that [`Db::commit_schedule_plan`](super::Db::commit_schedule_plan) created.
#[derive(Debug, Clone)]
pub struct PlanCommitted {
    pub started: Vec<ScheduleRun>,
    pub skipped: Vec<ScheduleRun>,
}

/// Input to create a schedule.
#[derive(Debug, Clone)]
pub struct NewSchedule {
    pub workspace_id: String,
    pub project_id: Option<String>,
    pub name: String,
    pub cron: String,
    pub timezone: String,
    pub prompt: String,
    pub model: Option<String>,
    pub worktree_mode: WorktreeMode,
    pub branch: Option<String>,
    pub overlap: Overlap,
    pub catch_up: CatchUp,
    pub enabled: bool,
    pub next_run_at: Option<String>,
    pub created_by: String,
    pub private: bool,
}

/// Changes to a schedule.
#[derive(Debug, Clone, Default)]
pub struct UpdateSchedule {
    pub project_id: Option<Option<String>>,
    pub name: Option<String>,
    pub cron: Option<String>,
    pub timezone: Option<String>,
    pub prompt: Option<String>,
    pub model: Option<Option<String>>,
    pub worktree_mode: Option<WorktreeMode>,
    pub branch: Option<Option<String>>,
    pub overlap: Option<Overlap>,
    pub catch_up: Option<CatchUp>,
    pub enabled: Option<bool>,
    pub next_run_at: Option<Option<String>>,
    /// The update fails with `RevisionMismatch` when `edit_revision` has another value.
    pub expected_revision: Option<i64>,
}

/// Filter for schedule lists. Order: `next_run_at`, then `id`.
#[derive(Debug, Clone, Default)]
pub struct ScheduleFilter {
    pub workspace_id: Option<String>,
    pub project_id: Option<String>,
    pub enabled: Option<bool>,
    /// Only schedules with `next_run_at` at or before this time.
    pub due_before: Option<String>,
    /// Only the schedules that this user can see: the shared schedules and the private
    /// schedules of the user (design v10 section 2.2). `None` lists all schedules (the
    /// scheduler itself).
    pub viewer: Option<String>,
}

/// One run of a schedule.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct ScheduleRun {
    pub id: String,
    pub schedule_id: String,
    pub session_id: Option<String>,
    pub planned_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    /// Free text. WI-016 defines the values.
    pub outcome: Option<String>,
    /// Token of the server process that claimed the run (WI-016).
    pub claimed_by: Option<String>,
}

/// Changes to a schedule run.
#[derive(Debug, Clone, Default)]
pub struct UpdateScheduleRun {
    pub session_id: Option<Option<String>>,
    pub started_at: Option<Option<String>>,
    pub finished_at: Option<Option<String>>,
    pub outcome: Option<Option<String>>,
}

/// A config file of the global or workspace layer.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct ConfigFile {
    pub id: String,
    pub scope: ConfigScope,
    pub workspace_id: Option<String>,
    pub path: String,
    pub content: String,
    pub updated_by: String,
    pub updated_at: String,
    pub revision: i64,
}

/// A condition for the write of a config file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Precondition {
    /// Write in any case.
    None,
    /// The file must not exist (`If-Match: *`).
    Absent,
    /// The file must have this revision.
    Revision(i64),
}

/// Secret metadata. The value is never in this struct. Use `Db::get_secret_value`.
#[derive(Debug, Clone, PartialEq, FromRow)]
pub struct SecretMeta {
    pub id: String,
    pub scope: SecretScope,
    /// A workspace ID (scope `workspace`), a user ID (scope `user`) or `None` (scope `global`).
    pub owner_id: Option<String>,
    pub name: String,
    pub updated_at: String,
}
