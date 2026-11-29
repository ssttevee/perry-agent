//! Tests of `sync_config` and the secret files. No network, no pi.

use std::path::Path;

use perry_protocol::ConfigScope;
use perry_protocol::runner::{GitCredential, LayerFile, RunnerSecrets};
use perry_runner::daemon::layer_ops::{sync_config, write_layers};
use serde_json::{Value, json};
use tempfile::TempDir;

fn layer(scope: ConfigScope, path: &str, content: Option<&str>) -> LayerFile {
    LayerFile {
        scope,
        path: path.into(),
        content: content.map(str::to_owned),
    }
}

fn keys(pairs: &[(&str, &str)]) -> RunnerSecrets {
    RunnerSecrets {
        provider_keys: pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect(),
        git_credentials: Vec::new(),
    }
}

fn auth(root: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(root.join(".agent/auth.json")).unwrap()).unwrap()
}

fn oauth_auth_json(root: &Path) {
    std::fs::create_dir_all(root.join(".agent")).unwrap();
    std::fs::write(
        root.join(".agent/auth.json"),
        r#"{"github-copilot":{"type":"oauth","refresh":"r"}}"#,
    )
    .unwrap();
}

#[test]
fn sync_writes_keys_and_keeps_oauth_entries() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().to_owned();
    oauth_auth_json(&root);
    sync_config(root.clone(), vec![], keys(&[("anthropic", "k1")])).unwrap();
    let a = auth(&root);
    assert_eq!(a["anthropic"], json!({"type":"api_key","key":"k1"}));
    assert_eq!(a["github-copilot"]["type"], "oauth");

    // A layer update keeps both kinds of entries.
    write_layers(
        root.clone(),
        vec![layer(ConfigScope::Global, "AGENTS.md", Some("# g"))],
    )
    .unwrap();
    let a = auth(&root);
    assert_eq!(a["anthropic"]["key"], "k1");
    assert_eq!(a["github-copilot"]["type"], "oauth");
    assert_eq!(
        std::fs::read_to_string(root.join(".agent/AGENTS.md")).unwrap(),
        "# g"
    );

    // A key that the server no longer sends goes away. The OAuth entry stays.
    sync_config(root.clone(), vec![], keys(&[("openai", "k2")])).unwrap();
    let a = auth(&root);
    assert!(a.get("anthropic").is_none());
    assert_eq!(a["openai"]["key"], "k2");
    assert_eq!(a["github-copilot"]["type"], "oauth");

    sync_config(root.clone(), vec![], keys(&[])).unwrap();
    let a = auth(&root);
    assert_eq!(a, json!({"github-copilot":{"type":"oauth","refresh":"r"}}));
}

#[cfg(unix)]
#[test]
fn secret_files_are_private() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let mut s = keys(&[("anthropic", "k")]);
    s.git_credentials.push(GitCredential {
        host: "GitHub.com".into(),
        username: "x-access-token".into(),
        password: "p@ss:w/rd".into(),
    });
    sync_config(root.to_owned(), vec![], s).unwrap();
    for rel in [
        ".agent/auth.json",
        ".config/git-credentials",
        ".config/.perry-auth-owned.json",
    ] {
        let mode = std::fs::metadata(root.join(rel))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "{rel}");
    }
    assert_eq!(
        std::fs::read_to_string(root.join(".config/git-credentials")).unwrap(),
        "https://x-access-token:p%40ss%3Aw%2Frd@github.com\n"
    );
    // The credentials go away with the next sync.
    sync_config(root.to_owned(), vec![], keys(&[])).unwrap();
    assert_eq!(
        std::fs::read_to_string(root.join(".config/git-credentials")).unwrap(),
        ""
    );
}

#[test]
fn sync_replaces_the_layers_and_removes_stale_files() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().to_owned();
    sync_config(
        root.clone(),
        vec![
            layer(ConfigScope::Global, "AGENTS.md", Some("# g")),
            layer(ConfigScope::Workspace, "AGENTS.md", Some("# w")),
            layer(ConfigScope::Workspace, "skills/a/SKILL.md", Some("a")),
        ],
        keys(&[]),
    )
    .unwrap();
    assert!(root.join(".config/workspace/skills/a/SKILL.md").exists());
    assert_eq!(
        std::fs::read_to_string(root.join("AGENTS.md")).unwrap(),
        "# w"
    );
    sync_config(
        root.clone(),
        vec![layer(ConfigScope::Global, "AGENTS.md", Some("# g2"))],
        keys(&[]),
    )
    .unwrap();
    assert!(!root.join(".config/workspace/skills/a/SKILL.md").exists());
    assert!(!root.join("AGENTS.md").exists());
    assert_eq!(
        std::fs::read_to_string(root.join(".agent/AGENTS.md")).unwrap(),
        "# g2"
    );
}

#[test]
fn bad_input_is_rejected_and_auth_json_is_not_replaced() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().to_owned();
    for bad in [
        layer(ConfigScope::Global, "auth.json", Some("{}")),
        layer(ConfigScope::Workspace, "dir/auth.json", Some("{}")),
        layer(ConfigScope::Global, "../x", Some("x")),
        layer(ConfigScope::Global, "/abs", Some("x")),
        layer(ConfigScope::Global, "gone.md", None),
    ] {
        assert!(
            sync_config(root.clone(), vec![bad.clone()], keys(&[])).is_err(),
            "{bad:?}"
        );
    }
    assert!(
        write_layers(
            root.clone(),
            vec![layer(ConfigScope::Global, "auth.json", Some("{}"))]
        )
        .is_err()
    );
    assert!(sync_config(root.clone(), vec![], keys(&[("bad name", "k")])).is_err());
    assert!(sync_config(root.clone(), vec![], keys(&[("a", "")])).is_err());
    let mut s = keys(&[]);
    s.git_credentials.push(GitCredential {
        host: "bad host/x".into(),
        username: "u".into(),
        password: "p".into(),
    });
    assert!(sync_config(root.clone(), vec![], s).is_err());

    std::fs::create_dir_all(root.join(".agent")).unwrap();
    std::fs::write(root.join(".agent/auth.json"), "not json").unwrap();
    assert!(sync_config(root.clone(), vec![], keys(&[("a", "k")])).is_err());
    assert_eq!(
        std::fs::read_to_string(root.join(".agent/auth.json")).unwrap(),
        "not json"
    );
    std::fs::write(root.join(".agent/auth.json"), "[1]").unwrap();
    assert!(write_layers(root.clone(), vec![]).is_err());
}

#[cfg(unix)]
#[test]
fn a_symbolic_link_at_a_secret_path_is_refused() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().to_owned();
    let victim = dir.path().join("victim");
    std::fs::write(&victim, "keep").unwrap();
    std::fs::create_dir_all(root.join(".config")).unwrap();
    std::os::unix::fs::symlink(&victim, root.join(".config/git-credentials")).unwrap();
    assert!(sync_config(root.clone(), vec![], keys(&[])).is_err());
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");
}

#[test]
fn a_failed_sync_does_not_claim_an_oauth_entry() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().to_owned();
    std::fs::create_dir_all(root.join(".agent")).unwrap();
    std::fs::write(
        root.join(".agent/auth.json"),
        r#"{"openai":{"type":"oauth","refresh":"r"}}"#,
    )
    .unwrap();
    // A directory at a generated path makes the apply fail before any rename.
    std::fs::create_dir_all(root.join(".agent/settings.json")).unwrap();
    assert!(sync_config(root.clone(), vec![], keys(&[("openai", "k")])).is_err());
    assert_eq!(auth(&root)["openai"]["type"], "oauth");
    std::fs::remove_dir(root.join(".agent/settings.json")).unwrap();
    // The server removed the key before the retry. The OAuth entry must stay.
    sync_config(root.clone(), vec![], keys(&[])).unwrap();
    assert_eq!(auth(&root)["openai"]["type"], "oauth");
    // A retry with the key replaces the entry and claims it.
    sync_config(root.clone(), vec![], keys(&[("openai", "k")])).unwrap();
    assert_eq!(auth(&root)["openai"]["key"], "k");
    sync_config(root.clone(), vec![], keys(&[])).unwrap();
    assert!(auth(&root).get("openai").is_none());
}

fn git(dir: &Path, root: &Path, args: &[&str], stdin: Option<&str>) -> (bool, String, String) {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut cmd = Command::new("git");
    cmd.args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in perry_runner::daemon::secret_ops::git_env(root) {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.unwrap_or("").as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// The environment of a session makes git find the credential through the store helper,
/// and a push to a local bare repository works with that environment.
#[test]
fn git_with_the_session_environment_uses_the_credential_file() {
    let dir = TempDir::new().unwrap();
    let root = dir.path().join("my ws's root");
    let mut s = keys(&[]);
    s.git_credentials.push(GitCredential {
        host: "git.example.invalid".into(),
        username: "bot".into(),
        password: "s3cr3t-token".into(),
    });
    sync_config(root.clone(), vec![], s).unwrap();

    let (ok, out, err) = git(
        dir.path(),
        &root,
        &["credential", "fill"],
        Some("protocol=https\nhost=git.example.invalid\n\n"),
    );
    assert!(ok, "{err}");
    assert!(out.contains("username=bot"), "{out}");
    assert!(out.contains("password=s3cr3t-token"), "{out}");
    // The secret is only in the file. It is not in the helper setting.
    let env_text: String = perry_runner::daemon::secret_ops::git_env(&root)
        .iter()
        .map(|(k, v)| format!("{k}={v}\n"))
        .collect();
    assert!(!env_text.contains("s3cr3t-token"));

    // Push to a local bare repository.
    let bare = dir.path().join("remote.git");
    let work = dir.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    assert!(
        git(
            dir.path(),
            &root,
            &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()],
            None
        )
        .0
    );
    assert!(git(&work, &root, &["init", "-q", "-b", "main"], None).0);
    std::fs::write(work.join("a.txt"), "a").unwrap();
    assert!(git(&work, &root, &["add", "."], None).0);
    assert!(git(&work, &root, &["commit", "-q", "-m", "one"], None).0);
    assert!(
        git(
            &work,
            &root,
            &["remote", "add", "origin", bare.to_str().unwrap()],
            None
        )
        .0
    );
    let (ok, out, err) = git(&work, &root, &["push", "origin", "main"], None);
    assert!(ok, "{err}");
    assert!(!out.contains("s3cr3t-token") && !err.contains("s3cr3t-token"));
}
