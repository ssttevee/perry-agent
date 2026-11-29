//! The rules of the sidebar mailbox (design v2 sections 4.3 and 4.4).
//!
//! The server stores the data (`activity_rev` and the times on the session, and the marks of
//! the user). This module is the one place that turns them into a group and a "done (unread)"
//! flag. The functions are pure. The caller passes the time `now` in milliseconds since the
//! Unix epoch, so the tests need no clock and the code works in the browser.

use perry_protocol::{Session, SessionMarks, SessionStatus, Timestamp};

/// A session that stopped running less than this many milliseconds ago still counts as working.
pub const WORKING_GRACE_MS: i64 = 2_000;

/// A session with no activity for this many milliseconds settles by itself (7 days).
pub const AUTO_SETTLE_MS: i64 = 7 * 24 * 60 * 60 * 1_000;

/// The mailbox group of a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MailboxGroup {
    /// The session runs, or it stopped running a moment ago. Shelf.
    Working,
    /// The session needs attention or is not settled. The top of the list.
    Active,
    /// The user settled the session, or it is quiet for 7 days. Shelf.
    Settled,
}

/// What the mailbox shows for one session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MailboxState {
    pub group: MailboxGroup,
    /// The session finished and the user has not seen the result.
    pub done_unread: bool,
    /// For `Settled`: the settle was automatic (no explicit settle of the user).
    pub auto_settled: bool,
    /// The sort key of the group, in milliseconds. Newest first.
    /// - `Active`: the "return time" (latest of `created_at`, `unsettled_at`, `last_prompt_at`
    ///   and `last_run_ended_at`).
    /// - `Working`: the last prompt time (`created_at` when there is no prompt).
    /// - `Settled`: the settle time, or the last activity time for an auto-settled session.
    pub sort_ms: i64,
}

/// Parse a UTC or offset RFC 3339 time ("2026-11-28T10:00:00.123Z") into milliseconds since
/// the Unix epoch. Returns `None` for text that is not a time.
pub fn parse_time_ms(text: &str) -> Option<i64> {
    let b = text.as_bytes();
    let num = |from: usize, len: usize| -> Option<i64> {
        let part = text.get(from..from + len)?;
        if part.bytes().all(|c| c.is_ascii_digit()) {
            part.parse().ok()
        } else {
            None
        }
    };
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b't' | b' ') {
        return None;
    }
    if b[13] != b':' || b[16] != b':' {
        return None;
    }
    let (year, month, day) = (num(0, 4)?, num(5, 2)?, num(8, 2)?);
    let (hour, minute, second) = (num(11, 2)?, num(14, 2)?, num(17, 2)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 {
        return None;
    }
    let mut i = 19;
    let mut millis = 0i64;
    if b.get(i) == Some(&b'.') {
        let start = i + 1;
        i = start;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        if i == start {
            return None;
        }
        // Keep three digits. Pad with zeros when there are fewer.
        let digits = &text[start..i];
        let first3 = format!("{digits:0<3}");
        millis = first3[..3].parse().ok()?;
    }
    let offset_s = match b.get(i) {
        Some(b'Z' | b'z') if i + 1 == b.len() => 0,
        Some(sign @ (b'+' | b'-')) if i + 6 == b.len() && b[i + 3] == b':' => {
            let s = num(i + 1, 2)? * 3600 + num(i + 4, 2)? * 60;
            if *sign == b'+' { s } else { -s }
        }
        _ => return None,
    };
    // Days since 1970-01-01 (civil calendar, proleptic Gregorian).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + hour * 3600 + minute * 60 + second - offset_s;
    Some(secs * 1000 + millis)
}

fn ms(text: &Option<Timestamp>) -> Option<i64> {
    text.as_deref().and_then(parse_time_ms)
}

/// Work out the group and the unread flag of a session.
///
/// - Group order of precedence: `Working`, then `Active` for `waiting_ui` and `error` (also
///   when settled or auto-settled), then `Settled`, then `Active`.
/// - Settled: `settled_rev` is set and `settled_rev >= activity_rev`. New activity unsettles
///   the session without a write.
/// - Auto-settled: the user did not settle it (or the settle is out of date), the session is
///   not running and not `waiting_ui`, and the latest of `last_prompt_at`,
///   `last_run_ended_at`, `unsettled_at` and `created_at` is more than 7 days ago.
/// - Done (unread): `activity_rev > seen_rev` (no `seen_rev` counts as 0, so a session with
///   `activity_rev` 0 is not unread), and the session is not running.
/// - The working grace (2 s) applies to an `idle` or `stopped` session. A session that needs
///   the user (`waiting_ui`) or failed (`error`) is never working.
pub fn mailbox_state(session: &Session, marks: Option<&SessionMarks>, now_ms: i64) -> MailboxState {
    let created = parse_time_ms(&session.created_at).unwrap_or(0);
    let last_prompt = ms(&session.last_prompt_at);
    let last_run_ended = ms(&session.last_run_ended_at);
    let unsettled = marks.and_then(|m| ms(&m.unsettled_at));
    let settled_at = marks.and_then(|m| ms(&m.settled_at));
    let settled_rev = marks.and_then(|m| m.settled_rev);
    let seen_rev = marks.and_then(|m| m.seen_rev);

    let running = session.status == SessionStatus::Running;
    let needs_attention = matches!(
        session.status,
        SessionStatus::WaitingUi | SessionStatus::Error
    );
    let done_unread = !running && session.activity_rev > seen_rev.unwrap_or(0);

    let last_activity = [Some(created), last_prompt, last_run_ended, unsettled]
        .into_iter()
        .flatten()
        .max()
        .unwrap_or(created);
    let return_time = last_activity;

    let grace = !running
        && !needs_attention
        && last_run_ended.is_some_and(|t| now_ms >= t && now_ms - t < WORKING_GRACE_MS);
    if running || grace {
        return MailboxState {
            group: MailboxGroup::Working,
            done_unread,
            auto_settled: false,
            sort_ms: last_prompt.unwrap_or(created),
        };
    }
    if needs_attention {
        return MailboxState {
            group: MailboxGroup::Active,
            done_unread,
            auto_settled: false,
            sort_ms: return_time,
        };
    }
    if settled_rev.is_some_and(|rev| rev >= session.activity_rev) {
        return MailboxState {
            group: MailboxGroup::Settled,
            done_unread,
            auto_settled: false,
            sort_ms: settled_at.unwrap_or(last_activity),
        };
    }
    if now_ms - last_activity > AUTO_SETTLE_MS {
        return MailboxState {
            group: MailboxGroup::Settled,
            done_unread,
            auto_settled: true,
            sort_ms: last_activity,
        };
    }
    MailboxState {
        group: MailboxGroup::Active,
        done_unread,
        auto_settled: false,
        sort_ms: return_time,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const T0: &str = "2026-11-01T00:00:00Z";

    fn at(text: &str) -> i64 {
        parse_time_ms(text).unwrap()
    }

    fn session(status: &str, rev: u64) -> Session {
        serde_json::from_value(json!({
            "id": "018f6b2e-7c3a-7b1e-8a4d-000000000001",
            "workspace_id": "018f6b2e-7c3a-7b1e-8a4d-000000000002",
            "project_id": "018f6b2e-7c3a-7b1e-8a4d-000000000003",
            "pi_session_id": null, "title": null, "cwd": "/x", "worktree": null, "model": null,
            "status": status, "trigger": "manual", "schedule_run_id": null,
            "created_by": null, "created_at": T0, "last_activity_at": T0, "archived_at": null,
            "cost_usd": 0.0, "tokens_in": 0, "tokens_out": 0, "activity_rev": rev
        }))
        .unwrap()
    }

    fn marks(settled: Option<u64>, seen: Option<u64>) -> SessionMarks {
        SessionMarks {
            session_id: session("idle", 0).id,
            settled_rev: settled,
            settled_at: settled.map(|_| "2026-11-02T00:00:00Z".to_owned()),
            unsettled_at: None,
            seen_rev: seen,
            version: 0,
        }
    }

    const DAY: i64 = 86_400_000;

    #[test]
    fn parses_times() {
        assert_eq!(parse_time_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_time_ms("1970-01-02T00:00:00.5Z"), Some(DAY + 500));
        assert_eq!(
            parse_time_ms("2026-11-28T10:00:00.123Z"),
            Some(1_795_860_000_123)
        );
        assert_eq!(
            parse_time_ms("2026-11-28T12:00:00+02:00"),
            parse_time_ms("2026-11-28T10:00:00Z")
        );
        assert_eq!(parse_time_ms("2000-03-01T00:00:00Z"), Some(951_868_800_000));
        assert_eq!(parse_time_ms("not a time"), None);
        assert_eq!(parse_time_ms("2026-13-01T00:00:00Z"), None);
    }

    #[test]
    fn a_new_session_is_active() {
        let s = session("idle", 0);
        let st = mailbox_state(&s, None, at(T0) + 1000 * 60);
        assert_eq!(st.group, MailboxGroup::Active);
        assert!(!st.done_unread);
    }

    #[test]
    fn settled_until_new_activity() {
        let now = at(T0) + 2 * DAY;
        let s = session("idle", 3);
        assert_eq!(
            mailbox_state(&s, Some(&marks(Some(3), Some(3))), now).group,
            MailboxGroup::Settled
        );
        assert_eq!(
            mailbox_state(&s, Some(&marks(Some(4), None)), now).group,
            MailboxGroup::Settled
        );
        // New activity (rev 4) unsettles the session without a write.
        let s = session("idle", 4);
        assert_eq!(
            mailbox_state(&s, Some(&marks(Some(3), Some(3))), now).group,
            MailboxGroup::Active
        );
    }

    #[test]
    fn explicit_unsettle_returns_to_active() {
        let now = at(T0) + 2 * DAY;
        let s = session("idle", 3);
        let mut m = marks(None, Some(3));
        m.unsettled_at = Some("2026-11-02T12:00:00Z".to_owned());
        let st = mailbox_state(&s, Some(&m), now);
        assert_eq!(st.group, MailboxGroup::Active);
        assert_eq!(st.sort_ms, at("2026-11-02T12:00:00Z"));
    }

    #[test]
    fn auto_settles_after_seven_days() {
        let s = session("idle", 0);
        let just_before = at(T0) + 7 * DAY;
        assert_eq!(
            mailbox_state(&s, None, just_before).group,
            MailboxGroup::Active
        );
        let st = mailbox_state(&s, None, just_before + 1);
        assert_eq!(st.group, MailboxGroup::Settled);
        assert!(st.auto_settled);
        assert_eq!(st.sort_ms, at(T0));
        // A late prompt or run end moves the 7 days forward.
        let mut s = session("idle", 1);
        s.last_run_ended_at = Some("2026-11-05T00:00:00Z".into());
        assert_eq!(
            mailbox_state(&s, None, at(T0) + 8 * DAY).group,
            MailboxGroup::Active
        );
        // An old settle with new activity can settle again by time.
        let st = mailbox_state(&s, Some(&marks(Some(0), None)), at("2026-11-12T00:00:01Z"));
        assert_eq!(st.group, MailboxGroup::Settled);
        assert!(st.auto_settled);
    }

    #[test]
    fn waiting_ui_and_error_stay_active() {
        let now = at(T0) + 30 * DAY;
        for status in ["waiting_ui", "error"] {
            let s = session(status, 2);
            // Quiet for 30 days (auto-settle) and settled by the user: still Active.
            assert_eq!(
                mailbox_state(&s, None, now).group,
                MailboxGroup::Active,
                "{status}"
            );
            assert_eq!(
                mailbox_state(&s, Some(&marks(Some(2), Some(2))), now).group,
                MailboxGroup::Active,
                "{status}"
            );
        }
    }

    #[test]
    fn working_while_running_and_for_two_seconds_after() {
        let now = at(T0) + 3 * DAY;
        let m = marks(Some(1), Some(1));
        let s = session("running", 1);
        assert_eq!(
            mailbox_state(&s, Some(&m), now).group,
            MailboxGroup::Working
        );
        // Stopped 1.5 s ago: still Working. 2 s ago: not.
        let mut s = session("idle", 2);
        s.last_run_ended_at = Some("2026-11-04T00:00:00Z".into());
        let end = at("2026-11-04T00:00:00Z");
        assert_eq!(
            mailbox_state(&s, None, end + 1500).group,
            MailboxGroup::Working
        );
        assert_eq!(
            mailbox_state(&s, None, end + 2000).group,
            MailboxGroup::Active
        );
        // The grace does not apply to waiting_ui or error.
        s.status = SessionStatus::WaitingUi;
        assert_eq!(
            mailbox_state(&s, None, end + 100).group,
            MailboxGroup::Active
        );
        // A running session in the sort uses the last prompt time.
        let mut s = session("running", 1);
        s.last_prompt_at = Some("2026-11-03T00:00:00Z".into());
        assert_eq!(
            mailbox_state(&s, None, now).sort_ms,
            at("2026-11-03T00:00:00Z")
        );
    }

    #[test]
    fn done_unread_follows_seen() {
        let now = at(T0) + DAY;
        let s = session("idle", 2);
        assert!(mailbox_state(&s, None, now).done_unread);
        assert!(mailbox_state(&s, Some(&marks(None, None)), now).done_unread);
        assert!(mailbox_state(&s, Some(&marks(None, Some(1))), now).done_unread);
        assert!(!mailbox_state(&s, Some(&marks(None, Some(2))), now).done_unread);
        // `seen: false` clears `seen_rev`: unread again.
        assert!(mailbox_state(&s, Some(&marks(None, None)), now).done_unread);
        // No activity yet: nothing to read. A running session is not "done".
        assert!(!mailbox_state(&session("idle", 0), None, now).done_unread);
        assert!(!mailbox_state(&session("running", 2), None, now).done_unread);
    }
}
