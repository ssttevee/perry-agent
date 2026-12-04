//! Read and search session files for other workspaces (WI-146, design-v9 section 9).
//!
//! The server names the files, from its database. The runner reads a file only when it is inside
//! the session directory of this workspace (`conn::inside_session_dir`: no `..`, and a symbolic
//! link must resolve to a place inside the directory). It starts no pi process, so a read or a
//! search never wakes a stopped session and never changes one.

use std::path::Path;
use std::time::{Duration, Instant};

use perry_protocol::runner::{SearchFile, ThreadFileHit};
use serde_json::{Value, json};

use super::OpError;
use super::conn::inside_session_dir;
use crate::side_chat::{ReadQuery, parse_session, read_page, read_session_file};
use crate::thread_search::{newest_first, parse_query, search_entries};

/// The time that a search may use before it returns what it has. The server stops a request
/// after 5 seconds, so the runner stops earlier and can still answer.
pub const SEARCH_BUDGET: Duration = Duration::from_millis(3500);

/// A file that the server named, checked. `Err` has the reason.
async fn checked_path<'a>(session_dir: &Path, file: &'a str) -> Result<&'a Path, OpError> {
    let path = Path::new(file);
    if !inside_session_dir(session_dir, path).await {
        return Err(OpError::new(
            "invalid_input",
            "the file is not inside the session directory",
        ));
    }
    Ok(path)
}

/// Read one page of a session file (`ServerToRunner::ReadThreadFile`).
pub async fn read(
    session_dir: &Path,
    file: &str,
    status: &str,
    query: &ReadQuery,
) -> Result<Value, OpError> {
    let path = checked_path(session_dir, file).await?;
    let entries = match read_session_file(path).await {
        Ok((_, entries)) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(OpError::new("not_found", "the session file is missing"));
        }
        Err(e) => return Err(OpError::new("io_error", e.to_string())),
    };
    let status = if status == "running" {
        "running"
    } else {
        "idle"
    };
    let mut page = read_page(&entries, query, status, false);
    page["no_transcript"] = json!(false);
    Ok(page)
}

/// Search session files (`ServerToRunner::SearchThreadFiles`). A file that is outside the
/// session directory, missing or not readable is skipped. Returns the hits, newest first (at
/// most `limit`), and `true` when the time budget ended before all files were searched.
pub async fn search(
    session_dir: &Path,
    query: &str,
    files: Vec<SearchFile>,
    limit: usize,
    budget: Duration,
) -> Result<(Vec<ThreadFileHit>, bool), OpError> {
    let query = parse_query(query).map_err(|m| OpError::new("invalid_input", m))?;
    let started = Instant::now();
    let mut hits: Vec<ThreadFileHit> = Vec::new();
    let mut incomplete = false;
    for file in files {
        if started.elapsed() >= budget {
            incomplete = true;
            break;
        }
        let Ok(path) = checked_path(session_dir, &file.file).await else {
            tracing::warn!(thread = %file.thread_id, "a file to search is outside the session directory");
            continue;
        };
        // The budget holds inside a file too: a large file ends the search early, and the answer
        // says so. A blocking search that is still busy ends alone, and its result is dropped.
        let remaining = budget.saturating_sub(started.elapsed());
        let query = query.clone();
        let work = async {
            let Ok(text) = tokio::fs::read_to_string(path).await else {
                return Ok(Vec::new());
            };
            // The parse and the search are CPU work: they run in a blocking task, so a large
            // file never holds a worker of the runtime, and the time limit applies to the wait.
            tokio::task::spawn_blocking(move || {
                let (_, entries) = parse_session(&text);
                search_entries(file.thread_id, file.title.as_deref(), &entries, &query)
            })
            .await
            .map_err(|e| OpError::new("internal", e.to_string()))
        };
        let found = match tokio::time::timeout(remaining, work).await {
            Ok(found) => found?,
            Err(_) => {
                incomplete = true;
                break;
            }
        };
        hits.extend(found);
        // Keep the memory low: a file cannot add more than `limit` hits that count.
        if hits.len() > limit.saturating_mul(4).max(64) {
            newest_first(&mut hits, limit);
        }
    }
    newest_first(&mut hits, limit);
    Ok((hits, incomplete))
}

#[cfg(test)]
mod tests {
    use super::*;
    use perry_protocol::SessionId;

    fn line(id: &str, text: &str, ts: &str) -> String {
        format!(
            "{}\n",
            json!({"type": "message", "id": id, "timestamp": ts,
                "message": {"role": "user", "content": [{"type": "text", "text": text}]}})
        )
    }

    fn write_session(dir: &Path, name: &str, lines: &[(&str, &str, &str)]) -> String {
        let path = dir.join(name);
        let mut text = format!("{}\n", json!({"type": "session", "id": "s", "version": 3}));
        for (id, body, ts) in lines {
            text.push_str(&line(id, body, ts));
        }
        std::fs::write(&path, text).unwrap();
        path.to_string_lossy().into_owned()
    }

    fn file(path: String) -> SearchFile {
        SearchFile {
            thread_id: SessionId::new(),
            title: Some("T".into()),
            file: path,
        }
    }

    #[tokio::test]
    async fn a_read_gives_the_page_of_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_session(
            dir.path(),
            "a.jsonl",
            &[
                ("u1", "one", "2026-12-01T10:00:00Z"),
                ("u2", "two", "2026-12-01T10:01:00Z"),
            ],
        );
        let page = read(dir.path(), &path, "running", &ReadQuery::default())
            .await
            .unwrap();
        assert_eq!(page["total"], json!(2));
        assert_eq!(page["status"], json!("running"));
        assert_eq!(page["items"][0]["text"], json!("two"));
        assert_eq!(page["items"][0]["position"], json!(1));
        let missing = dir.path().join("none.jsonl");
        let err = read(
            dir.path(),
            missing.to_str().unwrap(),
            "idle",
            &ReadQuery::default(),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, "not_found");
    }

    #[tokio::test]
    async fn a_file_outside_the_session_directory_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let sessions = root.path().join("sessions");
        std::fs::create_dir(&sessions).unwrap();
        let secret = write_session(
            root.path(),
            "auth.jsonl",
            &[("u1", "secret", "2026-12-01T10:00:00Z")],
        );
        let err = read(&sessions, &secret, "idle", &ReadQuery::default())
            .await
            .unwrap_err();
        assert_eq!(err.code, "invalid_input");
        // A `..` part is refused too.
        let tricky = format!("{}/../auth.jsonl", sessions.display());
        assert!(
            read(&sessions, &tricky, "idle", &ReadQuery::default())
                .await
                .is_err()
        );
        // A search skips the file and finds nothing.
        let (hits, incomplete) = search(
            &sessions,
            "secret",
            vec![file(secret.clone())],
            10,
            SEARCH_BUDGET,
        )
        .await
        .unwrap();
        assert!(hits.is_empty() && !incomplete);
        // A symbolic link in the directory that points outside is refused.
        #[cfg(unix)]
        {
            let link = sessions.join("link.jsonl");
            std::os::unix::fs::symlink(&secret, &link).unwrap();
            let err = read(
                &sessions,
                link.to_str().unwrap(),
                "idle",
                &ReadQuery::default(),
            )
            .await
            .unwrap_err();
            assert_eq!(err.code, "invalid_input");
        }
    }

    #[tokio::test]
    async fn a_search_joins_files_newest_first() {
        let dir = tempfile::tempdir().unwrap();
        let old = write_session(
            dir.path(),
            "old.jsonl",
            &[("u1", "needle old", "2026-12-01T10:00:00Z")],
        );
        let new = write_session(
            dir.path(),
            "new.jsonl",
            &[
                ("u1", "nothing", "2026-12-02T10:00:00Z"),
                ("u2", "Needle new", "2026-12-03T10:00:00Z"),
            ],
        );
        let gone = dir.path().join("gone.jsonl").to_string_lossy().into_owned();
        let (hits, incomplete) = search(
            dir.path(),
            "NEEDLE",
            vec![file(old), file(gone), file(new)],
            10,
            SEARCH_BUDGET,
        )
        .await
        .unwrap();
        assert!(!incomplete);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].snippet, "Needle new");
        assert_eq!(hits[0].position, 1);
        assert_eq!(hits[1].snippet, "needle old");
        let (hits, _) = search(dir.path(), "needle", vec![], 10, SEARCH_BUDGET)
            .await
            .unwrap();
        assert!(hits.is_empty());
    }

    #[tokio::test]
    async fn a_search_stops_at_the_time_budget() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_session(
            dir.path(),
            "a.jsonl",
            &[("u1", "needle", "2026-12-01T10:00:00Z")],
        );
        let (hits, incomplete) = search(dir.path(), "needle", vec![file(path)], 10, Duration::ZERO)
            .await
            .unwrap();
        assert!(hits.is_empty());
        assert!(incomplete);
    }

    #[tokio::test]
    async fn a_bad_query_is_invalid_input() {
        let dir = tempfile::tempdir().unwrap();
        let err = search(dir.path(), "\"open", vec![], 10, SEARCH_BUDGET)
            .await
            .unwrap_err();
        assert_eq!(err.code, "invalid_input");
    }
}
