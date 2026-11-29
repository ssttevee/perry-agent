//! Types for the settings calls (WI-022): the sync state of a config write, the config layer
//! target and the encoding of file paths.

use perry_protocol::{ScheduleRun, WorkspaceId};

/// The `x-perry-sync` header of a config or secret write (design section 10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncState {
    /// The runner has the change.
    Ok,
    /// The push to the runner failed. The next runner connect pushes again.
    Pending,
    /// The response had no header, or an unknown value.
    Unknown,
}

impl SyncState {
    pub(crate) fn from_header(value: Option<&str>) -> Self {
        match value.map(str::trim) {
            Some("ok") => Self::Ok,
            Some("pending") => Self::Pending,
            _ => Self::Unknown,
        }
    }

    pub fn is_pending(self) -> bool {
        self == Self::Pending
    }
}

/// A value and the sync state of the write that made it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Synced<T> {
    pub value: T,
    pub sync: SyncState,
}

/// The condition of a config file write (`If-Match` and `If-None-Match`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigWrite {
    /// Write in any case.
    Any,
    /// Create the file. The write fails (412) if the file exists.
    Create,
    /// Replace this revision. The write fails (412) if the file has another revision.
    Replace(u64),
}

/// A config layer: the global layer of a server, or the layer of one workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConfigTarget {
    Global,
    Workspace(WorkspaceId),
}

impl ConfigTarget {
    /// The path of the layer, without `/files`.
    pub(crate) fn base(self) -> String {
        match self {
            Self::Global => "/config/global".to_owned(),
            Self::Workspace(ws) => format!("/workspaces/{ws}/config"),
        }
    }
}

/// How far a run has come. A later state has a higher value.
fn run_progress(run: &ScheduleRun) -> u8 {
    u8::from(run.session_id.is_some())
        + u8::from(run.started_at.is_some())
        + 2 * u8::from(run.finished_at.is_some())
}

/// The most runs of one schedule that the store keeps.
pub(crate) const RUN_LIMIT: usize = 100;

/// Add or update a run in a list (newest first). The run replaces a run with the same ID unless
/// the old one has gone further (an old event can arrive after a newer history answer).
pub(crate) fn upsert_run(runs: &mut Vec<ScheduleRun>, run: ScheduleRun) {
    match runs.iter_mut().find(|r| r.id == run.id) {
        Some(old) => {
            if run_progress(&run) >= run_progress(old) {
                *old = run;
            }
        }
        None => runs.push(run),
    }
    runs.sort_by(|a, b| b.planned_at.cmp(&a.planned_at).then(b.id.cmp(&a.id)));
    runs.truncate(RUN_LIMIT);
}

/// Percent-encode a path. Each segment is encoded. The `/` between segments stays.
pub(crate) fn encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                out.push(byte as char)
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_keep_slashes_and_encode_the_rest() {
        assert_eq!(encode_path("skills/a b/SKILL.md"), "skills/a%20b/SKILL.md");
        assert_eq!(encode_path("x?y#z%"), "x%3Fy%23z%25");
        assert_eq!(encode_path("é"), "%C3%A9");
    }

    #[test]
    fn sync_header_values() {
        assert_eq!(SyncState::from_header(Some("ok")), SyncState::Ok);
        assert_eq!(SyncState::from_header(Some("pending")), SyncState::Pending);
        assert_eq!(SyncState::from_header(Some("x")), SyncState::Unknown);
        assert_eq!(SyncState::from_header(None), SyncState::Unknown);
    }

    fn run(n: u64, planned: &str, started: bool, finished: bool) -> ScheduleRun {
        let text = |n: u64| format!("018f6b2e-7c3a-7b1e-8a4d-{n:012x}");
        ScheduleRun {
            id: text(n).parse().unwrap(),
            schedule_id: text(99).parse().unwrap(),
            session_id: None,
            planned_at: planned.into(),
            started_at: started.then(|| planned.into()),
            finished_at: finished.then(|| planned.into()),
            outcome: None,
        }
    }

    #[test]
    fn runs_are_upserted_by_id_newest_first() {
        let mut runs = Vec::new();
        upsert_run(&mut runs, run(1, "2026-01-01T00:00:00Z", false, false));
        upsert_run(&mut runs, run(2, "2026-01-02T00:00:00Z", false, false));
        assert_eq!(runs[0].planned_at, "2026-01-02T00:00:00Z");
        // A later state of run 2 replaces the first one.
        upsert_run(&mut runs, run(2, "2026-01-02T00:00:00Z", true, false));
        assert_eq!(runs.len(), 2);
        assert!(runs[0].started_at.is_some());
        // An older state does not replace a newer one.
        upsert_run(&mut runs, run(2, "2026-01-02T00:00:00Z", false, false));
        assert!(runs[0].started_at.is_some());
        upsert_run(&mut runs, run(2, "2026-01-02T00:00:00Z", true, true));
        assert!(runs[0].finished_at.is_some());
    }

    #[test]
    fn a_list_of_runs_has_a_limit() {
        let mut runs = Vec::new();
        for n in 0..(RUN_LIMIT as u64 + 20) {
            upsert_run(
                &mut runs,
                run(
                    n + 1,
                    &format!("2026-01-01T00:{:02}:{:02}Z", n / 60, n % 60),
                    false,
                    false,
                ),
            );
        }
        assert_eq!(runs.len(), RUN_LIMIT);
        assert!(runs[0].planned_at > runs[RUN_LIMIT - 1].planned_at);
    }
}
