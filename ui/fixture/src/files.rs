//! The Files routes of the fixture (WI-037): a small fake tree, four files with content and one
//! changed file with its diff. The data is fixed. The rules for paths follow the real runner:
//! an absolute path, a `..` component and a `.git` component give `400 invalid_path`, and an
//! unknown path gives `404 not_found`.

use super::{St, authorized};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use std::collections::HashMap;

/// A tree: `(directory, [(name, kind, size)])`. The empty directory is the root.
/// A directory entry: name, kind and size.
type Entry = (&'static str, &'static str, u64);

const TREE: &[(&str, &[Entry])] = &[
    (
        "",
        &[
            ("src", "dir", 96),
            ("Cargo.toml", "file", 42),
            ("README.md", "file", README.len() as u64),
            ("big.log", "file", 2_097_152),
            ("logo.png", "file", 12),
            ("current", "symlink", 8),
        ],
    ),
    ("src", &[("lib.rs", "file", 24), ("main.rs", "file", 55)]),
];

/// A markdown file with all block kinds (WI-077).
const README: &str = include_str!("fixture_readme.md");

const MAIN_RS: &str =
    "fn main() {\n    println!(\"hello, perry\");\n    println!(\"changed\");\n}\n";

const MAIN_RS_DIFF: &str = "diff --git a/src/main.rs b/src/main.rs\n\
index 1111111..2222222 100644\n\
--- a/src/main.rs\n\
+++ b/src/main.rs\n\
@@ -1,3 +1,4 @@\n\
 fn main() {\n\
-    println!(\"hello\");\n\
+    println!(\"hello, perry\");\n\
+    println!(\"changed\");\n\
 }\n";

fn error(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        axum::Json(json!({"code": code, "message": message})),
    )
        .into_response()
}

/// Normalize a path of a request. `Err` is the message of a `400 invalid_path`.
fn clean(path: &str) -> Result<String, &'static str> {
    if path.starts_with('/') {
        return Err("the path must be relative");
    }
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => return Err("the path has a .. component"),
            ".git" => return Err("the path has a .git component"),
            p => parts.push(p),
        }
    }
    Ok(parts.join("/"))
}

fn invalid(message: &str) -> Response {
    error(StatusCode::BAD_REQUEST, "invalid_path", message)
}

fn not_found() -> Response {
    error(
        StatusCode::NOT_FOUND,
        "not_found",
        "the path does not exist",
    )
}

pub(crate) async fn list(
    State(_sh): St,
    h: HeaderMap,
    Path(_s): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(h);
    let dir = match clean(q.get("path").map_or("", String::as_str)) {
        Ok(d) => d,
        Err(m) => return invalid(m),
    };
    let Some((_, entries)) = TREE.iter().find(|(d, _)| *d == dir) else {
        return if TREE
            .iter()
            .any(|(_, es)| es.iter().any(|(n, k, _)| dir.ends_with(n) && *k == "file"))
        {
            error(
                StatusCode::BAD_REQUEST,
                "invalid_path",
                "the path is not a directory",
            )
        } else {
            not_found()
        };
    };
    let items: Vec<Value> = entries
        .iter()
        .map(|(name, kind, size)| json!({"name": name, "kind": kind, "size": size}))
        .collect();
    axum::Json(json!({"items": items, "truncated": false})).into_response()
}

pub(crate) async fn content(
    State(_sh): St,
    h: HeaderMap,
    Path(_s): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(h);
    let Some(raw) = q.get("path") else {
        return error(StatusCode::BAD_REQUEST, "invalid_request", "missing path");
    };
    let path = match clean(raw) {
        Ok(p) => p,
        Err(m) => return invalid(m),
    };
    let body = |size: u64, binary: bool, too_large: bool, text: Option<&str>| {
        let mut v = json!({"path": path, "size": size, "binary": binary, "too_large": too_large});
        if let Some(t) = text {
            v["text"] = json!(t);
        }
        axum::Json(v).into_response()
    };
    match path.as_str() {
        "src/main.rs" => body(MAIN_RS.len() as u64, false, false, Some(MAIN_RS)),
        "src/lib.rs" => body(
            24,
            false,
            false,
            Some("pub fn answer() -> u32 {\n    42\n}\n"),
        ),
        "README.md" => body(README.len() as u64, false, false, Some(README)),
        "Cargo.toml" => body(
            42,
            false,
            false,
            Some("[package]\nname = \"app\"\nversion = \"0.1.0\"\n"),
        ),
        "big.log" => body(2_097_152, false, true, None),
        "logo.png" => body(12, true, false, None),
        "src" | "" => error(
            StatusCode::BAD_REQUEST,
            "invalid_path",
            "the path is not a file",
        ),
        _ => not_found(),
    }
}

pub(crate) async fn changes(State(_sh): St, h: HeaderMap, Path(_s): Path<String>) -> Response {
    auth!(h);
    axum::Json(json!({"items": [
        {"path": "src/main.rs", "status": "modified", "additions": 2, "deletions": 1, "binary": false}
    ]}))
    .into_response()
}

/// The git state of the worktree of a session. A session without a worktree has `null`.
pub(crate) async fn worktree_status(
    State(sh): St,
    h: HeaderMap,
    Path(s): Path<String>,
) -> Response {
    auth!(h);
    let mut st = sh.state.lock().unwrap();
    st.worktree_status_requests += 1;
    let Some(session) = st.sessions.iter().find(|x| x["id"] == s.as_str()) else {
        return not_found();
    };
    if st.worktree_status_fails {
        return error(
            StatusCode::CONFLICT,
            "status_unavailable",
            "the base branch does not exist",
        );
    }
    let worktree = &session["worktree"];
    if worktree.is_null() || !worktree["removed_at"].is_null() {
        return axum::Json(json!({"status": null})).into_response();
    }
    let (ahead, behind, changed_files) = st.worktree_counts;
    axum::Json(
        json!({"status": {"branch": worktree["branch"], "ahead": ahead,
        "behind": behind, "changed_files": changed_files}}),
    )
    .into_response()
}

pub(crate) async fn diff(
    State(_sh): St,
    h: HeaderMap,
    Path(_s): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    auth!(h);
    let Some(raw) = q.get("path") else {
        return error(StatusCode::BAD_REQUEST, "invalid_request", "missing path");
    };
    let path = match clean(raw) {
        Ok(p) => p,
        Err(m) => return invalid(m),
    };
    let text = if path == "src/main.rs" {
        MAIN_RS_DIFF
    } else {
        ""
    };
    axum::Json(json!({"path": path, "diff": text, "truncated": false})).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_checked() {
        assert_eq!(clean("src//./main.rs").unwrap(), "src/main.rs");
        assert!(clean("../x").is_err());
        assert!(clean("/etc").is_err());
        assert!(clean("a/.git/config").is_err());
    }
}
