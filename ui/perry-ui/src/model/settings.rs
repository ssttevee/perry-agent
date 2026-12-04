//! Logic of the settings screens. It does not use GPUI, so unit tests run without a window.
//!
//! - [`Caps`]: what the user may do (design section 7). The server stays the final check.
//! - Request building and checks for the project and schedule forms.
//! - [`Editor`]: the state of the config file editor. It protects the text of the user.
//! - [`error_text`] and [`sync_note`]: the words for errors and for a pending runner sync.

use perry_client_core::{Error, SyncState};
use perry_protocol::rest::{CreateProjectRequest, CreateScheduleRequest, UpdateScheduleRequest};
use perry_protocol::{
    CatchUpPolicy, OverlapPolicy, ProjectId, Role, Schedule, ScheduleRun, UserId, Workspace,
    WorktreeMode,
};

// ---- rights ----

/// What the signed-in user can do in one workspace. It follows the table in design section 7.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Caps {
    /// Create and change projects, schedules and the workspace config files.
    pub manage_content: bool,
    /// Add, change and remove members.
    pub manage_members: bool,
    /// See and change the secrets.
    pub manage_secrets: bool,
}

impl Caps {
    pub const NONE: Caps = Caps {
        manage_content: false,
        manage_members: false,
        manage_secrets: false,
    };
}

/// The rights in a workspace. `is_admin` comes from `GET /me`. An admin who is not a member has
/// `my_role = None` and still has all rights. An archived workspace has no write rights.
pub fn caps(workspace: &Workspace, is_admin: bool) -> Caps {
    if workspace.archived_at.is_some() {
        return Caps::NONE;
    }
    match (workspace.my_role, is_admin) {
        (Some(Role::Owner), _) | (_, true) => Caps {
            manage_content: true,
            manage_members: true,
            manage_secrets: true,
        },
        (Some(Role::Editor), false) => Caps {
            manage_content: true,
            ..Caps::NONE
        },
        (Some(Role::Viewer) | None, false) => Caps::NONE,
    }
}

// ---- words for errors and sync ----

/// The text for a 412: the data changed on the server after the user loaded it.
pub const CHANGED_BY_SOMEONE_ELSE: &str = "Changed by someone else. Reload to see the new version.";

/// A text for an error of a settings call. A 400 shows the message of the server as it is.
pub fn error_text(error: &Error) -> String {
    match error {
        Error::Api {
            status: 400,
            message,
            ..
        } => message.clone(),
        Error::Api {
            status: 403,
            message,
            ..
        } => format!("Your role cannot do this. {message}"),
        Error::Api {
            status: 409,
            message,
            ..
        } => format!("Conflict: {message}"),
        Error::Api { status: 412, .. } => CHANGED_BY_SOMEONE_ELSE.to_owned(),
        Error::Api {
            status, message, ..
        } => format!("The server answered {status}: {message}"),
        Error::Unauthorized => "You are signed out. Sign in again.".to_owned(),
        Error::Network(_) => {
            "The server did not answer. The change may or may not be saved. Reload before you try again."
                .to_owned()
        }
        other => other.to_string(),
    }
}

/// The note for a config or secret write that the runner did not take yet.
pub fn sync_note(sync: SyncState, what: &str) -> Option<String> {
    sync.is_pending().then(|| {
        format!(
            "{what} saved. The sync is pending: the workspace container gets the change when it connects."
        )
    })
}

// ---- small checks ----

/// Parse a user ID that the user typed.
pub fn parse_user_id(text: &str) -> Result<UserId, &'static str> {
    text.trim()
        .parse()
        .map_err(|_| "A user ID looks like 0190b000-0000-7000-8000-000000000001.")
}

/// Check the path of a layer file. The server does the final check.
pub fn check_layer_path(path: &str) -> Result<(), &'static str> {
    if path.is_empty() {
        return Err("Enter a file path.");
    }
    if path.starts_with('/')
        || path.contains('\\')
        || path.contains('\0')
        || path
            .split('/')
            .any(|p| p.is_empty() || p == "." || p == "..")
    {
        return Err("The path must be relative, with no empty part, `.`, `..` or backslash.");
    }
    if path == "auth.json" {
        return Err("auth.json is reserved.");
    }
    Ok(())
}

/// Which kind of secret a name is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretKind {
    Provider,
    Git,
}

impl SecretKind {
    pub fn prefix(self) -> &'static str {
        match self {
            SecretKind::Provider => "provider.",
            SecretKind::Git => "git.",
        }
    }
}

/// Build a secret name from its kind and the rest. Names with `perry.` are reserved.
pub fn secret_name(kind: SecretKind, rest: &str) -> Result<String, &'static str> {
    let rest = rest.trim();
    if rest.is_empty() {
        return Err("Enter a name.");
    }
    let lower = rest
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.' || c == '_');
    if !lower {
        return Err("Use lower case letters, digits, `-`, `.` and `_`.");
    }
    if rest.starts_with("perry.") {
        return Err("Names that start with perry. are reserved.");
    }
    Ok(format!("{}{rest}", kind.prefix()))
}

/// Check the name of an SSH key (design v11 section 3.1): 1 to 64 characters of `a-z`, `A-Z`,
/// `0-9`, `.`, `_` and `-`. The first is a letter or a digit. The server does the final check.
pub fn ssh_key_name(text: &str) -> Result<String, &'static str> {
    let name = text.trim();
    if name.is_empty() {
        return Err("Enter a name.");
    }
    if name.len() > 64 {
        return Err("Use at most 64 characters for the name.");
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err("Use letters, digits, `.`, `_` and `-` in the name.");
    }
    if !name.starts_with(|c: char| c.is_ascii_alphanumeric()) {
        return Err("The name starts with a letter or a digit.");
    }
    Ok(name.to_owned())
}

/// A short label for a secret name: the kind and the rest.
pub fn secret_label(name: &str) -> &'static str {
    if name.starts_with("provider.") {
        "API key"
    } else if name.starts_with("git.") {
        "Git credential"
    } else {
        "Secret"
    }
}

// ---- projects ----

/// The text fields of the add-project form.
#[derive(Debug, Clone, Default)]
pub struct ProjectFields {
    pub slug: String,
    pub name: String,
    pub git_url: String,
    pub branch: String,
}

/// A slug from the last part of a git URL: `https://x/org/My_Repo.git` gives `my-repo`.
pub fn slug_from_git_url(url: &str) -> String {
    let last = url
        .trim()
        .trim_end_matches('/')
        .rsplit(['/', ':'])
        .next()
        .unwrap_or("");
    let last = last.strip_suffix(".git").unwrap_or(last);
    let mut slug = String::new();
    for c in last.chars() {
        let c = c.to_ascii_lowercase();
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            slug.push(c);
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
    }
    slug.trim_end_matches('-').to_owned()
}

fn some(text: &str) -> Option<String> {
    let t = text.trim();
    (!t.is_empty()).then(|| t.to_owned())
}

/// Build the request. With `clone` the runner clones `git_url`. Without it the runner runs
/// `git init`. A name or slug that the user left empty comes from the URL.
pub fn build_project(clone: bool, fields: &ProjectFields) -> Result<CreateProjectRequest, String> {
    let git_url = if clone {
        Some(some(&fields.git_url).ok_or("Enter the git URL.")?)
    } else {
        None
    };
    let slug = some(&fields.slug)
        .or_else(|| git_url.as_deref().map(slug_from_git_url))
        .filter(|s| !s.is_empty())
        .ok_or("Enter a slug.")?;
    if !slug
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err("The slug uses lower case letters, digits and `-`.".to_owned());
    }
    Ok(CreateProjectRequest {
        name: some(&fields.name).unwrap_or_else(|| slug.clone()),
        slug,
        git_url,
        default_branch: some(&fields.branch),
    })
}

// ---- schedules ----

/// The values of the schedule form.
#[derive(Debug, Clone, PartialEq)]
pub struct ScheduleFields {
    pub name: String,
    pub project: Option<ProjectId>,
    pub cron: String,
    pub timezone: String,
    pub prompt: String,
    pub model: String,
    pub worktree_mode: WorktreeMode,
    pub branch: String,
    pub overlap: OverlapPolicy,
    pub catch_up: CatchUpPolicy,
    pub enabled: bool,
}

impl Default for ScheduleFields {
    fn default() -> Self {
        Self {
            name: String::new(),
            project: None,
            cron: "0 3 * * *".to_owned(),
            timezone: "UTC".to_owned(),
            prompt: String::new(),
            model: String::new(),
            worktree_mode: WorktreeMode::FreshWorktree,
            branch: String::new(),
            overlap: OverlapPolicy::Skip,
            catch_up: CatchUpPolicy::Skip,
            enabled: true,
        }
    }
}

impl ScheduleFields {
    /// The form values of an existing schedule.
    pub fn from_schedule(s: &Schedule) -> Self {
        Self {
            name: s.name.clone(),
            project: s.project_id,
            cron: s.cron.clone(),
            timezone: s.timezone.clone(),
            prompt: s.prompt.clone(),
            model: s.model.clone().unwrap_or_default(),
            worktree_mode: s.worktree_mode,
            branch: s.branch.clone().unwrap_or_default(),
            overlap: s.overlap,
            catch_up: s.catch_up,
            enabled: s.enabled,
        }
    }

    /// The checks that do not need the server. A schedule needs a project in v1 (design
    /// section 12). The server checks the cron text and the time zone.
    pub fn check(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("Enter a name.".to_owned());
        }
        if self.project.is_none() {
            return Err("Choose a project. A schedule needs a project.".to_owned());
        }
        if self.cron.trim().is_empty() {
            return Err("Enter a cron rule, for example `0 3 * * *`.".to_owned());
        }
        if self.timezone.trim().is_empty() {
            return Err("Enter a time zone, for example `UTC` or `Europe/Berlin`.".to_owned());
        }
        if self.prompt.trim().is_empty() {
            return Err("Enter a prompt.".to_owned());
        }
        if self.worktree_mode == WorktreeMode::FixedBranch && self.branch.trim().is_empty() {
            return Err("A fixed branch needs a branch name.".to_owned());
        }
        Ok(())
    }

    fn branch_value(&self) -> Option<String> {
        if self.worktree_mode == WorktreeMode::FixedBranch {
            some(&self.branch)
        } else {
            None
        }
    }

    pub fn to_create(&self) -> Result<CreateScheduleRequest, String> {
        self.check()?;
        Ok(CreateScheduleRequest {
            name: self.name.trim().to_owned(),
            project_id: self.project,
            cron: self.cron.trim().to_owned(),
            timezone: self.timezone.trim().to_owned(),
            prompt: self.prompt.trim().to_owned(),
            model: some(&self.model),
            worktree_mode: self.worktree_mode,
            branch: self.branch_value(),
            overlap: self.overlap,
            catch_up: self.catch_up,
            enabled: self.enabled,
            private: false,
        })
    }

    /// A patch with only the fields that differ from `old`. An empty model or branch sends
    /// `null` to clear the value. The server plans again only when cron, zone or enabled change.
    pub fn to_update(&self, old: &Schedule) -> Result<UpdateScheduleRequest, String> {
        self.check()?;
        let new = self.to_create()?;
        let mut patch = UpdateScheduleRequest::default();
        if new.name != old.name {
            patch.name = Some(new.name);
        }
        if new.project_id != old.project_id {
            patch.project_id = Some(new.project_id);
        }
        if new.cron != old.cron {
            patch.cron = Some(new.cron);
        }
        if new.timezone != old.timezone {
            patch.timezone = Some(new.timezone);
        }
        if new.prompt != old.prompt {
            patch.prompt = Some(new.prompt);
        }
        if new.model != old.model {
            patch.model = Some(new.model);
        }
        if new.worktree_mode != old.worktree_mode {
            patch.worktree_mode = Some(new.worktree_mode);
        }
        if new.branch != old.branch {
            patch.branch = Some(new.branch);
        }
        if new.overlap != old.overlap {
            patch.overlap = Some(new.overlap);
        }
        if new.catch_up != old.catch_up {
            patch.catch_up = Some(new.catch_up);
        }
        if new.enabled != old.enabled {
            patch.enabled = Some(new.enabled);
        }
        Ok(patch)
    }
}

pub fn worktree_label(mode: WorktreeMode) -> &'static str {
    match mode {
        WorktreeMode::FreshWorktree => "Fresh worktree",
        WorktreeMode::FixedBranch => "Fixed branch (runs fail for now)",
        WorktreeMode::Checkout => "Checkout",
    }
}

pub fn overlap_label(policy: OverlapPolicy) -> &'static str {
    match policy {
        OverlapPolicy::Skip => "Skip",
        OverlapPolicy::Queue => "Queue",
        OverlapPolicy::Parallel => "Parallel",
    }
}

pub fn catch_up_label(policy: CatchUpPolicy) -> &'static str {
    match policy {
        CatchUpPolicy::Skip => "Skip missed runs",
        CatchUpPolicy::RunOnce => "Run once",
    }
}

/// The state of a run: open until it has an outcome (design section 12).
pub fn run_label(run: &ScheduleRun) -> String {
    match run.outcome.as_deref() {
        None | Some("") => "open".to_owned(),
        Some(outcome) => outcome.to_owned(),
    }
}

/// `true` while the run has no outcome.
pub fn run_is_open(run: &ScheduleRun) -> bool {
    run.outcome.as_deref().is_none_or(str::is_empty)
}

/// `2026-03-05T12:00:01Z` becomes `2026-03-05 12:00`. Other text stays as it is.
pub fn short_time(time: &str) -> String {
    match (time.get(..10), time.get(11..16)) {
        (Some(date), Some(hm)) if time.as_bytes().get(10) == Some(&b'T') => {
            format!("{date} {hm}")
        }
        _ => time.to_owned(),
    }
}

// ---- the config file editor ----

/// What the editor shows: an existing file, or a new file that the user names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Editor {
    /// The path of the open file. For a new file it is the text of the path field.
    pub path: String,
    /// The content on the server when the user opened the file. `None` for a new file.
    pub original: Option<String>,
    /// A newer content on the server that the user has not taken. It is set when a reload finds
    /// that the open file changed while the user has unsaved text.
    pub server_changed: bool,
    /// The revision of the file on the server that `original` came from. 0 means that the
    /// server does not send revisions (an older server). A save sends it as `If-Match`.
    pub revision: u64,
    /// The last save got a 412: someone else changed (or created) the file.
    pub conflict: bool,
    /// A reload found that someone deleted the file. A save creates it again, and only if it
    /// is still missing.
    pub recreate: bool,
}

impl Editor {
    pub fn open(path: &str, content: &str) -> Self {
        Self {
            path: path.to_owned(),
            original: Some(content.to_owned()),
            server_changed: false,
            revision: 0,
            conflict: false,
            recreate: false,
        }
    }

    /// Open a file of the server with its revision.
    pub fn open_file(file: &perry_protocol::ConfigFile) -> Self {
        Self {
            revision: file.revision,
            ..Self::open(&file.path, &file.content)
        }
    }

    pub fn new_file() -> Self {
        Self {
            path: String::new(),
            original: None,
            server_changed: false,
            revision: 0,
            conflict: false,
            recreate: false,
        }
    }

    /// The condition of a save: create a new file, replace the revision that the user saw, or
    /// (for an older server with no revisions) replace in any case.
    pub fn write_condition(&self) -> perry_client_core::ConfigWrite {
        use perry_client_core::ConfigWrite;
        if self.is_new() || self.recreate {
            ConfigWrite::Create
        } else if self.revision == 0 {
            ConfigWrite::Any
        } else {
            ConfigWrite::Replace(self.revision)
        }
    }

    /// A save got a 412. The text stays. The editor waits for a reload.
    pub fn mark_conflict(&mut self) {
        self.conflict = true;
    }

    /// A reload shows that someone deleted the open file. A save then writes it again.
    pub fn file_gone(&mut self) {
        if !self.is_new() {
            self.recreate = true;
            self.conflict = false;
        }
    }

    /// A new file got a 412 and a reload shows that the path exists now: the editor becomes the
    /// editor of that file. The text of the user stays, and the next save replaces the file.
    pub fn adopt_existing(&mut self, file: &perry_protocol::ConfigFile, text_now: &str) {
        self.adopt_existing_raw(&file.path, &file.content, file.revision, text_now);
    }

    /// Like `adopt_existing`, for a file that is not a `ConfigFile` (a dotfile).
    pub fn adopt_existing_raw(&mut self, path: &str, content: &str, revision: u64, text_now: &str) {
        self.path = path.to_owned();
        self.original = Some(String::new());
        self.take_server_raw(content, revision, text_now);
    }

    /// The server version after a conflict (or any reload): take its revision and its content as
    /// the saved state. The text of the user stays in the editor field, so that the user can
    /// save it over the new version, or revert to the new version.
    pub fn take_server(&mut self, file: &perry_protocol::ConfigFile, text_now: &str) {
        self.take_server_raw(&file.content, file.revision, text_now);
    }

    /// Like `take_server`, for a file that is not a `ConfigFile` (a dotfile).
    pub fn take_server_raw(&mut self, content: &str, revision: u64, text_now: &str) {
        if self.is_new() {
            return;
        }
        self.recreate = false;
        self.revision = revision;
        self.original = Some(content.to_owned());
        self.server_changed = content != text_now;
        self.conflict = false;
    }

    pub fn is_new(&self) -> bool {
        self.original.is_none()
    }

    /// `true` if the text or the path of a new file differs from the saved state. A new file
    /// with no text and no path is not dirty.
    pub fn dirty(&self, path_field: &str, text: &str) -> bool {
        match &self.original {
            Some(original) => original != text,
            None => !text.is_empty() || !path_field.trim().is_empty(),
        }
    }

    /// A save finished. `saved_path` and `saved_text` are what the request sent. `text_now` is
    /// the text in the editor now. The editor is clean only if the user typed nothing new.
    /// Returns `true` if the editor text still equals the saved text.
    pub fn saved(&mut self, saved_path: &str, saved_text: &str, text_now: &str) -> bool {
        self.path = saved_path.to_owned();
        self.original = Some(saved_text.to_owned());
        self.server_changed = false;
        self.conflict = false;
        self.recreate = false;
        text_now == saved_text
    }

    /// A reload gave the content of the open file (`None` if it is gone). Returns what to do
    /// with the editor text.
    pub fn reconcile(&mut self, server: Option<&str>, text_now: &str) -> Reconcile {
        let Some(original) = self.original.clone() else {
            // A new file is not on the server. A file with this path may exist now.
            return Reconcile::Keep;
        };
        let unsaved = original != text_now;
        match server {
            Some(content) if content == original => Reconcile::Keep,
            Some(content) if !unsaved => {
                self.original = Some(content.to_owned());
                Reconcile::Replace(content.to_owned())
            }
            Some(_) => {
                self.server_changed = true;
                Reconcile::Keep
            }
            None if !unsaved => Reconcile::Close,
            None => {
                // Another user deleted the file. Keep the text. A save writes the file again.
                self.server_changed = true;
                Reconcile::Keep
            }
        }
    }
}

/// What a reload does with the editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reconcile {
    Keep,
    /// The file changed on the server and the user has no unsaved text. Show the new content.
    Replace(String),
    /// The file is gone and the user has no unsaved text.
    Close,
}

/// A file list in the order that the user expects: `AGENTS.md` first, then by path.
pub fn sort_files(files: &mut [perry_protocol::ConfigFile]) {
    files.sort_by(|a, b| {
        let key = |p: &str| (p != "AGENTS.md", p.to_owned());
        key(&a.path).cmp(&key(&b.path))
    });
}

// ---- new workspace ----

/// The longest slug that the server accepts.
pub const MAX_SLUG: usize = 64;

/// A slug made from a name: lowercase letters and digits, and one "-" for each run of other
/// characters. No "-" at the start or the end. At most [`MAX_SLUG`] characters.
pub fn slugify(name: &str) -> String {
    let mut slug = String::new();
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.truncate(MAX_SLUG);
    slug.trim_end_matches('-').to_owned()
}

/// Check a slug with the rule of the server: 1 to 64 characters of `a-z 0-9 -`, with no "-" at
/// the start or the end.
pub fn check_slug(slug: &str) -> Result<(), &'static str> {
    if slug.is_empty() {
        return Err("The slug cannot be empty.");
    }
    if slug.len() > MAX_SLUG {
        return Err("The slug can have 64 characters at most.");
    }
    if !slug
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err("The slug can have only a-z, 0-9 and -.");
    }
    if slug.starts_with('-') || slug.ends_with('-') {
        return Err("The slug cannot start or end with -.");
    }
    Ok(())
}

/// The request of the "New workspace" dialog. The owner and the image are for admins only. An
/// empty text means "not set".
pub fn build_workspace_request(
    name: &str,
    slug: &str,
    owner: &str,
    image: &str,
) -> Result<perry_protocol::rest::CreateWorkspaceRequest, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("The name cannot be empty.".to_owned());
    }
    check_slug(slug.trim()).map_err(str::to_owned)?;
    let owner = owner.trim();
    let owner_id = if owner.is_empty() {
        None
    } else {
        Some(
            owner
                .parse::<UserId>()
                .map_err(|_| "The owner must be a user ID.".to_owned())?,
        )
    };
    let image = image.trim();
    Ok(perry_protocol::rest::CreateWorkspaceRequest {
        slug: slug.trim().to_owned(),
        name: name.to_owned(),
        runner_image: (!image.is_empty()).then(|| image.to_owned()),
        owner_id,
    })
}

/// A workspace value that an instance admin can set: the image or a resource limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverrideField {
    Image,
    Cpus,
    Memory,
}

/// The request that sets one override. An empty text clears the override, so that the
/// workspace uses the instance value again. The server checks the values too.
pub fn build_override_request(
    field: OverrideField,
    text: &str,
) -> Result<perry_protocol::rest::UpdateWorkspaceRequest, String> {
    let text = text.trim();
    let mut req = perry_protocol::rest::UpdateWorkspaceRequest::default();
    match field {
        OverrideField::Image => {
            if text.chars().any(char::is_whitespace) {
                return Err("The image cannot contain spaces.".to_owned());
            }
            req.image_override = Some(text.to_owned());
        }
        OverrideField::Cpus => {
            if !text.is_empty() {
                match text.parse::<f64>() {
                    Ok(v) if v.is_finite() && v >= 0.001 => {}
                    _ => return Err("CPUs must be a number such as 3.5.".to_owned()),
                }
            }
            req.cpus_override = Some(text.to_owned());
        }
        OverrideField::Memory => {
            let digits = text.chars().take_while(char::is_ascii_digit).count();
            let unit = text[digits..].trim().to_ascii_lowercase();
            let ok_unit = matches!(
                unit.as_str(),
                "" | "b"
                    | "k"
                    | "kb"
                    | "kib"
                    | "m"
                    | "mb"
                    | "mib"
                    | "g"
                    | "gb"
                    | "gib"
                    | "t"
                    | "tb"
                    | "tib"
            );
            if !text.is_empty() && (digits == 0 || !ok_unit) {
                return Err("Memory must be a size such as 12g or 512m.".to_owned());
            }
            req.memory_override = Some(text.to_owned());
        }
    }
    Ok(req)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testutil::{id, workspace};
    use serde_json::json;

    fn ws(role: Option<Role>, archived: bool) -> Workspace {
        let mut w = workspace(1, "w");
        w.my_role = role;
        if archived {
            w.archived_at = Some("2026-02-01T00:00:00Z".into());
        }
        w
    }

    #[test]
    fn roles_follow_the_table() {
        let none = Caps::NONE;
        assert_eq!(caps(&ws(Some(Role::Viewer), false), false), none);
        let editor = caps(&ws(Some(Role::Editor), false), false);
        assert!(editor.manage_content && !editor.manage_members && !editor.manage_secrets);
        let owner = caps(&ws(Some(Role::Owner), false), false);
        assert!(owner.manage_content && owner.manage_members && owner.manage_secrets);
        // An admin who is not a member has all rights. No role and no admin flag has none.
        assert!(caps(&ws(None, false), true).manage_secrets);
        assert_eq!(caps(&ws(None, false), false), none);
        // A viewer who is an admin keeps the admin rights.
        assert!(caps(&ws(Some(Role::Viewer), false), true).manage_members);
        // An archived workspace has no write rights, also for an admin.
        assert_eq!(caps(&ws(Some(Role::Owner), true), true), none);
    }

    #[test]
    fn errors_use_the_server_message_for_a_400() {
        let e = |status, message: &str| Error::Api {
            status,
            code: "x".into(),
            message: message.into(),
        };
        assert_eq!(
            error_text(&e(400, "settings.json is not valid JSON")),
            "settings.json is not valid JSON"
        );
        assert!(error_text(&e(409, "a run is open")).starts_with("Conflict: a run is open"));
        assert!(error_text(&e(403, "no")).contains("role"));
        assert!(error_text(&Error::Network("x".into())).contains("Reload"));
        assert!(error_text(&Error::Unauthorized).contains("Sign in"));
    }

    #[test]
    fn a_pending_sync_has_a_note() {
        assert!(
            sync_note(SyncState::Pending, "File")
                .unwrap()
                .contains("pending")
        );
        assert!(sync_note(SyncState::Ok, "File").is_none());
        assert!(sync_note(SyncState::Unknown, "File").is_none());
    }

    #[test]
    fn user_ids_and_paths_and_secret_names() {
        assert!(parse_user_id(&format!(" {} ", id(5))).is_ok());
        assert!(parse_user_id("bob").is_err());
        assert!(check_layer_path("skills/a/SKILL.md").is_ok());
        for bad in ["", "/x", "a//b", "../x", "a/./b", "a\\b", "auth.json"] {
            assert!(check_layer_path(bad).is_err(), "{bad}");
        }
        assert_eq!(
            secret_name(SecretKind::Provider, " openai ").unwrap(),
            "provider.openai"
        );
        assert_eq!(
            secret_name(SecretKind::Git, "github.com").unwrap(),
            "git.github.com"
        );
        assert!(secret_name(SecretKind::Git, "Git Hub").is_err());
        assert!(secret_name(SecretKind::Provider, "perry.x").is_err());
        assert!(secret_name(SecretKind::Provider, " ").is_err());
        assert_eq!(secret_label("git.x"), "Git credential");
    }

    #[test]
    fn slugs_come_from_git_urls() {
        assert_eq!(
            slug_from_git_url("https://github.com/org/My_Repo.git"),
            "my-repo"
        );
        assert_eq!(slug_from_git_url("git@host:org/api.git"), "api");
        assert_eq!(slug_from_git_url("https://h/x/y/"), "y");
        assert_eq!(slug_from_git_url(""), "");
    }

    #[test]
    fn project_requests() {
        let mut f = ProjectFields {
            git_url: " https://h/o/api.git ".into(),
            ..Default::default()
        };
        let r = build_project(true, &f).unwrap();
        assert_eq!(r.slug, "api");
        assert_eq!(r.name, "api");
        assert_eq!(r.git_url.as_deref(), Some("https://h/o/api.git"));
        assert!(r.default_branch.is_none());
        // `init` has no URL, even when the field has text.
        f.slug = "tools".into();
        f.name = "Tools".into();
        f.branch = "trunk".into();
        let r = build_project(false, &f).unwrap();
        assert_eq!(r.git_url, None);
        assert_eq!(r.slug, "tools");
        assert_eq!(r.name, "Tools");
        assert_eq!(r.default_branch.as_deref(), Some("trunk"));
        assert!(build_project(true, &ProjectFields::default()).is_err());
        assert!(build_project(false, &ProjectFields::default()).is_err());
        f.slug = "Bad Slug".into();
        assert!(build_project(false, &f).is_err());
    }

    fn fields() -> ScheduleFields {
        ScheduleFields {
            name: " Nightly ".into(),
            project: Some(id(1).parse().unwrap()),
            prompt: " run tests ".into(),
            ..Default::default()
        }
    }

    fn schedule_from(f: &ScheduleFields) -> Schedule {
        let r = f.to_create().unwrap();
        serde_json::from_value(json!({
            "id": id(50), "workspace_id": id(1), "project_id": r.project_id, "name": r.name,
            "cron": r.cron, "timezone": r.timezone, "prompt": r.prompt, "model": r.model,
            "worktree_mode": r.worktree_mode, "branch": r.branch, "overlap": r.overlap,
            "catch_up": r.catch_up, "enabled": r.enabled, "next_run_at": null,
            "created_by": null, "created_at": "2026-01-01T00:00:00Z"
        }))
        .unwrap()
    }

    #[test]
    fn a_schedule_needs_a_project_and_the_basics() {
        let mut f = fields();
        assert!(f.to_create().is_ok());
        f.project = None;
        assert!(f.check().unwrap_err().contains("project"));
        let mut f = fields();
        f.prompt = "  ".into();
        assert!(f.check().is_err());
        let mut f = fields();
        f.worktree_mode = WorktreeMode::FixedBranch;
        assert!(f.check().unwrap_err().contains("branch"));
        f.branch = "main".into();
        assert_eq!(f.to_create().unwrap().branch.as_deref(), Some("main"));
        // A branch that the mode does not use is not sent.
        let mut f = fields();
        f.branch = "stale".into();
        assert!(f.to_create().unwrap().branch.is_none());
    }

    #[test]
    fn the_schedule_create_request_is_trimmed() {
        let r = fields().to_create().unwrap();
        assert_eq!(r.name, "Nightly");
        assert_eq!(r.prompt, "run tests");
        assert!(r.model.is_none());
        assert!(r.enabled);
    }

    #[test]
    fn a_schedule_patch_has_only_the_changes_and_clears_with_null() {
        let mut f = fields();
        f.model = "m1".into();
        let old = schedule_from(&f);
        // No change gives an empty patch.
        assert_eq!(f.to_update(&old).unwrap(), UpdateScheduleRequest::default());
        let mut g = f.clone();
        g.cron = "*/5 * * * *".into();
        g.model = String::new();
        g.enabled = false;
        let p = g.to_update(&old).unwrap();
        assert_eq!(p.cron.as_deref(), Some("*/5 * * * *"));
        assert_eq!(p.model, Some(None));
        assert_eq!(p.enabled, Some(false));
        assert!(p.name.is_none() && p.prompt.is_none() && p.branch.is_none());
        let body = serde_json::to_value(&p).unwrap();
        assert_eq!(body["model"], serde_json::Value::Null);
        assert!(body.get("name").is_none());
    }

    #[test]
    fn runs_are_open_until_they_have_an_outcome() {
        let run = |outcome: serde_json::Value| -> ScheduleRun {
            serde_json::from_value(json!({
                "id": id(60), "schedule_id": id(50), "session_id": null,
                "planned_at": "2026-03-05T12:00:00Z", "started_at": null,
                "finished_at": null, "outcome": outcome}))
            .unwrap()
        };
        assert!(run_is_open(&run(json!(null))));
        assert_eq!(run_label(&run(json!(null))), "open");
        assert!(!run_is_open(&run(json!("failed"))));
        assert_eq!(run_label(&run(json!("skipped"))), "skipped");
        assert_eq!(short_time("2026-03-05T12:00:01Z"), "2026-03-05 12:00");
        assert_eq!(short_time("soon"), "soon");
    }

    #[test]
    fn the_editor_is_dirty_only_when_the_text_differs() {
        let e = Editor::open("AGENTS.md", "a");
        assert!(!e.dirty("AGENTS.md", "a"));
        assert!(e.dirty("AGENTS.md", "ab"));
        let n = Editor::new_file();
        assert!(!n.dirty("", ""));
        assert!(n.dirty("x.md", ""));
        assert!(n.dirty("", "text"));
    }

    #[test]
    fn a_save_keeps_text_that_the_user_typed_during_the_request() {
        let mut e = Editor::open("a.md", "old");
        // The user typed more while the save ran.
        assert!(!e.saved("a.md", "new", "new and more"));
        assert!(e.dirty("a.md", "new and more"));
        assert_eq!(e.original.as_deref(), Some("new"));
        // A save with no new typing is clean.
        let mut e = Editor::new_file();
        assert!(e.saved("b.md", "x", "x"));
        assert!(!e.is_new());
        assert!(!e.dirty("b.md", "x"));
    }

    #[test]
    fn a_reload_never_drops_unsaved_text() {
        // No unsaved text: the new server content replaces the text.
        let mut e = Editor::open("a.md", "one");
        assert_eq!(
            e.reconcile(Some("two"), "one"),
            Reconcile::Replace("two".into())
        );
        assert_eq!(e.original.as_deref(), Some("two"));
        // Unsaved text: keep it and mark that the server has another version.
        let mut e = Editor::open("a.md", "one");
        assert_eq!(e.reconcile(Some("two"), "one!"), Reconcile::Keep);
        assert!(e.server_changed);
        assert_eq!(e.original.as_deref(), Some("one"));
        // The same content: nothing changes.
        let mut e = Editor::open("a.md", "one");
        assert_eq!(e.reconcile(Some("one"), "one!"), Reconcile::Keep);
        assert!(!e.server_changed);
        // The file is gone. Close if clean, keep if dirty.
        let mut e = Editor::open("a.md", "one");
        assert_eq!(e.reconcile(None, "one"), Reconcile::Close);
        let mut e = Editor::open("a.md", "one");
        assert_eq!(e.reconcile(None, "one!"), Reconcile::Keep);
        assert!(e.server_changed);
        // A new file is not touched.
        let mut e = Editor::new_file();
        assert_eq!(e.reconcile(Some("x"), "draft"), Reconcile::Keep);
    }

    #[test]
    fn files_sort_with_agents_md_first() {
        let file = |path: &str| -> perry_protocol::ConfigFile {
            serde_json::from_value(json!({"scope": "workspace", "workspace_id": id(1),
                "path": path, "content": "", "updated_by": null, "updated_at": "2026-01-01T00:00:00Z"}))
            .unwrap()
        };
        let mut files = vec![file("settings.json"), file("skills/a"), file("AGENTS.md")];
        sort_files(&mut files);
        let paths: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["AGENTS.md", "settings.json", "skills/a"]);
    }

    fn file(path: &str, content: &str, revision: u64) -> perry_protocol::ConfigFile {
        serde_json::from_value(
            json!({"scope": "workspace", "workspace_id": id(1), "path": path,
            "content": content, "updated_by": null, "updated_at": "2026-01-01T00:00:00Z",
            "revision": revision}),
        )
        .unwrap()
    }

    #[test]
    fn the_editor_picks_the_write_condition_and_follows_the_server_revision() {
        use perry_client_core::ConfigWrite;
        assert_eq!(Editor::new_file().write_condition(), ConfigWrite::Create);
        let mut editor = Editor::open_file(&file("a.md", "x", 3));
        assert_eq!(editor.write_condition(), ConfigWrite::Replace(3));
        // An older server sends no revision: write in any case.
        assert_eq!(
            Editor::open_file(&file("a.md", "x", 0)).write_condition(),
            ConfigWrite::Any
        );
        // A 412 keeps the text. A reload takes the new revision and the new saved state.
        editor.mark_conflict();
        assert!(editor.conflict);
        editor.take_server(&file("a.md", "theirs", 4), "mine");
        assert!(!editor.conflict && editor.server_changed);
        assert_eq!(editor.write_condition(), ConfigWrite::Replace(4));
        assert!(editor.dirty("", "mine"));
        // The same text as the server: nothing differs.
        editor.take_server(&file("a.md", "mine", 5), "mine");
        assert!(!editor.server_changed && !editor.dirty("", "mine"));
        // The file was deleted: a save writes it again.
        editor.file_gone();
        assert_eq!(editor.write_condition(), ConfigWrite::Create);
        // Someone made the file again: the reload takes its revision.
        editor.take_server(&file("a.md", "back", 9), "mine");
        assert_eq!(editor.write_condition(), ConfigWrite::Replace(9));
        // A new file that exists now becomes the editor of that file.
        let mut new = Editor::new_file();
        new.mark_conflict();
        new.adopt_existing(&file("n.md", "theirs", 7), "mine");
        assert!(!new.is_new() && !new.conflict && new.server_changed);
        assert_eq!(new.path, "n.md");
        assert_eq!(new.write_condition(), ConfigWrite::Replace(7));
    }

    #[test]
    fn a_412_has_its_own_text() {
        let error = Error::Api {
            status: 412,
            code: "precondition_failed".into(),
            message: "x".into(),
        };
        assert!(error_text(&error).starts_with("Changed by someone else"));
    }
    #[test]
    fn a_slug_comes_from_the_name() {
        assert_eq!(slugify("My Team"), "my-team");
        assert_eq!(slugify("  Docs & Guides! "), "docs-guides");
        assert_eq!(slugify("--a--"), "a");
        assert_eq!(slugify("!!!"), "");
        assert_eq!(slugify(&"a".repeat(80)).len(), MAX_SLUG);
        assert_eq!(check_slug(&slugify("Ünï 1")), Ok(()));
    }

    #[test]
    fn the_slug_rule_is_the_rule_of_the_server() {
        assert!(check_slug("a").is_ok());
        assert!(check_slug("a-1").is_ok());
        assert!(check_slug("").is_err());
        assert!(check_slug("-a").is_err());
        assert!(check_slug("a-").is_err());
        assert!(check_slug("A").is_err());
        assert!(check_slug("a b").is_err());
        assert!(check_slug(&"a".repeat(65)).is_err());
    }

    #[test]
    fn the_workspace_request_checks_its_fields() {
        let ok = build_workspace_request(" Docs ", "docs", "", " img:1 ").unwrap();
        assert_eq!(ok.name, "Docs");
        assert_eq!(ok.runner_image.as_deref(), Some("img:1"));
        assert!(ok.owner_id.is_none());
        assert!(build_workspace_request("", "docs", "", "").is_err());
        assert!(build_workspace_request("Docs", "Bad Slug", "", "").is_err());
        assert!(build_workspace_request("Docs", "docs", "not-an-id", "").is_err());
        let owner = id(7).to_string();
        let ok = build_workspace_request("Docs", "docs", &owner, "").unwrap();
        assert_eq!(ok.owner_id.map(|u| u.to_string()), Some(owner));
    }

    #[test]
    fn an_override_request_sets_one_field_and_an_empty_text_clears_it() {
        let r = build_override_request(OverrideField::Cpus, " 3.5 ").unwrap();
        assert_eq!(r.cpus_override.as_deref(), Some("3.5"));
        assert!(r.memory_override.is_none() && r.image_override.is_none() && r.name.is_none());
        let r = build_override_request(OverrideField::Memory, "12g").unwrap();
        assert_eq!(r.memory_override.as_deref(), Some("12g"));
        let r = build_override_request(OverrideField::Image, "").unwrap();
        assert_eq!(r.image_override.as_deref(), Some(""));
        let r = build_override_request(OverrideField::Memory, "").unwrap();
        assert_eq!(r.memory_override.as_deref(), Some(""));
    }

    #[test]
    fn bad_override_text_is_refused() {
        for (f, t) in [
            (OverrideField::Cpus, "0"),
            (OverrideField::Cpus, "many"),
            (OverrideField::Cpus, "-2"),
            (OverrideField::Memory, "lots"),
            (OverrideField::Memory, "g"),
            (OverrideField::Memory, "1.5g"),
            (OverrideField::Image, "a b"),
        ] {
            assert!(build_override_request(f, t).is_err(), "{t}");
        }
    }
}
